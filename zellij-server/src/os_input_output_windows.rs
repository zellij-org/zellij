use crate::os_input_output::{resolve_command, AsyncReader, PaneEnv};
use crate::panes::PaneId;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::{OsStr, OsString},
    io, mem,
    os::windows::ffi::OsStrExt,
    os::windows::io::{FromRawHandle, IntoRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
};

use tokio::net::windows::named_pipe::NamedPipeServer;

use windows_sys::core::HRESULT;
use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, FreeLibrary, LocalFree, HANDLE, INVALID_HANDLE_VALUE, S_OK, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    ClosePseudoConsole, CreatePseudoConsole, GenerateConsoleCtrlEvent, ResizePseudoConsole, COORD,
    CTRL_C_EVENT, HPCON,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};
use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, CreatePipe, PIPE_REJECT_REMOTE_CLIENTS};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, OpenProcess, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, INFINITE,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
};
use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

use zellij_utils::{errors::prelude::*, input::command::RunCommand};

pub use async_trait::async_trait;

// Not exported by windows-sys; value from the Windows SDK.
const PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE: usize = 0x00020016;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x00080000;
const PIPE_ACCESS_INBOUND: u32 = 0x00000001;
const PIPE_TYPE_BYTE: u32 = 0;
const PIPE_WAIT: u32 = 0;
const GENERIC_WRITE: u32 = 0x40000000;

/// Monotonic counter so each ConPTY output pipe gets a unique name, even when
/// re-spawning on the same `terminal_id` (the old async reader may still hold
/// the previous pipe handle).
static PIPE_SEQ: AtomicU64 = AtomicU64::new(0);

// --- ConPTY API loader ---------------------------------------------------
//
// The pseudoconsole implementation baked into `kernel32.dll` predates a
// lot of the terminal-emulation work Microsoft has done in the console
// host code that lives in `microsoft/terminal`. That newer implementation
// forwards VT queries from the child to the consumer (so apps inside a
// pane can, for example, ask the host for its fg/bg via OSC 10/11 and
// actually get an answer), supports more VT sequences, and carries years
// of accumulated bug fixes.
//
// The kernel32 one also drops every DCS, APC and PM sequence a child
// writes, which breaks nested Zellij session detection (the guest
// announces itself with a DCS) as well as sixel and kitty graphics.
//
// Microsoft publishes the newer pseudoconsole (`conpty.dll` +
// `OpenConsole.exe`) as the `Microsoft.Windows.Console.ConPTY` NuGet
// package, and some apps bundle it (WezTerm, Visual Studio's terminal
// component). `conpty.dll` starts the `OpenConsole.exe` that sits next to
// it; without one it quietly falls back to the system console host, so we
// only use a `conpty.dll` that has its `OpenConsole.exe` beside it.
//
// Where we look, in order:
// - `ZELLIJ_CONPTY_DLL`, if set: a path to a `conpty.dll`, or `system` to
//   always use kernel32.
// - zellij's own folder, then each absolute folder on PATH. Unlike
//   loading by bare name, this never looks in the current directory, so a
//   `conpty.dll` in whatever folder zellij was started from is not loaded.
// - Otherwise, kernel32.
//
// Which backend was picked, and from where, is logged once at startup.

const CONPTY_DLL_ENV_VAR: &str = "ZELLIJ_CONPTY_DLL";
const CONPTY_DLL_NAME: &str = "conpty.dll";
const OPEN_CONSOLE_EXE_NAME: &str = "OpenConsole.exe";

/// Where to get the pseudoconsole from.
#[derive(Debug, PartialEq)]
enum ConptySource {
    /// kernel32's pseudoconsole.
    System,
    /// Exactly this `conpty.dll`, from `ZELLIJ_CONPTY_DLL`.
    Explicit(PathBuf),
    /// The first usable `conpty.dll` in these folders, in order.
    Search(Vec<PathBuf>),
}

