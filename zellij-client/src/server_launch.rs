use std::collections::BTreeMap;
use std::env::current_exe;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchStyle {
    WaitForDaemon,
    Detached,
}

pub const fn launch_style(windows: bool) -> LaunchStyle {
    if windows {
        LaunchStyle::Detached
    } else {
        LaunchStyle::WaitForDaemon
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerLaunch {
    pub program: OsString,
    pub socket_path: PathBuf,
    pub debug: bool,
    pub env: BTreeMap<String, String>,
    pub clear_env: bool,
    pub cwd: Option<PathBuf>,
    pub without_terminal: bool,
}

impl ServerLaunch {
    pub fn new(program: OsString, socket_path: &Path) -> Self {
        Self {
            program,
            socket_path: socket_path.to_owned(),
            debug: false,
            env: BTreeMap::new(),
            clear_env: false,
            cwd: None,
            without_terminal: false,
        }
    }

    pub fn args(&self) -> Vec<OsString> {
        let mut args = vec![
            OsString::from("--server"),
            self.socket_path.as_os_str().to_owned(),
        ];
        if self.debug {
            args.push(OsString::from("--debug"));
        }
        args
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        if self.clear_env {
            cmd.env_clear();
        }
        cmd.args(self.args()).envs(&self.env);
        if let Some(cwd) = &self.cwd {
            cmd.current_dir(cwd);
        }
        if self.without_terminal {
            cmd.stdin(Stdio::null());
        }
        cmd
    }
}

pub fn spawn_server(socket_path: &Path, debug: bool) -> io::Result<()> {
    let mut launch = ServerLaunch::new(current_exe()?.into_os_string(), socket_path);
    launch.debug = debug;
    spawn_server_with(&launch)
}

pub fn spawn_server_with(launch: &ServerLaunch) -> io::Result<()> {
    let mut cmd = launch.command();
    match launch_style(cfg!(windows)) {
        LaunchStyle::WaitForDaemon => {
            let status = cmd.status()?;
            if status.success() {
                Ok(())
            } else {
                let msg = "Process returned non-zero exit code";
                let err_msg = match status.code() {
                    Some(c) => format!("{}: {}", msg, c),
                    None => msg.to_string(),
                };
                Err(io::Error::new(io::ErrorKind::Other, err_msg))
            }
        },
        LaunchStyle::Detached => {
            // The server outlives this process. Holding this process's stdio would keep a caller
            // that reads this process's output waiting until the server exits.
            #[cfg(windows)]
            let _withheld = WithheldStdio::new();
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            spawn_detached(&mut cmd)?;
            Ok(())
        },
    }
}

/// Starts a process that outlives this one: without a console window, in a process group of its
/// own, and outside this process's job object if the job lets it leave. Every process in a job
/// ends when the job closes: Windows OpenSSH runs each connection in a job that closes when the
/// connection ends, and lets processes leave it so they can outlive the connection.
#[cfg(windows)]
pub(crate) fn spawn_detached(cmd: &mut Command) -> io::Result<Child> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW,
    };
    let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
    cmd.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
    match cmd.spawn() {
        // A job that doesn't let processes leave it refuses to start one that asks to.
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            log::warn!(
                "{:?} could not leave this process's job object, so it will end when the job does",
                cmd.get_program()
            );
            cmd.creation_flags(flags).spawn()
        },
        spawned => spawned,
    }
}

#[cfg(not(windows))]
pub(crate) fn spawn_detached(cmd: &mut Command) -> io::Result<Child> {
    cmd.spawn()
}

/// A child process on Windows inherits every inheritable handle of its parent, not only the
/// stdio it's given, so this process's own stdio is made non-inheritable while it lasts.
#[cfg(windows)]
struct WithheldStdio(Vec<windows_sys::Win32::Foundation::HANDLE>);

#[cfg(windows)]
impl WithheldStdio {
    fn new() -> Self {
        use windows_sys::Win32::Foundation::{
            GetHandleInformation, SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        let mut withheld = Vec::new();
        for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let handle = unsafe { GetStdHandle(id) };
            if handle.is_null() || handle == INVALID_HANDLE_VALUE || withheld.contains(&handle) {
                continue;
            }
            let mut flags = 0;
            let inheritable = unsafe { GetHandleInformation(handle, &mut flags) } != 0
                && flags & HANDLE_FLAG_INHERIT != 0;
            if inheritable && unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } != 0 {
                withheld.push(handle);
            }
        }
        WithheldStdio(withheld)
    }
}

