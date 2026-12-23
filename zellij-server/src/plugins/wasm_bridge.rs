use super::{PinnedExecutor, PluginId, PluginInstruction};
use crate::global_async_runtime::get_tokio_runtime;
use crate::plugins::api_trace::CallKind;
use crate::plugins::pipes::{
    apply_pipe_message_to_plugin, pipes_to_block_or_unblock, PendingPipes, PipeRelease,
    PipeStateChange,
};
use crate::plugins::plugin_loader::{PluginLoader, LINEAR_MEMORY_LIMIT_BYTES};
use crate::plugins::plugin_map::{
    AtomicEvent, PluginEnv, PluginMap, PluginMetadata, RemovedPluginAssets, RunningPlugin,
    SharedSlot, Subscriptions,
};
use crate::plugins::prompt_requests::{PromptAction, PromptCaller, PromptRequests};
use crate::plugins::settings_entries::{PluginIdentity, SettingsEntries};
use crate::plugins::shared::{
    add_slot_job, apply_events_job, apply_pipes_job, client_job, host_settings_job,
    remove_slot_job, resize_job, start_instance_job, visibility_job, wasm_module_exports_function,
    SharedKey, SHARED_MARKER_EXPORT, SHARED_PIPE_CLIENT,
};
use zellij_utils::prompt::PromptResult;

use crate::plugins::plugin_worker::MessageToWorker;
use crate::plugins::shared::SharedEventBatchEntry;
use crate::plugins::watch_filesystem::watch_filesystem;
use crate::plugins::zellij_exports::{wasi_read_string, wasi_write_object};
use crate::SharedKeybinds;
use highway::{HighwayHash, PortableHash};
use log::info;
use notify_debouncer_full::{notify::RecommendedWatcher, Debouncer, RecommendedCache};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::PathBuf,
    str::FromStr,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc::Sender;
use url::Url;
use wasmi::{Engine, Module};
use zellij_utils::consts::{ZELLIJ_CACHE_DIR, ZELLIJ_SESSION_CACHE_DIR, ZELLIJ_TMP_DIR};
use zellij_utils::data::{
    FloatingPaneCoordinates, HostTerminalThemeMode, InputMode, KeybindPresetInfo,
    KeybindPresetWithError, KeybindsVec, LayoutInfo, LayoutWithError, PaneContents,
    PaneRenderReport, PermissionStatus, PermissionType, PipeMessage, PipeSource,
};
use zellij_utils::diagnostics::{DiagnosticsReport, DiagnosticsSection, PluginErrorLog};
use zellij_utils::downloader::Downloader;
use zellij_utils::input::permission::PermissionCache;
use zellij_utils::plugin_api::event::{event_to_protobuf_with_keybinds, ProtobufEvent};
use zellij_utils::plugin_api::released_contract;

use prost::Message;

use crate::panes::PaneId;
use crate::{
    background_jobs::BackgroundJob, route::NotificationEnd, screen::ScreenInstruction,
    thread_bus::ThreadSenders, ui::loading_indication::LoadingIndication, ClientId,
    ServerInstruction,
};
use zellij_utils::{
    data::{Event, EventContext, EventType, SlotKind},
    errors::prelude::*,
    input::{
        command::TerminalAction,
        layout::{PluginUserConfiguration, RunPlugin, RunPluginLocation, RunPluginOrAlias},
        plugins::{canonical_run_plugin, PluginAliases, PluginConfig, SHARED_INSTANCE_KEY},
    },
    pane_size::Size,
};

/// On Windows, colons in URL strings (e.g. `zellij:tab-bar`, `file:///...`)
/// are illegal in path components. Replace them with underscores.
#[cfg(windows)]
fn make_plugin_url_path_safe(url: String) -> String {
    url.replace(':', "_")
}

#[cfg(not(windows))]
fn make_plugin_url_path_safe(url: String) -> String {
    url
}

#[derive(Debug, Clone)]
pub enum EventOrPipeMessage {
    Event(Event, Option<ClientId>),
    PipeMessage(PipeMessage, Option<ClientId>),
}

pub const PIPE_POPUP_CLOSED_EXIT_CODE: i32 = 1;
pub const PIPE_POPUP_ERROR_EXIT_CODE: i32 = 2;

#[derive(Debug, Clone)]
enum PipePopup {
    Opening {
        queued: Vec<PipeMessage>,
        cli_client_id: ClientId,
    },
    Open {
        plugin_id: PluginId,
        client_id: ClientId,
        caller_args: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone)]
pub enum PipePopupRoute {
    New(PipeMessage),
    Queued,
    Deliver(PluginId, ClientId, PipeMessage),
}

#[derive(Debug, Clone, Default)]
pub struct PluginRenderAsset {
    // TODO: naming
    pub client_id: ClientId,
    pub plugin_id: PluginId,
    pub bytes: Vec<u8>,
    pub cli_pipes: HashMap<String, PipeStateChange>,
    pub rendered_size: Option<(usize, usize)>,
}

impl PluginRenderAsset {
    pub fn new(plugin_id: PluginId, client_id: ClientId, bytes: Vec<u8>) -> Self {
        PluginRenderAsset {
            client_id,
            plugin_id,
            bytes,
            ..Default::default()
        }
    }
    pub fn with_pipes(mut self, cli_pipes: HashMap<String, PipeStateChange>) -> Self {
        self.cli_pipes = cli_pipes;
        self
    }
    pub fn rendered_at(mut self, rows: usize, columns: usize) -> Self {
        self.rendered_size = Some((rows, columns));
        self
    }
}

#[derive(Debug, Clone)]
pub struct LoadingContext {
    pub plugin_id: PluginId,
    pub client_id: ClientId,
    pub plugin_cwd: PathBuf,
    pub plugin_own_data_dir: PathBuf,
    pub plugin_own_cache_dir: PathBuf,
    pub plugin_config: PluginConfig,
    pub tab_index: Option<usize>,
    pub path_to_default_shell: PathBuf,
    pub session_env_vars: std::collections::BTreeMap<String, String>,
    pub default_shell: Option<TerminalAction>,
    pub layout_dir: Option<PathBuf>,
    pub default_mode: InputMode,
    pub keybinds: SharedKeybinds,
    pub plugin_dir: PathBuf,
    pub size: Size,
    pub api_trace: super::api_trace::ApiTrace,
}

impl LoadingContext {
    pub fn new(
        wasm_bridge: &WasmBridge,
        cwd: Option<PathBuf>,
        plugin_config: PluginConfig,
        plugin_id: PluginId,
        client_id: ClientId,
        tab_index: Option<usize>,
        size: Size,
    ) -> Self {
        let plugin_own_data_dir = ZELLIJ_SESSION_CACHE_DIR
            .join(make_plugin_url_path_safe(
                Url::from(&plugin_config.location).to_string(),
            ))
            .join(format!("{}-{}", plugin_id, client_id));
        let plugin_own_cache_dir = ZELLIJ_CACHE_DIR
            .join(make_plugin_url_path_safe(
                Url::from(&plugin_config.location).to_string(),
            ))
            .join(format!("plugin_cache"));
        let default_mode = wasm_bridge
            .base_modes
            .get(&client_id)
            .copied()
            .unwrap_or(wasm_bridge.default_mode);
        let keybinds = wasm_bridge
            .keybinds
            .get(&client_id)
            .cloned()
            .unwrap_or_else(|| wasm_bridge.default_keybinds.clone());

        LoadingContext {
            client_id,
            plugin_id,
            path_to_default_shell: wasm_bridge.path_to_default_shell.clone(),
            session_env_vars: wasm_bridge.session_env_vars.clone(),
            plugin_cwd: cwd.unwrap_or_else(|| wasm_bridge.zellij_cwd.clone()),
            default_shell: wasm_bridge.default_shell.clone(),
            layout_dir: wasm_bridge.layout_dir.clone(),
            keybinds,
            default_mode,
            plugin_own_data_dir,
            plugin_own_cache_dir,
            plugin_config,
            tab_index,
            plugin_dir: wasm_bridge.plugin_dir.clone(),
            size,
            api_trace: wasm_bridge.api_trace.clone(),
        }
    }
    pub fn update_plugin_path(&mut self, new_path: PathBuf) {
        self.plugin_config.path = new_path;
    }
}

pub type PluginCache = Arc<Mutex<HashMap<PathBuf, Module>>>;

const SLOT_ADDED_WAIT_MS: u64 = 200;

struct SharedInstanceInfo {
    key: SharedKey,
    loading_context: LoadingContext,
    slots: BTreeSet<PluginId>,
    background_slots: BTreeSet<PluginId>,
}

fn shared_event_context(
    event: &Event,
    slot_id: Option<PluginId>,
    client_id: Option<ClientId>,
) -> EventContext {
    let slot_id = match event {
        Event::Key(..)
        | Event::Mouse(..)
        | Event::MouseWithModifiers(..)
        | Event::PastedText(..)
        | Event::Visible(..)
        | Event::PermissionRequestResult(..)
        | Event::PluginConfigurationChanged(..) => slot_id,
        _ => None,
    };
    // A timer comes as the client of the call that set it, if any (`set_timeout`).
    let client_id = match event {
        Event::PaneUpdate(..) | Event::CwdChanged(..) => None,
        _ => client_id,
    };
    EventContext { slot_id, client_id }
}

#[derive(Debug, Default)]
pub(crate) struct HoverGenerations {
    latest: HashMap<(PluginId, ClientId), u64>,
}

impl HoverGenerations {
    pub fn queue(&mut self, plugin_id: PluginId, client_id: ClientId) -> u64 {
        let generation = self.latest.entry((plugin_id, client_id)).or_insert(0);
        *generation += 1;
        *generation
    }
    pub fn is_superseded(&self, plugin_id: PluginId, client_id: ClientId, generation: u64) -> bool {
        self.latest
            .get(&(plugin_id, client_id))
            .map(|latest| *latest != generation)
            .unwrap_or(false)
    }
}

pub(crate) fn subscription_event_type(
    event: &Event,
) -> Result<EventType, <EventType as FromStr>::Err> {
    EventType::from_str(&event.to_string()).map(|event_type| {
        if event_type == EventType::MouseWithModifiers {
            EventType::Mouse
        } else {
            event_type
        }
    })
}

pub struct WasmBridge {
    latest_hovers: Arc<Mutex<HoverGenerations>>,
    connected_clients: Arc<Mutex<Vec<ClientId>>>,
    senders: ThreadSenders,
    plugin_dir: PathBuf,
    plugin_map: Arc<Mutex<PluginMap>>,
    plugin_executor: Arc<PinnedExecutor>,
    next_plugin_id: PluginId,
    plugin_ids_waiting_for_permission_request: HashSet<PluginId>,
    cached_events_for_pending_plugins: HashMap<PluginId, Vec<EventOrPipeMessage>>,
    cached_resizes_for_pending_plugins: HashMap<PluginId, (usize, usize)>, // (rows, columns)
    cached_worker_messages: HashMap<PluginId, Vec<(ClientId, String, String, String)>>, // Vec<clientid,
    // worker_name,
    // message,
    // payload>
    loading_plugins: HashSet<(PluginId, RunPlugin)>, // tracks loading plugins without handles
    /// Plugins asked for by an alias that resolved to nothing, by the alias:
    /// each still has a pane showing why, and an error log, until it closes.
    unresolved_aliases: HashMap<PluginId, String>,
    /// Plugins whose load failed, by what they were to load from. Off the
    /// loading list, so a pipe or a load for the same location starts
    /// afresh instead of waiting on a load that's over; named here for
    /// their error log until their pane closes.
    failed_loads: HashMap<PluginId, RunPlugin>,
    plugins_to_unload_once_loaded: HashSet<PluginId>,
    pending_plugin_reloads: HashSet<RunPlugin>,
    path_to_default_shell: PathBuf,
    watcher: Option<Debouncer<RecommendedWatcher, RecommendedCache>>,
    zellij_cwd: PathBuf,
    session_env_vars: std::collections::BTreeMap<String, String>,
    default_shell: Option<TerminalAction>,
    cached_plugin_map:
        HashMap<RunPluginLocation, HashMap<PluginUserConfiguration, Vec<(PluginId, ClientId)>>>,
    pending_pipes: PendingPipes,
    pipe_popups: HashMap<String, PipePopup>,
    prompt_requests: PromptRequests,
    layout_dir: Option<PathBuf>,
    available_layouts: Vec<LayoutInfo>,
    available_layout_errors: Vec<LayoutWithError>,
    available_keybind_presets: Vec<KeybindPresetInfo>,
    available_keybind_preset_errors: Vec<KeybindPresetWithError>,
    default_mode: InputMode,
    default_keybinds: SharedKeybinds,
    keybinds: HashMap<ClientId, SharedKeybinds>,
    base_modes: HashMap<ClientId, InputMode>,
    downloader: Downloader,
    previous_pane_render_report: Option<PaneRenderReport>,
    last_host_terminal_theme_mode: Option<HostTerminalThemeMode>,
    pub last_global_attention: Option<zellij_utils::attention::GlobalAttention>,
    pub session_history_infos: HashMap<ClientId, zellij_utils::session_history::SessionHistoryInfo>,
    pub last_session_save_time: Arc<Mutex<Option<u64>>>, // milliseconds since UNIX epoch
    shared_instances: HashMap<PluginId, SharedInstanceInfo>,
    shared_keys: HashMap<SharedKey, PluginId>,
    shared_slot_owner: HashMap<PluginId, PluginId>,
    shared_module_kinds: HashMap<String, bool>,
    settings_entries: SettingsEntries,
    plugin_errors: super::error_log::PluginErrorLogs,
    process_rss: crate::diagnostics::ProcessRss,
    api_trace: super::api_trace::ApiTrace,
}