fn conpty_source(
    override_value: Option<OsString>,
    exe_dir: Option<PathBuf>,
    path_var: Option<OsString>,
) -> ConptySource {
    if let Some(value) = override_value.filter(|value| !value.is_empty()) {
        if value.to_string_lossy().eq_ignore_ascii_case("system") {
            return ConptySource::System;
        }
        return ConptySource::Explicit(PathBuf::from(value));
    }
    let mut dirs: Vec<PathBuf> = exe_dir.into_iter().collect();
    if let Some(path_var) = path_var {
        for dir in std::env::split_paths(&path_var) {
            if dir.is_absolute() && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    ConptySource::Search(dirs)
}

/// Why a `conpty.dll` can't be used, checked before loading it.
fn conpty_dll_problem(dll: &Path) -> Option<String> {
    if !dll.is_file() {
        return Some("the file does not exist".to_owned());
    }
    if !dll.with_file_name(OPEN_CONSOLE_EXE_NAME).is_file() {
        return Some(format!(
            "{} is not in the same folder (without it, conpty.dll falls back to the system \
             console host)",
            OPEN_CONSOLE_EXE_NAME
        ));
    }
    None
}

type CreatePseudoConsoleFn =
    unsafe extern "system" fn(COORD, HANDLE, HANDLE, u32, *mut HPCON) -> HRESULT;
type ResizePseudoConsoleFn = unsafe extern "system" fn(HPCON, COORD) -> HRESULT;
type ClosePseudoConsoleFn = unsafe extern "system" fn(HPCON);

struct ConptyApi {
    create: CreatePseudoConsoleFn,
    resize: ResizePseudoConsoleFn,
    close: ClosePseudoConsoleFn,
}

// The function pointers are plain fn pointers and thread-safe.
unsafe impl Sync for ConptyApi {}
unsafe impl Send for ConptyApi {}

impl ConptyApi {
    fn load() -> Self {
        let source = conpty_source(
            std::env::var_os(CONPTY_DLL_ENV_VAR),
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf)),
            std::env::var_os("PATH"),
        );
        match source {
            ConptySource::System => {
                log::info!(
                    "Windows pseudoconsole: {}=system, using the system default from \
                     kernel32.dll.",
                    CONPTY_DLL_ENV_VAR
                );
            },
            ConptySource::Explicit(dll) => match Self::try_load_conpty_dll(&dll) {
                Ok(api) => return api,
                Err(problem) => log::warn!(
                    "Windows pseudoconsole: {} is set to {}, but {}. Using the system default \
                     from kernel32.dll.",
                    CONPTY_DLL_ENV_VAR,
                    dll.display(),
                    problem
                ),
            },
            ConptySource::Search(dirs) => {
                for dll in dirs.iter().map(|dir| dir.join(CONPTY_DLL_NAME)) {
                    if !dll.is_file() {
                        continue;
                    }
                    match Self::try_load_conpty_dll(&dll) {
                        Ok(api) => return api,
                        Err(problem) => log::warn!(
                            "Windows pseudoconsole: skipping {}: {}.",
                            dll.display(),
                            problem
                        ),
                    }
                }
                log::info!(
                    "Windows pseudoconsole: using the system default from kernel32.dll. It drops \
                     some escape sequences programs rely on, which breaks nested Zellij \
                     sessions, sixel and kitty graphics, and OSC 10/11 color queries. To use \
                     the newer one, get conpty.dll and OpenConsole.exe (from Microsoft's \
                     Microsoft.Windows.Console.ConPTY NuGet package, or from an app that \
                     bundles them such as WezTerm) and put both next to zellij.exe or in a \
                     folder on PATH, or set {} to the path of conpty.dll.",
                    CONPTY_DLL_ENV_VAR
                );
            },
        }
        Self {
            create: CreatePseudoConsole,
            resize: ResizePseudoConsole,
            close: ClosePseudoConsole,
        }
    }

    fn try_load_conpty_dll(dll: &Path) -> std::result::Result<Self, String> {
        if let Some(problem) = conpty_dll_problem(dll) {
            return Err(problem);
        }
        let wide_path: Vec<u16> = dll.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            // Resolve conpty.dll's own dependencies from its folder and the
            // system folders only, never from the current directory.
            let hmod = LoadLibraryExW(
                wide_path.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            );
            if hmod.is_null() {
                return Err(format!(
                    "it could not be loaded ({})",
                    io::Error::last_os_error()
                ));
            }
            let functions = (
                GetProcAddress(hmod, b"CreatePseudoConsole\0".as_ptr()),
                GetProcAddress(hmod, b"ResizePseudoConsole\0".as_ptr()),
                GetProcAddress(hmod, b"ClosePseudoConsole\0".as_ptr()),
            );
            let (Some(create), Some(resize), Some(close)) = functions else {
                FreeLibrary(hmod);
                return Err("it does not export the pseudoconsole functions".to_owned());
            };
            let path = module_path(hmod).unwrap_or_else(|| dll.display().to_string());
            log::info!(
                "Windows pseudoconsole: loaded conpty.dll from {}. Child processes use it \
                 instead of the system default in kernel32.dll.",
                path
            );
            Ok(Self {
                create: mem::transmute::<_, CreatePseudoConsoleFn>(create),
                resize: mem::transmute::<_, ResizePseudoConsoleFn>(resize),
                close: mem::transmute::<_, ClosePseudoConsoleFn>(close),
            })
        }
    }
}

