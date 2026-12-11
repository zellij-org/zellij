mod api_trace;
mod error_log;
mod linear_memory;
mod pinned_executor;
mod pipes;
mod plugin_loader;
mod plugin_map;
mod plugin_worker;
mod prompt_requests;
mod settings_entries;
mod shared;
mod wasm_bridge;
mod watch_filesystem;
mod zellij_exports;
use log::info;

pub(crate) use linear_memory::PluginLinearMemory;
pub use pinned_executor::PinnedExecutor;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::PathBuf,
    time::Duration,
};
use wasmi::Engine;

use crate::diagnostics::DiagnosticsReplyTo;
use crate::panes::PaneId;
use crate::route::NotificationEnd;
use crate::screen::ScreenInstruction;
use crate::session_layout_metadata::SessionLayoutMetadata;
use crate::{pty::PtyInstruction, thread_bus::Bus, ClientId, ServerInstruction, SharedKeybinds};
use zellij_utils::data::PaneRenderReport;
use zellij_utils::diagnostics::DiagnosticsReport;
use zellij_utils::input::layout::TabLayoutInfo;

pub use prompt_requests::{PopupRequest, PromptCaller, SERVER_NOTICE_CALLER_ID};
pub use wasm_bridge::PluginRenderAsset;
use wasm_bridge::{PipePopupRoute, WasmBridge};

use crate::tab::{PopupBehavior, PopupPlacement};
use zellij_utils::{
    data::{
        ClientInfo, CommandOrPlugin, Event, EventType, FloatingPaneCoordinates, InputMode,
        KeybindPresetInfo, KeybindPresetWithError, LayoutInfo, LayoutWithError, MessageToPlugin,
        OutsideClick, PermissionStatus, PermissionType, PipeMessage, PipePopupPlacement,
        PipeSource, SettingKey, WebServerStatus,
    },
    errors::{prelude::*, ContextType, PluginContext},
    input::{
        actions::Action,
        command::TerminalAction,
        layout::{FloatingPaneLayout, Layout, Run, RunPlugin, RunPluginOrAlias, TiledPaneLayout},
        plugins::PluginAliases,
    },
    pane_size::Size,
    prompt::{PromptRequest, PromptResult},
    session_serialization,
};

pub type PluginId = u32;

#[derive(Clone, Debug)]
pub struct DumpSessionLayoutResponse {
    pub layout_result: Result<String, String>,
    pub metadata: Option<zellij_utils::data::LayoutMetadata>,
}

#[derive(Clone, Debug)]
pub enum PluginInstruction {
    Load(
        Option<bool>,   // should float
        bool,           // should be opened in place
        bool,           // close_replaced_pane
        Option<String>, // pane title
        RunPluginOrAlias,
        Option<usize>,  // tab index
        Option<PaneId>, // pane id to replace if this is to be opened "in-place"
        ClientId,
        Size,
        Option<PathBuf>,  // cwd
        Option<PluginId>, // the focused plugin id if relevant
        bool,             // skip cache
        Option<bool>,     // should focus plugin
        Option<FloatingPaneCoordinates>,
        Option<NotificationEnd>, // completion signal
    ),
    LoadBackgroundPlugin(RunPluginOrAlias, ClientId),
    Update(Vec<(Option<PluginId>, Option<ClientId>, Event)>), // Focused plugin / broadcast, client_id, event data
    Unload(PluginId),                                         // plugin_id
    Reload(
        Option<bool>,   // should float
        Option<String>, // pane title
        RunPluginOrAlias,
        usize, // tab index
        Size,
        Option<NotificationEnd>,
    ),
    ReloadPluginWithId(u32),
    Resize(PluginId, usize, usize), // plugin_id, columns, rows
    AddClient(ClientId),
    RemoveClient(ClientId),
    UpdatePluginTabIndices(Vec<(PluginId, usize)>),
    UpdateClientVisiblePlugins(HashMap<ClientId, HashSet<PluginId>>),
    NewTab(
        Option<PathBuf>,
        Option<TerminalAction>,
        Option<TiledPaneLayout>,
        Vec<FloatingPaneLayout>,
        usize,                        // tab_id
        Option<Vec<CommandOrPlugin>>, // initial_panes
        bool,                         // block_on_first_terminal
        bool,                         // should change focus to new tab
        (ClientId, bool),             // bool -> is_web_client
        Option<NotificationEnd>,      // completion signal
    ),
    OverrideLayout(
        Option<PathBuf>,        // cwd
        Option<TerminalAction>, // default_shell
        Vec<TabLayoutInfo>,     // layouts for each tab
        bool,                   // retain_existing_terminal_panes
        bool,                   // retain_existing_plugin_panes
        ClientId,
        Option<NotificationEnd>,
    ),
    ApplyCachedEvents {
        plugin_ids: Vec<PluginId>,
        done_receiving_permissions: bool,
    },
    ApplyCachedWorkerMessages(PluginId),
    PostMessagesToPluginWorker(
        PluginId,
        ClientId,
        String, // worker name
        Vec<(
            String, // serialized message name
            String, // serialized payload
        )>,
    ),
    PostMessageToPlugin(
        PluginId,
        ClientId,
        String, // serialized message
        String, // serialized payload
    ),
    PluginSubscribedToEvents(PluginId, ClientId, HashSet<EventType>),
    PermissionRequestResult(
        PluginId,
        Option<ClientId>,
        Vec<PermissionType>,
        PermissionStatus,
        Option<PathBuf>,
    ),
    DumpLayout(SessionLayoutMetadata, ClientId, Option<NotificationEnd>),
    ListClientsMetadata(SessionLayoutMetadata, ClientId, Option<NotificationEnd>),
    DumpLayoutToPlugin {
        session_layout_metadata: SessionLayoutMetadata,
        plugin_id: PluginId,
        response_channel: crossbeam::channel::Sender<DumpSessionLayoutResponse>,
    },
    LogLayoutToHd(SessionLayoutMetadata),
    CliPipe {
        pipe_id: String,
        name: String,
        payload: Option<String>,
        plugin: Option<String>,
        args: Option<BTreeMap<String, String>>,
        configuration: Option<BTreeMap<String, String>>,
        floating: Option<bool>,
        pane_id_to_replace: Option<PaneId>,
        pane_title: Option<String>,
        cwd: Option<PathBuf>,
        skip_cache: bool,
        cli_client_id: ClientId,
        caller_pane_id: Option<PaneId>,
        popup: Option<PipePopupPlacement>,
        popup_focused: bool,
        popup_capture_all_keys: bool,
        popup_outside_click: OutsideClick,
    },
    SetCliPipeExitCode {
        pipe_id: String,
        exit_code: i32,
        plugin_id: PluginId,
    },
    PipePopupFailed {
        pipe_id: String,
        error: String,
    },
    PromptRequest {
        caller: PromptCaller,
        owner_client_id: ClientId,
        caller_pane_id: Option<PaneId>,
        request: PromptRequest,
    },
    PromptReplied {
        prompt_plugin_id: PluginId,
        request_id: u64,
        result: PromptResult,
    },
    PromptPopupFailed {
        caller: PromptCaller,
        error: String,
    },
    WithdrawPrompt(PromptCaller),
    KeybindPipe {
        name: String,
        payload: Option<String>,
        plugin: Option<String>,
        args: Option<BTreeMap<String, String>>,
        configuration: Option<BTreeMap<String, String>>,
        floating: Option<bool>,
        pane_id_to_replace: Option<PaneId>,
        pane_title: Option<String>,
        cwd: Option<PathBuf>,
        skip_cache: bool,
        cli_client_id: ClientId,
        plugin_and_client_id: Option<(u32, ClientId)>,
        notification_end: Option<NotificationEnd>,
        client_local: bool,
    },
    CachePluginEvents {
        plugin_id: PluginId,
    },
    MessageFromPlugin {
        source_plugin_id: u32,
        source_client_id: ClientId,
        message: MessageToPlugin,
    },
    UnblockCliPipes(Vec<PluginRenderAsset>),
    Reconfigure {
        client_id: ClientId,
        keybinds: Option<SharedKeybinds>,
        default_mode: Option<InputMode>,
        default_shell: Option<TerminalAction>,
        layout_dir: Option<PathBuf>,
        was_written_to_disk: bool,
    },
    /// The session's `redact_diagnostics` changed: on while any attached
    /// client's configuration turns it on.
    RedactDiagnostics(bool),
    FailedToWriteConfigToDisk {
        file_path: Option<PathBuf>,
    },
    ConfigWasWrittenToDisk,
    ConfigChangesDropped(ClientId, Vec<SettingKey>),
    ConfigFileChangedSinceRead(ClientId),
    WatchFilesystem,
    ListClientsToPlugin(SessionLayoutMetadata, PluginId, ClientId),
    DeliverDiagnostics(DiagnosticsReport, DiagnosticsReplyTo),
    RecordPluginError(PluginId, error_log::ErrorReport),
    /// A plugin instance's commands ran into errors: take all it gathered.
    RecordPluginErrors(PluginId, error_log::ErrorReports),
    /// A plugin subscribed to or unsubscribed from `PluginApiTrace`.
    ApiTraceSubscriptionsChanged,
    /// Send the trace records waiting to the trace's subscribers.
    FlushApiTrace,
    ChangePluginHostDir(PathBuf, PluginId, ClientId),
    WebServerStarted(String), // String -> the base url of the web server
    FailedToStartWebServer(String),
    PaneRenderReport(PaneRenderReport),
    UserInput {
        client_id: ClientId,
        action: Action,
        terminal_id: Option<u32>,
        cli_client_id: Option<ClientId>,
    },
    LayoutListUpdate(Vec<LayoutInfo>, Vec<LayoutWithError>),
    KeybindPresetListUpdate(Vec<KeybindPresetInfo>, Vec<KeybindPresetWithError>),
    GlobalAttentionUpdate(zellij_utils::attention::GlobalAttention),
    SessionHistoryUpdate(ClientId, zellij_utils::session_history::SessionHistoryInfo),
    RequestStateUpdateForPlugin(PluginId),
    RegisterSettingsEntry {
        plugin_id: PluginId,
        plugin_identity: settings_entries::PluginIdentity,
        title: String,
    },
    UnregisterSettingsEntry(PluginId),
    UpdateSessionSaveTime(u64), // u64 = milliseconds since UNIX epoch
    GetLastSessionSaveTime {
        response_channel: crossbeam::channel::Sender<Option<u64>>,
    },
    DetectPluginConfigChanges(PluginAliases),
    HighlightClicked {
        plugin_id: u32,
        client_id: ClientId,
        pane_id: PaneId,
        pattern: String,
        matched_string: String,
        context: BTreeMap<String, String>,
    },
    LoadPopup {
        run_plugin_or_alias: RunPluginOrAlias,
        tab_id: usize,
        tab_index: usize,
        client_id: ClientId,
        placement: PopupPlacement,
        behavior: PopupBehavior,
        anchor_pane: Option<PaneId>,
        size: Size,
        initial_events: Vec<Event>,
        pipe: Option<(PopupRequest, BTreeMap<String, String>)>,
    },
    PopupBecamePane {
        plugin_id: PluginId,
        client_id: ClientId,
        pipe_after: Option<String>,
    },
    Exit,
}