#[cfg(windows)]
impl Drop for WithheldStdio {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        for handle in &self.0 {
            unsafe { SetHandleInformation(*handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch() -> ServerLaunch {
        ServerLaunch::new(
            OsString::from("/usr/bin/zellij"),
            Path::new("/run/zellij/sock/name"),
        )
    }

    #[test]
    fn unix_waits_for_the_daemonizing_server_and_windows_does_not() {
        assert_eq!(launch_style(false), LaunchStyle::WaitForDaemon);
        assert_eq!(launch_style(true), LaunchStyle::Detached);
    }

    #[test]
    fn a_plain_launch_is_exactly_the_attach_command_line() {
        let command = launch().command();
        assert_eq!(command.get_program(), "/usr/bin/zellij");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec!["--server", "/run/zellij/sock/name"]
        );
        assert_eq!(command.get_envs().count(), 0);
        assert_eq!(command.get_current_dir(), None);
    }

    #[test]
    fn debug_is_passed_after_the_socket_path() {
        let mut launch = launch();
        launch.debug = true;
        assert_eq!(
            launch.command().get_args().collect::<Vec<_>>(),
            vec!["--server", "/run/zellij/sock/name", "--debug"]
        );
    }

    #[test]
    fn extra_environment_and_working_directory_reach_the_server() {
        let mut launch = launch();
        launch
            .env
            .insert("TERM".to_owned(), "xterm-256color".to_owned());
        launch.cwd = Some(PathBuf::from("/tmp/project"));
        let command = launch.command();
        assert_eq!(
            command.get_envs().collect::<Vec<_>>(),
            vec![(
                std::ffi::OsStr::new("TERM"),
                Some(std::ffi::OsStr::new("xterm-256color"))
            )]
        );
        assert_eq!(command.get_current_dir(), Some(Path::new("/tmp/project")));
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_exits_unsuccessfully_is_an_error() {
        let launch = ServerLaunch::new(OsString::from("false"), Path::new("/sock"));
        assert!(spawn_server_with(&launch).is_err());
    }

    /// A process can't leave a job it's in, so `in_a_job` runs in a copy of this test binary,
    /// which puts itself in a new job before it starts a detached process.
    #[cfg(windows)]
    mod job {
        use super::*;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        const LETS_PROCESSES_LEAVE: &str = "ZELLIJ_TEST_JOB_LETS_PROCESSES_LEAVE";
        const REPORT: &str = "detached process in the job: ";

        #[test]
        fn a_detached_process_leaves_a_job_that_lets_it() {
            assert_eq!(in_a_job_in_a_copy(true), "false");
        }

        #[test]
        fn a_detached_process_starts_in_a_job_that_does_not_let_it_leave() {
            assert_eq!(in_a_job_in_a_copy(false), "true");
        }

        fn in_a_job_in_a_copy(lets_processes_leave: bool) -> String {
            let output = Command::new(current_exe().unwrap())
                .args([
                    "--exact",
                    "server_launch::tests::job::in_a_job",
                    "--ignored",
                    "--nocapture",
                ])
                .env(LETS_PROCESSES_LEAVE, lets_processes_leave.to_string())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            match stdout.lines().find_map(|line| line.strip_prefix(REPORT)) {
                Some(in_job) => in_job.to_owned(),
                None => panic!(
                    "the copy reported nothing:\n{}{}",
                    stdout,
                    String::from_utf8_lossy(&output.stderr)
                ),
            }
        }

        #[test]
        #[ignore = "run by the tests above, in a copy of this test binary"]
        fn in_a_job() {
            let Ok(lets_processes_leave) = std::env::var(LETS_PROCESSES_LEAVE) else {
                return;
            };
            // Like the job Windows OpenSSH runs each connection in.
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if lets_processes_leave == "true" {
                limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            }
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            assert!(!job.is_null(), "{}", io::Error::last_os_error());
            let limited = unsafe {
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &limits as *const _ as *const _,
                    std::mem::size_of_val(&limits) as u32,
                )
            };
            assert_ne!(limited, 0, "{}", io::Error::last_os_error());
            let joined = unsafe { AssignProcessToJobObject(job, GetCurrentProcess()) };
            assert_ne!(joined, 0, "{}", io::Error::last_os_error());

            // cmd.exe waits for commands on its stdin until it's killed.
            let mut cmd = Command::new("cmd.exe");
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let mut child = spawn_detached(&mut cmd).unwrap();
            let mut in_job = 0;
            let asked = unsafe { IsProcessInJob(child.as_raw_handle(), job, &mut in_job) };
            let _ = child.kill();
            assert_ne!(asked, 0, "{}", io::Error::last_os_error());
            println!("{}{}", REPORT, in_job != 0);
        }
    }
}