/// Resolve the full on-disk path of a loaded module for logging.
/// Returns None on API failure.
unsafe fn module_path(hmod: *mut core::ffi::c_void) -> Option<String> {
    let mut buf = vec![0u16; 260]; // start at MAX_PATH; grow if needed
    loop {
        let len = GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32);
        if len == 0 {
            return None;
        }
        // If len == buf.len(), Win32 truncated and did not null-terminate.
        // Grow and retry (with a sanity cap to avoid runaway allocation).
        if (len as usize) < buf.len() {
            buf.truncate(len as usize);
            return Some(String::from_utf16_lossy(&buf));
        }
        if buf.len() >= 32_768 {
            return None;
        }
        buf.resize(buf.len() * 2, 0);
    }
}

fn conpty_api() -> &'static ConptyApi {
    static API: OnceLock<ConptyApi> = OnceLock::new();
    API.get_or_init(ConptyApi::load)
}

/// Per-terminal ConPTY state.
struct ConPtyTerminal {
    hpcon: HPCON,
    input_write_handle: HANDLE,
}

// HANDLE/HPCON are raw pointers in windows-sys >= 0.59; OS handles are
// safe to send across threads.
unsafe impl Send for ConPtyTerminal {}
unsafe impl Sync for ConPtyTerminal {}

impl Drop for ConPtyTerminal {
    fn drop(&mut self) {
        unsafe {
            // Close the pseudo console first — it may write a final VT frame
            // to the output pipe. The async reader task (if still alive) will
            // drain it. Then close the remaining handle.
            (conpty_api().close)(self.hpcon);
            CloseHandle(self.input_write_handle);
        }
    }
}

/// An `AsyncReader` backed by a named pipe connected to ConPTY output.
///
/// Construction stores the raw `OwnedHandle`. The first `read()` call promotes
/// it to a `NamedPipeServer` (IOCP registration requires a live Tokio reactor,
/// which is not available at `spawn_terminal` time).
struct ConPtyAsyncReader {
    pending: Option<OwnedHandle>,
    pipe: Option<NamedPipeServer>,
}

// OwnedHandle is Send+Sync; NamedPipeServer is Send.
// The reader is only ever used from a single async task (via &mut self),
// so Sync is safe.
unsafe impl Sync for ConPtyAsyncReader {}

impl ConPtyAsyncReader {
    fn new(handle: OwnedHandle) -> Self {
        Self {
            pending: Some(handle),
            pipe: None,
        }
    }
}