impl From<&PluginInstruction> for PluginContext {
    fn from(plugin_instruction: &PluginInstruction) -> Self {
        match *plugin_instruction {
            PluginInstruction::Load(..) => PluginContext::Load,
            PluginInstruction::LoadBackgroundPlugin(..) => PluginContext::LoadBackgroundPlugin,
            PluginInstruction::LoadPopup { .. } => PluginContext::LoadPopup,
            PluginInstruction::Update(..) => PluginContext::Update,
            PluginInstruction::Unload(..) => PluginContext::Unload,
            PluginInstruction::Reload(..) => PluginContext::Reload,
            PluginInstruction::ReloadPluginWithId(..) => PluginContext::ReloadPluginWithId,
            PluginInstruction::Resize(..) => PluginContext::Resize,
            PluginInstruction::Exit => PluginContext::Exit,
            PluginInstruction::AddClient(_) => PluginContext::AddClient,
            PluginInstruction::RemoveClient(_) => PluginContext::RemoveClient,
            PluginInstruction::UpdatePluginTabIndices(..) => PluginContext::UpdatePluginTabIndices,
            PluginInstruction::UpdateClientVisiblePlugins(..) => {
                PluginContext::UpdateClientVisiblePlugins
            },
            PluginInstruction::NewTab(..) => PluginContext::NewTab,
            PluginInstruction::OverrideLayout(..) => PluginContext::OverrideLayout,
            PluginInstruction::ApplyCachedEvents { .. } => PluginContext::ApplyCachedEvents,
            PluginInstruction::ApplyCachedWorkerMessages(..) => {
                PluginContext::ApplyCachedWorkerMessages
            },
            PluginInstruction::PostMessagesToPluginWorker(..) => {
                PluginContext::PostMessageToPluginWorker
            },
            PluginInstruction::PostMessageToPlugin(..) => PluginContext::PostMessageToPlugin,
            PluginInstruction::PluginSubscribedToEvents(..) => {
                PluginContext::PluginSubscribedToEvents
            },
            PluginInstruction::PermissionRequestResult(..) => {
                PluginContext::PermissionRequestResult
            },
            PluginInstruction::DumpLayout(..) => PluginContext::DumpLayout,
            PluginInstruction::ListClientsMetadata(..) => PluginContext::ListClientsMetadata,
            PluginInstruction::LogLayoutToHd(..) => PluginContext::LogLayoutToHd,
            PluginInstruction::CliPipe { .. } => PluginContext::CliPipe,
            PluginInstruction::SetCliPipeExitCode { .. } => PluginContext::SetCliPipeExitCode,
            PluginInstruction::PipePopupFailed { .. } => PluginContext::PipePopupFailed,
            PluginInstruction::PromptRequest { .. } => PluginContext::PromptRequest,
            PluginInstruction::PromptReplied { .. } => PluginContext::PromptReplied,
            PluginInstruction::PromptPopupFailed { .. } => PluginContext::PromptPopupFailed,
            PluginInstruction::WithdrawPrompt(..) => PluginContext::WithdrawPrompt,
            PluginInstruction::CachePluginEvents { .. } => PluginContext::CachePluginEvents,
            PluginInstruction::MessageFromPlugin { .. } => PluginContext::MessageFromPlugin,
            PluginInstruction::UnblockCliPipes { .. } => PluginContext::UnblockCliPipes,
            PluginInstruction::WatchFilesystem => PluginContext::WatchFilesystem,
            PluginInstruction::KeybindPipe { .. } => PluginContext::KeybindPipe,
            PluginInstruction::DumpLayoutToPlugin { .. } => PluginContext::DumpLayoutToPlugin,
            PluginInstruction::Reconfigure { .. } => PluginContext::Reconfigure,
            PluginInstruction::FailedToWriteConfigToDisk { .. } => {
                PluginContext::FailedToWriteConfigToDisk
            },
            PluginInstruction::ConfigWasWrittenToDisk => PluginContext::ConfigWasWrittenToDisk,
            PluginInstruction::ConfigChangesDropped(..) => PluginContext::ConfigChangesDropped,
            PluginInstruction::ConfigFileChangedSinceRead(..) => {
                PluginContext::ConfigFileChangedSinceRead
            },
            PluginInstruction::ListClientsToPlugin(..) => PluginContext::ListClientsToPlugin,
            PluginInstruction::DeliverDiagnostics(..) => PluginContext::DeliverDiagnostics,
            PluginInstruction::RecordPluginError(..)
            | PluginInstruction::RecordPluginErrors(..) => PluginContext::RecordPluginError,
            PluginInstruction::ApiTraceSubscriptionsChanged => {
                PluginContext::ApiTraceSubscriptionsChanged
            },
            PluginInstruction::RedactDiagnostics(..) => PluginContext::RedactDiagnostics,
            PluginInstruction::FlushApiTrace => PluginContext::FlushApiTrace,
            PluginInstruction::ChangePluginHostDir(..) => PluginContext::ChangePluginHostDir,
            PluginInstruction::WebServerStarted(..) => PluginContext::WebServerStarted,
            PluginInstruction::FailedToStartWebServer(..) => PluginContext::FailedToStartWebServer,
            PluginInstruction::PaneRenderReport(..) => PluginContext::PaneRenderReport,
            PluginInstruction::UserInput { .. } => PluginContext::UserInput,
            PluginInstruction::LayoutListUpdate(..) => PluginContext::LayoutListUpdate,
            PluginInstruction::GlobalAttentionUpdate(..) => PluginContext::GlobalAttentionUpdate,
            PluginInstruction::SessionHistoryUpdate(..) => PluginContext::SessionHistoryUpdate,
            PluginInstruction::KeybindPresetListUpdate(..) => {
                PluginContext::KeybindPresetListUpdate
            },
            PluginInstruction::RequestStateUpdateForPlugin(..) => {
                PluginContext::RequestStateUpdateForPlugin
            },
            PluginInstruction::RegisterSettingsEntry { .. } => PluginContext::RegisterSettingsEntry,
            PluginInstruction::UnregisterSettingsEntry(..) => {
                PluginContext::UnregisterSettingsEntry
            },
            PluginInstruction::UpdateSessionSaveTime(..) => PluginContext::UpdateSessionSaveTime,
            PluginInstruction::GetLastSessionSaveTime { .. } => {
                PluginContext::GetLastSessionSaveTime
            },
            PluginInstruction::DetectPluginConfigChanges(..) => {
                PluginContext::DetectPluginConfigChanges
            },
            PluginInstruction::HighlightClicked { .. } => PluginContext::HighlightClicked,
            PluginInstruction::PopupBecamePane { .. } => PluginContext::PopupBecamePane,
        }
    }
}

