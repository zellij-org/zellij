use crate::plugins::linear_memory::{StoreRole, TrackedStoreLimits};
use crate::plugins::plugin_map::{
    PluginEnv, PluginMap, PluginMetadata, RunningPlugin, SharedEnv, VecDequeInputStream,
    WriteOutputStream,
};
use crate::plugins::plugin_worker::{plugin_worker, RunningWorker};
use crate::plugins::wasm_bridge::{LoadingContext, PluginCache};
use crate::plugins::zellij_exports::{wasi_write_object, zellij_exports};
use crate::plugins::PluginId;
use prost::Message;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use wasmi::{Engine, Extern, Instance, Linker, Module, Store, StoreLimits, TypedFunc};
use wasmi_wasi::sync::WasiCtxBuilder;
use wasmi_wasi::wasi_common::pipe::{ReadPipe, WritePipe};
use wasmi_wasi::Dir;
use wasmi_wasi::WasiCtx;

use crate::{
    logging_pipe::LoggingPipe, thread_bus::ThreadSenders,
    ui::loading_indication::LoadingIndication, ClientId, SharedKeybinds,
};

use zellij_utils::plugin_api::action::ProtobufPluginConfiguration;
use zellij_utils::{
    consts::ZELLIJ_TMP_DIR, data::InputMode, errors::prelude::*, input::command::TerminalAction,
    input::plugins::PluginConfig, pane_size::Size,
};

/// Open a directory as a `File` handle for WASI pre-opening.
/// On Windows, `FILE_FLAG_BACKUP_SEMANTICS` is required to open directories.
#[cfg(not(windows))]
fn open_dir(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

#[cfg(windows)]
fn open_dir(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x02000000) // FILE_FLAG_BACKUP_SEMANTICS
        .open(path)
}

fn create_plugin_fs_entries(plugin_own_data_dir: &PathBuf, plugin_own_cache_dir: &PathBuf) {
    // Create filesystem entries mounted into WASM.
    // We create them here to get expressive error messages in case they fail.
    if let Err(e) = fs::create_dir_all(&plugin_own_data_dir) {
        log::error!("Failed to create plugin data dir: {}", e);
    };
    if let Err(e) = fs::create_dir_all(&plugin_own_cache_dir) {
        log::error!("Failed to create plugin cache dir: {}", e);
    }
    if let Err(e) = fs::create_dir_all(ZELLIJ_TMP_DIR.as_path()) {
        log::error!("Failed to create plugin tmp dir: {}", e);
    }
}

pub struct PluginLoader<'a> {
    skip_cache: bool,
    plugin_id: PluginId,
    client_id: ClientId,
    plugin_cwd: PathBuf,
    plugin_own_data_dir: PathBuf,
    plugin_own_cache_dir: PathBuf,
    plugin_config: PluginConfig,
    tab_index: Option<usize>,
    path_to_default_shell: PathBuf,
    session_env_vars: std::collections::BTreeMap<String, String>,
    default_shell: Option<TerminalAction>,
    layout_dir: Option<PathBuf>,
    default_mode: InputMode,
    keybinds: SharedKeybinds,
    plugin_dir: PathBuf,
    size: Size,
    api_trace: super::api_trace::ApiTrace,
    loading_indication: LoadingIndication,
    senders: ThreadSenders,
    engine: Engine,
    plugin_cache: PluginCache,
    plugin_map: &'a mut PluginMap, // we receive a mutable reference rather than the Arc so that it
    // will be held for the lifetime of this struct and thus loading
    // plugins for all connected clients will be one transaction
    connected_clients: Option<Arc<Mutex<Vec<ClientId>>>>,
}