impl WasmBridge {
    pub fn new(
        senders: ThreadSenders,
        engine: Engine,
        plugin_dir: PathBuf,
        path_to_default_shell: PathBuf,
        zellij_cwd: PathBuf,
        session_env_vars: std::collections::BTreeMap<String, String>,
        default_shell: Option<TerminalAction>,
        layout_dir: Option<PathBuf>,
        available_layouts: Vec<LayoutInfo>,
        available_layout_errors: Vec<LayoutWithError>,
        default_mode: InputMode,
        default_keybinds: SharedKeybinds,
    ) -> Self {
        let plugin_map = Arc::new(Mutex::new(PluginMap::default()));
        let connected_clients: Arc<Mutex<Vec<ClientId>>> = Arc::new(Mutex::new(vec![]));
        let plugin_cache: Arc<Mutex<HashMap<PathBuf, Module>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let watcher = None;
        let downloader = Downloader::new(ZELLIJ_CACHE_DIR.to_path_buf());
        let max_threads = num_cpus::get().max(4).min(16);
        let plugin_executor = Arc::new(PinnedExecutor::new(
            max_threads,
            &senders,
            &plugin_map,
            &connected_clients,
            &plugin_cache,
            &engine,
        ));
        WasmBridge {
            connected_clients,
            senders,
            plugin_dir,
            plugin_map,
            plugin_executor,
            path_to_default_shell,
            watcher,
            next_plugin_id: 0,
            cached_events_for_pending_plugins: HashMap::new(),
            plugin_ids_waiting_for_permission_request: HashSet::new(),
            cached_resizes_for_pending_plugins: HashMap::new(),
            cached_worker_messages: HashMap::new(),
            loading_plugins: HashSet::new(),
            unresolved_aliases: HashMap::new(),
            failed_loads: HashMap::new(),
            plugins_to_unload_once_loaded: HashSet::new(),
            pending_plugin_reloads: HashSet::new(),
            zellij_cwd,
            session_env_vars,
            default_shell,
            cached_plugin_map: HashMap::new(),
            pending_pipes: Default::default(),
            pipe_popups: HashMap::new(),
            prompt_requests: PromptRequests::default(),
            layout_dir,
            available_layouts,
            available_layout_errors,
            available_keybind_presets: vec![],
            available_keybind_preset_errors: vec![],
            default_mode,
            default_keybinds,
            keybinds: HashMap::new(),
            base_modes: HashMap::new(),
            downloader,
            previous_pane_render_report: None,
            latest_hovers: Arc::new(Mutex::new(HoverGenerations::default())),
            last_host_terminal_theme_mode: None,
            last_global_attention: None,
            session_history_infos: HashMap::new(),
            last_session_save_time: Arc::new(Mutex::new(None)),
            shared_instances: HashMap::new(),
            shared_keys: HashMap::new(),
            shared_slot_owner: HashMap::new(),
            shared_module_kinds: HashMap::new(),
            settings_entries: SettingsEntries::default(),
            plugin_errors: Default::default(),
            process_rss: Default::default(),
            api_trace: Default::default(),
        }
    }
    pub fn load_plugin(
        &mut self,
        run: &Option<RunPlugin>,
        tab_index: Option<usize>,
        size: Size,
        cwd: Option<PathBuf>,
        skip_cache: bool,
        client_id: Option<ClientId>,
    ) -> Result<(PluginId, ClientId)> {
        self.load_plugin_with_kind(run, tab_index, size, cwd, skip_cache, client_id, false)
    }
    pub fn load_plugin_with_kind(
        &mut self,
        run: &Option<RunPlugin>,
        tab_index: Option<usize>,
        size: Size,
        cwd: Option<PathBuf>,
        skip_cache: bool,
        client_id: Option<ClientId>,
        is_background: bool,
    ) -> Result<(PluginId, ClientId)> {
        self.load_plugin_named(
            run,
            None,
            tab_index,
            size,
            cwd,
            skip_cache,
            client_id,
            is_background,
        )
    }
    /// Loads the plugin `run_plugin_or_alias` names. An alias that names none fails at once:
    /// its pane and error log say which alias, and reports name it.
    pub fn load_plugin_or_alias(
        &mut self,
        run_plugin_or_alias: &RunPluginOrAlias,
        tab_index: Option<usize>,
        size: Size,
        cwd: Option<PathBuf>,
        skip_cache: bool,
        client_id: Option<ClientId>,
        is_background: bool,
    ) -> Result<(PluginId, ClientId)> {
        let run = run_plugin_or_alias.get_run_plugin();
        let unresolved_alias = run.is_none().then(|| run_plugin_or_alias.location_string());
        self.load_plugin_named(
            &run,
            unresolved_alias,
            tab_index,
            size,
            cwd,
            skip_cache,
            client_id,
            is_background,
        )
    }
    fn load_plugin_named(
        &mut self,
        run: &Option<RunPlugin>,
        unresolved_alias: Option<String>,
        tab_index: Option<usize>,
        size: Size,
        cwd: Option<PathBuf>,
        skip_cache: bool,
        client_id: Option<ClientId>,
        is_background: bool,
    ) -> Result<(PluginId, ClientId)> {
        let _err_context = move || format!("failed to load plugin");

        let client_id = client_id
            .and_then(|client_id| {
                // first attempt to use a connected client (because this might be a cli_client that
                // should not get plugins) and only if none is connected, load a "dummy" plugin for
                // the cli client
                let connected_clients = self.connected_clients.lock().unwrap();
                if connected_clients.contains(&client_id) {
                    Some(client_id)
                } else {
                    None
                }
            })
            .or_else(|| {
                // if no client id was provided, try to use the first connected client
                self.connected_clients
                    .lock()
                    .unwrap()
                    .iter()
                    .next()
                    .copied()
            })
            .or(client_id) // if we got here, this is likely a cli client with no other clients
            // connected, or loading a background plugin on app start, we use the provided client id as a dummy to load the
            // plugin anyway
            .with_context(|| {
                "Plugins must have a client id, none was provided and none are connected"
            })?;

        if let Some(run) = run {
            let run = canonical_run_plugin(run);
            if let Some(plugin_config) = PluginConfig::from_run_plugin(&run) {
                if self.module_is_shared(&plugin_config, skip_cache) {
                    return self.load_shared_slot(
                        run,
                        plugin_config,
                        tab_index,
                        size,
                        cwd,
                        skip_cache,
                        client_id,
                        is_background,
                    );
                }
            }
        }

        let plugin_id = self.next_plugin_id;

        match run {
            Some(run) => {
                let plugin = match PluginConfig::from_run_plugin(run) {
                    Some(plugin) => plugin,
                    None => {
                        self.next_plugin_id += 1;
                        let mut loading_indication =
                            LoadingIndication::new(run.location.to_string());
                        handle_plugin_loading_failure(
                            &self.senders,
                            plugin_id,
                            &mut loading_indication,
                            super::error_log::FailureAbout {
                                reason: "Failed to resolve plugin",
                                about: run.location.to_string(),
                            },
                            Some(client_id),
                        );
                        return Ok((plugin_id, client_id));
                    },
                };
                let plugin_name = run.location.to_string();

                self.cached_events_for_pending_plugins
                    .insert(plugin_id, vec![]);
                self.cached_resizes_for_pending_plugins
                    .insert(plugin_id, (size.rows, size.cols));
                self.loading_plugins.insert((plugin_id, run.clone()));

                // Clone for threaded contexts
                let plugin_executor = self.plugin_executor.clone();
                let senders = self.senders.clone();
                let zellij_cwd = cwd.unwrap_or_else(|| self.zellij_cwd.clone());

                // Check if we need to download (async I/O required)
                let needs_download = matches!(plugin.location, RunPluginLocation::Remote(_));

                let mut loading_context = LoadingContext::new(
                    &self,
                    Some(zellij_cwd.clone()),
                    plugin.clone(), // TODO: rename to plugin_config
                    plugin_id,
                    client_id,
                    tab_index,
                    size,
                );

                if needs_download {
                    let downloader = self.downloader.clone();
                    get_tokio_runtime().spawn(async move {
                        let _ = senders.send_to_background_jobs(
                            BackgroundJob::AnimatePluginLoading(plugin_id),
                        );
                        let mut loading_indication = LoadingIndication::new(plugin_name.clone());

                        if let RunPluginLocation::Remote(url) = &plugin.location {
                            let file_name: String = PortableHash::default()
                                .hash128(url.as_bytes())
                                .iter()
                                .map(ToString::to_string)
                                .collect();

                            match downloader.download(url, Some(&file_name)).await {
                                Ok(_) => loading_context
                                    .update_plugin_path(ZELLIJ_CACHE_DIR.join(&file_name)),
                                Err(e) => {
                                    handle_plugin_loading_failure(
                                        &senders,
                                        plugin_id,
                                        &mut loading_indication,
                                        e,
                                        Some(client_id),
                                    );
                                    // Ended as any load is: what waited for
                                    // it goes through, and it leaves the
                                    // loading list, so a later pipe or load
                                    // for it starts afresh.
                                    let _ = senders.send_to_plugin(
                                        PluginInstruction::ApplyCachedEvents {
                                            plugin_ids: vec![plugin_id],
                                            done_receiving_permissions: false,
                                        },
                                    );
                                    return;
                                },
                            }
                        }

                        plugin_executor.execute_plugin_load(
                            plugin_id,
                            move |senders: ThreadSenders,
                                  plugin_map: Arc<Mutex<PluginMap>>,
                                  connected_clients: Arc<Mutex<Vec<ClientId>>>,
                                  plugin_cache: PluginCache,
                                  engine| {
                                let mut plugin_map = plugin_map.lock().unwrap();
                                match PluginLoader::new(
                                    skip_cache,
                                    loading_context,
                                    senders.clone(),
                                    engine.clone(),
                                    plugin_cache.clone(),
                                    &mut plugin_map,
                                    connected_clients.clone(),
                                )
                                .start_plugin()
                                {
                                    Ok(_) => {
                                        let plugin_list = plugin_map.list_plugins();
                                        handle_plugin_successful_loading(
                                            &senders,
                                            plugin_id,
                                            plugin_list,
                                        );
                                    },
                                    Err(e) => handle_plugin_loading_failure(
                                        &senders,
                                        plugin_id,
                                        &mut loading_indication,
                                        e,
                                        Some(client_id),
                                    ),
                                }

                                let _ =
                                    senders.send_to_plugin(PluginInstruction::ApplyCachedEvents {
                                        plugin_ids: vec![plugin_id],
                                        done_receiving_permissions: false,
                                    });
                            },
                        );
                    });
                } else {
                    let _ = senders
                        .send_to_background_jobs(BackgroundJob::AnimatePluginLoading(plugin_id));
                    let mut loading_indication = LoadingIndication::new(plugin_name.clone());

                    self.plugin_executor.execute_plugin_load(
                        plugin_id,
                        move |senders,
                              plugin_map,
                              connected_clients,
                              plugin_cache: PluginCache,
                              engine: Engine| {
                            let mut plugin_map = plugin_map.lock().unwrap();
                            match PluginLoader::new(
                                skip_cache,
                                loading_context,
                                senders.clone(),
                                engine.clone(),
                                plugin_cache.clone(),
                                &mut plugin_map,
                                connected_clients.clone(),
                            )
                            .start_plugin()
                            {
                                Ok(_) => {
                                    let plugin_list = plugin_map.list_plugins();
                                    handle_plugin_successful_loading(
                                        &senders,
                                        plugin_id,
                                        plugin_list,
                                    );
                                },
                                Err(e) => handle_plugin_loading_failure(
                                    &senders,
                                    plugin_id,
                                    &mut loading_indication,
                                    e,
                                    Some(client_id),
                                ),
                            }

                            let _ = senders.send_to_plugin(PluginInstruction::ApplyCachedEvents {
                                plugin_ids: vec![plugin_id],
                                done_receiving_permissions: false,
                            });
                        },
                    );
                }

                self.next_plugin_id += 1;
            },
            None => {
                self.next_plugin_id += 1;
                let mut loading_indication = LoadingIndication::new(format!("{}", plugin_id));
                match unresolved_alias {
                    Some(alias) => {
                        self.unresolved_aliases.insert(plugin_id, alias.clone());
                        handle_plugin_loading_failure(
                            &self.senders,
                            plugin_id,
                            &mut loading_indication,
                            super::error_log::UnresolvedAlias(alias),
                            None,
                        );
                    },
                    None => handle_plugin_loading_failure(
                        &self.senders,
                        plugin_id,
                        &mut loading_indication,
                        "Failed to resolve plugin alias",
                        None,
                    ),
                }
            },
        }
        Ok((plugin_id, client_id))
    }
    /// The events and size kept for a plugin while it loads, dropped once
    /// its pane closed: nothing would get them. Kept, they would keep the
    /// plugin's instances for other clients from hearing events, and have
    /// every action converted for a replay that never comes.
    pub fn forget_pending_events(&mut self, plugin_id: PluginId) {
        self.cached_events_for_pending_plugins.remove(&plugin_id);
        self.cached_resizes_for_pending_plugins.remove(&plugin_id);
    }
    /// A load that failed, reported before the `ApplyCachedEvents` that ends
    /// it as any load. Its location is kept for its error log, once it's off
    /// the loading list with no instance to name it, and a CLI pipe left
    /// waiting on a client with no instance to answer it is released. The
    /// rest is the load's end: what waited for it goes to the plugin's
    /// instances in the plugin map, such as the previous one of a reload,
    /// the plugin's for other clients, or one whose own `load` trapped (the
    /// loader adds it before calling `load`, and Zellij keeps a crashed
    /// instance until its pane closes or it's reloaded); unless it waits on
    /// a permission answer, which ends it instead. A later pipe or load for
    /// its location starts afresh if no instance of it remains.
    pub fn load_failed(&mut self, plugin_id: PluginId) {
        if let Some(run_plugin) = self.run_plugin_of_loading_plugin_id(plugin_id).cloned() {
            self.failed_loads.insert(plugin_id, run_plugin);
        }
        self.release_pipes_of_failed_load(plugin_id);
    }
    /// A reload queued for `run_plugin` while `pid` loaded it, once `pid`'s
    /// pane closed. Another plugin of the same location and configuration
    /// still loading takes it when its load ends. Otherwise it's taken now:
    /// it goes to those that run, and nothing is left for the next one
    /// loaded, which would be reloaded as soon as it loaded.
    fn drop_reloads_queued_for(&mut self, pid: PluginId, run_plugin: &RunPlugin) {
        let still_loading = self
            .loading_plugins
            .iter()
            .any(|(id, loading)| *id != pid && same_plugin(loading, run_plugin));
        if still_loading || !self.take_queued_reload(run_plugin) {
            return;
        }
        let survivors: BTreeSet<PluginId> = self
            .all_plugin_ids_for_plugin_location(&run_plugin.location, &run_plugin.configuration)
            .unwrap_or_default()
            .into_iter()
            .filter(|id| *id != pid)
            .collect();
        for survivor in survivors {
            self.reload_plugin_with_id(survivor).non_fatal();
        }
    }
    /// Takes the reload queued for `run_plugin`'s location and
    /// configuration, if any.
    fn take_queued_reload(&mut self, run_plugin: &RunPlugin) -> bool {
        let queued = self.pending_plugin_reloads.len();
        self.pending_plugin_reloads
            .retain(|pending| !same_plugin(pending, run_plugin));
        self.pending_plugin_reloads.len() != queued
    }
    /// A CLI pipe waiting on a failed load, for a client with no instance of
    /// the plugin to answer it.
    fn release_pipes_of_failed_load(&mut self, plugin_id: PluginId) {
        let running_for = self.clients_with_instance_of(plugin_id);
        self.release_unanswerable_cli_pipes(plugin_id, &running_for);
    }
    fn clients_with_instance_of(&self, plugin_id: PluginId) -> HashSet<ClientId> {
        self.plugin_map
            .lock()
            .unwrap()
            .all_plugin_ids()
            .into_iter()
            .filter(|(running_plugin_id, _)| *running_plugin_id == plugin_id)
            .map(|(_, client_id)| client_id)
            .collect()
    }
    /// Whether `plugin_id` failed before any load of it began, as a
    /// `zellij:` built-in that doesn't exist: no load runs, no instance is
    /// there, and nothing will answer what's sent to it.
    pub fn load_never_began(&self, plugin_id: PluginId) -> bool {
        !self.shared_slot_owner.contains_key(&plugin_id)
            && self.run_plugin_of_loading_plugin_id(plugin_id).is_none()
            && self.clients_with_instance_of(plugin_id).is_empty()
    }
    /// Releases the CLI pipes waiting on `plugin_id` that no instance among
    /// `answering` can answer, as its load fails or ends, or its pane
    /// closes: nothing will.
    ///
    /// - Those registered for it as being processed, for clients with no
    ///   instance (attached or gone since), or for any client if it has
    ///   none, cached or not (a
    ///   popup's pipe isn't). They're released through that bookkeeping, so
    ///   a pipe still processed elsewhere, as by its instances that do
    ///   exist, waits for them.
    /// - Those whose messages wait in its cache, while it loads, for a
    ///   client with no instance, or for any instance when there's none:
    ///   those messages leave the cache. One registered for no client, as in
    ///   a session with none attached, is released directly.
    fn release_unanswerable_cli_pipes(
        &mut self,
        plugin_id: PluginId,
        answering: &HashSet<ClientId>,
    ) {
        let answered = |target: &Option<ClientId>| match target {
            Some(client_id) => answering.contains(client_id),
            None => !answering.is_empty(),
        };
        let mut unanswerable: Vec<(String, Option<ClientId>)> = vec![];
        if let Some(cached) = self.cached_events_for_pending_plugins.get_mut(&plugin_id) {
            cached.retain(|waiting| match waiting {
                EventOrPipeMessage::PipeMessage(pipe_message, target) => {
                    match &pipe_message.source {
                        PipeSource::Cli(pipe_id) if !answered(target) => {
                            unanswerable.push((pipe_id.clone(), *target));
                            false
                        },
                        _ => true,
                    }
                },
                EventOrPipeMessage::Event(..) => true,
            });
        }
        let mut releases = if answering.is_empty() {
            self.pending_pipes.unload_plugin(&plugin_id)
        } else {
            // Clients that have left included: their registrations stay,
            // with no instance of theirs to clear them.
            self.pending_pipes
                .unload_plugin_clients_other_than(&plugin_id, answering)
        };
        for (pipe_id, target) in unanswerable {
            if self.pending_pipes.is_finished(&pipe_id)
                || releases.iter().any(|release| release.pipe_id == pipe_id)
            {
                continue;
            }
            if self.pending_pipes.is_pending(&pipe_id) {
                if let Some(client_id) = target {
                    releases.extend(
                        self.pending_pipes
                            .unload_plugin_client(&plugin_id, &client_id),
                    );
                }
            } else {
                releases.push(PipeRelease {
                    pipe_id,
                    exit_code: None,
                });
            }
        }
        self.send_pipe_releases(releases);
    }
    pub fn unload_plugin(&mut self, pid: PluginId) -> Result<()> {
        info!("Bye from plugin {}", &pid);
        self.plugin_errors.forget(pid);
        self.unresolved_aliases.remove(&pid);
        self.failed_loads.remove(&pid);
        let _ = self
            .senders
            .send_to_screen(ScreenInstruction::ClearLiveViewsOfPlugin(pid));
        if self.shared_slot_owner.contains_key(&pid) {
            self.unload_shared_slot(pid);
            return Ok(());
        }
        if let Some(run_plugin) = self.run_plugin_of_loading_plugin_id(pid).cloned() {
            self.loading_plugins
                .retain(|(loading_plugin_id, _)| *loading_plugin_id != pid);
            self.plugins_to_unload_once_loaded.insert(pid);
            // Unloaded as soon as it loads, if it ever does: what waited for
            // it goes, and CLI pipes among it are released.
            self.release_unanswerable_cli_pipes(pid, &HashSet::new());
            self.forget_pending_events(pid);
            self.drop_reloads_queued_for(pid, &run_plugin);
        }

        // Remove from plugin_map on main thread
        let plugins_to_cleanup: Vec<_> = {
            let mut plugin_map = self.plugin_map.lock().unwrap();
            plugin_map.remove_plugins(pid).into_iter().collect()
        };

        // Schedule cleanup on each plugin's pinned thread
        for ((plugin_id, client_id), (running_plugin, subscriptions, workers)) in plugins_to_cleanup
        {
            // Clear key intercepts if needed (on main thread is OK)
            if running_plugin.lock().unwrap().intercepting_key_presses() {
                let _ = self
                    .senders
                    .send_to_screen(ScreenInstruction::ClearKeyPressesIntercepts(client_id));
            }
            // Clear any regex highlights this plugin registered across all panes
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::ClearAllPluginHighlights(plugin_id));

            // Send worker exit messages
            for (_worker_name, worker_sender) in workers {
                drop(worker_sender.send(MessageToWorker::Exit));
            }

            self.plugin_executor.execute_plugin_unload(
                plugin_id,
                move |senders, _plugin_map, _connected_clients, _plugin_cache, _engine| {
                    let subscriptions_guard = subscriptions.lock().unwrap();
                    let needs_before_close = subscriptions_guard.contains(&EventType::BeforeClose);
                    drop(subscriptions_guard); // Release lock before calling plugin

                    if needs_before_close {
                        let mut rp = running_plugin.lock().unwrap();
                        match apply_before_close_event_to_plugin(
                            plugin_id,
                            client_id,
                            &mut rp,
                            senders.clone(),
                        ) {
                            Ok(()) => {},
                            Err(e) => {
                                log::error!("{:?}", e);
                                let stringified_error = format!("{:?}", e).replace("\n", "\n\r");
                                handle_plugin_crash(
                                    plugin_id,
                                    stringified_error,
                                    senders.clone(),
                                    took_reported_panic(&rp),
                                );
                            },
                        }
                        let cache_dir = rp.store.data().plugin_own_data_dir.clone();
                        drop(rp); // Release lock before filesystem operation
                        if let Err(e) = std::fs::remove_dir_all(&cache_dir) {
                            log::error!("Failed to remove cache dir for plugin: {:?}", e);
                        }
                    } else {
                        let cache_dir = running_plugin
                            .lock()
                            .unwrap()
                            .store
                            .data()
                            .plugin_own_data_dir
                            .clone();
                        if let Err(e) = std::fs::remove_dir_all(&cache_dir) {
                            log::error!("Failed to remove cache dir for plugin: {:?}", e);
                        }
                    }

                    drop(running_plugin);
                    drop(subscriptions);
                },
            );
        }

        // Main thread cleanup
        self.cached_plugin_map.clear();
        let pipes_to_release = self.pending_pipes.unload_plugin(&pid);
        self.send_pipe_releases(pipes_to_release);
        self.forget_pipe_popups_of_plugin(pid);
        let _ = self
            .senders
            .send_to_background_jobs(BackgroundJob::SessionSuggestions(
                crate::session_suggestions::SessionSuggestionsJob::Unsubscribe { plugin_id: pid },
            ));
        let prompt_actions = self.prompt_requests.plugin_unloaded(pid);
        self.apply_prompt_actions(prompt_actions);
        self.settings_entries_changed(|entries| entries.plugin_unloaded(pid));
        let plugin_list = self.plugin_map.lock().unwrap().list_plugins();
        let _ = self
            .senders
            .send_to_background_jobs(BackgroundJob::ReportPluginList(plugin_list));