pub(crate) fn plugin_thread_main(
    bus: Bus<PluginInstruction>,
    engine: Engine,
    data_dir: PathBuf,
    mut layout: Box<Layout>,
    layout_dir: Option<PathBuf>,
    available_layouts: Vec<LayoutInfo>,
    available_layout_errors: Vec<LayoutWithError>,
    path_to_default_shell: PathBuf,
    zellij_cwd: PathBuf,
    session_env_vars: std::collections::BTreeMap<String, String>,
    default_shell: Option<TerminalAction>,
    plugin_aliases: PluginAliases,
    default_mode: InputMode,
    default_keybinds: SharedKeybinds,
    background_plugins: Vec<RunPluginOrAlias>,
    // the client id that started the session,
    // we need it here because the thread's own list of connected clients might not yet be updated
    // on session start when we need to load the background plugins, and so we must have an
    // explicit client_id that has started the session
    initiating_client_id: ClientId,
    redact_diagnostics: bool,
) -> Result<()> {
    info!("Wasm main thread starts");
    let plugin_dir = data_dir.join("plugins/");
    let plugin_global_data_dir = plugin_dir.join("data");
    layout.populate_plugin_aliases_in_layout(&plugin_aliases);

    // use this channel to ensure that tasks spawned from this thread terminate before exiting
    // https://tokio.rs/tokio/topics/shutdown#waiting-for-things-to-finish-shutting-down
    let (shutdown_send, mut shutdown_receive) = tokio::sync::mpsc::channel::<()>(1);

    let mut wasm_bridge = WasmBridge::new(
        bus.senders.clone(),
        engine,
        plugin_dir,
        path_to_default_shell,
        zellij_cwd.clone(),
        session_env_vars,
        default_shell,
        layout_dir,
        available_layouts,
        available_layout_errors,
        default_mode,
        default_keybinds,
    );
    wasm_bridge.set_redacting_diagnostics(redact_diagnostics);

    for run_plugin_or_alias in background_plugins {
        load_background_plugin(
            run_plugin_or_alias,
            &mut wasm_bridge,
            &bus,
            &plugin_aliases,
            initiating_client_id,
        );
    }

    loop {
        let (event, mut err_ctx) = bus.recv().expect("failed to receive event on channel");
        err_ctx.add_call(ContextType::Plugin((&event).into()));
        match event {
            PluginInstruction::Load(
                should_float,
                should_be_open_in_place,
                close_replaced_pane,
                pane_title,
                mut run_plugin_or_alias,
                tab_index,
                pane_id_to_replace,
                client_id,
                size,
                cwd,
                focused_plugin_id,
                skip_cache,
                should_focus_plugin,
                floating_pane_coordinates,
                completion_tx,
            ) => {
                run_plugin_or_alias.populate_run_plugin_if_needed(&plugin_aliases);
                let cwd = run_plugin_or_alias.get_initial_cwd().or(cwd).or_else(|| {
                    if let Some(plugin_id) = focused_plugin_id {
                        wasm_bridge.get_plugin_cwd(plugin_id, client_id)
                    } else {
                        None
                    }
                });
                let run_plugin = run_plugin_or_alias.get_run_plugin();
                let start_suppressed = false;
                match wasm_bridge.load_plugin(
                    &run_plugin,
                    tab_index,
                    size,
                    cwd.clone(),
                    skip_cache,
                    Some(client_id),
                ) {
                    Ok((plugin_id, client_id)) => {
                        wasm_bridge.remember_unresolved_alias(
                            plugin_id,
                            &run_plugin,
                            &run_plugin_or_alias,
                        );
                        drop(bus.senders.send_to_screen(ScreenInstruction::AddPlugin(
                            should_float,
                            should_be_open_in_place,
                            close_replaced_pane,
                            run_plugin_or_alias,
                            pane_title,
                            tab_index,
                            plugin_id,
                            pane_id_to_replace,
                            cwd.clone(),
                            start_suppressed,
                            floating_pane_coordinates,
                            should_focus_plugin,
                            Some(client_id),
                            completion_tx,
                        )));

                        drop(bus.senders.send_to_pty(PtyInstruction::ReportPluginCwd(
                            plugin_id,
                            cwd.unwrap_or_else(|| zellij_cwd.clone()),
                        )));
                    },
                    Err(e) => {
                        log::error!("Failed to load plugin: {e}");
                    },
                }
            },
            PluginInstruction::LoadPopup {
                mut run_plugin_or_alias,
                tab_id,
                tab_index,
                client_id,
                placement,
                behavior,
                anchor_pane,
                size,
                initial_events,
                pipe,
            } => {
                run_plugin_or_alias.populate_run_plugin_if_needed(&plugin_aliases);
                let run_plugin = run_plugin_or_alias.get_run_plugin().or_else(|| {
                    RunPlugin::from_url(&format!(
                        "zellij:{}",
                        run_plugin_or_alias.location_string()
                    ))
                    .ok()
                });
                let skip_cache = false;
                let location = run_plugin_or_alias.location_string();
                match wasm_bridge.load_plugin(
                    &run_plugin,
                    Some(tab_index),
                    size,
                    None,
                    skip_cache,
                    Some(client_id),
                ) {
                    Ok((plugin_id, client_id)) => {
                        // Failed before any load began, as a built-in that
                        // doesn't exist: the popup shows why, and its caller
                        // gets the error, rather than waiting on a plugin
                        // that will never answer.
                        let never_began = wasm_bridge.load_never_began(plugin_id);
                        drop(bus.senders.send_to_screen(ScreenInstruction::AddPopup {
                            plugin_id,
                            client_id,
                            tab_id,
                            run_plugin_or_alias,
                            placement,
                            behavior,
                            width: size.cols,
                            height: size.rows,
                            anchor_pane,
                        }));
                        if !initial_events.is_empty() {
                            wasm_bridge.update_plugins(
                                initial_events
                                    .into_iter()
                                    .map(|event| (Some(plugin_id), Some(client_id), event))
                                    .collect(),
                                shutdown_send.clone(),
                            )?;
                        }
                        if let (true, Some((popup_request, _))) = (never_began, &pipe) {
                            let error = format!("Failed to resolve plugin {location}");
                            match popup_request {
                                PopupRequest::Cli(pipe_id) => {
                                    wasm_bridge.fail_pipe_popup(pipe_id, error);
                                },
                                PopupRequest::Prompt(caller) => {
                                    wasm_bridge.fail_prompt_popup(*caller, error);
                                },
                            }
                        } else if let Some((popup_request, caller_args)) = pipe {
                            let pipe_messages = match popup_request {
                                PopupRequest::Cli(pipe_id) => wasm_bridge.attach_pipe_popup(
                                    &pipe_id,
                                    plugin_id,
                                    client_id,
                                    caller_args,
                                ),
                                PopupRequest::Prompt(caller) => wasm_bridge.attach_prompt_popup(
                                    caller,
                                    plugin_id,
                                    client_id,
                                    caller_args,
                                ),
                            };
                            wasm_bridge.pipe_messages(
                                pipe_messages,
                                shutdown_send.clone(),
                                None,
                            )?;
                        }
                    },
                    Err(e) => {
                        log::error!("Failed to load popup plugin: {e}");
                        let error = format!("Failed to load the prompt plugin: {}", e);
                        match pipe {
                            Some((PopupRequest::Cli(pipe_id), _)) => {
                                wasm_bridge.fail_pipe_popup(&pipe_id, error);
                            },
                            Some((PopupRequest::Prompt(caller), _)) => {
                                wasm_bridge.fail_prompt_popup(caller, error);
                            },
                            None => {},
                        }
                    },
                }
            },
            PluginInstruction::LoadBackgroundPlugin(run_plugin_or_alias, client_id) => {
                load_background_plugin(
                    run_plugin_or_alias,
                    &mut wasm_bridge,
                    &bus,
                    &plugin_aliases,
                    client_id,
                );
            },
            PluginInstruction::Update(updates) => {
                wasm_bridge.update_plugins(updates, shutdown_send.clone())?;
            },
            PluginInstruction::Unload(pid) => {
                wasm_bridge.unload_plugin(pid)?;
            },
            PluginInstruction::Reload(
                should_float,
                pane_title,
                mut run_plugin_or_alias,
                tab_index,
                size,
                completion_tx,
            ) => {
                run_plugin_or_alias.populate_run_plugin_if_needed(&plugin_aliases);
                match run_plugin_or_alias.get_run_plugin() {
                    Some(run_plugin) => {
                        match wasm_bridge.reload_plugin(&run_plugin) {
                            Ok(_) => {
                                let _ = bus
                                    .senders
                                    .send_to_server(ServerInstruction::UnblockInputThread);
                            },
                            Err(err) => match err.downcast_ref::<ZellijError>() {
                                Some(ZellijError::PluginDoesNotExist) => {
                                    log::warn!(
                                        "Plugin {} not found, starting it instead",
                                        run_plugin.location
                                    );
                                    // we intentionally do not provide the client_id here because it belongs to
                                    // the cli who spawned the command and is not an existing client_id
                                    let skip_cache = true; // when reloading we always skip cache
                                    let start_suppressed = false;
                                    match wasm_bridge.load_plugin(
                                        &Some(run_plugin),
                                        Some(tab_index),
                                        size,
                                        None,
                                        skip_cache,
                                        None,
                                    ) {
                                        Ok((plugin_id, _client_id)) => {
                                            let should_be_open_in_place = false;
                                            drop(bus.senders.send_to_screen(
                                                ScreenInstruction::AddPlugin(
                                                    should_float,
                                                    should_be_open_in_place,
                                                    false, // close_replaced_pane
                                                    run_plugin_or_alias,
                                                    pane_title,
                                                    Some(tab_index),
                                                    plugin_id,
                                                    None,
                                                    None,
                                                    start_suppressed,
                                                    None,
                                                    None,
                                                    None,
                                                    completion_tx,
                                                ),
                                            ));
                                        },
                                        Err(e) => {
                                            log::error!("Failed to load plugin: {e}");
                                        },
                                    };
                                },
                                _ => {
                                    return Err(err);
                                },
                            },
                        }
                    },
                    None => {
                        log::error!("Failed to find plugin info for: {:?}", run_plugin_or_alias);
                    },
                }
            },
            PluginInstruction::ReloadPluginWithId(plugin_id) => {
                wasm_bridge.reload_plugin_with_id(plugin_id).non_fatal();
            },
            PluginInstruction::Resize(pid, new_columns, new_rows) => {
                wasm_bridge.resize_plugin(pid, new_columns, new_rows, shutdown_send.clone())?;
            },
            PluginInstruction::AddClient(client_id) => {
                wasm_bridge.add_client(client_id)?;
            },
            PluginInstruction::RemoveClient(client_id) => {
                wasm_bridge.session_history_infos.remove(&client_id);
                wasm_bridge.remove_client(client_id);
            },
            PluginInstruction::UpdatePluginTabIndices(tab_indices) => {
                wasm_bridge.update_plugin_tab_indices(tab_indices);
            },
            PluginInstruction::UpdateClientVisiblePlugins(visible_plugins) => {
                wasm_bridge.update_client_visible_plugins(visible_plugins);
            },
            PluginInstruction::NewTab(
                cwd,
                terminal_action,
                mut tab_layout,
                mut floating_panes_layout,
                tab_id,
                initial_panes,
                block_on_first_terminal,
                should_change_focus_to_new_tab,
                (client_id, is_web_client),
                completion_tx,
            ) => {
                // prefer connected clients so as to avoid opening plugins in the background for
                // CLI clients unless no-one else is connected
                let client_id = if wasm_bridge.client_is_connected(&client_id) {
                    client_id
                } else if let Some(first_client_id) = wasm_bridge.get_first_client_id() {
                    first_client_id
                } else {
                    client_id
                };

                let mut plugin_ids: HashMap<RunPluginOrAlias, Vec<PluginId>> = HashMap::new();
                tab_layout = tab_layout.or_else(|| Some(layout.new_tab().0));

                // Match initial_panes plugins to empty slots in the layout
                if let Some(ref initial_panes_vec) = initial_panes {
                    if let Some(ref mut tiled_layout) = tab_layout {
                        for initial_pane in initial_panes_vec.iter() {
                            if let CommandOrPlugin::Plugin(run_plugin_or_alias) = initial_pane {
                                if !tiled_layout.replace_next_empty_slot_with_run(Run::Plugin(
                                    run_plugin_or_alias.clone(),
                                )) {
                                    log::warn!(
                                        "More initial_panes provided than empty slots available"
                                    );
                                    break;
                                }
                            }
                            // Skip CommandOrPlugin::Command entries (handled by pty thread)
                        }
                    }
                }

                tab_layout.as_mut().map(|t| {
                    t.populate_plugin_aliases_in_layout(&plugin_aliases);
                    if let Some(cwd) = cwd.as_ref() {
                        t.add_cwd_to_layout(cwd);
                    }
                    t
                });
                floating_panes_layout.iter_mut().for_each(|f| {
                    f.run
                        .as_mut()
                        .map(|f| f.populate_run_plugin_if_needed(&plugin_aliases));
                });
                let extracted_run_instructions = tab_layout
                    .clone()
                    .unwrap_or_else(|| layout.new_tab().0)
                    .extract_run_instructions();
                let size = Size::default();
                let floating_panes_layout = if floating_panes_layout.is_empty() {
                    layout.new_tab().1
                } else {
                    floating_panes_layout
                };
                let mut extracted_floating_plugins: Vec<Option<Run>> = floating_panes_layout
                    .iter()
                    .filter(|f| !f.already_running)
                    .map(|f| f.run.clone())
                    .collect();
                let mut all_run_instructions = extracted_run_instructions;
                all_run_instructions.append(&mut extracted_floating_plugins);

                for run_instruction in all_run_instructions {
                    if let Some(Run::Plugin(run_plugin_or_alias)) = run_instruction {
                        let run_plugin = run_plugin_or_alias.get_run_plugin();
                        let cwd = run_plugin_or_alias
                            .get_initial_cwd()
                            .or_else(|| cwd.clone());
                        let skip_cache = false;
                        match wasm_bridge.load_plugin(
                            &run_plugin,
                            Some(tab_id),
                            size,
                            cwd,
                            skip_cache,
                            Some(client_id),
                        ) {
                            Ok((plugin_id, _client_id)) => {
                                wasm_bridge.remember_unresolved_alias(
                                    plugin_id,
                                    &run_plugin,
                                    &run_plugin_or_alias,
                                );
                                plugin_ids
                                    .entry(run_plugin_or_alias.clone())
                                    .or_default()
                                    .push(plugin_id);
                            },
                            Err(e) => {
                                log::error!("Failed to load plugin: {}", e);
                            },
                        }
                    }
                }
                drop(bus.senders.send_to_pty(PtyInstruction::NewTab(
                    cwd,
                    terminal_action,
                    tab_layout,
                    floating_panes_layout,
                    tab_id,
                    plugin_ids,
                    initial_panes,
                    block_on_first_terminal,
                    should_change_focus_to_new_tab,
                    (client_id, is_web_client),
                    completion_tx,
                )));
            },
            PluginInstruction::OverrideLayout(
                cwd,
                default_shell,
                tab_layouts,
                retain_existing_terminal_panes,
                retain_existing_plugin_panes,
                client_id,
                completion_tx,
            ) => {
                // 1. Prefer connected clients over CLI clients
                let client_id = if wasm_bridge.client_is_connected(&client_id) {
                    client_id
                } else if let Some(first_client_id) = wasm_bridge.get_first_client_id() {
                    first_client_id
                } else {
                    client_id
                };

                // 2. Process each tab layout
                let mut tab_layouts_with_plugin_ids = Vec::new();

                for mut tab_layout_info in tab_layouts {
                    // Populate plugin aliases in layouts
                    tab_layout_info
                        .tiled_layout
                        .populate_plugin_aliases_in_layout(&plugin_aliases);
                    tab_layout_info.floating_layouts.iter_mut().for_each(|f| {
                        f.run
                            .as_mut()
                            .map(|r| r.populate_run_plugin_if_needed(&plugin_aliases));
                    });

                    // Extract run instructions from tiled layout
                    let extracted_run_instructions =
                        tab_layout_info.tiled_layout.extract_run_instructions();

                    // Extract run instructions from floating layouts (excluding already_running)
                    let extracted_floating_plugins: Vec<Option<Run>> = tab_layout_info
                        .floating_layouts
                        .iter()
                        .filter(|f| !f.already_running)
                        .map(|f| f.run.clone())
                        .collect();

                    // Combine all run instructions
                    let mut all_run_instructions = extracted_run_instructions;
                    all_run_instructions.extend(extracted_floating_plugins);

                    // Load plugins for all Run::Plugin instructions
                    let mut plugin_ids: HashMap<RunPluginOrAlias, Vec<PluginId>> = HashMap::new();
                    let size = Size::default();

                    for run_instruction in all_run_instructions {
                        if let Some(Run::Plugin(run_plugin_or_alias)) = run_instruction {
                            let run_plugin = run_plugin_or_alias.get_run_plugin();
                            let cwd = run_plugin_or_alias.get_initial_cwd();
                            let skip_cache = false;

                            match wasm_bridge.load_plugin(
                                &run_plugin,
                                Some(tab_layout_info.tab_index),
                                size,
                                cwd,
                                skip_cache,
                                Some(client_id),
                            ) {
                                Ok((plugin_id, _client_id)) => {
                                    wasm_bridge.remember_unresolved_alias(
                                        plugin_id,
                                        &run_plugin,
                                        &run_plugin_or_alias,
                                    );
                                    plugin_ids
                                        .entry(run_plugin_or_alias.clone())
                                        .or_default()
                                        .push(plugin_id);
                                },
                                Err(e) => {
                                    log::error!("Failed to load plugin: {}", e);
                                },
                            }
                        }
                    }

                    // Pair this tab's layout with its plugin IDs
                    tab_layouts_with_plugin_ids.push((tab_layout_info, plugin_ids));
                }

                // 3. Send to pty thread with all tab layouts and their plugin IDs
                drop(bus.senders.send_to_pty(PtyInstruction::OverrideLayout(
                    cwd,
                    default_shell,
                    tab_layouts_with_plugin_ids,
                    retain_existing_terminal_panes,
                    retain_existing_plugin_panes,
                    client_id,
                    completion_tx,
                )));
            },
            PluginInstruction::ApplyCachedEvents {
                plugin_ids,
                done_receiving_permissions,
            } => {
                wasm_bridge.apply_cached_events(
                    plugin_ids,
                    done_receiving_permissions,
                    shutdown_send.clone(),
                )?;
            },
            PluginInstruction::ApplyCachedWorkerMessages(plugin_id) => {
                wasm_bridge.apply_cached_worker_messages(plugin_id)?;
            },
            PluginInstruction::PostMessagesToPluginWorker(
                plugin_id,
                client_id,
                worker_name,
                messages,
            ) => {
                wasm_bridge.post_messages_to_plugin_worker(
                    plugin_id,
                    client_id,
                    worker_name,
                    messages,
                )?;
            },
            PluginInstruction::PostMessageToPlugin(plugin_id, client_id, message, payload) => {
                let updates = vec![(
                    Some(plugin_id),
                    Some(client_id),
                    Event::CustomMessage(message, payload),
                )];
                wasm_bridge.update_plugins(updates, shutdown_send.clone())?;
            },
            PluginInstruction::PluginSubscribedToEvents(plugin_id, client_id, events) => {
                wasm_bridge.notify_screen_of_background_plugin_subscriptions(
                    plugin_id,
                    client_id,
                    events.clone(),
                );
                if events.contains(&EventType::InitialKeybinds) {
                    wasm_bridge.send_initial_keybinds_to_plugin(plugin_id, client_id);
                }
                if events.contains(&EventType::HostTerminalThemeChanged) {
                    wasm_bridge.send_host_terminal_theme_mode_to_plugin(plugin_id, client_id);
                }
                if events.contains(&EventType::GlobalAttentionUpdate) {
                    wasm_bridge.send_global_attention_to_plugin(
                        plugin_id,
                        client_id,
                        shutdown_send.clone(),
                    )?;
                }
                if events.contains(&EventType::SessionHistoryUpdate) {
                    wasm_bridge.send_session_history_to_plugin(
                        plugin_id,
                        client_id,
                        shutdown_send.clone(),
                    )?;
                }
                if events.contains(&EventType::HintText) {
                    let _ = bus
                        .senders
                        .send_to_screen(ScreenInstruction::ClearHintTextCache);
                }
            },
            PluginInstruction::PermissionRequestResult(
                plugin_id,
                client_id,
                permissions,
                status,
                cache_path,
            ) => {
                if let Err(e) = wasm_bridge.cache_plugin_permissions(
                    plugin_id,
                    client_id,
                    permissions,
                    status,
                    cache_path,
                ) {
                    log::error!("{}", e);
                }

                let updates = vec![(
                    Some(plugin_id),
                    client_id,
                    Event::PermissionRequestResult(status),
                )];
                wasm_bridge.update_plugins(updates, shutdown_send.clone())?;
                let done_receiving_permissions = true;
                wasm_bridge.apply_cached_events(
                    vec![plugin_id],
                    done_receiving_permissions,
                    shutdown_send.clone(),
                )?;
            },
            PluginInstruction::DumpLayout(
                mut session_layout_metadata,
                client_id,
                completion_tx,
            ) => {
                populate_session_layout_metadata(
                    &mut session_layout_metadata,
                    &wasm_bridge,
                    &plugin_aliases,
                    None,
                );
                drop(bus.senders.send_to_pty(PtyInstruction::DumpLayout(
                    session_layout_metadata,
                    client_id,
                    completion_tx,
                )));
            },
            PluginInstruction::ListClientsMetadata(
                mut session_layout_metadata,
                client_id,
                completion_tx,
            ) => {
                populate_session_layout_metadata(
                    &mut session_layout_metadata,
                    &wasm_bridge,
                    &plugin_aliases,
                    None,
                );
                drop(bus.senders.send_to_pty(PtyInstruction::ListClientsMetadata(
                    session_layout_metadata,
                    client_id,
                    completion_tx,
                )));
            },
            PluginInstruction::DumpLayoutToPlugin {
                mut session_layout_metadata,
                plugin_id,
                response_channel,
            } => {
                populate_session_layout_metadata(
                    &mut session_layout_metadata,
                    &wasm_bridge,
                    &plugin_aliases,
                    Some(plugin_id),
                );

                let layout_metadata = session_layout_metadata.to_layout_metadata();

                match session_serialization::serialize_session_layout(
                    session_layout_metadata.into(),
                ) {
                    Ok((layout, _pane_contents)) => {
                        // send synchronous response
                        let response = DumpSessionLayoutResponse {
                            layout_result: Ok(layout.clone()),
                            metadata: Some(layout_metadata),
                        };
                        let _ = response_channel.send(response);

                        // send CustomMessage to plugin (backwards compatibility, should get rid of
                        // this on API version upgrade)
                        let updates = vec![(
                            Some(plugin_id),
                            None,
                            Event::CustomMessage("session_layout".to_owned(), layout),
                        )];
                        wasm_bridge.update_plugins(updates, shutdown_send.clone())?;
                    },
                    Err(e) => {
                        let error_msg = format!("{}", e);
                        let response = DumpSessionLayoutResponse {
                            layout_result: Err(error_msg.clone()),
                            metadata: None,
                        };
                        let _ = response_channel.send(response);

                        let updates = vec![(
                            Some(plugin_id),
                            None,
                            Event::CustomMessage("session_layout_error".to_owned(), error_msg),
                        )];
                        wasm_bridge.update_plugins(updates, shutdown_send.clone())?;
                    },
                }
            },
            PluginInstruction::ListClientsToPlugin(
                mut session_layout_metadata,
                plugin_id,
                client_id,
            ) => {
                populate_session_layout_metadata(
                    &mut session_layout_metadata,
                    &wasm_bridge,
                    &plugin_aliases,
                    Some(plugin_id),
                );
                let mut clients_metadata = session_layout_metadata.all_clients_metadata();
                let mut client_list_for_plugin = vec![];
                let default_editor = session_layout_metadata.default_editor.clone();
                for (client_metadata_id, client_metadata) in clients_metadata.iter_mut() {
                    let is_current_client = client_metadata_id == &client_id;
                    client_list_for_plugin.push(ClientInfo::new(
                        *client_metadata_id,
                        client_metadata.get_pane_id().into(),
                        client_metadata.stringify_command(&default_editor),
                        is_current_client,
                    ));
                }
                let updates = vec![(
                    Some(plugin_id),
                    Some(client_id),
                    Event::ListClients(client_list_for_plugin),
                )];
                wasm_bridge.update_plugins(updates, shutdown_send.clone())?;
            },
            PluginInstruction::RecordPluginError(plugin_id, report) => {
                let load_failed = report.is_load_failure();
                wasm_bridge.record_plugin_errors(plugin_id, report.into());
                if load_failed {
                    wasm_bridge.load_failed(plugin_id);
                }
            },
            PluginInstruction::RecordPluginErrors(plugin_id, reports) => {
                wasm_bridge.record_plugin_errors(plugin_id, reports.take());
            },
            PluginInstruction::ApiTraceSubscriptionsChanged => {
                wasm_bridge.refresh_api_trace();
            },
            PluginInstruction::RedactDiagnostics(redact) => {
                wasm_bridge.set_redacting_diagnostics(redact);
            },
            PluginInstruction::FlushApiTrace => {
                wasm_bridge.flush_api_trace(shutdown_send.clone())?;
            },
            PluginInstruction::DeliverDiagnostics(mut report, reply_to) => {
                wasm_bridge.fill_diagnostics(&mut report);
                match reply_to {
                    DiagnosticsReplyTo::Plugin {
                        plugin_id,
                        client_id,
                    } => {
                        let updates =
                            vec![(Some(plugin_id), Some(client_id), Event::Diagnostics(report))];
                        wasm_bridge.update_plugins(updates, shutdown_send.clone())?;
                    },
                    DiagnosticsReplyTo::Channel(sender) => {
                        // The caller may have given up waiting.
                        let _ = sender.send(report);
                    },
                }
            },
            PluginInstruction::LogLayoutToHd(mut session_layout_metadata) => {
                populate_session_layout_metadata(
                    &mut session_layout_metadata,
                    &wasm_bridge,
                    &plugin_aliases,
                    None,
                );
                drop(
                    bus.senders
                        .send_to_pty(PtyInstruction::LogLayoutToHd(session_layout_metadata)),
                );
            },
            PluginInstruction::CliPipe {
                pipe_id,
                name,
                payload,
                plugin,
                args,
                configuration,
                floating,
                pane_id_to_replace,
                pane_title,
                cwd,
                skip_cache,
                cli_client_id,
                caller_pane_id,
                popup,
                popup_focused,
                popup_capture_all_keys,
                popup_outside_click,
            } => {
                if wasm_bridge.cli_pipe_is_finished(&pipe_id) {
                    continue;
                }
                let mut args = args;
                if let Some(args) = args.as_mut() {
                    zellij_utils::prompt::strip_caller_args(args);
                }
                if let (Some(placement), Some(plugin_url)) = (popup, plugin.as_ref()) {
                    let pipe_message = PipeMessage::new(
                        PipeSource::Cli(pipe_id.clone()),
                        name,
                        &payload,
                        &args,
                        true,
                    );
                    match wasm_bridge.route_pipe_popup_message(&pipe_id, pipe_message) {
                        PipePopupRoute::Queued => {},
                        PipePopupRoute::Deliver(plugin_id, client_id, pipe_message) => {
                            wasm_bridge.pipe_messages(
                                vec![(Some(plugin_id), Some(client_id), pipe_message)],
                                shutdown_send.clone(),
                                None,
                            )?;
                        },
                        PipePopupRoute::New(pipe_message) => {
                            match RunPluginOrAlias::from_url(
                                plugin_url,
                                &configuration,
                                Some(&plugin_aliases),
                                cwd.clone(),
                            ) {
                                Ok(run_plugin_or_alias) => {
                                    wasm_bridge.start_pipe_popup(
                                        &pipe_id,
                                        pipe_message,
                                        cli_client_id,
                                    );
                                    drop(bus.senders.send_to_screen(
                                        ScreenInstruction::OpenPipePopup {
                                            pipe_id,
                                            run_plugin_or_alias,
                                            caller_pane_id,
                                            placement,
                                            focused: popup_focused,
                                            capture_all_keys: popup_capture_all_keys,
                                            outside_click: popup_outside_click,
                                        },
                                    ));
                                },
                                Err(e) => {
                                    wasm_bridge.start_pipe_popup(
                                        &pipe_id,
                                        pipe_message,
                                        cli_client_id,
                                    );
                                    wasm_bridge.fail_pipe_popup(
                                        &pipe_id,
                                        format!("Failed to find plugin {}: {}", plugin_url, e),
                                    );
                                },
                            }
                        },
                    }
                    continue;
                }
                let should_float = floating.unwrap_or(true);
                let mut pipe_messages = vec![];
                let floating_pane_coordinates = None; // TODO: do we want to allow this?
                match plugin {
                    Some(plugin_url) => {
                        // send to specific plugin(s)
                        pipe_to_specific_plugins(
                            PipeSource::Cli(pipe_id.clone()),
                            &plugin_url,
                            &configuration,
                            &cwd,
                            skip_cache,
                            should_float,
                            &pane_id_to_replace,
                            &pane_title,
                            Some(cli_client_id),
                            &mut pipe_messages,
                            &name,
                            &payload,
                            &args,
                            &bus,
                            &mut wasm_bridge,
                            &plugin_aliases,
                            floating_pane_coordinates,
                            None,
                        );
                    },
                    None => {
                        // no specific destination, send to all plugins
                        pipe_to_all_plugins(
                            PipeSource::Cli(pipe_id.clone()),
                            &name,
                            &payload,
                            &args,
                            &mut wasm_bridge,
                            &mut pipe_messages,
                        );
                    },
                }
                retain_cli_pipe_targets(&mut pipe_messages, &wasm_bridge);
                let has_recipients = !pipe_messages.is_empty();
                wasm_bridge.pipe_messages(pipe_messages, shutdown_send.clone(), None)?;
                if !has_recipients && !wasm_bridge.cli_pipe_is_pending(&pipe_id) {
                    let _ = bus
                        .senders
                        .send_to_server(ServerInstruction::UnblockCliPipeInput(pipe_id, None));
                }
            },
            PluginInstruction::SetCliPipeExitCode {
                pipe_id,
                exit_code,
                plugin_id,
            } => {
                wasm_bridge.set_cli_pipe_exit_code(&pipe_id, exit_code, plugin_id);
            },
            PluginInstruction::PipePopupFailed { pipe_id, error } => {
                wasm_bridge.fail_pipe_popup(&pipe_id, error);
            },
            PluginInstruction::PromptRequest {
                caller,
                owner_client_id,
                caller_pane_id,
                request,
            } => {
                let (name, args, payload) = request.to_pipe_message();
                let pipe_message = PipeMessage::new(
                    PipeSource::PromptRequest {
                        caller_plugin_id: caller.plugin_id,
                        request_id: caller.request_id,
                    },
                    name,
                    &payload,
                    &Some(args),
                    true,
                );
                let plugin_url = if plugin_aliases
                    .aliases
                    .contains_key(zellij_utils::prompt::PROMPT_PLUGIN_ALIAS)
                {
                    zellij_utils::prompt::PROMPT_PLUGIN_ALIAS
                } else {
                    zellij_utils::prompt::PROMPT_PLUGIN_URL
                };
                wasm_bridge.start_prompt_popup(caller, pipe_message, request.is_notice());
                match RunPluginOrAlias::from_url(plugin_url, &None, Some(&plugin_aliases), None) {
                    Ok(run_plugin_or_alias) => {
                        drop(
                            bus.senders
                                .send_to_screen(ScreenInstruction::OpenPromptPopup {
                                    caller,
                                    owner_client_id,
                                    caller_pane_id,
                                    run_plugin_or_alias,
                                    placement: request.placement,
                                    focused: request.focused,
                                    capture_all_keys: request.capture_all_keys,
                                    outside_click: request.outside_click_or_default(),
                                }),
                        );
                    },
                    Err(e) => {
                        wasm_bridge.fail_prompt_popup(
                            caller,
                            format!("Failed to find the prompt plugin: {}", e),
                        );
                    },
                }
            },
            PluginInstruction::PromptReplied {
                prompt_plugin_id,
                request_id,
                result,
            } => {
                wasm_bridge.prompt_replied(prompt_plugin_id, request_id, result);
            },
            PluginInstruction::PromptPopupFailed { caller, error } => {
                wasm_bridge.fail_prompt_popup(caller, error);
            },
            PluginInstruction::WithdrawPrompt(caller) => {
                wasm_bridge.withdraw_prompt(caller);
            },
            PluginInstruction::KeybindPipe {
                name,
                payload,
                plugin,
                args,
                configuration,
                floating,
                pane_id_to_replace,
                pane_title,
                cwd,
                skip_cache,
                cli_client_id,
                plugin_and_client_id,
                notification_end,
                client_local,
            } => {
                let should_float = floating.unwrap_or(true);
                let mut pipe_messages = vec![];
                let floating_pane_coordinates = None; // TODO: do we want to allow this?
                if let Some((plugin_id, client_id)) = plugin_and_client_id {
                    let is_private = true;
                    pipe_messages.push((
                        Some(plugin_id),
                        Some(client_id),
                        PipeMessage::new(PipeSource::Keybind, name, &payload, &args, is_private),
                    ));
                } else {
                    match plugin {
                        Some(plugin_url) => {
                            // send to specific plugin(s)
                            pipe_to_specific_plugins(
                                PipeSource::Keybind,
                                &plugin_url,
                                &configuration,
                                &cwd,
                                skip_cache,
                                should_float,
                                &pane_id_to_replace,
                                &pane_title,
                                Some(cli_client_id),
                                &mut pipe_messages,
                                &name,
                                &payload,
                                &args,
                                &bus,
                                &mut wasm_bridge,
                                &plugin_aliases,
                                floating_pane_coordinates,
                                None,
                            );
                        },
                        None => {
                            // no specific destination, send to all plugins
                            pipe_to_all_plugins(
                                PipeSource::Keybind,
                                &name,
                                &payload,
                                &args,
                                &mut wasm_bridge,
                                &mut pipe_messages,
                            );
                        },
                    }
                }
                if client_local {
                    retain_client_local_pipes(&mut pipe_messages, cli_client_id, &wasm_bridge);
                }
                wasm_bridge.pipe_messages(
                    pipe_messages,
                    shutdown_send.clone(),
                    notification_end,
                )?;
            },
            PluginInstruction::CachePluginEvents { plugin_id } => {
                wasm_bridge.cache_plugin_events(plugin_id);
            },
            PluginInstruction::MessageFromPlugin {
                source_plugin_id,
                source_client_id,
                message,
            } => {
                let mut pipe_messages = vec![];
                let skip_cache = message
                    .new_plugin_args
                    .as_ref()
                    .map(|n| n.skip_cache)
                    .unwrap_or(false);
                let should_float = message
                    .new_plugin_args
                    .as_ref()
                    .and_then(|n| n.should_float)
                    .unwrap_or(true);
                let pane_title = message
                    .new_plugin_args
                    .as_ref()
                    .and_then(|n| n.pane_title.clone());
                let pane_id_to_replace = message
                    .new_plugin_args
                    .as_ref()
                    .and_then(|n| n.pane_id_to_replace);
                let floating_pane_coordinates = message.floating_pane_coordinates;
                match (message.plugin_url, message.destination_plugin_id) {
                    (Some(plugin_url), None) => {
                        // send to specific plugin(s)
                        pipe_to_specific_plugins(
                            PipeSource::Plugin(source_plugin_id),
                            &plugin_url,
                            &Some(message.plugin_config),
                            &None,
                            skip_cache,
                            should_float,
                            &pane_id_to_replace.map(|p| p.into()),
                            &pane_title,
                            None,
                            &mut pipe_messages,
                            &message.message_name,
                            &message.message_payload,
                            &Some(message.message_args),
                            &bus,
                            &mut wasm_bridge,
                            &plugin_aliases,
                            floating_pane_coordinates,
                            message.new_plugin_args.and_then(|n| n.should_focus),
                        );
                    },
                    (None, Some(destination_plugin_id)) => {
                        let is_private = true;
                        let target_client_id = message.client_local.then_some(source_client_id);
                        pipe_messages.push((
                            Some(destination_plugin_id),
                            target_client_id,
                            PipeMessage::new(
                                PipeSource::Plugin(source_plugin_id),
                                message.message_name,
                                &message.message_payload,
                                &Some(message.message_args),
                                is_private,
                            ),
                        ));
                    },
                    (Some(plugin_url), Some(destination_plugin_id)) => {
                        log::warn!("Message contains both a destination plugin url: {plugin_url} and a destination plugin id: {destination_plugin_id}, ignoring the url and prioritizing the id");
                        let is_private = true;
                        let target_client_id = message.client_local.then_some(source_client_id);
                        pipe_messages.push((
                            Some(destination_plugin_id),
                            target_client_id,
                            PipeMessage::new(
                                PipeSource::Plugin(source_plugin_id),
                                message.message_name,
                                &message.message_payload,
                                &Some(message.message_args),
                                is_private,
                            ),
                        ));
                    },
                    (None, None) => {
                        // send to all plugins
                        pipe_to_all_plugins(
                            PipeSource::Plugin(source_plugin_id),
                            &message.message_name,
                            &message.message_payload,
                            &Some(message.message_args),
                            &mut wasm_bridge,
                            &mut pipe_messages,
                        );
                    },
                }
                if message.client_local {
                    retain_client_local_pipes(&mut pipe_messages, source_client_id, &wasm_bridge);
                }
                wasm_bridge.pipe_messages(pipe_messages, shutdown_send.clone(), None)?;
            },
            PluginInstruction::UnblockCliPipes(pipes_to_unblock) => {
                let pipes_to_release = wasm_bridge.update_cli_pipe_state(pipes_to_unblock);
                for release in pipes_to_release {
                    let _ = bus
                        .senders
                        .send_to_server(ServerInstruction::UnblockCliPipeInput(
                            release.pipe_id,
                            release.exit_code,
                        ))
                        .context("failed to unblock input pipe");
                }
            },
            PluginInstruction::Reconfigure {
                client_id,
                keybinds,
                default_mode,
                default_shell,
                layout_dir,
                was_written_to_disk,
            } => {
                wasm_bridge
                    .reconfigure(client_id, keybinds, default_mode, default_shell, layout_dir)
                    .non_fatal();
                // TODO: notify plugins that this happened so that they can eg. rebind temporary keys that
                // were lost
                if was_written_to_disk {
                    let updates = vec![(None, None, Event::ConfigWasWrittenToDisk)];
                    wasm_bridge
                        .update_plugins(updates, shutdown_send.clone())
                        .non_fatal();
                }
            },
            PluginInstruction::FailedToWriteConfigToDisk { file_path } => {
                let updates = vec![(
                    None,
                    None,
                    Event::FailedToWriteConfigToDisk(file_path.map(|f| f.display().to_string())),
                )];
                wasm_bridge
                    .update_plugins(updates, shutdown_send.clone())
                    .non_fatal();
            },
            PluginInstruction::ConfigWasWrittenToDisk => {
                let updates = vec![(None, None, Event::ConfigWasWrittenToDisk)];
                wasm_bridge
                    .update_plugins(updates, shutdown_send.clone())
                    .non_fatal();
            },
            PluginInstruction::ConfigChangesDropped(client_id, dropped_settings) => {
                let updates = vec![(
                    None,
                    Some(client_id),
                    Event::ConfigChangesDropped(dropped_settings),
                )];
                wasm_bridge
                    .update_plugins(updates, shutdown_send.clone())
                    .non_fatal();
            },
            PluginInstruction::ConfigFileChangedSinceRead(client_id) => {
                let updates = vec![(None, Some(client_id), Event::ConfigFileChangedSinceRead)];
                wasm_bridge
                    .update_plugins(updates, shutdown_send.clone())
                    .non_fatal();
            },
            PluginInstruction::WatchFilesystem => {
                wasm_bridge.start_fs_watcher_if_not_started();
            },
            PluginInstruction::ChangePluginHostDir(new_host_folder, plugin_id, client_id) => {
                if let Ok(_) = wasm_bridge.change_plugin_host_dir(
                    new_host_folder.clone(),
                    plugin_id,
                    client_id,
                ) {
                    drop(
                        bus.senders.send_to_pty(PtyInstruction::ReportPluginCwd(
                            plugin_id,
                            new_host_folder,
                        )),
                    );
                }
            },
            PluginInstruction::WebServerStarted(base_url) => {
                let updates = vec![(
                    None,
                    None,
                    Event::WebServerStatus(WebServerStatus::Online(base_url)),
                )];
                wasm_bridge
                    .update_plugins(updates, shutdown_send.clone())
                    .non_fatal();
            },
            PluginInstruction::FailedToStartWebServer(error) => {
                let updates = vec![(None, None, Event::FailedToStartWebServer(error))];
                wasm_bridge
                    .update_plugins(updates, shutdown_send.clone())
                    .non_fatal();
            },
            PluginInstruction::PaneRenderReport(pane_render_report) => {
                wasm_bridge
                    .handle_pane_render_report(pane_render_report, shutdown_send.clone())
                    .non_fatal();
            },
            PluginInstruction::UserInput {
                client_id,
                action,
                terminal_id,
                cli_client_id,
            } => {
                // Fire Event::UserAction to all subscribed plugins with InterceptInput
                // permission. An action they can't read is skipped on delivery.
                let updates = vec![(
                    None,
                    None,
                    Event::UserAction(action, client_id, terminal_id, cli_client_id),
                )];
                wasm_bridge.update_plugins(updates, shutdown_send.clone())?;
            },
            PluginInstruction::LayoutListUpdate(layouts, errors) => {
                wasm_bridge.update_available_layouts(layouts, errors);
            },
            PluginInstruction::KeybindPresetListUpdate(presets, errors) => {
                wasm_bridge.update_available_keybind_presets(presets, errors);
            },
            PluginInstruction::GlobalAttentionUpdate(global) => {
                wasm_bridge.last_global_attention = Some(global.clone());
                wasm_bridge.update_plugins(
                    vec![(None, None, Event::GlobalAttentionUpdate(global))],
                    shutdown_send.clone(),
                )?;
            },
            PluginInstruction::SessionHistoryUpdate(client_id, info) => {
                wasm_bridge
                    .session_history_infos
                    .insert(client_id, info.clone());
                wasm_bridge.update_plugins(
                    vec![(None, Some(client_id), Event::SessionHistoryUpdate(info))],
                    shutdown_send.clone(),
                )?;
            },
            PluginInstruction::RequestStateUpdateForPlugin(plugin_id) => {
                wasm_bridge.state_update_for_plugin(plugin_id);
            },
            PluginInstruction::RegisterSettingsEntry {
                plugin_id,
                plugin_identity,
                title,
            } => {
                wasm_bridge.register_settings_entry(plugin_id, plugin_identity, &title);
            },
            PluginInstruction::UnregisterSettingsEntry(plugin_id) => {
                wasm_bridge.unregister_settings_entry(plugin_id);
            },
            PluginInstruction::UpdateSessionSaveTime(timestamp_millis) => {
                // Store timestamp in WasmBridge (as Unix epoch for internal use)
                *wasm_bridge.last_session_save_time.lock().unwrap() = Some(timestamp_millis);
            },
            PluginInstruction::GetLastSessionSaveTime { response_channel } => {
                let timestamp = *wasm_bridge.last_session_save_time.lock().unwrap();
                let _ = response_channel.send(timestamp);
            },
            PluginInstruction::DetectPluginConfigChanges(new_plugins) => {
                wasm_bridge
                    .detect_and_notify_plugin_config_changes(&new_plugins, shutdown_send.clone())?;
            },
            PluginInstruction::HighlightClicked {
                plugin_id,
                client_id,
                pane_id,
                pattern,
                matched_string,
                context,
            } => {
                let event = Event::HighlightClicked {
                    pane_id: pane_id.into(),
                    pattern,
                    matched_string,
                    context,
                };
                let updates = vec![(Some(plugin_id), Some(client_id), event)];
                wasm_bridge.update_plugins(updates, shutdown_send.clone())?;
            },
            PluginInstruction::PopupBecamePane {
                plugin_id,
                client_id,
                pipe_after,
            } => {
                wasm_bridge.popup_became_pane(plugin_id);
                if let Some(pipe_name) = pipe_after {
                    wasm_bridge.pipe_messages(
                        vec![(
                            Some(plugin_id),
                            Some(client_id),
                            PipeMessage::new(PipeSource::Keybind, pipe_name, &None, &None, true),
                        )],
                        shutdown_send.clone(),
                        None,
                    )?;
                }
            },
            PluginInstruction::Exit => {
                break;
            },
        }
    }
    info!("wasm main thread exits");

    // first drop our sender, then call recv.
    // once all senders are dropped or the timeout is reached, recv will return an error, that we ignore

    drop(shutdown_send);
    let runtime = crate::global_async_runtime::get_tokio_runtime();
    runtime.block_on(async {
        let result = tokio::time::timeout(EXIT_TIMEOUT, shutdown_receive.recv()).await;
        if let Err(err) = result {
            log::error!("timeout waiting for plugin tasks to finish: {}", err);
        }
    });

    wasm_bridge.cleanup();

    fs::remove_dir_all(&plugin_global_data_dir)
        .or_else(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                // I don't care...
                Ok(())
            } else {
                Err(err)
            }
        })
        .context("failed to cleanup plugin data directory")
}