impl<'a> PluginLoader<'a> {
    pub fn new(
        skip_cache: bool,
        loading_context: LoadingContext,
        senders: ThreadSenders,
        engine: Engine,
        plugin_cache: PluginCache,
        plugin_map: &'a mut PluginMap,
        connected_clients: Arc<Mutex<Vec<ClientId>>>,
    ) -> Self {
        let loading_indication = LoadingIndication::new("".into());
        create_plugin_fs_entries(
            &loading_context.plugin_own_data_dir,
            &loading_context.plugin_own_cache_dir,
        );
        Self {
            plugin_id: loading_context.plugin_id,
            client_id: loading_context.client_id,
            plugin_cwd: loading_context.plugin_cwd,
            plugin_own_data_dir: loading_context.plugin_own_data_dir,
            plugin_own_cache_dir: loading_context.plugin_own_cache_dir,
            plugin_config: loading_context.plugin_config,
            tab_index: loading_context.tab_index,
            path_to_default_shell: loading_context.path_to_default_shell,
            session_env_vars: loading_context.session_env_vars,
            default_shell: loading_context.default_shell,
            layout_dir: loading_context.layout_dir,
            default_mode: loading_context.default_mode,
            keybinds: loading_context.keybinds,
            plugin_dir: loading_context.plugin_dir,
            size: loading_context.size,
            api_trace: loading_context.api_trace,

            skip_cache,
            senders,
            engine,
            plugin_cache,
            plugin_map,
            connected_clients: Some(connected_clients),
            loading_indication,
        }
    }
    pub fn without_connected_clients(mut self) -> Self {
        self.connected_clients = None;
        self
    }
    pub fn start_plugin(&mut self) -> Result<()> {
        self.record_plugin_metadata();
        let module = if self.skip_cache {
            self.interpret_module()?
        } else {
            self.load_module_from_memory()
                .or_else(|_e| self.interpret_module())?
        };
        let (store, instance) = self.create_plugin_environment(module)?;
        self.load_plugin_instance(store, &instance, false)?;
        self.clone_instance_for_other_clients()?;
        Ok(())
    }
    pub fn start_shared_plugin(&mut self) -> Result<Arc<Mutex<RunningPlugin>>> {
        let module = if self.skip_cache {
            self.interpret_module()?
        } else {
            self.load_module_from_memory()
                .or_else(|_e| self.interpret_module())?
        };
        let (mut store, instance) = self.create_plugin_environment(module)?;
        store.data_mut().shared = Some(SharedEnv::default());
        self.load_plugin_instance(store, &instance, true)
    }
    fn record_plugin_metadata(&mut self) {
        self.plugin_map.insert_metadata(
            self.plugin_id,
            PluginMetadata {
                plugin_config: self.plugin_config.clone(),
                tab_index: self.tab_index,
                rows: self.size.rows,
                columns: self.size.cols,
                cwd: self.plugin_cwd.clone(),
                is_background: self.tab_index.is_none(),
            },
        );
    }
    fn interpret_module(&mut self) -> Result<Module> {
        self.loading_indication.override_previous_error();
        let wasm_bytes = self.plugin_config.resolve_wasm_bytes(&self.plugin_dir)?;
        let timer = std::time::Instant::now();
        let module = Module::new(&self.engine, &wasm_bytes)?;
        log::info!(
            "Loaded plugin '{}' in {:?}",
            self.plugin_config.path.display(),
            timer.elapsed()
        );
        Ok(module)
    }
    fn load_module_from_memory(&mut self) -> Result<Module> {
        let module = self
            .plugin_cache
            .lock()
            .unwrap()
            .remove(&self.plugin_config.path) // TODO: do we still bring it back later?
            // maybe we can forgo this dance?
            .ok_or(anyhow!("Plugin is not stored in memory"))?;
        Ok(module)
    }
    fn load_plugin_instance(
        &mut self,
        mut store: Store<PluginEnv>,
        instance: &Instance,
        shared: bool,
    ) -> Result<Arc<Mutex<RunningPlugin>>> {
        let err_context = || format!("failed to load plugin from instance {instance:#?}");
        let main_user_instance = instance.clone();
        let start_function =
            get_optional_void_func(instance, &store, "_start").with_context(err_context)?;
        let load_function =
            get_required_void_func(instance, &store, "load").with_context(err_context)?;
        let mut workers = HashMap::new();
        for function_name in instance
            .exports(&mut store)
            .filter_map(|export| export.clone().into_func().map(|_| export.name()))
        {
            if function_name.ends_with("_worker") {
                let (mut store, instance) =
                    self.create_plugin_instance_and_wasi_env_for_worker()?;
                if let Some(start_function_for_worker) =
                    get_optional_void_func(&instance, &store, "_start")
                        .with_context(|| {
                            format!(
                        "failed to resolve exported function '_start' for worker '{function_name}'"
                    )
                        })
                        .with_context(err_context)?
                {
                    start_function_for_worker
                        .call(&mut store, ())
                        .with_context(|| {
                            format!(
                                "failed to call exported function '_start' for worker '{function_name}'"
                            )
                        })
                        .with_context(err_context)?;
                }

                self.plugin_map.register_linear_memory(
                    self.plugin_id,
                    StoreRole::Worker,
                    store.data().store_limits.gauge(),
                );
                let worker = RunningWorker::new(store, instance, &function_name);
                let worker_sender = plugin_worker(worker);
                workers.insert(function_name.into(), worker_sender);
            }
        }

        self.plugin_map.register_linear_memory(
            self.plugin_id,
            StoreRole::Instance,
            store.data().store_limits.gauge(),
        );
        let subscriptions = store.data().subscriptions.clone();
        let in_blocking_call = store
            .data()
            .shared
            .as_ref()
            .map(|shared| shared.in_blocking_call.clone());
        let plugin = Arc::new(Mutex::new(RunningPlugin::new(
            store,
            main_user_instance,
            self.size.rows,
            self.size.cols,
        )));
        if shared {
            self.plugin_map.insert_shared(
                self.plugin_id,
                (plugin.clone(), subscriptions, workers),
                in_blocking_call,
            );
        } else {
            self.plugin_map.insert(
                self.plugin_id,
                self.client_id,
                plugin.clone(),
                subscriptions,
                workers,
            );
        }

        if let Some(start_function) = start_function {
            start_function
                .call(&mut plugin.lock().unwrap().store, ())
                .with_context(|| "failed to call exported function '_start'")
                .with_context(err_context)?;
        }

        let protobuf_plugin_configuration: ProtobufPluginConfiguration = self
            .plugin_config
            .initial_userspace_configuration
            .clone()
            .try_into()
            .map_err(|e| anyhow!("Failed to serialize user configuration: {:?}", e))?;
        let protobuf_bytes = protobuf_plugin_configuration.encode_to_vec();
        wasi_write_object(plugin.lock().unwrap().store.data(), &protobuf_bytes)
            .with_context(err_context)?;
        load_function
            .call(&mut plugin.lock().unwrap().store, ())
            .with_context(|| "failed to call exported function 'load'")
            .with_context(err_context)?;

        Ok(plugin)
    }
    pub fn create_plugin_environment(
        &self,
        module: Module,
    ) -> Result<(Store<PluginEnv>, Instance)> {
        let err_context = || {
            format!(
                "Failed to create instance, plugin env and subscriptions for plugin {}",
                self.plugin_id
            )
        };
        let stdin_pipe = Arc::new(Mutex::new(VecDeque::new()));
        let stdout_pipe = Arc::new(Mutex::new(VecDeque::new()));

        let wasi_ctx = PluginLoader::create_wasi_ctx(
            &self.plugin_cwd,
            &self.plugin_own_data_dir,
            &self.plugin_own_cache_dir,
            &ZELLIJ_TMP_DIR,
            &self.plugin_config.location.to_string(),
            self.plugin_id,
            stdin_pipe.clone(),
            stdout_pipe.clone(),
        )?;
        let plugin_path = self.plugin_config.path.clone();
        let plugin_env = PluginEnv {
            plugin_id: self.plugin_id,
            client_id: self.client_id,
            plugin: self.plugin_config.clone(), // TODO: change field name in PluginEnv to plugin_config
            permissions: Arc::new(Mutex::new(None)),
            senders: self.senders.clone(),
            wasi_ctx,
            plugin_own_data_dir: self.plugin_own_data_dir.clone(),
            plugin_own_cache_dir: self.plugin_own_cache_dir.clone(),
            path_to_default_shell: self.path_to_default_shell.clone(),
            default_shell: self.default_shell.clone(),
            plugin_cwd: self.plugin_cwd.clone(),
            session_env_vars: self.session_env_vars.clone(),
            input_pipes_to_unblock: Arc::new(Mutex::new(HashSet::new())),
            input_pipes_to_block: Arc::new(Mutex::new(HashSet::new())),
            layout_dir: self.layout_dir.clone(),
            default_mode: self.default_mode.clone(),
            subscriptions: Arc::new(Mutex::new(HashSet::new())),
            keybinds: self.keybinds.clone(),
            intercepting_key_presses: false,
            pending_popup_size: None,
            stdin_pipe,
            stdout_pipe,
            store_limits: TrackedStoreLimits::new(create_optimized_store_limits()),
            shared: None,
            api_trace: self.api_trace.clone(),
            is_worker: false,
            error_reports: Default::default(),
            panic_reported: Default::default(),
        };
        let mut store = Store::new(&self.engine, plugin_env);

        // Apply optimized resource limits for memory efficiency
        store.limiter(|plugin_env| &mut plugin_env.store_limits);

        let mut linker = Linker::new(&self.engine);
        wasmi_wasi::add_to_linker(&mut linker, |plugin_env: &mut PluginEnv| {
            &mut plugin_env.wasi_ctx
        })?;
        zellij_exports(&mut linker);

        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .with_context(err_context)?;

        initialize_reactor_instance(&instance, &mut store).with_context(err_context)?;

        self.plugin_cache
            .lock()
            .unwrap()
            .insert(plugin_path.clone(), module);
        Ok((store, instance))
    }
    pub fn clone_instance_for_other_clients(&mut self) -> Result<()> {
        let Some(connected_clients) = self.connected_clients.as_ref() else {
            return Ok(());
        };
        let connected_clients: Vec<ClientId> =
            connected_clients.lock().unwrap().iter().copied().collect();
        if !connected_clients.is_empty() {
            self.connected_clients = None; // so we don't have infinite loops
            for client_id in connected_clients {
                if client_id == self.client_id {
                    // don't reload the plugin once more for ourselves
                    continue;
                }
                self.client_id = client_id;
                self.start_plugin()?;
            }
        }
        Ok(())
    }
    pub fn create_plugin_instance_and_wasi_env_for_worker(
        &self,
    ) -> Result<(Store<PluginEnv>, Instance)> {
        let plugin_id = self.plugin_id;
        let err_context = || {
            format!(
                "Failed to create instance and plugin env for worker {}",
                plugin_id
            )
        };
        let module = self
            .plugin_cache
            .lock()
            .unwrap()
            .get(&self.plugin_config.path)
            .with_context(err_context)?
            .clone();
        let (store, instance) = self.create_plugin_instance_env(&module)?;
        Ok((store, instance))
    }
    fn create_plugin_instance_env(&self, module: &Module) -> Result<(Store<PluginEnv>, Instance)> {
        let err_context = || {
            format!(
                "Failed to create instance, plugin env and subscriptions for plugin {}",
                self.plugin_id
            )
        };
        let stdin_pipe = Arc::new(Mutex::new(VecDeque::new()));
        let stdout_pipe = Arc::new(Mutex::new(VecDeque::new()));

        let wasi_ctx = PluginLoader::create_wasi_ctx(
            &self.plugin_cwd,
            &self.plugin_own_data_dir,
            &self.plugin_own_cache_dir,
            &ZELLIJ_TMP_DIR,
            &self.plugin_config.location.to_string(),
            self.plugin_id,
            stdin_pipe.clone(),
            stdout_pipe.clone(),
        )?;
        let plugin_config = self.plugin_config.clone();
        let plugin_env = PluginEnv {
            plugin_id: self.plugin_id,
            client_id: self.client_id,
            plugin: plugin_config,
            permissions: Arc::new(Mutex::new(None)),
            senders: self.senders.clone(),
            wasi_ctx,
            plugin_own_data_dir: self.plugin_own_data_dir.clone(),
            plugin_own_cache_dir: self.plugin_own_cache_dir.clone(),
            path_to_default_shell: self.path_to_default_shell.clone(),
            default_shell: self.default_shell.clone(),
            plugin_cwd: self.plugin_cwd.clone(),
            session_env_vars: self.session_env_vars.clone(),
            input_pipes_to_unblock: Arc::new(Mutex::new(HashSet::new())),
            input_pipes_to_block: Arc::new(Mutex::new(HashSet::new())),
            layout_dir: self.layout_dir.clone(),
            default_mode: self.default_mode.clone(),
            subscriptions: Arc::new(Mutex::new(HashSet::new())),
            keybinds: self.keybinds.clone(),
            intercepting_key_presses: false,
            pending_popup_size: None,
            stdin_pipe,
            stdout_pipe,
            store_limits: TrackedStoreLimits::new(create_optimized_store_limits()),
            shared: None,
            api_trace: self.api_trace.clone(),
            is_worker: true,
            error_reports: Default::default(),
            panic_reported: Default::default(),
        };
        let mut store = Store::new(&self.engine, plugin_env);

        // Apply optimized resource limits for memory efficiency
        store.limiter(|plugin_env| &mut plugin_env.store_limits);

        let mut linker = Linker::new(&self.engine);
        wasmi_wasi::add_to_linker(&mut linker, |plugin_env: &mut PluginEnv| {
            &mut plugin_env.wasi_ctx
        })?;
        zellij_exports(&mut linker);

        let instance = linker
            .instantiate_and_start(&mut store, module)
            .with_context(err_context)?;

        initialize_reactor_instance(&instance, &mut store).with_context(err_context)?;

        Ok((store, instance))
    }
    pub fn create_wasi_ctx(
        host_dir: &PathBuf,
        data_dir: &PathBuf,
        cache_dir: &PathBuf,
        tmp_dir: &PathBuf,
        plugin_url: &String,
        plugin_id: PluginId,
        stdin_pipe: Arc<Mutex<VecDeque<u8>>>,
        stdout_pipe: Arc<Mutex<VecDeque<u8>>>,
    ) -> Result<WasiCtx> {
        let _err_context = || format!("Failed to create wasi_ctx");
        let dirs = vec![
            ("/host".to_owned(), host_dir.clone()),
            ("/data".to_owned(), data_dir.clone()),
            ("/cache".to_owned(), cache_dir.clone()),
            ("/tmp".to_owned(), tmp_dir.clone()),
        ];
        let dirs = dirs.into_iter().filter(|(_dir_name, dir)| {
            // note that this does not protect against TOCTOU errors
            // eg. if one or more of these folders existed at the time of check but was deleted
            // before we mounted in the wasi environment, we'll crash
            // when we move to a new wasi environment, we should address this with locking if
            // there's no built-in solution
            dir.try_exists().ok().unwrap_or(false)
        });

        let mut builder = WasiCtxBuilder::new();
        builder.inherit_env()?;

        // Mount directories using the builder
        for (guest_path, host_path) in dirs {
            match open_dir(&host_path) {
                Ok(dir_file) => {
                    let dir = Dir::from_std_file(dir_file);
                    builder.preopened_dir(dir, guest_path)?;
                },
                Err(e) => {
                    log::warn!("Failed to mount directory {:?}: {}", host_path, e);
                },
            }
        }

        let ctx = builder.build();

        // Set up custom stdin/stdout/stderr
        ctx.set_stdin(Box::new(ReadPipe::new(VecDequeInputStream(
            stdin_pipe.clone(),
        ))));
        ctx.set_stdout(Box::new(WritePipe::new(WriteOutputStream(
            stdout_pipe.clone(),
        ))));
        ctx.set_stderr(Box::new(WritePipe::new(WriteOutputStream(Arc::new(
            Mutex::new(LoggingPipe::new(plugin_url, plugin_id)),
        )))));

        Ok(ctx)
    }
}