#[async_trait]
impl AsyncReader for ConPtyAsyncReader {
    async fn read_chunk(&mut self, max: usize) -> Result<Vec<u8>, io::Error> {
        let pipe = self.pipe()?;
        loop {
            pipe.readable().await?;
            let mut buf = vec![0u8; max];
            match pipe.try_read(&mut buf) {
                Ok(n) => return Ok(buf[..n].to_vec()),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl ConPtyAsyncReader {
    fn pipe(&mut self) -> Result<&mut NamedPipeServer, io::Error> {
        if let Some(handle) = self.pending.take() {
            let pipe = unsafe { NamedPipeServer::from_raw_handle(handle.into_raw_handle()) }?;
            self.pipe = Some(pipe);
        }
        Ok(self
            .pipe
            .as_mut()
            .expect("ConPtyAsyncReader used after init"))
    }
}

// ---------------------------------------------------------------------------
// Helper utilities
// ---------------------------------------------------------------------------

/// Encode a Rust string as null-terminated UTF-16.
fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Quote a single argument per the `CommandLineToArgvW` convention.
///
/// Rules:
///   * n backslashes not followed by a quote are n literal backslashes.
///   * 2n backslashes followed by a quote produce n backslashes and a
///     delimiting quote.
///   * 2n+1 backslashes followed by a quote produce n backslashes and
///     a literal quote.
fn append_quoted_arg(cmdline: &mut String, arg: &str) {
    if !(arg.is_empty() || arg.contains(' ') || arg.contains('\t') || arg.contains('"')) {
        cmdline.push_str(arg);
        return;
    }
    cmdline.push('"');
    let mut backslashes: usize = 0;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                cmdline.push('\\');
            }
            backslashes = 0;
            cmdline.push('"');
        } else {
            for _ in 0..backslashes {
                cmdline.push('\\');
            }
            backslashes = 0;
            cmdline.push(ch);
        }
    }
    // Double any trailing backslashes so the closing quote still terminates
    // the argument rather than being escaped.
    for _ in 0..(backslashes * 2) {
        cmdline.push('\\');
    }
    cmdline.push('"');
}

/// Build a Windows command-line string from a `RunCommand`, following the
/// `CommandLineToArgvW` quoting convention.
fn build_command_line_string(cmd: &RunCommand) -> String {
    let mut cmdline = String::new();

    // Executable — always quote to handle spaces in paths.
    let exe = cmd.command.to_string_lossy();
    cmdline.push('"');
    cmdline.push_str(&exe);
    cmdline.push('"');

    for arg in &cmd.args {
        cmdline.push(' ');
        append_quoted_arg(&mut cmdline, arg);
    }

    cmdline
}

fn build_command_line(cmd: &RunCommand) -> Vec<u16> {
    to_wide(&build_command_line_string(cmd))
}

/// Build a UTF-16 environment block (each entry `KEY=VALUE\0`, terminated by
/// an extra `\0`) from the current process environment, adding
/// `ZELLIJ_PANE_ID`.
fn build_environment_block(terminal_id: u32, pane_env: &PaneEnv) -> Vec<u16> {
    let mut variables: BTreeMap<String, String> = std::env::vars()
        .filter(|(key, _)| !key.eq_ignore_ascii_case("ZELLIJ_PANE_ID"))
        .collect();
    for (key, value) in pane_env {
        variables.retain(|existing, _| !existing.eq_ignore_ascii_case(key));
        if let Some(value) = value {
            variables.insert(key.clone(), value.clone());
        }
    }
    let mut block: Vec<u16> = Vec::new();
    for (key, value) in variables {
        let entry = format!("{}={}", key, value);
        block.extend(OsStr::new(&entry).encode_wide());
        block.push(0);
    }
    let pane_entry = format!("ZELLIJ_PANE_ID={}", terminal_id);
    block.extend(OsStr::new(&pane_entry).encode_wide());
    block.push(0);
    block.push(0); // double-null terminator
    block
}

/// Create an overlapped named-pipe pair for ConPTY output.
///
/// Returns `(server_read_handle, client_write_handle)` where the server
/// (read) end has `FILE_FLAG_OVERLAPPED` for IOCP and the client (write) end
/// is synchronous (required by ConPTY).
fn create_overlapped_output_pipe(terminal_id: u32) -> io::Result<(HANDLE, HANDLE)> {
    let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        r"\\.\pipe\zellij-pty-{}-{}-{}",
        std::process::id(),
        terminal_id,
        seq
    );
    let wide_name = to_wide(&name);
    let private = zellij_utils::pipe_access::PrivateAttributes::new()?;
    let attributes = private.attributes();

    let server = unsafe {
        CreateNamedPipeW(
            wide_name.as_ptr(),
            PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,     // max instances
            0,     // out buffer (we only read)
            65536, // in buffer
            0,     // default timeout
            &attributes,
        )
    };
    if server == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }

    let client = unsafe {
        CreateFileW(
            wide_name.as_ptr(),
            GENERIC_WRITE,
            0,                    // no sharing
            std::ptr::null(),     // default security
            OPEN_EXISTING,        // pipe already exists
            0,                    // synchronous
            std::ptr::null_mut(), // no template
        )
    };
    if client == INVALID_HANDLE_VALUE {
        unsafe { CloseHandle(server) };
        return Err(io::Error::last_os_error());
    }

    Ok((server, client))
}

/// Create a ConPTY pseudo console of the given size attached to the provided
/// pipes.
fn create_conpty(
    cols: u16,
    rows: u16,
    input_read: HANDLE,
    output_write: HANDLE,
) -> io::Result<HPCON> {
    let size = COORD {
        X: cols as i16,
        Y: rows as i16,
    };
    let mut hpcon: HPCON = 0;
    let hr = unsafe { (conpty_api().create)(size, input_read, output_write, 0, &mut hpcon) };
    if hr != S_OK {
        Err(io::Error::from_raw_os_error(hr))
    } else {
        Ok(hpcon)
    }
}