        Ok(())
    }
    pub fn reload_plugin_with_id(&mut self, plugin_id: u32) -> Result<()> {
        let _ = self
            .senders
            .send_to_screen(ScreenInstruction::ClearLiveViewsOfPlugin(plugin_id));
        let prompt_actions = self.prompt_requests.caller_reloaded(plugin_id);
        self.apply_prompt_actions(prompt_actions);
        // the reloaded plugin registers again if it still wants an entry
        self.unregister_settings_entry(plugin_id);
        if let Some(instance_id) = self.shared_instance_of(plugin_id) {
            self.reload_shared_instance(instance_id);
            return Ok(());
        }
        let Some(run_plugin) = self.run_plugin_of_plugin_id(plugin_id).map(|r| r.clone()) else {
            log::error!("Failed to find plugin with id: {}", plugin_id);
            return Ok(());
        };
        // What the reload needs, before it marks the plugin loading: one
        // that can't start must not leave it loading for good, with what
        // comes for it waiting on a load that never ends.
        let Some(first_client_id) = self.get_first_client_id() else {
            log::error!("No connected clients, cannot reload plugin.");
            return Ok(());
        };
        let Some(plugin_config) = self.plugin_config_of_plugin_id(plugin_id) else {
            log::error!("Could not find running plugin with id: {}", plugin_id);
            return Ok(());
        };
        let Some(size) = self.size_of_plugin_id(plugin_id) else {
            log::error!(
                "Could not find size of running plugin with id: {}",
                plugin_id
            );
            return Ok(());
        };

        let (rows, columns) = size;
        self.cached_events_for_pending_plugins
            .insert(plugin_id, vec![]);
        self.cached_resizes_for_pending_plugins
            .insert(plugin_id, (rows, columns));

        let mut loading_indication = LoadingIndication::new(run_plugin.location.to_string());
        self.start_plugin_loading_indication(&[plugin_id], &loading_indication);
        self.loading_plugins.insert((plugin_id, run_plugin.clone()));

        let plugin_executor = self.plugin_executor.clone();

        let tab_index = self.tab_index_of_plugin_id(plugin_id);
        let size = Size {
            rows: size.0,
            cols: size.1,
        };

        let cwd = self.cwd_of_plugin_id(plugin_id);

        let loading_context = LoadingContext::new(
            &self,
            cwd,
            plugin_config,
            plugin_id,
            first_client_id,
            tab_index,
            size,
        );

        plugin_executor.execute_for_plugin(
            plugin_id,
            move |senders, plugin_map, connected_clients, plugin_cache, engine| {
                let skip_cache = true; // we want to explicitly reload the plugin
                let mut plugin_map = plugin_map.lock().unwrap();
                match PluginLoader::new(
                    skip_cache,
                    loading_context,
                    senders.clone(),
                    engine.clone(),
                    plugin_cache.clone(),
                    &mut plugin_map,
                    connected_clients.clone(),
                )
                .start_plugin()
                {
                    Ok(_) => {
                        let plugin_list = plugin_map.list_plugins();
                        handle_plugin_successful_loading(&senders, plugin_id, plugin_list);
                    },
                    Err(e) => handle_plugin_loading_failure(
                        &senders,
                        plugin_id,
                        &mut loading_indication,
                        e,
                        Some(first_client_id),
                    ),
                }
                let _ = senders.send_to_plugin(PluginInstruction::ApplyCachedEvents {
                    plugin_ids: vec![plugin_id],
                    done_receiving_permissions: false,
                });
            },
        );
        Ok(())
    }
    pub fn reload_plugin(&mut self, run_plugin: &RunPlugin) -> Result<()> {
        let canonical = canonical_run_plugin(run_plugin);
        if let Some(plugin_config) = PluginConfig::from_run_plugin(&canonical) {
            if self.module_is_shared(&plugin_config, false) {
                let instance_ids = self.shared_instances_matching(&canonical);
                if instance_ids.is_empty() {
                    return Err(ZellijError::PluginDoesNotExist)
                        .with_context(|| format!("failed to reload {}", canonical.location));
                }
                for instance_id in instance_ids {
                    self.reload_shared_instance(instance_id);
                }
                return Ok(());
            }
        }
        // Queued for when the load of the same plugin ends: another
        // configuration's load is no reason to wait.
        if self.plugin_is_currently_being_loaded(run_plugin) {
            self.pending_plugin_reloads.insert(run_plugin.clone());
            return Ok(());
        }

        let plugin_ids = self
            .all_plugin_ids_for_plugin_location(&run_plugin.location, &run_plugin.configuration)?;
        for plugin_id in &plugin_ids {
            self.reload_plugin_with_id(*plugin_id)?;
        }
        Ok(())
    }
    pub fn add_client(&mut self, client_id: ClientId) -> Result<()> {
        if self.client_is_connected(&client_id) {
            return Ok(());
        }

        let new_plugins: HashSet<PluginId> = {
            let plugin_map = self.plugin_map.lock().unwrap();
            self.connected_clients.lock().unwrap().push(client_id);
            plugin_map.plugin_ids().into_iter().collect()
        };
        self.add_client_to_shared_instances(client_id);
        for plugin_id in new_plugins {
            if self.shared_slot_owner.contains_key(&plugin_id) {
                continue;
            }
            if self
                .plugin_map
                .lock()
                .unwrap()
                .contains(plugin_id, client_id)
            {
                continue;
            }
            let Some(run_plugin) = self.run_plugin_of_plugin_id(plugin_id).map(|r| r.clone())
            else {
                log::error!("Failed to find plugin with id: {}", plugin_id);
                return Ok(());
            };

            let (rows, columns) = self.size_of_plugin_id(plugin_id).unwrap_or((0, 0));
            self.cached_events_for_pending_plugins
                .insert(plugin_id, vec![]);
            self.cached_resizes_for_pending_plugins
                .insert(plugin_id, (rows, columns));

            let loading_indication = LoadingIndication::new(run_plugin.location.to_string());
            self.start_plugin_loading_indication_for_client(
                plugin_id,
                client_id,
                &loading_indication,
            );
            self.loading_plugins.insert((plugin_id, run_plugin.clone()));

            let plugin_executor = self.plugin_executor.clone();

            let Some(plugin_config) = self.plugin_config_of_plugin_id(plugin_id) else {
                log::error!("Could not find running plugin with id: {}", plugin_id);
                return Ok(());
            };
            let tab_index = self.tab_index_of_plugin_id(plugin_id);
            let Some(size) = self.size_of_plugin_id(plugin_id) else {
                log::error!(
                    "Could not find size of running plugin with id: {}",
                    plugin_id
                );
                return Ok(());
            };
            let size = Size {
                rows: size.0,
                cols: size.1,
            };

            let cwd = self.cwd_of_plugin_id(plugin_id);

            let loading_context = LoadingContext::new(
                &self,
                cwd,
                plugin_config,
                plugin_id,
                client_id,
                tab_index,
                size,
            );

            plugin_executor.execute_for_plugin(
                plugin_id,
                move |senders, plugin_map, connected_clients, plugin_cache, engine| {
                    let skip_cache = false;
                    let mut plugin_map = plugin_map.lock().unwrap();
                    match PluginLoader::new(
                        skip_cache,
                        loading_context,
                        senders.clone(),
                        engine.clone(),
                        plugin_cache.clone(),
                        &mut plugin_map,
                        connected_clients.clone(),
                    )
                    .without_connected_clients()
                    .start_plugin()
                    {
                        Ok(_) => {
                            let _ = senders
                                .send_to_screen(ScreenInstruction::RequestStateUpdateForPlugins);
                            let _ = senders.send_to_background_jobs(
                                BackgroundJob::StopPluginLoadingAnimation(plugin_id),
                            );
                            let _ = senders.send_to_plugin(PluginInstruction::ApplyCachedEvents {
                                plugin_ids: vec![plugin_id],
                                done_receiving_permissions: false,
                            });
                        },
                        Err(e) => {
                            log::error!("Failed to load plugin for new client: {}", e);
                            // Its log, as any failed load's; then it ends as
                            // any load does.
                            super::error_log::report(
                                &senders,
                                plugin_id,
                                zellij_utils::diagnostics::PluginErrorKind::LoadFailed,
                                None,
                                None,
                                super::error_log::Message::new(
                                    &super::error_log::LoadFailure::redacted_reason(&e),
                                    &format!("{e:?}"),
                                ),
                            );
                            let _ = senders.send_to_plugin(PluginInstruction::ApplyCachedEvents {
                                plugin_ids: vec![plugin_id],
                                done_receiving_permissions: false,
                            });
                        },
                    }
                },
            )
        }
        Ok(())
    }
    pub fn resize_plugin(
        &mut self,
        pid: PluginId,
        new_columns: usize,
        new_rows: usize,
        shutdown_sender: Sender<()>,
    ) -> Result<()> {
        let err_context = move || format!("failed to resize plugin {pid}");

        self.plugin_map
            .lock()
            .unwrap()
            .set_size(pid, new_rows, new_columns);
        if let Some(instance_id) = self.shared_slot_owner.get(&pid).copied() {
            let _s = shutdown_sender.clone();
            self.plugin_executor.execute_for_plugin(
                instance_id,
                move |senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                    let _s = _s;
                    resize_job(senders, plugin_map, instance_id, pid, new_rows, new_columns);
                },
            );
            return Ok(());
        }

        let plugins_to_resize: Vec<(PluginId, ClientId, Arc<Mutex<RunningPlugin>>)> = self
            .plugin_map
            .lock()
            .unwrap()
            .running_plugins()
            .iter()
            .cloned()
            .filter(|(plugin_id, _client_id, _running_plugin)| {
                !self
                    .cached_resizes_for_pending_plugins
                    .contains_key(&plugin_id)
            })
            .collect();
        for (plugin_id, client_id, running_plugin) in plugins_to_resize {
            if plugin_id == pid {
                let event_id = running_plugin
                    .lock()
                    .unwrap()
                    .next_event_id(AtomicEvent::Resize);
                // Execute directly on pinned thread (no async I/O needed for resize/render)
                self.plugin_executor.execute_for_plugin(plugin_id, {
                    // let senders = self.senders.clone();
                    let running_plugin = running_plugin.clone();
                    let _s = shutdown_sender.clone();
                    move |senders, _plugin_map, _connected_clients, _plugin_cache, _engine| {
                        let mut running_plugin = running_plugin.lock().unwrap();
                        let _s = _s; // guard to allow the task to complete before cleanup/shutdown
                        if running_plugin.apply_event_id(AtomicEvent::Resize, event_id) {
                            let old_rows = running_plugin.rows;
                            let old_columns = running_plugin.columns;
                            running_plugin.rows = new_rows;
                            running_plugin.columns = new_columns;

                            // in the below conditional, we check if event_id == 0 so that we'll
                            // make sure to always render on the first resize event
                            if old_rows != new_rows || old_columns != new_columns || event_id == 0 {
                                let rendered_bytes = running_plugin
                                    .instance
                                    .clone()
                                    .get_typed_func::<(i32, i32), ()>(
                                        &mut running_plugin.store,
                                        "render",
                                    )
                                    .and_then(|render| {
                                        render.call(
                                            &mut running_plugin.store,
                                            (new_rows as i32, new_columns as i32),
                                        )
                                    })
                                    .map_err(|e| anyhow!(e))
                                    .and_then(|_| {
                                        wasi_read_string(running_plugin.store.data())
                                            .map_err(|e| anyhow!(e))
                                    })
                                    .with_context(err_context);
                                match rendered_bytes {
                                    Ok(rendered_bytes) => {
                                        let plugin_render_asset = PluginRenderAsset::new(
                                            plugin_id,
                                            client_id,
                                            rendered_bytes.as_bytes().to_vec(),
                                        )
                                        .rendered_at(new_rows, new_columns);
                                        senders
                                            .send_to_screen(ScreenInstruction::PluginBytes(vec![
                                                plugin_render_asset,
                                            ]))
                                            .unwrap();
                                    },
                                    Err(e) => {
                                        log::error!("{}", e);
                                        let message = format!("{:?}", e).replace("\n", "\n\r");
                                        handle_plugin_crash(
                                            plugin_id,
                                            message,
                                            senders.clone(),
                                            took_reported_panic(&running_plugin),
                                        );
                                    },
                                }
                            }
                        }
                    }
                });
            }
        }
        for (plugin_id, current_size) in self.cached_resizes_for_pending_plugins.iter_mut() {
            if *plugin_id == pid {
                current_size.0 = new_rows;
                current_size.1 = new_columns;
            }
        }
        Ok(())
    }
    pub fn update_plugins(
        &mut self,
        mut updates: Vec<(Option<PluginId>, Option<ClientId>, Event)>,
        shutdown_sender: Sender<()>,
    ) -> Result<()> {
        for (plugin_id, client_id, event) in updates.iter() {
            if plugin_id.is_none() && client_id.is_none() {
                if let Event::HostTerminalThemeChanged(mode) = event {
                    self.last_host_terminal_theme_mode = Some(*mode);
                }
            }
        }
        self.fill_in_current_session_plugins(&mut updates);
        updates = self.dispatch_shared_updates(updates, shutdown_sender.clone());
        let plugins_to_update: Vec<(
            PluginId,
            ClientId,
            Arc<Mutex<RunningPlugin>>,
            Arc<Mutex<Subscriptions>>,
        )> = self
            .plugin_map
            .lock()
            .unwrap()
            .running_plugins_and_subscriptions()
            .iter()
            .cloned()
            .filter(|(plugin_id, _client_id, _running_plugin, _subscriptions)| {
                !&self
                    .cached_events_for_pending_plugins
                    .contains_key(&plugin_id)
            })
            .collect();

        // Execute each plugin update on its respective pinned thread
        let plugin_executor = self.plugin_executor.clone();
        // let senders = self.senders.clone();
        for (pid, cid, event) in updates.clone().into_iter() {
            for (plugin_id, client_id, running_plugin, subscriptions) in &plugins_to_update {
                let subs = subscriptions.lock().unwrap().clone();
                // FIXME: This is very janky... Maybe I should write my own macro for Event -> EventType?
                if let Ok(event_type) = subscription_event_type(&event) {
                    if (subs.contains(&event_type)
                        || event_type == EventType::PermissionRequestResult)
                        && Self::message_is_directed_at_plugin(pid, cid, plugin_id, client_id)
                    {
                        let hover_generation = if is_hover(&event) {
                            Some(
                                self.latest_hovers
                                    .lock()
                                    .unwrap()
                                    .queue(*plugin_id, *client_id),
                            )
                        } else {
                            None
                        };
                        let latest_hovers = self.latest_hovers.clone();
                        // Execute directly on pinned thread (no async I/O needed for event processing)
                        plugin_executor.execute_for_plugin(*plugin_id, {
                            let plugin_id = *plugin_id;
                            let client_id = *client_id;
                            let running_plugin = running_plugin.clone();
                            let event = event.clone();
                            let _s = shutdown_sender.clone();
                            let plugin_subs = subs.clone();
                            move |senders,
                                  _plugin_map,
                                  _connected_clients,
                                  _plugin_cache,
                                  _engine| {
                                let _s = _s; // guard to allow the task to complete before cleanup/shutdown
                                if let Some(generation) = hover_generation {
                                    let superseded = latest_hovers
                                        .lock()
                                        .unwrap()
                                        .is_superseded(plugin_id, client_id, generation);
                                    if superseded {
                                        return;
                                    }
                                }
                                let mut running_plugin = running_plugin.lock().unwrap();
                                let mut plugin_render_assets = vec![];
                                match apply_event_to_plugin(
                                    plugin_id,
                                    client_id,
                                    &mut running_plugin,
                                    &event,
                                    &mut plugin_render_assets,
                                    senders.clone(),
                                    &plugin_subs,
                                ) {
                                    Ok(true) => {
                                        let _ = senders.send_to_screen(
                                            ScreenInstruction::PluginBytes(plugin_render_assets),
                                        );
                                    },
                                    Ok(false) => {},
                                    Err(e) => {
                                        log::error!("{:?}", e);

                                        // https://stackoverflow.com/questions/66450942/in-rust-is-there-a-way-to-make-literal-newlines-in-r-using-windows-c
                                        let stringified_error =
                                            format!("{:?}", e).replace("\n", "\n\r");

                                        handle_plugin_crash(
                                            plugin_id,
                                            stringified_error,
                                            senders.clone(),
                                            took_reported_panic(&running_plugin),
                                        );
                                    },
                                }
                            }
                        });
                    }
                }
            }
        }

        // loop once more to update the cached events for the pending plugins (probably currently
        // being loaded, we'll send them these events when they load)
        for (pid, cid, event) in updates.drain(..) {
            if self.cached_events_for_pending_plugins.is_empty() {
                break;
            }
            if !kept_for_replay(&event) {
                continue;
            }
            for (plugin_id, cached_events) in self.cached_events_for_pending_plugins.iter_mut() {
                if pid.is_none() || pid.as_ref() == Some(plugin_id) {
                    cached_events.push(EventOrPipeMessage::Event(event.clone(), cid));
                }
            }
        }
        Ok(())
    }
    // The screen reports the current session without its plugins, because only this thread
    // knows which plugins are running.
    fn fill_in_current_session_plugins(
        &self,
        updates: &mut [(Option<PluginId>, Option<ClientId>, Event)],
    ) {
        let mut plugin_list = None;
        for (_plugin_id, _client_id, event) in updates.iter_mut() {
            if let Event::SessionUpdate(sessions, _resurrectable_sessions) = event {
                let plugin_list = plugin_list
                    .get_or_insert_with(|| self.plugin_map.lock().unwrap().list_plugins());
                for session in sessions.iter_mut().filter(|s| s.is_current_session) {
                    session.populate_plugin_list(plugin_list.clone());
                }
            }
        }
    }
    /// Whether diagnostics leave out what plugins pass to their commands
    /// (`redact_diagnostics`).
    pub fn redacts_diagnostics(&self) -> bool {
        self.api_trace.redacts()
    }
    /// From the configuration, at startup and when a client changes it.
    /// Error logs and plugin locations follow it in every report made
    /// after; trace records, in those recorded after, and those waiting
    /// are dropped when it comes on.
    pub fn set_redacting_diagnostics(&self, redact: bool) {
        self.api_trace.set_redacting(redact);
    }
    /// The plugin thread's share of a diagnostics report: the Plugins and
    /// PluginErrors sections, and the process and plugin totals of the
    /// Memory section.
    pub fn fill_diagnostics(&self, report: &mut DiagnosticsReport) {
        // Read once, so the whole report follows one policy and says which.
        let redact = self.redacts_diagnostics();
        report.redacted = redact;
        let wants_plugins = report.sections.contains(&DiagnosticsSection::Plugins);
        let wants_errors = report.sections.contains(&DiagnosticsSection::PluginErrors);
        if !wants_plugins && !wants_errors && report.memory.is_none() {
            return;
        }
        let (listed, linear_memory) = {
            let mut plugin_map = self.plugin_map.lock().unwrap();
            let listed = if wants_plugins || wants_errors {
                plugin_map.list_plugins()
            } else {
                BTreeMap::new()
            };
            (listed, plugin_map.linear_memory_by_plugin())
        };
        if let Some(memory) = report.memory.as_mut() {
            memory.process_rss_bytes = self.process_rss.bytes();
            memory.plugin_linear_memory_bytes = linear_memory
                .values()
                .map(|plugin| plugin.total_bytes)
                .sum();
        }
        if !wants_plugins && !wants_errors {
            return;
        }
        let identities = self.diagnostics_identities(listed, redact);
        if wants_errors {
            let cap = report.error_records_per_plugin;
            report.plugin_errors = self
                .plugin_errors
                .logs(redact)
                .map(|(plugin_id, total, mut records)| {
                    // The latest ones, as the request asked.
                    if let Some(cap) = cap {
                        let older = records.len().saturating_sub(cap as usize);
                        records.drain(..older);
                    }
                    (plugin_id, total, records)
                })
                .map(|(plugin_id, total, records)| PluginErrorLog {
                    plugin_id,
                    location: identities
                        .get(&plugin_id)
                        .map(|identity| identity.location.clone())
                        .or_else(|| self.location_of_loading_plugin(plugin_id, redact))
                        .unwrap_or_default(),
                    total,
                    records,
                })
                .collect();
        }
        if wants_plugins {
            let executor_threads = self.plugin_executor.diagnostics();
            report.plugins = crate::diagnostics::collect_plugins(
                identities,
                &linear_memory,
                &executor_threads,
                LINEAR_MEMORY_LIMIT_BYTES as u64,
            );
            report.plugin_executor_threads = executor_threads;
        }
    }
    /// Who each plugin is, for diagnostics. A shared plugin's slots are
    /// listed as plugins of their own; they are folded into their instance.
    fn diagnostics_identities(
        &self,
        listed: BTreeMap<PluginId, RunPlugin>,
        redact: bool,
    ) -> BTreeMap<PluginId, crate::diagnostics::PluginIdentity> {
        let mut identities: BTreeMap<PluginId, crate::diagnostics::PluginIdentity> = listed
            .into_iter()
            .filter(|(plugin_id, _)| !self.shared_slot_owner.contains_key(plugin_id))
            .map(|(plugin_id, run_plugin)| {
                let identity = crate::diagnostics::PluginIdentity {
                    location: crate::diagnostics::location_for_report(&run_plugin.location, redact),
                    shared_slots: None,
                };
                (plugin_id, identity)
            })
            .collect();
        for (instance_id, info) in &self.shared_instances {
            let identity = crate::diagnostics::PluginIdentity {
                location: crate::diagnostics::location_for_report(
                    &info.loading_context.plugin_config.location,
                    redact,
                ),
                shared_slots: Some(info.slots.iter().copied().collect()),
            };
            identities.insert(*instance_id, identity);
        }
        identities
    }
    /// Turns the API trace on while some plugin may read it and subscribes
    /// to it, and off when none does. Readers that unloaded or unsubscribed
    /// since are dropped first.
    pub fn refresh_api_trace(&mut self) {
        {
            let plugin_map = self.plugin_map.lock().unwrap();
            self.api_trace.retain_readers(|reader| {
                plugin_map.subscribes_to(reader, EventType::PluginApiTrace)
            });
        }
        let reading = !self.api_trace.readers().is_empty();
        if self.api_trace.set_active(reading) && reading {
            self.api_trace.start_flusher(self.senders.clone());
        }
    }
    /// Sends the trace records waiting to the trace's readers. Recounts them
    /// first: a reader that unloaded (shared plugins unload on an executor
    /// thread) turns the trace off within one flush.
    ///
    /// Every flush empties the trace's buffer. A reader still working through
    /// its previous batch, or whose plugin is still loading, misses this one,
    /// and its next batch counts what it missed as dropped: a stalled reader
    /// holds nobody else back, and nothing piles up for it.
    pub fn flush_api_trace(&mut self, shutdown_sender: Sender<()>) -> Result<()> {
        self.refresh_api_trace();
        // One snapshot says both whose records stay out and who gets them.
        let readers = self.api_trace.readers();
        let excluded: BTreeSet<PluginId> =
            readers.iter().map(|(plugin_id, _)| *plugin_id).collect();
        let Some(batch) = self.api_trace.take_batch(&excluded) else {
            return Ok(());
        };
        let mut updates = vec![];
        let mut deliveries = vec![];
        for reader in readers {
            let (plugin_id, client_id) = reader;
            // Its events are cached for when it loads, but a trace batch
            // isn't: it would be stale by then.
            if self
                .cached_events_for_pending_plugins
                .contains_key(&plugin_id)
            {
                self.api_trace.miss(reader, &batch);
                continue;
            }
            let Some((batch, delivery)) = self.api_trace.batch_for(reader, &batch) else {
                continue;
            };
            updates.push((Some(plugin_id), client_id, Event::PluginApiTrace(batch)));
            deliveries.push((plugin_id, delivery));
        }
        if updates.is_empty() {
            // Every reader missed it.
            return Ok(());
        }
        self.update_plugins(updates, shutdown_sender)?;
        // A plugin's executor runs its jobs in order: when this one runs, the
        // reader is past the batch. Dropped unrun (the plugin unloaded, or
        // its executor is gone), it lets the reader's next batch go all the
        // same.
        for (plugin_id, delivery) in deliveries {
            let executor_plugin_id = self.shared_instance_of(plugin_id).unwrap_or(plugin_id);
            self.plugin_executor.execute_for_plugin(
                executor_plugin_id,
                move |_senders, _plugin_map, _connected_clients, _plugin_cache, _engine| {
                    drop(delivery);
                },
            );
        }
        Ok(())
    }
    /// Errors a plugin ran into, from whichever thread hit them, and how
    /// many never made it here. A slot of a shared plugin is recorded under
    /// its instance; errors that arrive after their plugin unloaded are
    /// dropped.
    pub fn record_plugin_errors(
        &mut self,
        plugin_id: PluginId,
        arrivals: super::error_log::Arrivals,
    ) {
        let plugin_id = self
            .shared_slot_owner
            .get(&plugin_id)
            .copied()
            .unwrap_or(plugin_id);
        let is_loaded = self.shared_instances.contains_key(&plugin_id)
            || self
                .plugin_map
                .lock()
                .unwrap()
                .run_plugin_of_plugin_id(plugin_id)
                .is_some()
            // One that failed before it was registered, such as a download
            // that failed: it stays listed as loading until its pane closes,
            // which forgets its errors.
            || self
                .loading_plugins
                .iter()
                .any(|(loading_plugin_id, _)| *loading_plugin_id == plugin_id)
            || self.failed_loads.contains_key(&plugin_id)
            || self.unresolved_aliases.contains_key(&plugin_id);
        if is_loaded {
            self.plugin_errors.take(plugin_id, arrivals);
        }
    }
    /// Where a plugin that is still loading, or failed to, comes from, as
    /// reports show it.
    fn location_of_loading_plugin(&self, plugin_id: PluginId, redact: bool) -> Option<String> {
        self.loading_plugins
            .iter()
            .find(|(loading_plugin_id, _)| *loading_plugin_id == plugin_id)
            .map(|(_, run_plugin)| {
                crate::diagnostics::location_for_report(&run_plugin.location, redact)
            })
            .or_else(|| {
                let run_plugin = self.failed_loads.get(&plugin_id)?;
                Some(crate::diagnostics::location_for_report(
                    &run_plugin.location,
                    redact,
                ))
            })
            .or_else(|| {
                let alias = self.unresolved_aliases.get(&plugin_id)?;
                Some(if redact {
                    zellij_utils::diagnostics::redacted_plugin_location(alias)
                } else {
                    alias.clone()
                })
            })
    }
    pub fn get_plugin_cwd(&self, plugin_id: PluginId, client_id: ClientId) -> Option<PathBuf> {
        if let Some(instance_id) = self.shared_instance_of(plugin_id) {
            return self
                .plugin_map
                .lock()
                .unwrap()
                .shared_running_plugin(instance_id)
                .map(|(running_plugin, _)| {
                    running_plugin
                        .lock()
                        .unwrap()
                        .store
                        .data()
                        .plugin_cwd
                        .clone()
                });
        }
        self.plugin_map
            .lock()
            .unwrap()
            .running_plugins()
            .iter()
            .find_map(|(p_id, c_id, running_plugin)| {
                if p_id == &plugin_id && c_id == &client_id {
                    let plugin_cwd = running_plugin
                        .lock()
                        .unwrap()
                        .store
                        .data()
                        .plugin_cwd
                        .clone();
                    Some(plugin_cwd)
                } else {
                    None
                }
            })
    }
    pub fn change_plugin_host_dir(
        &mut self,
        new_host_dir: PathBuf,
        plugin_id_to_update: PluginId,
        client_id_to_update: ClientId,
    ) -> Result<()> {
        if let Some(instance_id) = self.shared_instance_of(plugin_id_to_update) {
            self.plugin_executor.execute_for_plugin(
                instance_id,
                move |senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                    let running_plugin = plugin_map
                        .lock()
                        .unwrap()
                        .shared_running_plugin(instance_id)
                        .map(|(running_plugin, _)| running_plugin);
                    let Some(running_plugin) = running_plugin else {
                        return;
                    };
                    let event = match change_host_dir_of_running_plugin(
                        &mut running_plugin.lock().unwrap(),
                        &new_host_dir,
                    ) {
                        Ok(()) => Event::HostFolderChanged(new_host_dir.clone()),
                        Err(e) => {
                            log::error!("Failed to change host folder: {}", e);
                            Event::FailedToChangeHostFolder(Some(e.to_string()))
                        },
                    };
                    let _ = senders.send_to_plugin(PluginInstruction::Update(vec![(
                        Some(instance_id),
                        Some(client_id_to_update),
                        event,
                    )]));
                },
            );
            return Ok(());
        }
        let plugins_to_change: Vec<(
            PluginId,
            ClientId,
            Arc<Mutex<RunningPlugin>>,
            Arc<Mutex<Subscriptions>>,
        )> = self
            .plugin_map
            .lock()
            .unwrap()
            .running_plugins_and_subscriptions()
            .iter()
            .cloned()
            .collect();

        // Execute directly on pinned thread (no async I/O needed for directory check/change)
        self.plugin_executor
            .execute_for_plugin(plugin_id_to_update, {
                move |senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                    match new_host_dir.try_exists() {
                        Ok(false) => {
                            log::error!(
                                "Failed to change folder to {},: folder does not exist",
                                new_host_dir.display()
                            );
                            let _ = senders.send_to_plugin(PluginInstruction::Update(vec![(
                                Some(plugin_id_to_update),
                                Some(client_id_to_update),
                                Event::FailedToChangeHostFolder(Some(format!(
                                    "Folder {} does not exist",
                                    new_host_dir.display()
                                ))),
                            )]));
                            return;
                        },
                        Err(e) => {
                            log::error!(
                                "Failed to change folder to {},: {}",
                                new_host_dir.display(),
                                e
                            );
                            let _ = senders.send_to_plugin(PluginInstruction::Update(vec![(
                                Some(plugin_id_to_update),
                                Some(client_id_to_update),
                                Event::FailedToChangeHostFolder(Some(e.to_string())),
                            )]));
                            return;
                        },
                        _ => {},
                    }
                    for (plugin_id, client_id, running_plugin, _subscriptions) in &plugins_to_change
                    {
                        if plugin_id == &plugin_id_to_update && client_id == &client_id_to_update {
                            let mut running_plugin = running_plugin.lock().unwrap();
                            let plugin_env = running_plugin.store.data_mut();
                            let stdin_pipe = plugin_env.stdin_pipe.clone();
                            let stdout_pipe = plugin_env.stdout_pipe.clone();
                            let wasi_ctx = PluginLoader::create_wasi_ctx(
                                &new_host_dir,
                                &plugin_env.plugin_own_data_dir,
                                &plugin_env.plugin_own_cache_dir,
                                &ZELLIJ_TMP_DIR,
                                &plugin_env.plugin.location.to_string(),
                                plugin_env.plugin_id,
                                stdin_pipe.clone(),
                                stdout_pipe.clone(),
                            );
                            match wasi_ctx {
                                Ok(wasi_ctx) => {
                                    drop(std::mem::replace(&mut plugin_env.wasi_ctx, wasi_ctx));
                                    plugin_env.plugin_cwd = new_host_dir.clone();
                                    drop(running_plugin);
                                    plugin_map
                                        .lock()
                                        .unwrap()
                                        .set_cwd(*plugin_id, new_host_dir.clone());

                                    let _ =
                                        senders.send_to_plugin(PluginInstruction::Update(vec![(
                                            Some(*plugin_id),
                                            Some(*client_id),
                                            Event::HostFolderChanged(new_host_dir.clone()),
                                        )]));
                                },
                                Err(e) => {
                                    let _ =
                                        senders.send_to_plugin(PluginInstruction::Update(vec![(
                                            Some(*plugin_id),
                                            Some(*client_id),
                                            Event::FailedToChangeHostFolder(Some(e.to_string())),
                                        )]));
                                    log::error!("Failed to create wasi ctx: {}", e);
                                },
                            }
                        }
                    }
                }
            });
        Ok(())
    }
    pub fn pipe_messages(
        &mut self,
        messages: Vec<(Option<PluginId>, Option<ClientId>, PipeMessage)>,
        shutdown_sender: Sender<()>,
        mut notification_end: Option<NotificationEnd>,
    ) -> Result<()> {
        let messages =
            self.dispatch_shared_pipes(messages, shutdown_sender.clone(), &mut notification_end);
        let plugins_to_update: Vec<(
            PluginId,
            ClientId,
            Arc<Mutex<RunningPlugin>>,
            Arc<Mutex<Subscriptions>>,
        )> = self
            .plugin_map
            .lock()
            .unwrap()
            .running_plugins_and_subscriptions()
            .iter()
            .cloned()
            .filter(|(plugin_id, _client_id, _running_plugin, _subscriptions)| {
                !&self
                    .cached_events_for_pending_plugins
                    .contains_key(&plugin_id)
            })
            .collect();

        // Execute each pipe message on its respective plugin's pinned thread
        let plugin_executor = self.plugin_executor.clone();
        for (message_pid, message_cid, pipe_message) in messages.clone().into_iter() {
            for (plugin_id, client_id, running_plugin, _subscriptions) in &plugins_to_update {
                if Self::message_is_directed_at_plugin(
                    message_pid,
                    message_cid,
                    plugin_id,
                    client_id,
                ) {
                    if let PipeSource::Cli(pipe_id) = &pipe_message.source {
                        self.pending_pipes
                            .mark_being_processed(pipe_id, plugin_id, client_id);
                    }
                    // Execute directly on pinned thread (no async I/O needed for pipe message processing)
                    plugin_executor.execute_for_plugin(*plugin_id, {
                        let running_plugin = running_plugin.clone();
                        let pipe_message = pipe_message.clone();
                        let plugin_id = *plugin_id;
                        let client_id = *client_id;
                        let _s = shutdown_sender.clone();
                        let notification_end = notification_end.take();
                        move |senders, _plugin_map, _connected_clients, _plugin_cache, _engine| {
                            let mut running_plugin = running_plugin.lock().unwrap();
                            let mut plugin_render_assets = vec![];
                            let _s = _s; // guard to allow the task to complete before cleanup/shutdown
                            match apply_pipe_message_to_plugin(
                                plugin_id,
                                client_id,
                                &mut running_plugin,
                                &pipe_message,
                                &mut plugin_render_assets,
                                &senders,
                            ) {
                                Ok(()) => {
                                    let _ = senders.send_to_screen(ScreenInstruction::PluginBytes(
                                        plugin_render_assets,
                                    ));
                                },
                                Err(e) => {
                                    log::error!("{:?}", e);

                                    // https://stackoverflow.com/questions/66450942/in-rust-is-there-a-way-to-make-literal-newlines-in-rust-using-windows
                                    let stringified_error =
                                        format!("{:?}", e).replace("\n", "\n\r");

                                    handle_plugin_crash(
                                        plugin_id,
                                        stringified_error,
                                        senders.clone(),
                                        took_reported_panic(&running_plugin),
                                    );
                                },
                            }
                            drop(notification_end);
                        }
                    });
                }
            }
            let all_connected_clients: Vec<ClientId> = self
                .connected_clients
                .lock()
                .unwrap()
                .iter()
                .copied()
                .collect();
            for (plugin_id, cached_events) in self.cached_events_for_pending_plugins.iter_mut() {
                if message_pid.is_none() || message_pid.as_ref() == Some(plugin_id) {
                    cached_events.push(EventOrPipeMessage::PipeMessage(
                        pipe_message.clone(),
                        message_cid,
                    ));
                    if let PipeSource::Cli(pipe_id) = &pipe_message.source {
                        for client_id in &all_connected_clients {
                            if Self::message_is_directed_at_plugin(
                                message_pid,
                                message_cid,
                                plugin_id,
                                client_id,
                            ) {
                                self.pending_pipes
                                    .mark_being_processed(pipe_id, plugin_id, client_id);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
    pub fn apply_cached_events(
        &mut self,
        plugin_ids: Vec<PluginId>,
        done_receiving_permissions: bool,
        shutdown_sender: Sender<()>,
    ) -> Result<()> {
        let mut applied_plugin_paths = HashSet::new();
        for plugin_id in plugin_ids {
            if self.plugins_to_unload_once_loaded.remove(&plugin_id) {
                // Its pane closed while it loaded: nothing it waited for, a
                // permission answer included, matters any more. Unloaded now,
                // not once an answer comes, which may never.
                self.plugin_ids_waiting_for_permission_request
                    .remove(&plugin_id);
                self.release_unanswerable_cli_pipes(plugin_id, &HashSet::new());
                self.forget_pending_events(plugin_id);
                self.loading_plugins
                    .retain(|(p_id, _run_plugin)| p_id != &plugin_id);
                self.clear_plugin_map_cache();
                self.unload_plugin(plugin_id).non_fatal();
                continue;
            }
            if !done_receiving_permissions
                && self
                    .plugin_ids_waiting_for_permission_request
                    .contains(&plugin_id)
            {
                continue;
            }
            self.plugin_ids_waiting_for_permission_request
                .remove(&plugin_id);
            if self
                .cached_events_for_pending_plugins
                .contains_key(&plugin_id)
            {
                // A load ending: only a plugin that was loading has a cache.
                // A shared one never has, and its pipes aren't kept here.
                let answering = self.clients_with_instance_of(plugin_id);
                self.release_unanswerable_cli_pipes(plugin_id, &answering);
            }
            self.apply_cached_events_and_resizes_for_plugin(plugin_id, shutdown_sender.clone())?;
            if let Some(run_plugin) = self.run_plugin_of_loading_plugin_id(plugin_id) {
                applied_plugin_paths.insert(run_plugin.clone());
            }
            self.loading_plugins
                .retain(|(p_id, _run_plugin)| p_id != &plugin_id);
            self.clear_plugin_map_cache();
        }
        for run_plugin in applied_plugin_paths.drain() {
            if self.take_queued_reload(&run_plugin) {
                let _ = self.reload_plugin(&run_plugin);
            }
        }
        Ok(())
    }
    pub fn remove_client(&mut self, client_id: ClientId) {
        self.connected_clients
            .lock()
            .unwrap()
            .retain(|c| c != &client_id);
        self.keybinds.remove(&client_id);
        self.base_modes.remove(&client_id);
        self.remove_client_from_shared_instances(client_id);

        // Remove client from cached pane render report
        if let Some(ref mut prev_report) = self.previous_pane_render_report {
            prev_report.all_pane_contents.remove(&client_id);
        }

        let instances_to_clean_up = self
            .plugin_map
            .lock()
            .unwrap()
            .remove_plugin_clients(client_id);
        self.clean_up_plugin_instances(instances_to_clean_up);

        for messages in self.cached_worker_messages.values_mut() {
            messages.retain(|(c_id, _, _, _)| c_id != &client_id);
        }
        self.cached_worker_messages
            .retain(|_plugin_id, messages| !messages.is_empty());
    }

    pub fn update_plugin_tab_indices(&mut self, tab_indices: Vec<(PluginId, usize)>) {
        let mut plugin_map = self.plugin_map.lock().unwrap();
        for (plugin_id, tab_index) in tab_indices {
            plugin_map.set_tab_index(plugin_id, tab_index);
        }
    }

    fn clean_up_plugin_instances(&mut self, instances: RemovedPluginAssets) {
        if instances.is_empty() {
            return;
        }
        for ((plugin_id, client_id), (running_plugin, subscriptions, workers)) in instances {
            if running_plugin.lock().unwrap().intercepting_key_presses() {
                let _ = self
                    .senders
                    .send_to_screen(ScreenInstruction::ClearKeyPressesIntercepts(client_id));
            }
            let _ = self.senders.send_to_screen(
                ScreenInstruction::UpdateBackgroundPluginSubscriptions(
                    plugin_id,
                    client_id,
                    HashSet::new(),
                ),
            );

            for (_worker_name, worker_sender) in workers {
                drop(worker_sender.send(MessageToWorker::Exit));
            }

            self.plugin_executor.execute_for_plugin(plugin_id, {
                move |_senders, _plugin_map, _connected_clients, _plugin_cache, _engine| {
                    let cache_dir = running_plugin
                        .lock()
                        .unwrap()
                        .store
                        .data()
                        .plugin_own_data_dir
                        .clone();
                    if let Err(e) = std::fs::remove_dir_all(&cache_dir) {
                        log::error!("Failed to remove data dir for plugin instance: {:?}", e);
                    }
                    drop(running_plugin);
                    drop(subscriptions);
                }
            });

            let pipes_to_release = self
                .pending_pipes
                .unload_plugin_client(&plugin_id, &client_id);
            self.send_pipe_releases(pipes_to_release);
            let prompt_actions = self
                .prompt_requests
                .caller_instance_gone(plugin_id, client_id);
            self.apply_prompt_actions(prompt_actions);
        }
        self.cached_plugin_map.clear();
    }

    fn get_changed_panes_per_client(
        &self,
        new_contents: &HashMap<ClientId, HashMap<zellij_utils::data::PaneId, PaneContents>>,
        previous_contents: Option<
            &HashMap<ClientId, HashMap<zellij_utils::data::PaneId, PaneContents>>,
        >,
    ) -> HashMap<ClientId, HashMap<zellij_utils::data::PaneId, PaneContents>> {
        let mut result: HashMap<ClientId, HashMap<zellij_utils::data::PaneId, PaneContents>> =
            HashMap::new();

        // First report - return everything grouped by client
        let Some(prev_contents) = previous_contents else {
            for (client_id, panes) in new_contents {
                result.insert(*client_id, panes.clone());
            }
            return result;
        };

        // Compare each client's panes
        for (client_id, new_panes) in new_contents {
            let mut client_panes: HashMap<zellij_utils::data::PaneId, PaneContents> =
                HashMap::new();
            for (pane_id, new_pane_contents) in new_panes {
                let has_changed = prev_contents
                    .get(client_id)
                    .and_then(|prev_panes| prev_panes.get(pane_id))
                    .map(|prev_pane_contents| {
                        prev_pane_contents.viewport != new_pane_contents.viewport
                            || prev_pane_contents.selected_text != new_pane_contents.selected_text
                            || prev_pane_contents.cursor != new_pane_contents.cursor
                    })
                    .unwrap_or(true);
                if has_changed {
                    client_panes.insert(*pane_id, new_pane_contents.clone());
                }
            }
            if !client_panes.is_empty() {
                result.insert(*client_id, client_panes);
            }
        }
        result
    }

    pub fn handle_pane_render_report(
        &mut self,
        pane_render_report: PaneRenderReport,
        shutdown_sender: Sender<()>,
    ) -> Result<()> {
        let changed_panes_per_client = self.get_changed_panes_per_client(
            &pane_render_report.all_pane_contents,
            self.previous_pane_render_report
                .as_ref()
                .map(|r| &r.all_pane_contents),
        );
        for (client_id, client_panes) in changed_panes_per_client {
            let updates = vec![(None, Some(client_id), Event::PaneRenderReport(client_panes))];
            self.update_plugins(updates, shutdown_sender.clone())?;
        }

        self.previous_pane_render_report = Some(pane_render_report);
        Ok(())
    }

    pub fn notify_screen_of_background_plugin_subscriptions(
        &self,
        plugin_id: PluginId,
        client_id: ClientId,
        events: HashSet<EventType>,
    ) {
        if self.shared_instances.contains_key(&plugin_id) {
            self.notify_shared_background_subscriptions(plugin_id);
            return;
        }
        let is_background = {
            let plugin_map = self.plugin_map.lock().unwrap();
            plugin_map.contains(plugin_id, client_id)
                && plugin_map
                    .metadata(plugin_id)
                    .map(|metadata| metadata.is_background)
                    .unwrap_or(false)
        };
        if is_background {
            let _ = self.senders.send_to_screen(
                ScreenInstruction::UpdateBackgroundPluginSubscriptions(
                    plugin_id, client_id, events,
                ),
            );
        }
    }

    pub fn send_initial_keybinds_to_plugin(&self, plugin_id: PluginId, client_id: ClientId) {
        if self.shared_instances.contains_key(&plugin_id) {
            let clients: Vec<ClientId> = self.connected_clients.lock().unwrap().clone();
            for client_id in clients {
                self.send_keybinds_payload_to_plugin(
                    plugin_id,
                    client_id,
                    self.keybinds_of_client(client_id).as_ref().clone(),
                );
            }
            return;
        }
        let keybinds = {
            let mut plugin_map = self.plugin_map.lock().unwrap();
            plugin_map
                .running_plugins_and_subscriptions()
                .iter()
                .find(|(pid, cid, _, _)| *pid == plugin_id && *cid == client_id)
                .map(|(_, _, rp, _)| rp.lock().unwrap().store.data().keybinds.as_ref().clone())
        };
        if let Some(keybinds) = keybinds {
            self.send_keybinds_payload_to_plugin(plugin_id, client_id, keybinds);
        }
    }

    pub fn send_host_terminal_theme_mode_to_plugin(
        &self,
        plugin_id: PluginId,
        client_id: ClientId,
    ) {
        let Some(mode) = self.last_host_terminal_theme_mode else {
            return;
        };
        let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
            Some(plugin_id),
            Some(client_id),
            Event::HostTerminalThemeChanged(mode),
        )]));
    }

    pub fn send_global_attention_to_plugin(
        &mut self,
        plugin_id: PluginId,
        client_id: ClientId,
        shutdown_sender: Sender<()>,
    ) -> Result<()> {
        let Some(global) = self.last_global_attention.clone() else {
            return Ok(());
        };
        self.send_initial_state_to_plugin(
            plugin_id,
            client_id,
            Event::GlobalAttentionUpdate(global),
            shutdown_sender,
        )
    }

    pub fn send_session_history_to_plugin(
        &mut self,
        plugin_id: PluginId,
        client_id: ClientId,
        shutdown_sender: Sender<()>,
    ) -> Result<()> {
        let Some(info) = self.session_history_infos.get(&client_id).cloned() else {
            return Ok(());
        };
        self.send_initial_state_to_plugin(
            plugin_id,
            client_id,
            Event::SessionHistoryUpdate(info),
            shutdown_sender,
        )
    }

    fn send_initial_state_to_plugin(
        &mut self,
        plugin_id: PluginId,
        client_id: ClientId,
        event: Event,
        shutdown_sender: Sender<()>,
    ) -> Result<()> {
        if let Some(cached_events) = self.cached_events_for_pending_plugins.get_mut(&plugin_id) {
            cached_events.insert(0, EventOrPipeMessage::Event(event, Some(client_id)));
            return Ok(());
        }
        self.update_plugins(
            vec![(Some(plugin_id), Some(client_id), event)],
            shutdown_sender,
        )
    }

    fn send_keybinds_payload_to_plugin(
        &self,
        plugin_id: PluginId,
        client_id: ClientId,
        keybinds: KeybindsVec,
    ) {
        let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
            Some(plugin_id),
            Some(client_id),
            Event::InitialKeybinds(keybinds),
        )]));
    }

    pub fn cleanup(&mut self) {
        // The trace's flusher stops on its next tick, even where sending to
        // this thread no longer fails, as in tests.
        self.api_trace.set_active(false);
        self.loading_plugins.clear();
        self.plugins_to_unload_once_loaded.clear();

        let plugin_ids = self.plugin_map.lock().unwrap().plugin_ids();
        for plugin_id in &plugin_ids {
            drop(self.unload_plugin(*plugin_id));
        }
        if let Some(watcher) = self.watcher.take() {
            watcher.stop_nonblocking();
        }
    }
    pub fn run_plugin_of_loading_plugin_id(&self, plugin_id: PluginId) -> Option<&RunPlugin> {
        self.loading_plugins
            .iter()
            .find(|(p_id, _run_plugin)| p_id == &plugin_id)
            .map(|(_p_id, run_plugin)| run_plugin)
    }
    pub fn run_plugin_of_plugin_id(&self, plugin_id: PluginId) -> Option<RunPlugin> {
        self.plugin_map
            .lock()
            .unwrap()
            .run_plugin_of_plugin_id(plugin_id)
    }

    pub fn reconfigure(
        &mut self,
        client_id: ClientId,
        keybinds: Option<SharedKeybinds>,
        default_mode: Option<InputMode>,
        default_shell: Option<TerminalAction>,
        layout_dir: Option<PathBuf>,
    ) -> Result<()> {
        let plugins_to_reconfigure: Vec<(PluginId, Arc<Mutex<RunningPlugin>>)> = self
            .plugin_map
            .lock()
            .unwrap()
            .running_plugins()
            .iter()
            .cloned()
            .filter_map(|(plugin_id, c_id, running_plugin)| {
                if c_id == client_id {
                    Some((plugin_id, running_plugin.clone()))
                } else {
                    None
                }
            })
            .collect();
        if let Some(default_mode) = default_mode.as_ref() {
            self.base_modes.insert(client_id, *default_mode);
        }
        if let Some(keybinds) = keybinds.as_ref() {
            self.keybinds.insert(client_id, keybinds.clone());
        }
        self.default_shell = default_shell.clone();
        self.layout_dir = layout_dir.clone();
        let shared_instance_ids: Vec<PluginId> = self.shared_instances.keys().copied().collect();
        for instance_id in shared_instance_ids {
            let default_shell = default_shell.clone();
            let layout_dir = layout_dir.clone();
            self.plugin_executor.execute_for_plugin(
                instance_id,
                move |_senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                    host_settings_job(plugin_map, instance_id, default_shell, layout_dir);
                },
            );
            if let Some(keybinds) = keybinds.as_ref() {
                if self.shared_instance_subscribes_to(instance_id, EventType::InitialKeybinds) {
                    self.send_keybinds_payload_to_plugin(
                        instance_id,
                        client_id,
                        keybinds.as_ref().clone(),
                    );
                }
            }
        }
        // Collect plugins subscribed to InitialKeybinds for post-reconfigure notification
        let plugins_subscribed_to_initial_keybinds: Vec<PluginId> = if keybinds.is_some() {
            self.plugin_map
                .lock()
                .unwrap()
                .running_plugins_and_subscriptions()
                .iter()
                .filter(|(_, cid, _, subs)| {
                    *cid == client_id && subs.lock().unwrap().contains(&EventType::InitialKeybinds)
                })
                .map(|(pid, _, _, _)| *pid)
                .collect()
        } else {
            vec![]
        };

        for (plugin_id, running_plugin) in plugins_to_reconfigure {
            self.plugin_executor.execute_for_plugin(plugin_id, {
                let running_plugin = running_plugin.clone();
                let keybinds = keybinds.clone();
                let default_shell = default_shell.clone();
                let layout_dir = layout_dir.clone();
                move |_senders, _plugin_map, _connected_clients, _plugin_cache, _engine| {
                    let mut running_plugin = running_plugin.lock().unwrap();
                    if let Some(keybinds) = keybinds {
                        running_plugin.update_keybinds(keybinds);
                    }
                    if let Some(default_mode) = default_mode {
                        running_plugin.update_default_mode(default_mode);
                    }
                    running_plugin.update_default_shell(default_shell);
                    running_plugin.update_layout_dir(layout_dir);
                }
            });
        }
        // Send InitialKeybinds to subscribed plugins after reconfiguration
        if let Some(keybinds) = keybinds.as_ref() {
            let keybinds_payload = keybinds.as_ref().clone();
            for plugin_id in plugins_subscribed_to_initial_keybinds {
                self.send_keybinds_payload_to_plugin(
                    plugin_id,
                    client_id,
                    keybinds_payload.clone(),
                );
            }
        }
        Ok(())
    }
    fn apply_cached_events_and_resizes_for_plugin(
        &mut self,
        plugin_id: PluginId,
        shutdown_sender: Sender<()>,
    ) -> Result<()> {
        let err_context = || format!("Failed to apply cached events to plugin");
        if let Some(events_or_pipe_messages) =
            self.cached_events_for_pending_plugins.remove(&plugin_id)
        {
            let plugin_instances = self.plugin_map.lock().unwrap().all_plugin_ids();
            for (instance_plugin_id, client_id) in plugin_instances {
                if instance_plugin_id != plugin_id {
                    continue;
                }
                if let Some((running_plugin, subscriptions)) = self
                    .plugin_map
                    .lock()
                    .unwrap()
                    .get_running_plugin_and_subscriptions(plugin_id, client_id)
                {
                    let subs = subscriptions.lock().unwrap().clone();
                    self.plugin_executor.execute_for_plugin(plugin_id, {
                        let running_plugin = running_plugin.clone();
                        let _s = shutdown_sender.clone();
                        let events_or_pipe_messages = events_or_pipe_messages.clone();
                        move |senders, _plugin_map, _connected_clients, _plugin_cache, _engine| {
                            let _s = _s; // guard to allow the task to complete before cleanup/shutdown
                            for event_or_pipe_message in events_or_pipe_messages {
                                match event_or_pipe_message {
                                    EventOrPipeMessage::Event(event, target_client_id) => {
                                        if target_client_id
                                            .map(|target| target != client_id)
                                            .unwrap_or(false)
                                        {
                                            continue;
                                        }
                                        match subscription_event_type(&event)
                                            .with_context(err_context)
                                        {
                                            Ok(event_type) => {
                                                if !subs.contains(&event_type) {
                                                    continue;
                                                }
                                                let mut running_plugin =
                                                    running_plugin.lock().unwrap();
                                                let mut plugin_render_assets = vec![];
                                                match apply_event_to_plugin(
                                                    plugin_id,
                                                    client_id,
                                                    &mut running_plugin,
                                                    &event,
                                                    &mut plugin_render_assets,
                                                    senders.clone(),
                                                    &subs,
                                                ) {
                                                    Ok(true) => {
                                                        let _ = senders.send_to_screen(
                                                            ScreenInstruction::PluginBytes(
                                                                plugin_render_assets,
                                                            ),
                                                        );
                                                    },
                                                    Ok(false) => {},
                                                    Err(e) => {
                                                        log::error!("{}", e);
                                                        let message = format!("{:?}", e)
                                                            .replace("\n", "\n\r");
                                                        handle_plugin_crash(
                                                            plugin_id,
                                                            message,
                                                            senders.clone(),
                                                            took_reported_panic(&running_plugin),
                                                        );
                                                    },
                                                }
                                            },
                                            Err(e) => {
                                                log::error!("Failed to apply event: {:?}", e);
                                            },
                                        }
                                    },
                                    EventOrPipeMessage::PipeMessage(
                                        pipe_message,
                                        target_client_id,
                                    ) => {
                                        if target_client_id
                                            .map(|target| target != client_id)
                                            .unwrap_or(false)
                                        {
                                            continue;
                                        }
                                        let mut running_plugin = running_plugin.lock().unwrap();
                                        let mut plugin_render_assets = vec![];

                                        match apply_pipe_message_to_plugin(
                                            plugin_id,
                                            client_id,
                                            &mut running_plugin,
                                            &pipe_message,
                                            &mut plugin_render_assets,
                                            &senders,
                                        ) {
                                            Ok(()) => {
                                                let _ = senders.send_to_screen(
                                                    ScreenInstruction::PluginBytes(
                                                        plugin_render_assets,
                                                    ),
                                                );
                                            },
                                            Err(e) => {
                                                log::error!("{:?}", e);

                                                // https://stackoverflow.com/questions/66450942/in-rust-is-there-a-way-to-make-literal-newlines-in-r-using-windows-c
                                                let stringified_error =
                                                    format!("{:?}", e).replace("\n", "\n\r");

                                                handle_plugin_crash(
                                                    plugin_id,
                                                    stringified_error,
                                                    senders.clone(),
                                                    took_reported_panic(&running_plugin),
                                                );
                                            },
                                        }
                                    },
                                }
                            }
                        }
                    });
                }
            }
        }
        if let Some((rows, columns)) = self.cached_resizes_for_pending_plugins.remove(&plugin_id) {
            self.resize_plugin(plugin_id, columns, rows, shutdown_sender.clone())?;
        }
        self.apply_cached_worker_messages(plugin_id)?;
        Ok(())
    }
    pub fn apply_cached_worker_messages(&mut self, plugin_id: PluginId) -> Result<()> {
        if let Some(mut messages) = self.cached_worker_messages.remove(&plugin_id) {
            let mut worker_messages: HashMap<(ClientId, String), Vec<(String, String)>> =
                HashMap::new();
            for (client_id, worker_name, message, payload) in messages.drain(..) {
                worker_messages
                    .entry((client_id, worker_name))
                    .or_default()
                    .push((message, payload));
            }
            for ((client_id, worker_name), messages) in worker_messages.drain() {
                self.post_messages_to_plugin_worker(plugin_id, client_id, worker_name, messages)?;
            }
        }
        Ok(())
    }
    fn plugin_is_currently_being_loaded(&self, run_plugin: &RunPlugin) -> bool {
        self.loading_plugins
            .iter()
            .any(|(_plugin_id, loading)| same_plugin(loading, run_plugin))
    }
    fn plugin_id_of_loading_plugin(
        &self,
        plugin_location: &RunPluginLocation,
        plugin_configuration: &PluginUserConfiguration,
    ) -> Option<PluginId> {
        self.loading_plugins
            .iter()
            .find_map(|(plugin_id, run_plugin)| {
                if &run_plugin.location == plugin_location
                    && &run_plugin.configuration == plugin_configuration
                {
                    Some(*plugin_id)
                } else {
                    None
                }
            })
    }
    fn all_plugin_ids_for_plugin_location(
        &self,
        plugin_location: &RunPluginLocation,
        plugin_configuration: &PluginUserConfiguration,
    ) -> Result<Vec<PluginId>> {
        self.plugin_map
            .lock()
            .unwrap()
            .all_plugin_ids_for_plugin_location(plugin_location, plugin_configuration)
    }
    pub fn all_plugin_and_client_ids_for_plugin_location(
        &mut self,
        plugin_location: &RunPluginLocation,
        plugin_configuration: &PluginUserConfiguration,
    ) -> Vec<(PluginId, Option<ClientId>)> {
        if self.cached_plugin_map.is_empty() {
            self.cached_plugin_map = self.plugin_map.lock().unwrap().clone_plugin_assets();
        }
        match self
            .cached_plugin_map
            .get(plugin_location)
            .and_then(|m| m.get(plugin_configuration))
        {
            Some(plugin_and_client_ids) => plugin_and_client_ids
                .iter()
                .map(|(plugin_id, client_id)| (*plugin_id, Some(*client_id)))
                .collect(),
            None => vec![],
        }
    }
    pub fn all_plugin_ids(&self) -> Vec<(PluginId, ClientId)> {
        self.plugin_map.lock().unwrap().all_plugin_ids()
    }
    fn size_of_plugin_id(&self, plugin_id: PluginId) -> Option<(usize, usize)> {
        // (rows/columns)
        self.plugin_map
            .lock()
            .unwrap()
            .metadata(plugin_id)
            .map(|metadata| (metadata.rows, metadata.columns))
    }
    fn cwd_of_plugin_id(&self, plugin_id: PluginId) -> Option<PathBuf> {
        self.plugin_map
            .lock()
            .unwrap()
            .metadata(plugin_id)
            .map(|metadata| metadata.cwd.clone())
    }
    fn plugin_config_of_plugin_id(&self, plugin_id: PluginId) -> Option<PluginConfig> {
        self.plugin_map
            .lock()
            .unwrap()
            .metadata(plugin_id)
            .map(|metadata| metadata.plugin_config.clone())
    }
    fn tab_index_of_plugin_id(&self, plugin_id: PluginId) -> Option<usize> {
        self.plugin_map
            .lock()
            .unwrap()
            .metadata(plugin_id)
            .and_then(|metadata| metadata.tab_index)
    }
    fn start_plugin_loading_indication(
        &self,
        plugin_ids: &[PluginId],
        loading_indication: &LoadingIndication,
    ) {
        for plugin_id in plugin_ids {
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::StartPluginLoadingIndication(
                    *plugin_id,
                    loading_indication.clone(),
                    None,
                ));
            let _ = self
                .senders
                .send_to_background_jobs(BackgroundJob::AnimatePluginLoading(*plugin_id));
        }
    }
    fn start_plugin_loading_indication_for_client(
        &self,
        plugin_id: PluginId,
        client_id: ClientId,
        loading_indication: &LoadingIndication,
    ) {
        let _ = self
            .senders
            .send_to_screen(ScreenInstruction::StartPluginLoadingIndication(
                plugin_id,
                loading_indication.clone(),
                Some(client_id),
            ));
        let _ = self
            .senders
            .send_to_background_jobs(BackgroundJob::AnimatePluginLoading(plugin_id));
    }
    pub fn post_messages_to_plugin_worker(
        &mut self,
        plugin_id: PluginId,
        client_id: ClientId,
        worker_name: String,
        mut messages: Vec<(String, String)>,
    ) -> Result<()> {
        let worker =
            self.plugin_map
                .lock()
                .unwrap()
                .worker_sender(plugin_id, client_id, &worker_name);
        match worker {
            Some(worker) => {
                for (message, payload) in messages.drain(..) {
                    if let Err(e) = worker.send(MessageToWorker::Message(message, payload)) {
                        log::error!("Failed to send message to worker: {:?}", e);
                    }
                }
            },
            None => {
                log::warn!("Worker {worker_name} not found, caching messages");
                for (message, payload) in messages.drain(..) {
                    self.cached_worker_messages
                        .entry(plugin_id)
                        .or_default()
                        .push((client_id, worker_name.clone(), message, payload));
                }
            },
        }
        Ok(())
    }
    pub fn start_fs_watcher_if_not_started(&mut self) {
        if self.watcher.is_none() {
            self.watcher = match watch_filesystem(self.senders.clone(), &self.zellij_cwd) {
                Ok(watcher) => Some(watcher),
                Err(e) => {
                    log::error!("Failed to watch filesystem: {:?}", e);
                    None
                },
            };
        }
    }
    pub fn cache_plugin_permissions(
        &mut self,
        plugin_id: PluginId,
        client_id: Option<ClientId>,
        permissions: Vec<PermissionType>,
        status: PermissionStatus,
        cache_path: Option<PathBuf>,
    ) -> Result<()> {
        // A denial leaves earlier grants in place, and isn't cached, so the plugin can ask again.
        if status != PermissionStatus::Granted {
            return Ok(());
        }

        let err_context = || format!("Failed to write plugin permission {plugin_id}");

        let shared_running_plugin = self.shared_instance_of(plugin_id).and_then(|instance_id| {
            self.plugin_map
                .lock()
                .unwrap()
                .shared_running_plugin(instance_id)
                .map(|(running_plugin, _)| running_plugin)
        });
        let running_plugin = match shared_running_plugin {
            Some(running_plugin) => running_plugin,
            None => self
                .plugin_map
                .lock()
                .unwrap()
                .get_running_plugin(plugin_id, client_id)
                .ok_or_else(|| anyhow!("Failed to get running plugin"))?,
        };

        let mut running_plugin = running_plugin.lock().unwrap();

        running_plugin
            .store
            .data_mut()
            .grant_permissions(permissions.iter().copied());
        // A trace subscriber counts once it may read the trace, and stops
        // counting if it may not. The recount waits until this plugin's lock
        // is released.
        {
            let env = running_plugin.store.data();
            let subscribed_to_trace = env
                .subscriptions
                .lock()
                .map(|subscriptions| subscriptions.contains(&EventType::PluginApiTrace))
                .unwrap_or(false);
            if subscribed_to_trace {
                env.api_trace
                    .set_subscribed(env.trace_reader(), env.may_read_diagnostics());
                let _ = self
                    .senders
                    .send_to_plugin(PluginInstruction::ApiTraceSubscriptionsChanged);
            }
        }

        if running_plugin.store.data().plugin.is_builtin() {
            return Ok(());
        }

        // A plugin whose permissions are already cached arrives here on every load, so only
        // write when the grant grew.
        let mut permission_cache = PermissionCache::from_path_or_default(cache_path);
        let changed = permission_cache.cache(
            running_plugin.store.data().plugin.location.to_string(),
            permissions,
        );
        if !changed {
            return Ok(());
        }

        permission_cache.write_to_file().with_context(err_context)
    }
    /// Find other plugin instances with the same URL that are waiting for
    /// permissions. When one instance of a URL gets permissions granted, these
    /// siblings should be auto-resolved since the permission cache (keyed by URL)
    /// now contains the granted permissions.
    pub fn waiting_plugin_ids_with_same_url(&self, plugin_id: PluginId) -> Vec<PluginId> {
        let plugin_map = self.plugin_map.lock().unwrap();

        // Get the location of the granted plugin
        let granted_location = plugin_map
            .get_running_plugin(plugin_id, None)
            .and_then(|rp| {
                let rp = rp.lock().unwrap();
                Some(rp.store.data().plugin.location.to_string())
            });

        let granted_location = match granted_location {
            Some(loc) => loc,
            None => return vec![],
        };

        // Find other waiting plugins with the same location
        self.plugin_ids_waiting_for_permission_request
            .iter()
            .filter(|&&pid| pid != plugin_id)
            .filter(|&&pid| {
                plugin_map
                    .get_running_plugin(pid, None)
                    .and_then(|rp| {
                        let rp = rp.lock().unwrap();
                        Some(rp.store.data().plugin.location.to_string())
                    })
                    .map(|loc| loc == granted_location)
                    .unwrap_or(false)
            })
            .copied()
            .collect()
    }

    pub fn cache_plugin_events(&mut self, plugin_id: PluginId) {
        if self.shared_instance_of(plugin_id).is_some() {
            return;
        }
        self.plugin_ids_waiting_for_permission_request
            .insert(plugin_id);
        self.cached_events_for_pending_plugins
            .entry(plugin_id)
            .or_insert_with(Default::default);
    }

    // gets all running plugins details matching this run_plugin, if none are running, loads one and
    // returns its details
    //
    // `pressing_client` is the client that pressed a keybind sending to the plugins: a shared
    // plugin gets the message as that client, so that it acts for it.
    pub fn get_or_load_plugins(
        &mut self,
        run_plugin_or_alias: RunPluginOrAlias,
        size: Size,
        cwd: Option<PathBuf>,
        skip_cache: bool,
        should_float: bool,
        should_be_open_in_place: bool,
        pane_title: Option<String>,
        pane_id_to_replace: Option<PaneId>,
        cli_client_id: Option<ClientId>,
        pressing_client: Option<ClientId>,
        floating_pane_coordinates: Option<FloatingPaneCoordinates>,
        should_focus: bool,
    ) -> Vec<(PluginId, Option<ClientId>)> {
        let run_plugin = run_plugin_or_alias
            .get_run_plugin()
            .map(|run_plugin| canonical_run_plugin(&run_plugin));
        if let Some(run_plugin) = run_plugin.as_ref() {
            if let Some(targets) =
                self.existing_shared_targets(run_plugin, skip_cache, pressing_client)
            {
                return targets;
            }
        }
        let failure_message = match run_plugin.as_ref() {
            Some(run_plugin) => {
                let all_plugin_ids = self.all_plugin_and_client_ids_for_plugin_location(
                    &run_plugin.location,
                    &run_plugin.configuration,
                );
                if !all_plugin_ids.is_empty() {
                    return all_plugin_ids;
                }
                if let Some(loading_plugin_id) = self
                    .plugin_id_of_loading_plugin(&run_plugin.location, &run_plugin.configuration)
                {
                    return vec![(loading_plugin_id, None)];
                }
                format!("Failed to resolve plugin {}", run_plugin.location)
            },
            None => {
                let alias = run_plugin_or_alias.location_string();
                log::error!("Plugin not found for alias {alias}");
                // loaded anyway, as `Load` does, so its pane says why
                format!("{:?}", super::error_log::UnresolvedAlias(alias))
            },
        };
        match self.load_plugin_or_alias(
            &run_plugin_or_alias,
            None,
            size,
            cwd.clone(),
            skip_cache,
            cli_client_id,
            false,
        ) {
            Ok((plugin_id, client_id)) => {
                let is_shared = self.shared_slot_owner.contains_key(&plugin_id);
                // Failed before any load began, as a built-in that doesn't exist or an
                // unknown alias: its pane shows why, and the pipe has no recipient, so
                // it's released.
                let failed_outright = self.load_never_began(plugin_id);
                let start_suppressed = false;
                drop(self.senders.send_to_screen(ScreenInstruction::AddPlugin(
                    Some(should_float),
                    should_be_open_in_place,
                    false, // close_replaced_pane
                    run_plugin_or_alias,
                    pane_title,
                    None,
                    plugin_id,
                    pane_id_to_replace,
                    cwd,
                    start_suppressed,
                    floating_pane_coordinates,
                    Some(should_focus),
                    Some(client_id),
                    None,
                )));
                if failed_outright {
                    if let Some(cli_client_id) = cli_client_id.filter(|cli| *cli != client_id) {
                        let _ = self.senders.send_to_server(ServerInstruction::LogError(
                            vec![failure_message],
                            cli_client_id,
                            None,
                        ));
                    }
                    vec![]
                } else if is_shared {
                    vec![(plugin_id, pressing_client)]
                } else {
                    vec![(plugin_id, Some(client_id))]
                }
            },
            Err(e) => {
                log::error!("Failed to load plugin: {e}");
                if let Some(cli_client_id) = cli_client_id {
                    let _ = self.senders.send_to_server(ServerInstruction::LogError(
                        vec![format!("Failed to log plugin: {e}")],
                        cli_client_id,
                        None,
                    ));
                }
                vec![]
            },
        }
    }
    pub fn clear_plugin_map_cache(&mut self) {
        self.cached_plugin_map.clear();
    }
    // returns the pipe names to unblock
    pub fn update_cli_pipe_state(
        &mut self,
        pipe_state_changes: Vec<PluginRenderAsset>,
    ) -> Vec<PipeRelease> {
        let mut pipes_to_release = vec![];
        for pipe_state_change in pipe_state_changes {
            let client_id = pipe_state_change.client_id;
            let plugin_id = pipe_state_change.plugin_id;
            for (cli_pipe_name, pipe_state_change) in pipe_state_change.cli_pipes {
                pipes_to_release.append(&mut self.pending_pipes.update_pipe_state_change(
                    &cli_pipe_name,
                    pipe_state_change,
                    &plugin_id,
                    &client_id,
                ));
            }
        }
        let mut seen = HashSet::new();
        pipes_to_release.retain(|release| seen.insert(release.clone()));
        pipes_to_release
    }
    pub fn set_cli_pipe_exit_code(&mut self, pipe_id: &str, exit_code: i32, plugin_id: PluginId) {
        self.pending_pipes
            .set_exit_code(pipe_id, exit_code, plugin_id);
    }
    pub fn cli_pipe_is_finished(&self, pipe_id: &str) -> bool {
        self.pending_pipes.is_finished(pipe_id)
    }
    pub fn cli_pipe_is_pending(&self, pipe_id: &str) -> bool {
        self.pending_pipes.is_pending(pipe_id)
    }
    fn send_pipe_releases(&self, releases: Vec<PipeRelease>) {
        for release in releases {
            let _ = self
                .senders
                .send_to_server(ServerInstruction::UnblockCliPipeInput(
                    release.pipe_id,
                    release.exit_code,
                ))
                .context("failed to unblock input pipe");
        }
    }
    pub fn route_pipe_popup_message(
        &mut self,
        pipe_id: &str,
        pipe_message: PipeMessage,
    ) -> PipePopupRoute {
        match self.pipe_popups.get_mut(pipe_id) {
            Some(PipePopup::Opening { queued, .. }) => {
                queued.push(pipe_message);
                PipePopupRoute::Queued
            },
            Some(PipePopup::Open {
                plugin_id,
                client_id,
                caller_args,
            }) => {
                let mut pipe_message = pipe_message;
                pipe_message.args.extend(caller_args.clone());
                PipePopupRoute::Deliver(*plugin_id, *client_id, pipe_message)
            },
            None => PipePopupRoute::New(pipe_message),
        }
    }
    pub fn start_pipe_popup(
        &mut self,
        pipe_id: &str,
        pipe_message: PipeMessage,
        cli_client_id: ClientId,
    ) {
        self.pipe_popups.insert(
            pipe_id.to_owned(),
            PipePopup::Opening {
                queued: vec![pipe_message],
                cli_client_id,
            },
        );
    }
    pub fn attach_pipe_popup(
        &mut self,
        pipe_id: &str,
        plugin_id: PluginId,
        client_id: ClientId,
        caller_args: BTreeMap<String, String>,
    ) -> Vec<(Option<PluginId>, Option<ClientId>, PipeMessage)> {
        let queued = match self.pipe_popups.remove(pipe_id) {
            Some(PipePopup::Opening { queued, .. }) => queued,
            _ => vec![],
        };
        self.pipe_popups.insert(
            pipe_id.to_owned(),
            PipePopup::Open {
                plugin_id,
                client_id,
                caller_args: caller_args.clone(),
            },
        );
        self.pending_pipes
            .set_exit_code(pipe_id, PIPE_POPUP_CLOSED_EXIT_CODE, plugin_id);
        queued
            .into_iter()
            .map(|mut pipe_message| {
                pipe_message.args.extend(caller_args.clone());
                (Some(plugin_id), Some(client_id), pipe_message)
            })
            .collect()
    }
    pub fn fail_pipe_popup(&mut self, pipe_id: &str, error: String) {
        let cli_client_id = match self.pipe_popups.remove(pipe_id) {
            Some(PipePopup::Opening { cli_client_id, .. }) => Some(cli_client_id),
            _ => None,
        };
        if let Some(cli_client_id) = cli_client_id {
            let _ = self.senders.send_to_server(ServerInstruction::LogError(
                vec![error],
                cli_client_id,
                None,
            ));
        }
        let release = self
            .pending_pipes
            .release_with_code(pipe_id, PIPE_POPUP_ERROR_EXIT_CODE);
        self.send_pipe_releases(vec![release]);
    }
    pub fn start_prompt_popup(
        &mut self,
        caller: PromptCaller,
        pipe_message: PipeMessage,
        is_notice: bool,
    ) {
        self.prompt_requests.start(caller, pipe_message, is_notice);
    }
    pub fn attach_prompt_popup(
        &mut self,
        caller: PromptCaller,
        plugin_id: PluginId,
        client_id: ClientId,
        caller_args: BTreeMap<String, String>,
    ) -> Vec<(Option<PluginId>, Option<ClientId>, PipeMessage)> {
        let actions = self
            .prompt_requests
            .attach(caller, plugin_id, client_id, caller_args);
        self.apply_prompt_actions(actions)
    }
    pub fn withdraw_prompt(&mut self, caller: PromptCaller) {
        let actions = self.prompt_requests.withdraw(caller);
        self.apply_prompt_actions(actions);
    }
    pub fn fail_prompt_popup(&mut self, caller: PromptCaller, error: String) {
        let actions = self.prompt_requests.fail(caller, error);
        self.apply_prompt_actions(actions);
    }
    pub fn prompt_replied(
        &mut self,
        prompt_plugin_id: PluginId,
        request_id: u64,
        result: PromptResult,
    ) {
        let actions = self
            .prompt_requests
            .reply(prompt_plugin_id, request_id, result);
        self.apply_prompt_actions(actions);
    }
    fn apply_prompt_actions(
        &mut self,
        actions: Vec<PromptAction>,
    ) -> Vec<(Option<PluginId>, Option<ClientId>, PipeMessage)> {
        let mut pipe_messages = vec![];
        for action in actions {
            match action {
                PromptAction::Deliver(caller, result) if caller.is_close_dialogue() => {
                    let _ = self
                        .senders
                        .send_to_screen(ScreenInstruction::CloseDialogueAnswer {
                            client_id: caller.client_id,
                            request_id: caller.request_id,
                            result,
                        });
                },
                PromptAction::Deliver(caller, result) => {
                    let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![
                        caller.result_event(result)
                    ]));
                },
                PromptAction::Send(plugin_id, client_id, pipe_message) => {
                    pipe_messages.push((Some(plugin_id), Some(client_id), pipe_message));
                },
                PromptAction::Close(plugin_id) => {
                    let _ = self.senders.send_to_screen(ScreenInstruction::ClosePane(
                        PaneId::Plugin(plugin_id),
                        None,
                        None,
                        None,
                    ));
                    let _ = self
                        .senders
                        .send_to_plugin(PluginInstruction::Unload(plugin_id));
                },
            }
        }
        pipe_messages
    }
    pub fn popup_became_pane(&mut self, plugin_id: PluginId) {
        self.forget_pipe_popups_of_plugin(plugin_id);
        let running_plugins: Vec<Arc<Mutex<RunningPlugin>>> = self
            .plugin_map
            .lock()
            .unwrap()
            .running_plugins()
            .into_iter()
            .filter(|(id, _, _)| *id == plugin_id)
            .map(|(_, _, running_plugin)| running_plugin)
            .collect();
        for running_plugin in running_plugins {
            running_plugin
                .lock()
                .unwrap()
                .store
                .data_mut()
                .pending_popup_size = None;
        }
    }
    fn forget_pipe_popups_of_plugin(&mut self, plugin_id: PluginId) {
        self.pipe_popups.retain(|_, pipe_popup| match pipe_popup {
            PipePopup::Open {
                plugin_id: popup_plugin_id,
                ..
            } => *popup_plugin_id != plugin_id,
            PipePopup::Opening { .. } => true,
        });
    }
    fn message_is_directed_at_plugin(
        message_pid: Option<PluginId>,
        message_cid: Option<ClientId>,
        plugin_id: &PluginId,
        client_id: &ClientId,
    ) -> bool {
        message_pid.is_none() && message_cid.is_none()
            || (message_pid.is_none() && message_cid == Some(*client_id))
            || (message_cid.is_none() && message_pid == Some(*plugin_id))
            || (message_cid == Some(*client_id) && message_pid == Some(*plugin_id))
    }
    pub fn client_is_connected(&self, client_id: &ClientId) -> bool {
        self.connected_clients.lock().unwrap().contains(client_id)
    }
    pub fn get_first_client_id(&self) -> Option<ClientId> {
        self.connected_clients
            .lock()
            .unwrap()
            .iter()
            .next()
            .copied()
    }
    pub fn update_available_layouts(
        &mut self,
        layouts: Vec<LayoutInfo>,
        errors: Vec<LayoutWithError>,
    ) {
        // Diff with existing layouts
        if self.available_layouts != layouts || self.available_layout_errors != errors {
            // Update the stored layouts
            self.available_layouts = layouts.clone();
            self.available_layout_errors = errors.clone();

            // Notify all plugins of the change
            let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
                None, // Broadcast to all plugins
                None, // Broadcast to all clients
                Event::AvailableLayoutInfo(layouts, errors),
            )]));
        }
    }
    pub fn update_available_keybind_presets(
        &mut self,
        presets: Vec<KeybindPresetInfo>,
        errors: Vec<KeybindPresetWithError>,
    ) {
        if self.available_keybind_presets != presets
            || self.available_keybind_preset_errors != errors
        {
            self.available_keybind_presets = presets.clone();
            self.available_keybind_preset_errors = errors.clone();
            let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
                None,
                None,
                Event::AvailableKeybindPresets(presets, errors),
            )]));
        }
    }
    pub fn register_settings_entry(
        &mut self,
        plugin_id: PluginId,
        plugin_identity: PluginIdentity,
        title: &str,
    ) {
        if self
            .settings_entries
            .register(plugin_id, plugin_identity, title)
        {
            self.broadcast_settings_entries();
        }
    }
    pub fn unregister_settings_entry(&mut self, plugin_id: PluginId) {
        self.settings_entries_changed(|entries| entries.unregister(plugin_id));
    }
    fn settings_entries_changed(&mut self, change: impl FnOnce(&mut SettingsEntries) -> bool) {
        if change(&mut self.settings_entries) {
            self.broadcast_settings_entries();
        }
    }
    fn broadcast_settings_entries(&self) {
        let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
            None,
            None,
            Event::PluginSettingsEntries(self.settings_entries.entries()),
        )]));
    }
    pub fn state_update_for_plugin(&self, plugin_id: PluginId) {
        let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![
            (
                Some(plugin_id),
                None,
                Event::AvailableLayoutInfo(
                    self.available_layouts.clone(),
                    self.available_layout_errors.clone(),
                ),
            ),
            (
                Some(plugin_id),
                None,
                Event::AvailableKeybindPresets(
                    self.available_keybind_presets.clone(),
                    self.available_keybind_preset_errors.clone(),
                ),
            ),
            (
                Some(plugin_id),
                None,
                Event::PluginSettingsEntries(self.settings_entries.entries()),
            ),
        ]));
    }
    pub fn shared_instance_ids(&self) -> Vec<PluginId> {
        self.shared_instances.keys().copied().collect()
    }
    /// The slots of the shared plugin `instance_id`, the ids of its panes; none if it isn't a
    /// shared plugin.
    pub fn slots_of_shared_instance(&self, instance_id: PluginId) -> Vec<PluginId> {
        self.shared_instances
            .get(&instance_id)
            .map(|info| info.slots.iter().copied().collect())
            .unwrap_or_default()
    }
    fn shared_instance_of(&self, plugin_id: PluginId) -> Option<PluginId> {
        if let Some(instance_id) = self.shared_slot_owner.get(&plugin_id) {
            Some(*instance_id)
        } else if self.shared_instances.contains_key(&plugin_id) {
            Some(plugin_id)
        } else {
            None
        }
    }
    fn keybinds_of_client(&self, client_id: ClientId) -> &SharedKeybinds {
        self.keybinds
            .get(&client_id)
            .unwrap_or(&self.default_keybinds)
    }
    fn shared_instance_subscribes_to(&self, instance_id: PluginId, event_type: EventType) -> bool {
        self.plugin_map
            .lock()
            .unwrap()
            .shared_running_plugin(instance_id)
            .map(|(_, subscriptions)| subscriptions.lock().unwrap().contains(&event_type))
            .unwrap_or(false)
    }
    fn module_is_shared(&mut self, plugin_config: &PluginConfig, skip_cache: bool) -> bool {
        if matches!(plugin_config.location, RunPluginLocation::Remote(_)) {
            return false;
        }
        let cache_key = format!(
            "{}|{}",
            plugin_config.location,
            plugin_config.path.display()
        );
        if !skip_cache {
            if let Some(is_shared) = self.shared_module_kinds.get(&cache_key) {
                return *is_shared;
            }
        }
        let is_shared = plugin_config
            .resolve_wasm_bytes(&self.plugin_dir)
            .map(|bytes| wasm_module_exports_function(&bytes, SHARED_MARKER_EXPORT))
            .unwrap_or(false);
        self.shared_module_kinds.insert(cache_key, is_shared);
        is_shared
    }
    fn shared_key_of(run_plugin: &RunPlugin) -> SharedKey {
        (
            run_plugin.location.clone(),
            run_plugin
                .configuration
                .inner()
                .get(SHARED_INSTANCE_KEY)
                .cloned(),
        )
    }
    fn load_shared_slot(
        &mut self,
        run: RunPlugin,
        plugin_config: PluginConfig,
        tab_index: Option<usize>,
        size: Size,
        cwd: Option<PathBuf>,
        skip_cache: bool,
        client_id: ClientId,
        is_background: bool,
    ) -> Result<(PluginId, ClientId)> {
        let slot_id = self.next_plugin_id;
        self.next_plugin_id += 1;
        let key = Self::shared_key_of(&run);
        let kind = if is_background {
            SlotKind::Background
        } else {
            SlotKind::Pane
        };
        let plugin_cwd = cwd.unwrap_or_else(|| self.zellij_cwd.clone());
        self.plugin_map.lock().unwrap().insert_metadata(
            slot_id,
            PluginMetadata {
                plugin_config: plugin_config.clone(),
                tab_index,
                rows: size.rows,
                columns: size.cols,
                cwd: plugin_cwd.clone(),
                is_background,
            },
        );
        let slot = SharedSlot {
            kind,
            configuration: run.configuration.inner().clone(),
            rows: size.rows,
            columns: size.cols,
        };
        let _ = self
            .senders
            .send_to_background_jobs(BackgroundJob::AnimatePluginLoading(slot_id));
        let instance_id = match self.shared_keys.get(&key).copied() {
            Some(instance_id) => {
                self.register_shared_slot(instance_id, slot_id, kind);
                let instance_is_running = self
                    .plugin_map
                    .lock()
                    .unwrap()
                    .shared_running_plugin(instance_id)
                    .is_some();
                let instance_is_in_blocking_call = self
                    .plugin_map
                    .lock()
                    .unwrap()
                    .shared_instance_in_blocking_call(instance_id);
                let (slot_added_sender, slot_added_receiver) = std::sync::mpsc::channel();
                self.plugin_executor.execute_for_plugin(
                    instance_id,
                    move |senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                        add_slot_job(
                            senders,
                            plugin_map,
                            instance_id,
                            slot_id,
                            slot,
                            slot_added_sender,
                        );
                    },
                );
                if instance_is_running && !instance_is_in_blocking_call {
                    let _ = slot_added_receiver
                        .recv_timeout(std::time::Duration::from_millis(SLOT_ADDED_WAIT_MS));
                }
                instance_id
            },
            None => {
                let instance_id = self.next_plugin_id;
                self.next_plugin_id += 1;
                let mut loading_context = LoadingContext::new(
                    &self,
                    Some(plugin_cwd),
                    plugin_config,
                    instance_id,
                    client_id,
                    None,
                    size,
                );
                loading_context.plugin_own_data_dir = ZELLIJ_SESSION_CACHE_DIR
                    .join(make_plugin_url_path_safe(
                        Url::from(&loading_context.plugin_config.location).to_string(),
                    ))
                    .join(format!("{}", instance_id));
                self.shared_instances.insert(
                    instance_id,
                    SharedInstanceInfo {
                        key: key.clone(),
                        loading_context: loading_context.clone(),
                        slots: BTreeSet::new(),
                        background_slots: BTreeSet::new(),
                    },
                );
                self.shared_keys.insert(key, instance_id);
                self.register_shared_slot(instance_id, slot_id, kind);
                let mut initial_slots = BTreeMap::new();
                initial_slots.insert(slot_id, slot);
                self.plugin_executor.execute_plugin_load(
                    instance_id,
                    move |senders, plugin_map, connected_clients, plugin_cache, engine| {
                        start_instance_job(
                            senders,
                            plugin_map,
                            connected_clients,
                            plugin_cache,
                            engine,
                            loading_context,
                            skip_cache,
                            instance_id,
                            initial_slots,
                        );
                    },
                );
                instance_id
            },
        };
        if is_background {
            self.notify_shared_background_subscriptions(instance_id);
        }
        Ok((slot_id, client_id))
    }
    fn register_shared_slot(&mut self, instance_id: PluginId, slot_id: PluginId, kind: SlotKind) {
        self.shared_slot_owner.insert(slot_id, instance_id);
        if let Some(info) = self.shared_instances.get_mut(&instance_id) {
            info.slots.insert(slot_id);
            if kind == SlotKind::Background {
                info.background_slots.insert(slot_id);
            }
        }
    }
    fn unload_shared_slot(&mut self, slot_id: PluginId) {
        let Some(instance_id) = self.shared_slot_owner.remove(&slot_id) else {
            return;
        };
        self.plugin_map.lock().unwrap().remove_metadata(slot_id);
        let connected_clients: Vec<ClientId> = self.connected_clients.lock().unwrap().clone();
        let tear_down = match self.shared_instances.get_mut(&instance_id) {
            Some(info) => {
                info.slots.remove(&slot_id);
                if info.background_slots.remove(&slot_id) {
                    for client_id in &connected_clients {
                        let _ = self.senders.send_to_screen(
                            ScreenInstruction::UpdateBackgroundPluginSubscriptions(
                                slot_id,
                                *client_id,
                                HashSet::new(),
                            ),
                        );
                    }
                }
                info.slots.is_empty()
            },
            None => true,
        };
        if tear_down {
            if let Some(info) = self.shared_instances.remove(&instance_id) {
                self.shared_keys.remove(&info.key);
            }
            self.plugin_errors.forget(instance_id);
            self.plugin_executor.execute_plugin_unload(
                instance_id,
                move |senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                    remove_slot_job(senders, plugin_map, instance_id, slot_id, true);
                },
            );
            let pipes_to_release = self.pending_pipes.unload_plugin(&instance_id);
            self.send_pipe_releases(pipes_to_release);
            let prompt_actions = self.prompt_requests.plugin_unloaded(instance_id);
            self.apply_prompt_actions(prompt_actions);
            self.settings_entries_changed(|entries| entries.plugin_unloaded(instance_id));
        } else {
            self.plugin_executor.execute_for_plugin(
                instance_id,
                move |senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                    remove_slot_job(senders, plugin_map, instance_id, slot_id, false);
                },
            );
        }
        self.cached_plugin_map.clear();
        let plugin_list = self.plugin_map.lock().unwrap().list_plugins();
        let _ = self
            .senders
            .send_to_background_jobs(BackgroundJob::ReportPluginList(plugin_list));
    }
    fn shared_instances_matching(&self, run_plugin: &RunPlugin) -> Vec<PluginId> {
        let Some(instance_id) = self.shared_keys.get(&Self::shared_key_of(run_plugin)) else {
            return vec![];
        };
        let Some(info) = self.shared_instances.get(instance_id) else {
            return vec![];
        };
        let plugin_map = self.plugin_map.lock().unwrap();
        let matches = info.slots.iter().any(|slot_id| {
            plugin_map
                .metadata(*slot_id)
                .map(|metadata| {
                    metadata.plugin_config.initial_userspace_configuration
                        == run_plugin.configuration
                })
                .unwrap_or(false)
        });
        if matches {
            vec![*instance_id]
        } else {
            vec![]
        }
    }
    fn reload_shared_instance(&mut self, instance_id: PluginId) {
        if !self.shared_instances.contains_key(&instance_id) {
            return;
        }
        self.unregister_settings_entry(instance_id);
        let Some(info) = self.shared_instances.get(&instance_id) else {
            return;
        };
        let slot_ids: Vec<PluginId> = info.slots.iter().copied().collect();
        let mut loading_context = info.loading_context.clone();
        for slot_id in &slot_ids {
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::ClearLiveViewsOfPlugin(*slot_id));
        }
        if let Some(first_client_id) = self.get_first_client_id() {
            loading_context.client_id = first_client_id;
        }
        let loading_indication =
            LoadingIndication::new(loading_context.plugin_config.location.to_string());
        self.start_plugin_loading_indication(&slot_ids, &loading_indication);
        self.plugin_executor.execute_for_plugin(
            instance_id,
            move |senders, plugin_map, connected_clients, plugin_cache, engine| {
                start_instance_job(
                    senders,
                    plugin_map,
                    connected_clients,
                    plugin_cache,
                    engine,
                    loading_context,
                    true,
                    instance_id,
                    BTreeMap::new(),
                );
            },
        );
    }
    fn existing_shared_targets(
        &mut self,
        run_plugin: &RunPlugin,
        skip_cache: bool,
        client_id: Option<ClientId>,
    ) -> Option<Vec<(PluginId, Option<ClientId>)>> {
        let plugin_config = PluginConfig::from_run_plugin(run_plugin)?;
        if !self.module_is_shared(&plugin_config, skip_cache) {
            return None;
        }
        let instance_id = *self.shared_keys.get(&Self::shared_key_of(run_plugin))?;
        let info = self.shared_instances.get(&instance_id)?;
        let matching_slots: Vec<PluginId> = {
            let plugin_map = self.plugin_map.lock().unwrap();
            info.slots
                .iter()
                .copied()
                .filter(|slot_id| {
                    plugin_map
                        .metadata(*slot_id)
                        .map(|metadata| {
                            metadata.plugin_config.initial_userspace_configuration
                                == run_plugin.configuration
                        })
                        .unwrap_or(false)
                })
                .collect()
        };
        match matching_slots.as_slice() {
            [] => None,
            [slot_id] => Some(vec![(*slot_id, client_id)]),
            _ => Some(vec![(instance_id, client_id)]),
        }
    }
    fn notify_shared_background_subscriptions(&self, instance_id: PluginId) {
        let Some(info) = self.shared_instances.get(&instance_id) else {
            return;
        };
        if info.background_slots.is_empty() {
            return;
        }
        let subscriptions = self
            .plugin_map
            .lock()
            .unwrap()
            .shared_running_plugin(instance_id)
            .map(|(_, subscriptions)| subscriptions.lock().unwrap().clone());
        let Some(subscriptions) = subscriptions else {
            return;
        };
        let connected_clients: Vec<ClientId> = self.connected_clients.lock().unwrap().clone();
        for slot_id in &info.background_slots {
            for client_id in &connected_clients {
                let _ = self.senders.send_to_screen(
                    ScreenInstruction::UpdateBackgroundPluginSubscriptions(
                        *slot_id,
                        *client_id,
                        subscriptions.clone(),
                    ),
                );
            }
        }
    }
    fn add_client_to_shared_instances(&mut self, client_id: ClientId) {
        let instance_ids: Vec<PluginId> = self.shared_instances.keys().copied().collect();
        for instance_id in instance_ids {
            self.plugin_executor.execute_for_plugin(
                instance_id,
                move |senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                    client_job(senders, plugin_map, instance_id, client_id, true);
                },
            );
            if self.shared_instance_subscribes_to(instance_id, EventType::InitialKeybinds) {
                self.send_keybinds_payload_to_plugin(
                    instance_id,
                    client_id,
                    self.keybinds_of_client(client_id).as_ref().clone(),
                );
            }
            self.notify_shared_background_subscriptions(instance_id);
        }
    }
    fn remove_client_from_shared_instances(&mut self, client_id: ClientId) {
        let instance_ids: Vec<PluginId> = self.shared_instances.keys().copied().collect();
        for instance_id in instance_ids {
            self.plugin_executor.execute_for_plugin(
                instance_id,
                move |senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                    client_job(senders, plugin_map, instance_id, client_id, false);
                },
            );
            if let Some(info) = self.shared_instances.get(&instance_id) {
                for slot_id in &info.background_slots {
                    let _ = self.senders.send_to_screen(
                        ScreenInstruction::UpdateBackgroundPluginSubscriptions(
                            *slot_id,
                            client_id,
                            HashSet::new(),
                        ),
                    );
                }
            }
        }
    }
    pub fn update_client_visible_plugins(
        &mut self,
        visible_plugins: HashMap<ClientId, HashSet<PluginId>>,
    ) {
        for (instance_id, info) in self.shared_instances.iter() {
            let instance_id = *instance_id;
            let visible_slots: HashMap<ClientId, HashSet<PluginId>> = visible_plugins
                .iter()
                .map(|(client_id, plugin_ids)| {
                    (
                        *client_id,
                        plugin_ids
                            .iter()
                            .copied()
                            .filter(|plugin_id| info.slots.contains(plugin_id))
                            .collect(),
                    )
                })
                .collect();
            self.plugin_executor.execute_for_plugin(
                instance_id,
                move |senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                    visibility_job(senders, plugin_map, instance_id, visible_slots);
                },
            );
        }
    }
    fn prepare_shared_event(
        &self,
        instance_id: PluginId,
        event: &Event,
        client_id: Option<ClientId>,
    ) -> (Event, Option<SharedKeybinds>) {
        match event {
            Event::ModeUpdate(mode_info) => {
                let mut mode_info = mode_info.clone();
                mode_info.keybinds = vec![];
                if mode_info.base_mode.is_none() {
                    mode_info.base_mode = Some(
                        client_id
                            .and_then(|client_id| self.base_modes.get(&client_id).copied())
                            .unwrap_or(self.default_mode),
                    );
                }
                let keybinds = if self
                    .shared_instance_subscribes_to(instance_id, EventType::InitialKeybinds)
                {
                    None
                } else {
                    Some(match client_id {
                        Some(client_id) => self.keybinds_of_client(client_id).clone(),
                        None => self.default_keybinds.clone(),
                    })
                };
                (Event::ModeUpdate(mode_info), keybinds)
            },
            event => (event.clone(), None),
        }
    }
    fn push_shared_event(
        &self,
        batches: &mut BTreeMap<PluginId, Vec<SharedEventBatchEntry>>,
        instance_id: PluginId,
        slot_id: Option<PluginId>,
        client_id: Option<ClientId>,
        event: &Event,
    ) {
        let context = shared_event_context(event, slot_id, client_id);
        let (event, keybinds) = self.prepare_shared_event(instance_id, event, client_id);
        let batch = batches.entry(instance_id).or_default();
        if batch
            .iter()
            .any(|(existing, existing_context, existing_keybinds)| {
                existing_context == &context && existing == &event && existing_keybinds == &keybinds
            })
        {
            return;
        }
        batch.push((event, context, keybinds));
    }
    fn dispatch_shared_updates(
        &mut self,
        updates: Vec<(Option<PluginId>, Option<ClientId>, Event)>,
        shutdown_sender: Sender<()>,
    ) -> Vec<(Option<PluginId>, Option<ClientId>, Event)> {
        if self.shared_instances.is_empty() {
            return updates;
        }
        let mut batches: BTreeMap<PluginId, Vec<SharedEventBatchEntry>> = BTreeMap::new();
        let mut legacy_updates = vec![];
        let all_instance_ids: Vec<PluginId> = self.shared_instances.keys().copied().collect();
        for (plugin_id, client_id, event) in updates {
            match plugin_id {
                Some(plugin_id) => match self.shared_instance_of(plugin_id) {
                    Some(instance_id) => {
                        let slot_id = if plugin_id != instance_id {
                            Some(plugin_id)
                        } else {
                            None
                        };
                        self.push_shared_event(
                            &mut batches,
                            instance_id,
                            slot_id,
                            client_id,
                            &event,
                        );
                    },
                    None => legacy_updates.push((Some(plugin_id), client_id, event)),
                },
                None => {
                    for instance_id in &all_instance_ids {
                        self.push_shared_event(&mut batches, *instance_id, None, client_id, &event);
                    }
                    legacy_updates.push((None, client_id, event));
                },
            }
        }
        for (instance_id, events) in batches {
            let _s = shutdown_sender.clone();
            self.plugin_executor.execute_for_plugin(
                instance_id,
                move |senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                    let _s = _s;
                    apply_events_job(senders, plugin_map, instance_id, events);
                },
            );
        }
        legacy_updates
    }
    fn dispatch_shared_pipes(
        &mut self,
        messages: Vec<(Option<PluginId>, Option<ClientId>, PipeMessage)>,
        shutdown_sender: Sender<()>,
        notification_end: &mut Option<NotificationEnd>,
    ) -> Vec<(Option<PluginId>, Option<ClientId>, PipeMessage)> {
        if self.shared_instances.is_empty() {
            return messages;
        }
        let mut batches: BTreeMap<PluginId, Vec<(PipeMessage, EventContext)>> = BTreeMap::new();
        let mut legacy_messages = vec![];
        let all_instance_ids: Vec<PluginId> = self.shared_instances.keys().copied().collect();
        for (plugin_id, client_id, pipe_message) in messages {
            let targets: Vec<(PluginId, Option<PluginId>)> = match plugin_id {
                Some(plugin_id) => match self.shared_instance_of(plugin_id) {
                    Some(instance_id) => {
                        let slot_id = if plugin_id != instance_id {
                            Some(plugin_id)
                        } else {
                            None
                        };
                        vec![(instance_id, slot_id)]
                    },
                    None => {
                        legacy_messages.push((Some(plugin_id), client_id, pipe_message));
                        continue;
                    },
                },
                None => {
                    legacy_messages.push((None, client_id, pipe_message.clone()));
                    all_instance_ids.iter().map(|id| (*id, None)).collect()
                },
            };
            for (instance_id, slot_id) in targets {
                let context = EventContext { slot_id, client_id };
                let batch = batches.entry(instance_id).or_default();
                if batch.iter().any(|(existing, existing_context)| {
                    existing == &pipe_message && existing_context == &context
                }) {
                    continue;
                }
                if let PipeSource::Cli(pipe_id) = &pipe_message.source {
                    self.pending_pipes.mark_being_processed(
                        pipe_id,
                        &instance_id,
                        &SHARED_PIPE_CLIENT,
                    );
                }
                batch.push((pipe_message.clone(), context));
            }
        }
        for (instance_id, messages) in batches {
            let _s = shutdown_sender.clone();
            let notification_end = notification_end.take();
            self.plugin_executor.execute_for_plugin(
                instance_id,
                move |senders, plugin_map, _connected_clients, _plugin_cache, _engine| {
                    let _s = _s;
                    apply_pipes_job(senders, plugin_map, instance_id, messages);
                    drop(notification_end);
                },
            );
        }
        legacy_messages
    }
    pub fn detect_and_notify_plugin_config_changes(
        &mut self,
        new_plugins: &PluginAliases,
        shutdown_send: Sender<()>,
    ) -> Result<()> {
        let err_context = || "failed to detect plugin config changes";

        let shared_slots: Vec<PluginId> = self.shared_slot_owner.keys().copied().collect();
        for slot_id in shared_slots {
            let Some(run_plugin) = self.run_plugin_of_plugin_id(slot_id) else {
                continue;
            };
            let candidates: Vec<RunPlugin> = new_plugins
                .aliases
                .values()
                .map(|run_plugin| canonical_run_plugin(run_plugin))
                .filter(|candidate| candidate.location == run_plugin.location)
                .collect();
            if candidates
                .iter()
                .any(|candidate| candidate.configuration == run_plugin.configuration)
            {
                continue;
            }
            if let [candidate] = candidates.as_slice() {
                let event =
                    Event::PluginConfigurationChanged(candidate.configuration.inner().clone());
                self.update_plugins(vec![(Some(slot_id), None, event)], shutdown_send.clone())
                    .with_context(err_context)?;
            }
        }

        // Get all running plugins
        let running_plugins = self.plugin_map.lock().unwrap().running_plugins();

        for (plugin_id, client_id, running_plugin) in running_plugins {
            let running_plugin = running_plugin.lock().unwrap();
            let plugin_env = &running_plugin.store.data();
            let current_config = &plugin_env.plugin.initial_userspace_configuration;
            let plugin_location = &plugin_env.plugin.location;

            // Look up this plugin in the new config by location
            // Note: PluginAliases is HashMap<String, RunPlugin>, so we need to iterate
            let new_config_for_location = new_plugins
                .aliases
                .values()
                .find(|run_plugin| &run_plugin.location == plugin_location)
                .map(|run_plugin| &run_plugin.configuration);

            if let Some(new_config) = new_config_for_location {
                // Compare configurations - only fire event if changed
                if current_config != new_config {
                    drop(running_plugin); // Release lock before sending

                    let event = Event::PluginConfigurationChanged(new_config.inner().clone());
                    let updates = vec![(Some(plugin_id), Some(client_id), event)];
                    self.update_plugins(updates, shutdown_send.clone())
                        .with_context(err_context)?;
                }
            }
        }

        Ok(())
    }
}