fn get_optional_void_func(
    instance: &Instance,
    store: &Store<PluginEnv>,
    name: &str,
) -> Result<Option<TypedFunc<(), ()>>> {
    match instance.get_export(store, name) {
        None => Ok(None),
        Some(Extern::Func(func)) => func
            .typed::<(), ()>(store)
            .map(Some)
            .with_context(|| format!("exported function '{name}' has unexpected signature")),
        Some(_) => Err(anyhow!("export '{name}' is not a function")),
    }
}

fn get_required_void_func(
    instance: &Instance,
    store: &Store<PluginEnv>,
    name: &str,
) -> Result<TypedFunc<(), ()>> {
    get_optional_void_func(instance, store, name)?
        .ok_or_else(|| anyhow!("missing required exported function '{name}'"))
}

fn initialize_reactor_instance(instance: &Instance, store: &mut Store<PluginEnv>) -> Result<()> {
    let has_start = get_optional_void_func(instance, store, "_start")?.is_some();
    let initialize_function = get_optional_void_func(instance, store, "_initialize")?;
    if let Some(initialize_function) = initialize_function {
        if has_start {
            log::warn!(
                "Plugin exports both '_start' and '_initialize'; skipping '_initialize' and using '_start'"
            );
            return Ok(());
        }
        initialize_function
            .call(store, ())
            .with_context(|| "failed to call exported function '_initialize'")?;
    }
    Ok(())
}