/// Spawn a child process attached to the given ConPTY.
///
/// Returns `(process_handle, thread_handle, child_pid)`.
fn spawn_child_process(
    hpcon: HPCON,
    cmd: &RunCommand,
    terminal_id: u32,
    pane_env: &PaneEnv,
) -> io::Result<(HANDLE, HANDLE, u32)> {
    // --- proc thread attribute list ---
    let mut attr_size: usize = 0;
    unsafe {
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size);
    }
    let mut attr_buf = vec![0u8; attr_size];
    let attr_list = attr_buf.as_mut_ptr().cast();

    if unsafe { InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size) } == 0 {
        return Err(io::Error::last_os_error());
    }

    // N.B. For PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, lpValue is the HPCON
    // value itself (not a pointer to it). In C, HPCON is `void*` so passing
    // it directly as PVOID is natural. In Rust, HPCON is `isize`, so we cast
    // the value to a pointer. This matches the Microsoft ConPTY sample.
    // See: https://github.com/microsoft/terminal/issues/6705
    if unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            hpcon as *const core::ffi::c_void,
            std::mem::size_of::<HPCON>(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        unsafe { DeleteProcThreadAttributeList(attr_list) };
        return Err(io::Error::last_os_error());
    }

    // --- startup info ---
    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    // Null standard handles make the child use the pseudo console. Without this flag a child
    // takes the server's own standard handles whenever those are redirected (as they are when
    // the server is started without a console), and a shell reading a NUL stdin exits at once.
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.lpAttributeList = attr_list;

    // --- command line & environment ---
    let mut cmd_line = build_command_line(cmd);
    let env_block = build_environment_block(terminal_id, pane_env);

    let cwd: Option<Vec<u16>> = cmd.cwd.as_ref().and_then(|p| {
        if p.exists() && p.is_dir() {
            Some(to_wide(&p.to_string_lossy()))
        } else {
            log::error!(
                "CWD for new pane '{}' does not exist or is not a directory",
                p.display()
            );
            None
        }
    });
    let cwd_ptr = cwd.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());

    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    let ok = unsafe {
        CreateProcessW(
            std::ptr::null(),      // lpApplicationName
            cmd_line.as_mut_ptr(), // lpCommandLine (mutable)
            std::ptr::null(),      // lpProcessAttributes
            std::ptr::null(),      // lpThreadAttributes
            0,                     // bInheritHandles = FALSE
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            env_block.as_ptr().cast(),              // lpEnvironment
            cwd_ptr,                                // lpCurrentDirectory
            &si.StartupInfo as *const STARTUPINFOW, // lpStartupInfo
            &mut pi,                                // lpProcessInformation
        )
    };

    unsafe { DeleteProcThreadAttributeList(attr_list) };

    if ok == 0 {
        return Err(io::Error::last_os_error());
    }

    Ok((pi.hProcess, pi.hThread, pi.dwProcessId))
}

fn terminate_process(pid: u32) -> std::result::Result<(), std::io::Error> {
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let ok = TerminateProcess(handle, 1);
        CloseHandle(handle);
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// The pids of the direct children of each of `parents`, without opening any process.
pub(crate) fn child_pids(parents: &HashSet<u32>) -> HashMap<u32, Vec<u32>> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return children;
        }
        let mut entry: PROCESSENTRY32W = mem::zeroed();
        entry.dwSize = mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut has_entry = Process32FirstW(snapshot, &mut entry) != 0;
        while has_entry {
            if parents.contains(&entry.th32ParentProcessID) {
                children
                    .entry(entry.th32ParentProcessID)
                    .or_default()
                    .push(entry.th32ProcessID);
            }
            has_entry = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    children
}

/// The arguments a process was started with, or `None` if it exited or can't be read.
pub(crate) fn process_command_line(pid: u32) -> Option<Vec<String>> {
    // A UNICODE_STRING followed by its characters, at most `u16::MAX` bytes of them. As `u64`s
    // for the alignment of UNICODE_STRING.
    let mut buffer = vec![0u64; (mem::size_of::<UNICODE_STRING>() + 65536) / 8 + 1];
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let status = NtQueryInformationProcess(
            process,
            ProcessCommandLineInformation,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            std::ptr::null_mut(),
        );
        CloseHandle(process);
        if status < 0 {
            return None;
        }
        let text = &*buffer.as_ptr().cast::<UNICODE_STRING>();
        if text.Length == 0 {
            return None;
        }
        let mut command_line =
            std::slice::from_raw_parts(text.Buffer, text.Length as usize / 2).to_vec();
        command_line.push(0);

        let mut argc = 0;
        let argv = CommandLineToArgvW(command_line.as_ptr(), &mut argc);
        if argv.is_null() {
            return None;
        }
        let args = std::slice::from_raw_parts(argv, argc as usize)
            .iter()
            .map(|&arg| {
                let len = (0..).take_while(|&i| *arg.add(i) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(arg, len))
            })
            .collect();
        LocalFree(argv.cast());
        Some(args)
    }
}

// ---------------------------------------------------------------------------
// WindowsPtyBackend
// ---------------------------------------------------------------------------

/// Windows PTY backend using native ConPTY with IOCP-based async I/O.
#[derive(Clone)]
pub(crate) struct WindowsPtyBackend {
    terminals: Arc<Mutex<BTreeMap<u32, Option<ConPtyTerminal>>>>,
    next_terminal_id_counter: Arc<AtomicU32>,
}