fn populate_session_layout_metadata(
    session_layout_metadata: &mut SessionLayoutMetadata,
    wasm_bridge: &WasmBridge,
    plugin_aliases: &PluginAliases,
    exclude_plugin_id: Option<u32>,
) {
    // Remove the requesting plugin from the layout to prevent deadlock
    if let Some(plugin_id) = exclude_plugin_id {
        session_layout_metadata.remove_plugin_from_layout(plugin_id);
    }

    let plugin_ids = session_layout_metadata.all_plugin_ids();
    let mut plugin_ids_to_cmds: HashMap<u32, RunPlugin> = HashMap::new();
    for plugin_id in plugin_ids {
        let plugin_cmd = wasm_bridge.run_plugin_of_plugin_id(plugin_id);
        match plugin_cmd {
            Some(plugin_cmd) => {
                plugin_ids_to_cmds.insert(plugin_id, plugin_cmd.clone());
            },
            None => log::error!("Plugin with id: {plugin_id} not found"),
        }
    }
    session_layout_metadata.update_plugin_cmds(plugin_ids_to_cmds);
    session_layout_metadata.update_plugin_aliases_in_default_layout(plugin_aliases);
}

fn pipe_to_all_plugins(
    pipe_source: PipeSource,
    name: &str,
    payload: &Option<String>,
    args: &Option<BTreeMap<String, String>>,
    wasm_bridge: &mut WasmBridge,
    pipe_messages: &mut Vec<(Option<PluginId>, Option<ClientId>, PipeMessage)>,
) {
    let is_private = false;
    let all_plugin_ids = wasm_bridge.all_plugin_ids();
    for (plugin_id, client_id) in all_plugin_ids {
        pipe_messages.push((
            Some(plugin_id),
            Some(client_id),
            PipeMessage::new(pipe_source.clone(), name, payload, &args, is_private),
        ));
    }
    for instance_id in wasm_bridge.shared_instance_ids() {
        pipe_messages.push((
            Some(instance_id),
            None,
            PipeMessage::new(pipe_source.clone(), name, payload, &args, is_private),
        ));
    }
}