/// The same plugin, as reloads and pipes find one: its location and
/// configuration.
fn same_plugin(a: &RunPlugin, b: &RunPlugin) -> bool {
    a.location == b.location && a.configuration == b.configuration
}

pub fn handle_plugin_successful_loading(
    senders: &ThreadSenders,
    plugin_id: PluginId,
    plugin_list: BTreeMap<PluginId, RunPlugin>,
) {
    let _ = senders.send_to_background_jobs(BackgroundJob::StopPluginLoadingAnimation(plugin_id));
    let _ = senders.send_to_screen(ScreenInstruction::RequestStateUpdateForPlugins);
    let _ = senders.send_to_background_jobs(BackgroundJob::ReportPluginList(plugin_list));
    let _ = senders.send_to_plugin(PluginInstruction::RequestStateUpdateForPlugin(plugin_id));
}

pub fn handle_plugin_loading_failure(
    senders: &ThreadSenders,
    plugin_id: PluginId,
    loading_indication: &mut LoadingIndication,
    error: impl super::error_log::LoadFailure,
    client_id: Option<ClientId>,
) {
    log::error!("{:?}", error);
    super::error_log::report(
        senders,
        plugin_id,
        zellij_utils::diagnostics::PluginErrorKind::LoadFailed,
        None,
        None,
        super::error_log::Message::new(&error.redacted_reason(), &format!("{:?}", error)),
    );
    let _ = senders.send_to_background_jobs(BackgroundJob::StopPluginLoadingAnimation(plugin_id));
    loading_indication.indicate_loading_error(format!("{:?}", error));
    let _ = senders.send_to_screen(ScreenInstruction::UpdatePluginLoadingStage(
        plugin_id,
        loading_indication.clone(),
    ));
    if let Some(client_id) = client_id {
        let _ = senders.send_to_server(ServerInstruction::LogError(
            vec![format!("{:?}", error)],
            client_id,
            None,
        ));
    }
}