impl WindowsPtyBackend {
    pub fn new() -> Result<Self, io::Error> {
        Ok(Self {
            terminals: Arc::new(Mutex::new(BTreeMap::new())),
            next_terminal_id_counter: Arc::new(AtomicU32::new(0)),
        })
    }

    /// Core spawn logic — creates ConPTY, spawns child, sets up exit monitor.
    fn do_spawn(
        &self,
        cmd: RunCommand,
        quit_cb: Box<dyn Fn(PaneId, Option<i32>, RunCommand) + Send>,
        terminal_id: u32,
        pane_env: &PaneEnv,
    ) -> Result<(Box<dyn AsyncReader>, u32)> {
        let err_context = |c: &RunCommand| {
            format!(
                "failed to spawn terminal for '{}'",
                c.command.to_string_lossy()
            )
        };

        // 1. Output pipe pair (named, overlapped read end for IOCP)
        let (output_read, output_write) =
            create_overlapped_output_pipe(terminal_id).with_context(|| err_context(&cmd))?;

        // 2. Input pipe pair (anonymous, both synchronous)
        let mut input_read: HANDLE = std::ptr::null_mut();
        let mut input_write: HANDLE = std::ptr::null_mut();
        if unsafe { CreatePipe(&mut input_read, &mut input_write, std::ptr::null(), 0) } == 0 {
            unsafe {
                CloseHandle(output_read);
                CloseHandle(output_write);
            }
            return Err(io::Error::last_os_error()).with_context(|| err_context(&cmd));
        }

        // 3. Create pseudo console
        let hpcon = match create_conpty(80, 24, input_read, output_write) {
            Ok(h) => h,
            Err(e) => {
                unsafe {
                    CloseHandle(output_read);
                    CloseHandle(output_write);
                    CloseHandle(input_read);
                    CloseHandle(input_write);
                }
                return Err(e).with_context(|| err_context(&cmd));
            },
        };

        // 4. ConPTY duplicated the pipe ends it needs; close our copies.
        unsafe {
            CloseHandle(input_read);
            CloseHandle(output_write);
        }

        // 5. Spawn child process
        let (process_handle, thread_handle, child_pid) =
            match spawn_child_process(hpcon, &cmd, terminal_id, pane_env) {
                Ok(r) => r,
                Err(e) => {
                    unsafe {
                        (conpty_api().close)(hpcon);
                        CloseHandle(input_write);
                        CloseHandle(output_read);
                    }
                    return Err(e).with_context(|| err_context(&cmd));
                },
            };

        // Thread handle is not needed after spawn.
        unsafe { CloseHandle(thread_handle) };

        // 6. Store per-terminal state
        self.terminals.lock().unwrap().insert(
            terminal_id,
            Some(ConPtyTerminal {
                hpcon,
                input_write_handle: input_write,
            }),
        );

        // 7. Exit-monitoring thread (zero CPU — spends all time in kernel wait)
        // Pass the HANDLE through as `usize` because raw pointers are not
        // Send. Windows OS handles are safe to use cross-thread.
        let cmd_for_monitor = cmd.clone();
        let process_handle_addr = process_handle as usize;
        std::thread::spawn(move || {
            let process_handle = process_handle_addr as HANDLE;
            let exit_code = unsafe {
                WaitForSingleObject(process_handle, INFINITE);
                let mut code: u32 = 0;
                GetExitCodeProcess(process_handle, &mut code);
                CloseHandle(process_handle);
                code
            };
            quit_cb(
                PaneId::Terminal(terminal_id),
                Some(exit_code as i32),
                cmd_for_monitor,
            );
        });

        // 8. Wrap the output read handle in an async reader
        let owned = unsafe { OwnedHandle::from_raw_handle(output_read as *mut core::ffi::c_void) };
        let reader = Box::new(ConPtyAsyncReader::new(owned)) as Box<dyn AsyncReader>;

        Ok((reader, child_pid))
    }

    pub fn spawn_terminal(
        &self,
        mut cmd: RunCommand,
        failover_cmd: Option<RunCommand>,
        quit_cb: Box<dyn Fn(PaneId, Option<i32>, RunCommand) + Send>,
        terminal_id: u32,
        pane_env: &PaneEnv,
    ) -> Result<(Box<dyn AsyncReader>, u32)> {
        if let Some(resolved) = resolve_command(&cmd, pane_env) {
            cmd.command = resolved;
            return self.do_spawn(cmd, quit_cb, terminal_id, pane_env);
        }
        if let Some(mut failover) = failover_cmd {
            if let Some(resolved) = resolve_command(&failover, pane_env) {
                failover.command = resolved;
                return self.do_spawn(failover, quit_cb, terminal_id, pane_env);
            }
        }
        Err(ZellijError::CommandNotFound {
            terminal_id,
            command: cmd.command.to_string_lossy().to_string(),
        })
        .context("failed to spawn terminal")
    }