fn pipe_to_specific_plugins(
    pipe_source: PipeSource,
    plugin_url: &str,
    configuration: &Option<BTreeMap<String, String>>,
    cwd: &Option<PathBuf>,
    skip_cache: bool,
    should_float: bool,
    pane_id_to_replace: &Option<PaneId>,
    pane_title: &Option<String>,
    cli_client_id: Option<ClientId>,
    pipe_messages: &mut Vec<(Option<PluginId>, Option<ClientId>, PipeMessage)>,
    name: &str,
    payload: &Option<String>,
    args: &Option<BTreeMap<String, String>>,
    bus: &Bus<PluginInstruction>,
    wasm_bridge: &mut WasmBridge,
    plugin_aliases: &PluginAliases,
    floating_pane_coordinates: Option<FloatingPaneCoordinates>,
    should_focus: Option<bool>,
) {
    let is_private = true;
    let size = Size::default();
    match RunPluginOrAlias::from_url(
        &plugin_url,
        configuration,
        Some(plugin_aliases),
        cwd.clone(),
    ) {
        Ok(run_plugin_or_alias) => {
            let initial_cwd = run_plugin_or_alias.get_initial_cwd();
            let all_plugin_ids = wasm_bridge.get_or_load_plugins(
                run_plugin_or_alias,
                size,
                initial_cwd.or_else(|| cwd.clone()),
                skip_cache,
                should_float,
                pane_id_to_replace.is_some(),
                pane_title.clone(),
                pane_id_to_replace.clone(),
                cli_client_id,
                floating_pane_coordinates,
                should_focus.unwrap_or(false),
            );
            for (plugin_id, client_id) in all_plugin_ids {
                pipe_messages.push((
                    Some(plugin_id),
                    client_id,
                    PipeMessage::new(pipe_source.clone(), name, payload, args, is_private),
                ));
            }
        },
        Err(e) => match cli_client_id {
            Some(cli_client_id) => {
                let _ = bus.senders.send_to_server(ServerInstruction::LogError(
                    vec![format!("Failed to parse plugin url: {}", e)],
                    cli_client_id,
                    None,
                ));
            },
            None => {
                log::error!("Failed to parse plugin url: {}", e);
            },
        },
    }
}