// TODO: move to permissions?
pub fn check_event_permission(
    plugin_env: &PluginEnv,
    event: &Event,
) -> (PermissionStatus, Option<PermissionType>) {
    if plugin_env.plugin.is_builtin() {
        // built-in plugins can do all the things because they're part of the application and
        // there's no use to deny them anything
        return (PermissionStatus::Granted, None);
    }
    let permission = match event {
        Event::ModeUpdate(..)
        | Event::TabUpdate(..)
        | Event::PaneUpdate(..)
        | Event::SessionUpdate(..)
        | Event::CopyToClipboard(..)
        | Event::SystemClipboardFailure
        | Event::CommandPaneOpened(..)
        | Event::CommandPaneExited(..)
        | Event::PaneClosed(..)
        | Event::EditPaneOpened(..)
        | Event::EditPaneExited(..)
        | Event::FailedToWriteConfigToDisk(..)
        | Event::CommandPaneReRun(..)
        | Event::CwdChanged(..)
        | Event::CommandChanged(..)
        | Event::AvailableLayoutInfo(..)
        | Event::AvailableKeybindPresets(..)
        | Event::PluginConfigurationChanged(..)
        | Event::HighlightClicked { .. }
        | Event::SoftKeyboardVisibilityChanged(..)
        | Event::HintText(..)
        | Event::ActivePaneScroll(..)
        | Event::NestedSessionModeUpdate { .. }
        | Event::NestedSessionEnded { .. }
        | Event::ContextMenu(..)
        | Event::SessionSuggestions(..)
        | Event::SessionCountsUpdate(..)
        | Event::FolderSessionsUpdate(..)
        | Event::TerminalCommandSubmitted
        | Event::SavedSessionPreview(..)
        | Event::PaneAttentionChanged(..)
        | Event::PromptShown(..)
        | Event::CommandStarted(..)
        | Event::CommandFinished(..)
        | Event::GlobalAttentionUpdate(..)
        | Event::SessionHistoryUpdate(..)
        | Event::DesktopIntegration(..)
        | Event::PluginSettingsEntries(..)
        | Event::InputReceived => PermissionType::ReadApplicationState,
        Event::SessionPreview(..) => PermissionType::ReadPaneContents,
        Event::ConfigChangesDropped(..) | Event::ConfigFileChangedSinceRead => {
            PermissionType::Reconfigure
        },
        Event::WebServerStatus(..) => PermissionType::StartWebServer,
        Event::PaneRenderReport(..) => PermissionType::ReadPaneContents,
        Event::LiveViewStateChanged { .. } => PermissionType::ReadPaneContents,
        Event::UserAction(..) => PermissionType::InterceptInput,
        Event::RemoteConnectionsUpdate(..) => PermissionType::ManageRemoteConnections,
        Event::Diagnostics(..) | Event::PluginApiTrace(..) => PermissionType::ReadDiagnostics,
        _ => return (PermissionStatus::Granted, None),
    };

    if let Some(permissions) = plugin_env.permissions.lock().unwrap().as_ref() {
        if permissions.contains(&permission) {
            return (PermissionStatus::Granted, None);
        }
    }

    (PermissionStatus::Denied, Some(permission))
}