    pub fn set_terminal_size(
        &self,
        terminal_id: u32,
        cols: u16,
        rows: u16,
        _width_in_pixels: Option<u16>,
        _height_in_pixels: Option<u16>,
    ) -> Result<()> {
        let err_context = || {
            format!(
                "failed to set terminal {} to size ({}, {})",
                terminal_id, cols, rows
            )
        };

        match self
            .terminals
            .lock()
            .to_anyhow()
            .with_context(err_context)?
            .get(&terminal_id)
        {
            Some(Some(term)) => {
                if cols > 0 && rows > 0 {
                    let size = COORD {
                        X: cols as i16,
                        Y: rows as i16,
                    };
                    let hr = unsafe { (conpty_api().resize)(term.hpcon, size) };
                    if hr != S_OK {
                        Err::<(), _>(anyhow!("ResizePseudoConsole failed: HRESULT 0x{:08x}", hr))
                            .with_context(err_context)
                            .non_fatal();
                    }
                }
            },
            _ => {
                Err::<(), _>(anyhow!("no ConPTY terminal found for id {}", terminal_id))
                    .with_context(err_context)
                    .non_fatal();
            },
        }
        Ok(())
    }

    pub fn write_to_tty_stdin(&self, terminal_id: u32, buf: &[u8]) -> Result<usize> {
        let err_context = || format!("failed to write to stdin of terminal {}", terminal_id);

        match self
            .terminals
            .lock()
            .to_anyhow()
            .with_context(err_context)?
            .get(&terminal_id)
        {
            Some(Some(term)) => {
                let mut written: u32 = 0;
                let ok = unsafe {
                    WriteFile(
                        term.input_write_handle,
                        buf.as_ptr(),
                        buf.len() as u32,
                        &mut written,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    Err(io::Error::last_os_error()).with_context(err_context)
                } else {
                    Ok(written as usize)
                }
            },
            _ => Err(anyhow!("no ConPTY terminal found for id {}", terminal_id))
                .with_context(err_context),
        }
    }

    pub fn tcdrain(&self, terminal_id: u32) -> Result<()> {
        let err_context = || format!("failed to drain terminal {}", terminal_id);

        match self
            .terminals
            .lock()
            .to_anyhow()
            .with_context(err_context)?
            .get(&terminal_id)
        {
            Some(Some(term)) => {
                let ok = unsafe { FlushFileBuffers(term.input_write_handle) };
                if ok == 0 {
                    // FlushFileBuffers can legitimately fail on pipe handles
                    // (ERROR_INVALID_FUNCTION) — treat as non-fatal.
                    let e = io::Error::last_os_error();
                    log::debug!("FlushFileBuffers on terminal {}: {}", terminal_id, e);
                }
                Ok(())
            },
            _ => Err(anyhow!("no ConPTY terminal found for id {}", terminal_id))
                .with_context(err_context),
        }
    }

    pub fn kill(&self, pid: u32) -> Result<()> {
        terminate_process(pid).with_context(|| format!("failed to kill pid {}", pid))?;
        Ok(())
    }

    pub fn force_kill(&self, pid: u32) -> Result<()> {
        terminate_process(pid).with_context(|| format!("failed to force-kill pid {}", pid))?;
        Ok(())
    }

    pub fn send_sigint(&self, pid: u32) -> Result<()> {
        let ok = unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, pid) };
        if ok != 0 {
            Ok(())
        } else {
            terminate_process(pid)
                .with_context(|| format!("failed to send SIGINT to pid {}", pid))?;
            Ok(())
        }
    }

    pub fn reserve_terminal_id(&self, terminal_id: u32) {
        self.terminals.lock().unwrap().insert(terminal_id, None);
    }

    pub fn clear_terminal_id(&self, terminal_id: u32) {
        self.terminals.lock().unwrap().remove(&terminal_id);
    }

    pub fn next_terminal_id(&self) -> Option<u32> {
        Some(
            self.next_terminal_id_counter
                .fetch_add(1, Ordering::Relaxed),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn cmd(exe: &str, args: &[&str]) -> RunCommand {
        RunCommand {
            command: PathBuf::from(exe),
            args: args.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn plain_arg_is_left_unquoted() {
        let s = build_command_line_string(&cmd("nvim", &["hello"]));
        assert_eq!(s, "\"nvim\" hello");
    }

    #[test]
    fn arg_with_space_is_quoted() {
        let s = build_command_line_string(&cmd("nvim", &["hello world"]));
        assert_eq!(s, "\"nvim\" \"hello world\"");
    }

    // Regression: zellij edit with a Windows backslash path plus a space in
    // the path used to eat every backslash inside the quoted arg. See
    // https://github.com/zellij-org/zellij/issues/5293.
    #[test]
    fn backslash_path_with_space_preserves_backslashes() {
        let path = r"C:\Users\me\Folder With Space\README.md";
        let s = build_command_line_string(&cmd("nvim", &[path]));
        assert_eq!(
            s,
            "\"nvim\" \"C:\\Users\\me\\Folder With Space\\README.md\""
        );
    }

    #[test]
    fn embedded_quote_is_escaped_with_odd_backslashes() {
        // Input arg: a"b (contains a literal quote). It should be emitted
        // as a\"b inside a quoted arg.
        let s = build_command_line_string(&cmd("prog", &["a\"b"]));
        assert_eq!(s, "\"prog\" \"a\\\"b\"");
    }

    #[test]
    fn backslash_before_embedded_quote_gets_doubled() {
        // Input arg: a\"b — one literal backslash, then a literal quote.
        // Must emit 3 backslashes then a quote so CommandLineToArgvW parses
        // back to a\"b.
        let s = build_command_line_string(&cmd("prog", &["a\\\"b c"]));
        assert_eq!(s, "\"prog\" \"a\\\\\\\"b c\"");
    }

    #[test]
    fn trailing_backslash_before_closing_quote_gets_doubled() {
        // "path with space\" would let the trailing backslash escape the
        // closing quote. The trailing backslash must be doubled.
        let s = build_command_line_string(&cmd("prog", &["C:\\my path\\"]));
        assert_eq!(s, "\"prog\" \"C:\\my path\\\\\"");
    }

    fn os(value: &str) -> Option<OsString> {
        Some(OsString::from(value))
    }

    #[test]
    fn conpty_override_system_uses_kernel32() {
        assert_eq!(
            conpty_source(os("system"), None, None),
            ConptySource::System
        );
        assert_eq!(
            conpty_source(os("SYSTEM"), None, None),
            ConptySource::System
        );
    }

    #[test]
    fn conpty_override_path_is_used_instead_of_searching() {
        assert_eq!(
            conpty_source(
                os(r"C:\tools\conpty\conpty.dll"),
                Some(PathBuf::from(r"C:\zellij")),
                os(r"C:\Program Files\WezTerm"),
            ),
            ConptySource::Explicit(PathBuf::from(r"C:\tools\conpty\conpty.dll"))
        );
    }

    #[test]
    fn empty_conpty_override_is_ignored() {
        assert_eq!(
            conpty_source(os(""), Some(PathBuf::from(r"C:\zellij")), None),
            ConptySource::Search(vec![PathBuf::from(r"C:\zellij")])
        );
    }

    // Loading conpty.dll by bare name would also look in the current
    // directory. The search must only cover zellij's folder and absolute
    // PATH entries.
    #[test]
    fn conpty_search_covers_zellij_folder_then_absolute_path_entries() {
        let source = conpty_source(
            None,
            Some(PathBuf::from(r"C:\zellij")),
            os(r"C:\Program Files\WezTerm;.;bin;;\rooted;C:\zellij;C:\Windows"),
        );
        assert_eq!(
            source,
            ConptySource::Search(vec![
                PathBuf::from(r"C:\zellij"),
                PathBuf::from(r"C:\Program Files\WezTerm"),
                PathBuf::from(r"C:\Windows"),
            ])
        );
    }

    #[test]
    fn missing_conpty_dll_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        assert!(conpty_dll_problem(&dir.path().join(CONPTY_DLL_NAME)).is_some());
    }

    // Without OpenConsole.exe beside it, conpty.dll quietly uses the system
    // console host, which drops the same sequences as kernel32.
    #[test]
    fn conpty_dll_needs_open_console_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let dll = dir.path().join(CONPTY_DLL_NAME);
        std::fs::write(&dll, b"").unwrap();
        let problem = conpty_dll_problem(&dll).unwrap();
        assert!(problem.contains(OPEN_CONSOLE_EXE_NAME), "{}", problem);

        std::fs::write(dir.path().join(OPEN_CONSOLE_EXE_NAME), b"").unwrap();
        assert_eq!(conpty_dll_problem(&dll), None);
    }
}