/// The most one wasm linear memory can grow to. A store, a plugin instance
/// or worker, can have several (`memories`), each held to it; a plugin built
/// with Rust has one.
pub const LINEAR_MEMORY_LIMIT_BYTES: usize = 16 * 1024 * 1024;

fn create_optimized_store_limits() -> StoreLimits {
    use wasmi::StoreLimitsBuilder;
    StoreLimitsBuilder::new()
        .instances(1) // One instance per plugin
        .memories(4) // Max 4 linear memories per plugin
        .memory_size(LINEAR_MEMORY_LIMIT_BYTES) // per memory maximum
        .tables(16) // Small table element limit
        .trap_on_grow_failure(true) // Fail fast on resource exhaustion
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::plugin_worker::MessageToWorker;
    use tempfile::TempDir;
    use zellij_utils::input::layout::{PluginUserConfiguration, RunPluginLocation};

    struct WasmModuleBuilder {
        funcs: Vec<(u8, Vec<u8>, String)>,
        globals: Vec<String>,
    }

    impl WasmModuleBuilder {
        fn new() -> Self {
            Self {
                funcs: Vec::new(),
                globals: Vec::new(),
            }
        }

        fn push_sleb128(out: &mut Vec<u8>, mut value: i32) {
            loop {
                let byte = (value & 0x7f) as u8;
                value >>= 7;
                let done =
                    (value == 0 && (byte & 0x40) == 0) || (value == -1 && (byte & 0x40) != 0);
                if done {
                    out.push(byte);
                    break;
                } else {
                    out.push(byte | 0x80);
                }
            }
        }

        fn with_increment_func(mut self, name: &str, mem_offset: i32) -> Self {
            // () -> (): mem[mem_offset] += 1
            let mut body = vec![0x00]; // 0 local declarations
            body.push(0x41); // i32.const mem_offset
            Self::push_sleb128(&mut body, mem_offset);
            body.push(0x41); // i32.const mem_offset
            Self::push_sleb128(&mut body, mem_offset);
            body.extend_from_slice(&[
                0x28, 0x02, 0x00, // i32.load align=2 offset=0
                0x41, 0x01, // i32.const 1
                0x6a, // i32.add
                0x36, 0x02, 0x00, // i32.store align=2 offset=0
                0x0b, // end
            ]);
            self.funcs.push((0, body, name.to_string()));
            self
        }

        fn with_noop_func(mut self, name: &str) -> Self {
            self.funcs.push((0, vec![0x00, 0x0b], name.to_string()));
            self
        }

        fn with_trap_func(mut self, name: &str) -> Self {
            self.funcs
                .push((0, vec![0x00, 0x00, 0x0b], name.to_string()));
            self
        }

        fn with_i32_arg_func(mut self, name: &str) -> Self {
            self.funcs.push((1, vec![0x00, 0x0b], name.to_string()));
            self
        }

        fn with_i32_global(mut self, name: &str) -> Self {
            self.globals.push(name.to_string());
            self
        }

        fn build(self) -> Vec<u8> {
            fn push_leb128(out: &mut Vec<u8>, mut value: usize) {
                loop {
                    let mut byte = (value & 0x7f) as u8;
                    value >>= 7;
                    if value != 0 {
                        byte |= 0x80;
                    }
                    out.push(byte);
                    if value == 0 {
                        break;
                    }
                }
            }

            fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
                out.push(id);
                push_leb128(out, payload.len());
                out.extend_from_slice(payload);
            }

            let mut bytes = b"\0asm\x01\0\0\0".to_vec();

            // Type section: type 0 = () -> (), type 1 = (i32) -> ()
            push_section(
                &mut bytes,
                1,
                &[0x02, 0x60, 0x00, 0x00, 0x60, 0x01, 0x7f, 0x00],
            );

            // Function section
            if !self.funcs.is_empty() {
                let mut func_section = Vec::new();
                push_leb128(&mut func_section, self.funcs.len());
                for (type_idx, _, _) in &self.funcs {
                    func_section.push(*type_idx);
                }
                push_section(&mut bytes, 3, &func_section);
            }

            // Memory section: 1 memory, min 1 page
            push_section(&mut bytes, 5, &[0x01, 0x00, 0x01]);

            // Global section: immutable i32 globals initialized to 0
            if !self.globals.is_empty() {
                let mut global_section = Vec::new();
                push_leb128(&mut global_section, self.globals.len());
                for _ in &self.globals {
                    global_section.extend_from_slice(&[0x7f, 0x00, 0x41, 0x00, 0x0b]);
                }
                push_section(&mut bytes, 6, &global_section);
            }

            // Export section: "memory" + all functions + all globals
            let mut export_section = Vec::new();
            push_leb128(
                &mut export_section,
                1 + self.funcs.len() + self.globals.len(),
            );
            push_leb128(&mut export_section, "memory".len());
            export_section.extend_from_slice(b"memory");
            export_section.push(0x02); // memory
            export_section.push(0x00); // memory index 0
            for (idx, (_, _, name)) in self.funcs.iter().enumerate() {
                push_leb128(&mut export_section, name.len());
                export_section.extend_from_slice(name.as_bytes());
                export_section.push(0x00); // func
                push_leb128(&mut export_section, idx);
            }
            for (idx, name) in self.globals.iter().enumerate() {
                push_leb128(&mut export_section, name.len());
                export_section.extend_from_slice(name.as_bytes());
                export_section.push(0x03); // global
                push_leb128(&mut export_section, idx);
            }
            push_section(&mut bytes, 7, &export_section);

            // Code section
            if !self.funcs.is_empty() {
                let mut code_section = Vec::new();
                push_leb128(&mut code_section, self.funcs.len());
                for (_, body, _) in &self.funcs {
                    push_leb128(&mut code_section, body.len());
                    code_section.extend_from_slice(body);
                }
                push_section(&mut bytes, 10, &code_section);
            }

            bytes
        }
    }

    fn test_loading_context(temp_dir: &TempDir, wasm_bytes: &[u8]) -> LoadingContext {
        let wasm_path = temp_dir.path().join("plugin.wasm");
        fs::write(&wasm_path, wasm_bytes).expect("write test wasm");
        let data_dir = temp_dir.path().join("data");
        let cache_dir = temp_dir.path().join("cache");
        LoadingContext {
            plugin_id: 1,
            client_id: 1,
            plugin_cwd: temp_dir.path().to_path_buf(),
            plugin_own_data_dir: data_dir,
            plugin_own_cache_dir: cache_dir,
            plugin_config: PluginConfig {
                path: wasm_path.clone(),
                _allow_exec_host_cmd: false,
                location: RunPluginLocation::File(wasm_path),
                initial_userspace_configuration: PluginUserConfiguration::default(),
                initial_cwd: None,
            },
            tab_index: Some(0),
            path_to_default_shell: PathBuf::new(),
            session_env_vars: Default::default(),
            default_shell: None,
            layout_dir: None,
            default_mode: InputMode::Normal,
            keybinds: Default::default(),
            plugin_dir: temp_dir.path().to_path_buf(),
            size: Size { rows: 24, cols: 80 },
            api_trace: Default::default(),
        }
    }

    fn read_u32(instance: &Instance, store: &Store<PluginEnv>, offset: usize) -> u32 {
        let memory = instance
            .get_memory(store, "memory")
            .expect("exported memory");
        let mut buf = [0u8; 4];
        memory
            .read(store, offset, &mut buf)
            .expect("read linear memory");
        u32::from_le_bytes(buf)
    }

    fn read_plugin_u32(plugin: &Arc<Mutex<RunningPlugin>>, offset: usize) -> u32 {
        let running = plugin.lock().unwrap();
        read_u32(&running.instance, &running.store, offset)
    }

    fn stop_worker(worker_sender: &tokio::sync::mpsc::UnboundedSender<MessageToWorker>) {
        let _ = worker_sender.send(MessageToWorker::Exit);
        crate::global_async_runtime::get_tokio_runtime().block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(2), worker_sender.closed())
                .await
                .expect("worker task should exit cleanly");
        });
    }

    #[test]
    fn reactor_plugin_without_start_loads_and_runs_initialize_once() {
        let wasm = WasmModuleBuilder::new()
            .with_increment_func("_initialize", 0)
            .with_increment_func("load", 4)
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        loader
            .start_plugin()
            .expect("WASI reactor plugin without _start should load");

        let plugin = plugin_map
            .get_running_plugin(1, Some(1))
            .expect("plugin registered");
        assert_eq!(
            read_plugin_u32(&plugin, 0),
            1,
            "_initialize should run once"
        );
        assert_eq!(read_plugin_u32(&plugin, 4), 1, "load should run once");
    }

    #[test]
    fn reactor_plugin_clones_for_multiple_clients_via_cache() {
        let wasm = WasmModuleBuilder::new()
            .with_increment_func("_initialize", 0)
            .with_increment_func("load", 4)
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1, 2]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        loader
            .start_plugin()
            .expect("WASI reactor plugin should load for all connected clients");

        for client_id in [1, 2] {
            let plugin = plugin_map
                .get_running_plugin(1, Some(client_id))
                .expect("plugin registered for client");
            assert_eq!(
                read_plugin_u32(&plugin, 0),
                1,
                "_initialize should run once for client {client_id}"
            );
            assert_eq!(
                read_plugin_u32(&plugin, 4),
                1,
                "load should run once for client {client_id}"
            );
        }
    }

    #[test]
    fn shared_reactor_plugin_without_start_loads_and_runs_initialize_once() {
        let wasm = WasmModuleBuilder::new()
            .with_increment_func("_initialize", 0)
            .with_increment_func("load", 4)
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        let plugin = loader
            .start_shared_plugin()
            .expect("shared WASI reactor plugin without _start should load");

        assert_eq!(
            read_plugin_u32(&plugin, 0),
            1,
            "_initialize should run once"
        );
        assert_eq!(read_plugin_u32(&plugin, 4), 1, "load should run once");
    }

    #[test]
    fn command_plugin_with_start_loads_and_runs_start_once() {
        let wasm = WasmModuleBuilder::new()
            .with_increment_func("_start", 0)
            .with_increment_func("load", 4)
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        loader
            .start_plugin()
            .expect("WASI command plugin with _start should load");

        let plugin = plugin_map
            .get_running_plugin(1, Some(1))
            .expect("plugin registered");
        assert_eq!(read_plugin_u32(&plugin, 0), 1, "_start should run once");
        assert_eq!(read_plugin_u32(&plugin, 4), 1, "load should run once");
    }

    #[test]
    fn plugin_without_start_or_initialize_loads_when_load_is_exported() {
        let wasm = WasmModuleBuilder::new()
            .with_increment_func("load", 4)
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        loader
            .start_plugin()
            .expect("plugin with only load export should load");

        let plugin = plugin_map
            .get_running_plugin(1, Some(1))
            .expect("plugin registered");
        assert_eq!(read_plugin_u32(&plugin, 4), 1, "load should run once");
    }

    #[test]
    fn reactor_plugin_with_worker_loads_without_start() {
        let wasm = WasmModuleBuilder::new()
            .with_increment_func("_initialize", 0)
            .with_increment_func("load", 4)
            .with_noop_func("demo_worker")
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        loader
            .start_plugin()
            .expect("reactor plugin with worker should load without _start");

        // Verify worker instance creation also invokes _initialize once.
        let (worker_store, worker_instance) = loader
            .create_plugin_instance_and_wasi_env_for_worker()
            .expect("worker instance should initialize");
        assert_eq!(
            read_u32(&worker_instance, &worker_store, 0),
            1,
            "worker _initialize should run once"
        );

        let removed = plugin_map.remove_plugins(1);
        let (plugin, _subscriptions, workers) =
            removed.get(&(1, 1)).expect("plugin and worker registered");
        assert_eq!(read_plugin_u32(plugin, 0), 1, "_initialize should run once");
        assert_eq!(read_plugin_u32(plugin, 4), 1, "load should run once");
        let worker_sender = workers
            .get("demo_worker")
            .expect("demo_worker should be spawned");
        stop_worker(worker_sender);
    }

    #[test]
    fn plugin_with_both_start_and_initialize_runs_only_start_on_main_and_worker() {
        // Case 1: increment counters in _start (offset 0), load (offset 4), _initialize (offset 8)
        let wasm = WasmModuleBuilder::new()
            .with_increment_func("_start", 0)
            .with_increment_func("_initialize", 8)
            .with_increment_func("load", 4)
            .with_noop_func("demo_worker")
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        loader
            .start_plugin()
            .expect("plugin exporting both _start and _initialize should load without double init");

        // Verify worker instantiation skips _initialize when _start is exported
        let (mut worker_store, worker_instance) = loader
            .create_plugin_instance_and_wasi_env_for_worker()
            .expect("worker instance should be created");
        assert_eq!(
            read_u32(&worker_instance, &worker_store, 8),
            0,
            "worker _initialize must be skipped when _start is present"
        );
        let worker_start = get_optional_void_func(&worker_instance, &worker_store, "_start")
            .expect("worker _start resolves")
            .expect("worker _start exists");
        worker_start
            .call(&mut worker_store, ())
            .expect("worker _start runs");
        assert_eq!(
            read_u32(&worker_instance, &worker_store, 0),
            1,
            "worker _start should run once"
        );
        assert_eq!(
            read_u32(&worker_instance, &worker_store, 8),
            0,
            "worker _initialize must remain uninvoked"
        );

        let removed = plugin_map.remove_plugins(1);
        let (plugin, _subscriptions, workers) =
            removed.get(&(1, 1)).expect("plugin and worker registered");
        assert_eq!(read_plugin_u32(plugin, 0), 1, "_start should run once");
        assert_eq!(read_plugin_u32(plugin, 4), 1, "load should run once");
        assert_eq!(
            read_plugin_u32(plugin, 8),
            0,
            "_initialize must be skipped when _start is present"
        );
        let worker_sender = workers
            .get("demo_worker")
            .expect("demo_worker should be spawned");
        stop_worker(worker_sender);

        // Case 2: trapping _initialize alongside valid _start proves neither main nor spawned
        // worker invokes _initialize during load_plugin_instance.
        let trap_init_wasm = WasmModuleBuilder::new()
            .with_increment_func("_start", 0)
            .with_trap_func("_initialize")
            .with_increment_func("load", 4)
            .with_noop_func("demo_worker")
            .build();
        let temp_dir2 = TempDir::new().unwrap();
        let mut plugin_map2 = PluginMap::default();
        let plugin_cache2: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients2 = Arc::new(Mutex::new(vec![1]));
        let mut loader2 = PluginLoader::new(
            false,
            test_loading_context(&temp_dir2, &trap_init_wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache2,
            &mut plugin_map2,
            connected_clients2,
        );

        loader2
            .start_plugin()
            .expect("trapping _initialize must not run on main or worker when _start is present");
        let removed2 = plugin_map2.remove_plugins(1);
        let (plugin2, _subscriptions2, workers2) =
            removed2.get(&(1, 1)).expect("plugin and worker registered");
        assert_eq!(read_plugin_u32(plugin2, 0), 1, "_start should run once");
        assert_eq!(read_plugin_u32(plugin2, 4), 1, "load should run once");
        let worker_sender2 = workers2
            .get("demo_worker")
            .expect("demo_worker should be spawned");
        stop_worker(worker_sender2);
    }

    #[test]
    fn trapping_start_export_fails_main_plugin_load() {
        let wasm = WasmModuleBuilder::new()
            .with_trap_func("_start")
            .with_noop_func("load")
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        let err = loader
            .start_plugin()
            .expect_err("plugin with trapping _start must fail");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("_start"),
            "error should name '_start', got: {msg}"
        );
    }

    #[test]
    fn trapping_start_export_fails_worker_plugin_load() {
        let wasm = WasmModuleBuilder::new()
            .with_trap_func("_start")
            .with_noop_func("load")
            .with_noop_func("demo_worker")
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        let err = loader
            .start_plugin()
            .expect_err("worker with trapping _start must fail");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("_start") && msg.contains("worker 'demo_worker'"),
            "error should name '_start' and worker 'demo_worker', got: {msg}"
        );
    }

    #[test]
    fn missing_load_export_returns_error_naming_load() {
        let wasm = WasmModuleBuilder::new()
            .with_noop_func("_initialize")
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        let err = loader
            .start_plugin()
            .expect_err("plugin without load export must fail");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("load"),
            "error should name missing 'load' export, got: {msg}"
        );
    }

    #[test]
    fn trapping_initialize_export_fails_plugin_load() {
        let wasm = WasmModuleBuilder::new()
            .with_trap_func("_initialize")
            .with_noop_func("load")
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        let err = loader
            .start_plugin()
            .expect_err("plugin with trapping _initialize must fail");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("_initialize"),
            "error should name '_initialize', got: {msg}"
        );
    }

    #[test]
    fn invalid_start_signature_fails_plugin_load() {
        let wasm = WasmModuleBuilder::new()
            .with_i32_arg_func("_start")
            .with_noop_func("load")
            .build();
        let temp_dir = TempDir::new().unwrap();
        let mut plugin_map = PluginMap::default();
        let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
        let connected_clients = Arc::new(Mutex::new(vec![1]));
        let mut loader = PluginLoader::new(
            false,
            test_loading_context(&temp_dir, &wasm),
            ThreadSenders::default(),
            Engine::default(),
            plugin_cache,
            &mut plugin_map,
            connected_clients,
        );

        let err = loader
            .start_plugin()
            .expect_err("plugin with wrong _start signature must fail");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("_start"),
            "error should name '_start', got: {msg}"
        );
    }

    #[test]
    fn invalid_initialize_signature_fails_plugin_load() {
        for with_start in [false, true] {
            let mut builder = WasmModuleBuilder::new()
                .with_i32_arg_func("_initialize")
                .with_noop_func("load");
            if with_start {
                builder = builder.with_noop_func("_start");
            }
            let wasm = builder.build();
            let temp_dir = TempDir::new().unwrap();
            let mut plugin_map = PluginMap::default();
            let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
            let connected_clients = Arc::new(Mutex::new(vec![1]));
            let mut loader = PluginLoader::new(
                false,
                test_loading_context(&temp_dir, &wasm),
                ThreadSenders::default(),
                Engine::default(),
                plugin_cache,
                &mut plugin_map,
                connected_clients,
            );

            let err = loader
                .start_plugin()
                .expect_err("plugin with wrong _initialize signature must fail");
            let msg = format!("{err:#}");
            assert!(
                msg.contains("_initialize"),
                "error should name '_initialize' (with_start={with_start}), got: {msg}"
            );
        }
    }

    #[test]
    fn non_function_exports_fail_instead_of_being_skipped() {
        let cases = [
            (
                "_start",
                WasmModuleBuilder::new()
                    .with_i32_global("_start")
                    .with_noop_func("load")
                    .build(),
            ),
            (
                "_initialize",
                WasmModuleBuilder::new()
                    .with_i32_global("_initialize")
                    .with_noop_func("load")
                    .build(),
            ),
            (
                "load",
                WasmModuleBuilder::new()
                    .with_noop_func("_initialize")
                    .with_i32_global("load")
                    .build(),
            ),
        ];

        for (export_name, wasm) in cases {
            let temp_dir = TempDir::new().unwrap();
            let mut plugin_map = PluginMap::default();
            let plugin_cache: PluginCache = Arc::new(Mutex::new(HashMap::new()));
            let connected_clients = Arc::new(Mutex::new(vec![1]));
            let mut loader = PluginLoader::new(
                false,
                test_loading_context(&temp_dir, &wasm),
                ThreadSenders::default(),
                Engine::default(),
                plugin_cache,
                &mut plugin_map,
                connected_clients,
            );

            let err = loader
                .start_plugin()
                .expect_err("non-function lifecycle export must fail");
            let msg = format!("{err:#}");
            assert!(
                msg.contains(export_name) && msg.contains("not a function"),
                "error for non-function '{export_name}' should mention name and 'not a function', got: {msg}"
            );
        }
    }
}