fn can_read_command_text(plugin_env: &PluginEnv) -> bool {
    if plugin_env.plugin.is_builtin() {
        return true;
    }
    plugin_env
        .permissions
        .lock()
        .unwrap()
        .as_ref()
        .map(|permissions| permissions.contains(&PermissionType::ReadPaneContents))
        .unwrap_or(false)
}

fn redact_pane_info(pane_info: &mut zellij_utils::data::PaneInfo) {
    pane_info.attention = std::mem::take(&mut pane_info.attention).without_command_text();
    pane_info.command_state = std::mem::take(&mut pane_info.command_state).without_command_text();
}

pub fn redact_event_for_plugin(plugin_env: &PluginEnv, event: &mut Event) {
    if can_read_command_text(plugin_env) {
        return;
    }
    match event {
        Event::PaneUpdate(manifest) => {
            for pane_infos in manifest.panes.values_mut() {
                for pane_info in pane_infos.iter_mut() {
                    redact_pane_info(pane_info);
                }
            }
        },
        Event::PaneAttentionChanged(_, attention) => {
            *attention = std::mem::take(attention).without_command_text();
        },
        Event::CommandStarted(_, command) => {
            *command = None;
        },
        Event::CommandFinished(_, outcome) => {
            outcome.command = None;
        },
        Event::GlobalAttentionUpdate(global) => {
            *global = std::mem::take(global).without_command_text();
        },
        Event::SessionUpdate(sessions, _) => {
            for session in sessions.iter_mut() {
                for pane_infos in session.panes.panes.values_mut() {
                    for pane_info in pane_infos.iter_mut() {
                        redact_pane_info(pane_info);
                    }
                }
            }
        },
        Event::SavedSessionPreview(preview) => {
            for tab in preview.tabs.iter_mut() {
                for pane in tab.panes.iter_mut() {
                    pane.contents = None;
                }
            }
        },
        _ => {},
    }
}