fn retain_client_local_pipes(
    pipe_messages: &mut Vec<(Option<PluginId>, Option<ClientId>, PipeMessage)>,
    client_id: ClientId,
    wasm_bridge: &WasmBridge,
) {
    pipe_messages.retain_mut(|(plugin_id, target_client_id, _)| match target_client_id {
        Some(target_client_id) => *target_client_id == client_id,
        None if (*plugin_id)
            .map(|plugin_id| wasm_bridge.is_shared_plugin_or_slot(plugin_id))
            .unwrap_or(false) =>
        {
            *target_client_id = Some(client_id);
            true
        },
        None => false,
    });
}

fn retain_cli_pipe_targets(
    pipe_messages: &mut Vec<(Option<PluginId>, Option<ClientId>, PipeMessage)>,
    wasm_bridge: &WasmBridge,
) {
    pipe_messages.retain(|(plugin_id, client_id, _)| match client_id {
        Some(client_id) => wasm_bridge.client_is_connected(client_id),
        None => plugin_id
            .as_ref()
            .map(|plugin_id| wasm_bridge.is_shared_plugin_or_slot(*plugin_id))
            .unwrap_or(false),
    });
}

fn load_background_plugin(
    mut run_plugin_or_alias: RunPluginOrAlias,
    wasm_bridge: &mut WasmBridge,
    bus: &Bus<PluginInstruction>,
    plugin_aliases: &PluginAliases,
    client_id: ClientId,
) {
    run_plugin_or_alias.populate_run_plugin_if_needed(&plugin_aliases);
    let cwd = run_plugin_or_alias.get_initial_cwd();
    let run_plugin = run_plugin_or_alias.get_run_plugin();
    let size = Size::default();
    let skip_cache = false;
    let is_background = true;
    match wasm_bridge.load_plugin_with_kind(
        &run_plugin,
        None,
        size,
        cwd.clone(),
        skip_cache,
        Some(client_id),
        is_background,
    ) {
        Ok((plugin_id, client_id)) => {
            wasm_bridge.remember_unresolved_alias(plugin_id, &run_plugin, &run_plugin_or_alias);
            let should_float = None;
            let should_be_open_in_place = false;
            let pane_title = None;
            let pane_id_to_replace = None;
            let start_suppressed = true;
            drop(bus.senders.send_to_screen(ScreenInstruction::AddPlugin(
                should_float,
                should_be_open_in_place,
                false, // close_replaced_pane
                run_plugin_or_alias,
                pane_title,
                None,
                plugin_id,
                pane_id_to_replace,
                cwd,
                start_suppressed,
                None,
                None,
                Some(client_id),
                None,
            )));
        },
        Err(e) => {
            log::error!("Failed to load plugin: {e}");
        },
    }
}

const EXIT_TIMEOUT: Duration = Duration::from_secs(3);

#[path = "./unit/plugin_tests.rs"]
#[cfg(test)]
mod plugin_tests;

#[path = "./unit/shared_plugin_tests.rs"]
#[cfg(test)]
mod shared_plugin_tests;