pub(crate) fn apply_pending_popup_size(running_plugin: &mut RunningPlugin) -> bool {
    let Some((columns, rows)) = running_plugin.store.data_mut().pending_popup_size.take() else {
        return false;
    };
    let changed = running_plugin.rows != rows || running_plugin.columns != columns;
    running_plugin.rows = rows;
    running_plugin.columns = columns;
    changed
}

/// `event` as a plugin reads it, or `None` for an action it has no form
/// for, such as the command line's `dump-diagnostics`: plugins watching
/// actions don't hear of those. Converted on delivery, so a session without
/// such a plugin never pays for it.
pub(crate) fn event_for_plugin(
    event: Event,
    keybinds: Option<&zellij_utils::data::KeybindsVec>,
) -> std::result::Result<Option<ProtobufEvent>, &'static str> {
    let is_action = matches!(event, Event::UserAction(..));
    match event_to_protobuf_with_keybinds(event, keybinds) {
        Ok(protobuf_event) => Ok(Some(protobuf_event)),
        Err(_) if is_action => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether `event` holds diagnostics made while `redact_diagnostics` was
/// off, now that it's on: it waited past the change, in an executor's queue
/// or a loading plugin's cache. It's dropped before the plugin gets it, and
/// a trace batch counts as missed for `reader`, so its next batch says so.
pub(crate) fn drops_stale_diagnostics(
    event: &Event,
    api_trace: &super::api_trace::ApiTrace,
    reader: super::api_trace::Reader,
) -> bool {
    if !api_trace.redacts() {
        return false;
    }
    match event {
        Event::Diagnostics(report) => !report.redacted,
        Event::PluginApiTrace(batch) if !batch.redacted => {
            api_trace.miss(reader, batch);
            true
        },
        _ => false,
    }
}

/// Whether a plugin still loading keeps `event`, to get it once loaded. Not
/// the trace: it's live, so a plugin that wasn't running misses its batches
/// rather than getting them all replayed. Not an action no plugin can read:
/// it would only be skipped then. Telling takes converting the action, paid
/// only while plugins load.
pub(crate) fn kept_for_replay(event: &Event) -> bool {
    match event {
        Event::PluginApiTrace(..) => false,
        Event::UserAction(..) => !matches!(event_for_plugin(event.clone(), None), Ok(None)),
        _ => true,
    }
}

/// Returns whether the plugin got the event: not when it can't read it,
/// such as an action with no plugin form, or lacks the permission it
/// needs. Then there's nothing for the screen.
pub fn apply_event_to_plugin(
    plugin_id: PluginId,
    client_id: ClientId,
    running_plugin: &mut RunningPlugin,
    event: &Event,
    plugin_render_assets: &mut Vec<PluginRenderAsset>,
    senders: ThreadSenders,
    plugin_subscriptions: &HashSet<EventType>,
) -> Result<bool> {
    let instance = running_plugin.instance.clone();
    let mut delivered = false;

    let err_context = || format!("Failed to apply event to plugin {plugin_id}");
    // While the API trace runs, it tallies the events each plugin receives
    // and the time they cost it.
    let counter = {
        let api_trace = &running_plugin.store.data().api_trace;
        api_trace
            .counts_events_of(running_plugin.store.data().plugin_id)
            .then(|| api_trace.clone())
    };
    if drops_stale_diagnostics(
        event,
        &running_plugin.store.data().api_trace,
        (plugin_id, Some(client_id)),
    ) {
        return Ok(false);
    }
    let event_type = EventType::from(event);
    match check_event_permission(running_plugin.store.data(), event) {
        (PermissionStatus::Granted, _) => {
            let mut event = event.clone();
            redact_event_for_plugin(running_plugin.store.data(), &mut event);
            let mut keybinds = None;
            if let Event::ModeUpdate(mode_info) = &mut event {
                mode_info.keybinds = vec![];
                if mode_info.base_mode.is_none() {
                    mode_info.base_mode = Some(running_plugin.store.data().default_mode);
                }
                if !plugin_subscriptions.contains(&EventType::InitialKeybinds) {
                    keybinds = Some(running_plugin.store.data().keybinds.clone());
                }
            }
            let is_permission_request_result = matches!(event, Event::PermissionRequestResult(..));
            let protobuf_event = match event_for_plugin(event, keybinds.as_deref()) {
                Ok(Some(protobuf_event)) => Ok(protobuf_event),
                Ok(None) => return Ok(false),
                Err(error) => Err(error),
            };
            let protobuf_event = match protobuf_event {
                Ok(protobuf_event) if running_plugin.built_against_0_45 => {
                    match released_contract::event_for_0_45_plugin(protobuf_event) {
                        Some(protobuf_event) => Ok(protobuf_event),
                        None => return Ok(false),
                    }
                },
                other => other,
            };
            match protobuf_event {
                Ok(protobuf_event) => {
                    let update = instance
                        .get_typed_func::<(), i32>(&mut running_plugin.store, "update")
                        .with_context(err_context)?;
                    wasi_write_object(running_plugin.store.data(), &protobuf_event.encode_to_vec())
                        .with_context(err_context)?;
                    let traced_update = counter
                        .as_ref()
                        .map(|counter| counter.start_call(plugin_id, CallKind::Update));
                    let should_render = update
                        .call(&mut running_plugin.store, ())
                        .with_context(err_context)?;
                    delivered = true;
                    if let Some(call) = traced_update {
                        call.delivered(event_type);
                    }
                    let mut should_render = should_render == 1;
                    if is_permission_request_result {
                        // we always render in this case, otherwise the request permission screen stays on
                        // screen
                        should_render = true;
                    }
                    if apply_pending_popup_size(running_plugin) {
                        should_render = true;
                    }
                    let rows = running_plugin.rows;
                    let columns = running_plugin.columns;
                    if rows > 0 && columns > 0 && should_render {
                        let traced_render = counter
                            .as_ref()
                            .map(|counter| counter.start_call(plugin_id, CallKind::Render));
                        let rendered_bytes = instance
                            .get_typed_func::<(i32, i32), ()>(&mut running_plugin.store, "render")
                            .and_then(|render| {
                                render
                                    .call(&mut running_plugin.store, (rows as i32, columns as i32))
                            })
                            .map_err(|e| anyhow!(e))
                            .and_then(|_| {
                                wasi_read_string(running_plugin.store.data())
                                    .map_err(|e| anyhow!(e))
                            })
                            .with_context(err_context)?;
                        if let Some(call) = traced_render {
                            call.rendered();
                        }
                        let pipes_to_block_or_unblock =
                            pipes_to_block_or_unblock(running_plugin, None);
                        let plugin_render_asset = PluginRenderAsset::new(
                            plugin_id,
                            client_id,
                            rendered_bytes.as_bytes().to_vec(),
                        )
                        .with_pipes(pipes_to_block_or_unblock)
                        .rendered_at(rows, columns);
                        plugin_render_assets.push(plugin_render_asset);
                    } else {
                        // This is a bit of a hack to get around the fact that plugins are allowed not to
                        // render and still unblock CLI pipes
                        let pipes_to_block_or_unblock =
                            pipes_to_block_or_unblock(running_plugin, None);
                        let plugin_render_asset =
                            PluginRenderAsset::new(plugin_id, client_id, vec![])
                                .with_pipes(pipes_to_block_or_unblock);
                        let _ = senders
                            .send_to_plugin(PluginInstruction::UnblockCliPipes(vec![
                                plugin_render_asset,
                            ]))
                            .context("failed to unblock input pipe");
                    }
                },
                Err(e) => {
                    log::error!("Failed to convert to protobuf: {:?}", e);
                },
            }
        },
        (PermissionStatus::Denied, permission) => {
            log::error!(
                "PluginId '{}' permission '{}' is not allowed - Event '{:?}' denied",
                plugin_id,
                permission
                    .map(|p| p.to_string())
                    .unwrap_or("UNKNOWN".to_owned()),
                EventType::from_str(&event.to_string()).with_context(err_context)?
            );
        },
    }
    Ok(delivered)
}

/// A crash, from the error the plugin's call ended in: shown in its pane,
/// and recorded in its error log unless `panic_reported`, when the panic
/// that caused it was.
pub fn handle_plugin_crash(
    plugin_id: PluginId,
    message: String,
    senders: ThreadSenders,
    panic_reported: bool,
) {
    if !panic_reported {
        super::error_log::report(
            &senders,
            plugin_id,
            zellij_utils::diagnostics::PluginErrorKind::Crashed,
            None,
            None,
            super::error_log::crash_message(&message),
        );
    }
    show_plugin_crash(plugin_id, message, &senders);
}

/// Whether the plugin's panic hook reported a panic during the call that
/// just ended: then the call's trap is that panic. Taking it clears it.
pub fn took_reported_panic(running_plugin: &RunningPlugin) -> bool {
    running_plugin
        .store
        .data()
        .panic_reported
        .swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// Shows a crash in the plugin's pane, without recording it.
pub fn show_plugin_crash(plugin_id: PluginId, message: String, senders: &ThreadSenders) {
    let mut loading_indication = LoadingIndication::new("Panic!".to_owned());
    loading_indication.indicate_loading_error(message);
    let _ = senders.send_to_screen(ScreenInstruction::UpdatePluginLoadingStage(
        plugin_id,
        loading_indication,
    ));
    let _ = senders.send_to_plugin(PluginInstruction::UnregisterSettingsEntry(plugin_id));
}

pub fn apply_before_close_event_to_plugin(
    plugin_id: PluginId,
    client_id: ClientId,
    running_plugin: &mut RunningPlugin,
    senders: ThreadSenders,
) -> Result<()> {
    let instance = &running_plugin.instance;

    let err_context = || format!("Failed to apply event to plugin {plugin_id}");
    let event = Event::BeforeClose;
    let protobuf_event: ProtobufEvent = event
        .clone()
        .try_into()
        .map_err(|e| anyhow!("Failed to convert to protobuf: {:?}", e))?;
    let update = instance
        .get_typed_func::<(), i32>(&mut running_plugin.store, "update")
        .with_context(err_context)?;
    wasi_write_object(running_plugin.store.data(), &protobuf_event.encode_to_vec())
        .with_context(err_context)?;
    let _should_render = update
        .call(&mut running_plugin.store, ())
        .with_context(err_context)?;
    let pipes_to_block_or_unblock = pipes_to_block_or_unblock(running_plugin, None);
    let plugin_render_asset =
        PluginRenderAsset::new(plugin_id, client_id, vec![]).with_pipes(pipes_to_block_or_unblock);
    let _ = senders
        .send_to_plugin(PluginInstruction::UnblockCliPipes(vec![
            plugin_render_asset,
        ]))
        .context("failed to unblock input pipe");
    Ok(())
}

fn change_host_dir_of_running_plugin(
    running_plugin: &mut RunningPlugin,
    new_host_dir: &PathBuf,
) -> Result<()> {
    if !new_host_dir.try_exists().unwrap_or(false) {
        return Err(anyhow!("Folder {} does not exist", new_host_dir.display()));
    }
    let plugin_env = running_plugin.store.data_mut();
    let wasi_ctx = PluginLoader::create_wasi_ctx(
        new_host_dir,
        &plugin_env.plugin_own_data_dir,
        &plugin_env.plugin_own_cache_dir,
        &ZELLIJ_TMP_DIR,
        &plugin_env.plugin.location.to_string(),
        plugin_env.plugin_id,
        plugin_env.stdin_pipe.clone(),
        plugin_env.stdout_pipe.clone(),
    )?;
    drop(std::mem::replace(&mut plugin_env.wasi_ctx, wasi_ctx));
    plugin_env.plugin_cwd = new_host_dir.clone();
    Ok(())
}

pub(crate) fn is_hover(event: &Event) -> bool {
    matches!(
        event,
        Event::Mouse(zellij_utils::data::Mouse::Hover(..))
            | Event::MouseWithModifiers(zellij_utils::data::Mouse::Hover(..), _)
    )
}

#[cfg(test)]
#[path = "unit/hover_merge_tests.rs"]
mod hover_merge_tests;

#[cfg(test)]
#[path = "unit/startup_tests.rs"]
mod startup_tests;

#[cfg(test)]
#[path = "unit/load_state_tests.rs"]
mod load_state_tests;
