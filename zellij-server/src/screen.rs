//! Things related to [`Screen`]s.
//!
//! # Tab Identification
//!
//! Tabs have two distinct identifiers:
//!
//! - **ID** (`tab.id`): Stable, unique identifier that never changes after creation.
//!   Used as BTreeMap key and for internal tracking. Monotonically increasing.
//!
//! - **Position** (`tab.position`): Current display order (0-based index in tab bar).
//!   Changes when tabs are moved or closed. Used for user-facing operations.
//!
//! # Terminology Convention
//!
//! - **"id"**: Always means stable identifier
//! - **"position"**: Always means 0-based display order
//! - **"index"**: Synonym for "position" (used in public/plugin APIs)
//!
//! Examples:
//! - `close_tab_by_id(5)` - Closes tab with stable ID 5
//! - `CloseTabWithIndex(2)` - Closes tab at position 2 (3rd tab visually)
//! - `get_tab_by_position(0)` - Gets first tab in display order
//! - `PluginInstruction::NewTab(tab_id, ...)` - Uses ID for async communication
//!
//! # Key Data Structures
//!
//! - `tabs: BTreeMap<usize, Tab>`: Keyed by tab.id (stable identifier)
//! - `active_tab_ids: BTreeMap<ClientId, usize>`: Maps clients to active tab ID
//! - `tab_history: BTreeMap<ClientId, Vec<usize>>`: History of tab IDs per client

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::rc::Rc;
use std::str;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::route::NotificationEnd;
use crate::SharedKeybinds;

mod attention;
mod hidden_bars;
mod live_view;
mod mirror;
mod pending_pane_events;
mod popups;

use log::{debug, warn};
use zellij_utils::data::{
    BorderStyle, BorderStyleOverride, CommandOrPlugin, ContextMenuContext, ContextMenuEntry,
    ContextMenuTarget, Direction, EventType, FloatingPaneCoordinates, GetFocusedPaneInfoResponse,
    HiddenBars, HostTerminalThemeMode, KeyWithModifier, KeybindsVec, LayoutInfo, LayoutWithError,
    ListPanesResponse, ListTabsResponse, NestedSessionEndReason, NestedSessionKeybinds,
    NestedSessionKeybindsError, NestedSessionKeybindsResponse, NewPanePlacement, PaneContents,
    PaneInfo, PaneListEntry, PaneManifest, PaneRenderReport, PaneScrollbackResponse,
    PluginPermission, RegexHighlight, Resize, ResizeStrategy, SessionInfo, Styling, TabInfo,
    ThemeHue, WebSharing,
};
use zellij_utils::errors::prelude::*;
use zellij_utils::input::actions::Action;
use zellij_utils::input::command::RunCommand;
use zellij_utils::input::config::Config;
use zellij_utils::input::context_menu::ContextMenuConfig;
use zellij_utils::input::keybinds::{shortcut_for_action, Keybinds};
use zellij_utils::input::mouse::{MouseEvent, MouseEventType};
use zellij_utils::input::mousebinds::Mousebinds;
use zellij_utils::input::options::{
    Clipboard, HostNotificationProtocol, NestedSessionHandling, PaneFrameStyle,
    StackListOrientation, DEFAULT_WORD_SEPARATORS,
};
use zellij_utils::ipc::{
    ExitReason, MobileActivePanePayload, MobilePanePayload, MobileSessionPayload,
    MobileSizePayload, MobileStatePayload, MobileTabPayload, ServerToClientMsg,
};
use zellij_utils::pane_size::{PaneGeom, Size, SizeInPixels};
use zellij_utils::shared::{clean_string_from_control_and_linebreak, detect_theme_hue};
use zellij_utils::structured_render;
use zellij_utils::{
    envs::set_session_name,
    input::command::TerminalAction,
    input::layout::{
        FloatingPaneLayout, Layout, PercentOrFixed, Run, RunPluginOrAlias, SwapFloatingLayout,
        SwapTiledLayout, TabLayoutInfo, TiledPaneLayout,
    },
    position::Position,
};

use crate::background_jobs::BackgroundJob;
use crate::diagnostics;
use crate::notifications::NotificationProtocol;
use crate::os_input_output::ResizeCache;
use crate::pane_groups::PaneGroups;
use crate::panes::alacritty_functions::xparse_color;
use crate::panes::grid::{namespace_notification_id, Osc99PayloadType, PendingNotification};
use crate::panes::nested_session_modal::GuestModalShortcuts;
use crate::panes::terminal_character::AnsiCode;
use crate::panes::terminal_pane::{BRACKETED_PASTE_BEGIN, BRACKETED_PASTE_END};
use crate::session_layout_metadata::{PaneLayoutMetadata, SessionLayoutMetadata};

use crate::{
    nested_guest::NestedGuestTracker,
    output::{
        HostKittyState, Output, RenderPayload, StructuredClientState, STRUCTURED_RENDER_DEADLINE,
    },
    panes::kitty_graphics::{KittyHostCapability, KittyHostSupport, KittyImageStore},
    panes::sixel::SixelImageStore,
    panes::PaneId,
    plugins::{
        DumpSessionLayoutResponse, PluginId, PluginInstruction, PluginRenderAsset, PromptCaller,
    },
    pty::{get_default_shell, ClientTabIndexOrPaneId, PtyInstruction, VteBytes},
    pty_writer::{AdmittedWrite, PtyWriteInstruction},
    tab::{GuestChoiceIndicator, Pane, PaneLocation, PaneNotCreatedReason, SuppressedPanes, Tab},
    thread_bus::Bus,
    ui::loading_indication::LoadingIndication,
    ClientId, ServerInstruction,
};
use zellij_utils::{
    data::{
        Event, InputMode, ModeInfo, Palette, PaletteColor, PluginActivationContext,
        PluginCapabilities, Style,
    },
    errors::{ContextType, ScreenContext},
    input::get_mode_info,
    ipc::{ClientAttributes, PixelDimensions},
    nested_session::{self, NestedSessionCapability, NestedSessionMessage},
};

use crate::mobile_web::MobileWebPrefs;

/// Parses a namespaced OSC 99 response and extracts the original pane ID
/// and un-namespaced response bytes.
///
/// Input bytes (the termwiz OperatingSystemCommand payload after stripping "99;"):
/// e.g. b"i=p42.mynotif" or b"i=p42.mynotif:p=close;some_data"
///
/// Returns Some((terminal_id, full_osc_bytes)) where full_osc_bytes is
/// the complete reconstructed OSC 99 sequence with original identifier,
/// ready to write to the pane's PTY.
pub(crate) struct NotificationResponse {
    pub terminal_id: u32,
    pub forward_to_pane: bool,
    pub focus_pane: bool,
    pub bytes: Vec<u8>,
}

pub(crate) fn denormalize_notification_response(payload: &[u8]) -> Option<NotificationResponse> {
    let payload_str = str::from_utf8(payload).ok()?;

    // Split into metadata and response payload on first ';'
    let (metadata, response_payload) = match payload_str.find(';') {
        Some(idx) => (
            payload_str.get(..idx).unwrap_or_default(),
            payload_str.get(idx..).unwrap_or_default(),
        ),
        None => (payload_str, ""),
    };

    // Find the i= key in colon-separated metadata
    let mut terminal_id = None;
    let mut app_wants_report = false;
    let mut payload_type = Osc99PayloadType::Other;
    let mut restored_parts = Vec::new();

    for kv in metadata.split(':') {
        if let Some(namespaced_value) = kv.strip_prefix("i=p") {
            if let Some(dot_pos) = namespaced_value.find('.') {
                let flags_part = namespaced_value.get(..dot_pos).unwrap_or_default();
                let original_id = namespaced_value.get(dot_pos + 1..).unwrap_or_default();
                let digits = flags_part
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(flags_part.len());
                let pane_id_str = flags_part.get(..digits).unwrap_or_default();
                let flag_chars = flags_part.get(digits..).unwrap_or_default();
                if let Ok(pid) = pane_id_str.parse::<u32>() {
                    terminal_id = Some(pid);
                    app_wants_report = flag_chars.contains('r');
                    if original_id.is_empty() {
                        restored_parts.push("i=0".to_owned());
                    } else {
                        restored_parts.push(format!("i={}", original_id));
                    }
                    continue;
                }
            }
        }
        if let Some(payload_value) = kv.strip_prefix("p=") {
            payload_type = Osc99PayloadType::from_metadata_value(payload_value);
        }
        restored_parts.push(kv.to_string());
    }

    let terminal_id = terminal_id?;
    let response_payload = if payload_type == Osc99PayloadType::Alive {
        let prefix_with_report = format!("p{}r.", terminal_id);
        let prefix = format!("p{}.", terminal_id);
        let alive_ids: Vec<&str> = response_payload
            .trim_start_matches(';')
            .split(',')
            .filter_map(|id| {
                id.strip_prefix(&prefix_with_report)
                    .or_else(|| id.strip_prefix(&prefix))
            })
            .map(|id| if id.is_empty() { "0" } else { id })
            .collect();
        format!(";{}", alive_ids.join(","))
    } else {
        response_payload.to_owned()
    };
    let restored_metadata = restored_parts.join(":");
    let full_response = format!("\x1b]99;{}{}\x1b\\", restored_metadata, response_payload);
    Some(NotificationResponse {
        terminal_id,
        forward_to_pane: app_wants_report || payload_type.is_control_request(),
        focus_pane: !payload_type.is_control_request(),
        bytes: full_response.into_bytes(),
    })
}

/// Get the active tab and call a closure on it
///
/// If no active tab can be found, an error is logged instead.
///
/// # Parameters
///
/// - screen: An instance of `Screen` to operate on
/// - client_id: The client_id, usually taken from the `ScreenInstruction` that's being processed
/// - closure: A closure satisfying `|tab: &mut Tab| -> ()` OR `|tab: &mut Tab| -> Result<T>` (see
///   '?' below)
/// - ?: A literal "?", to append a `?` to the closure when it returns a `Result` type. This
///   argument is optional and not needed when the closure returns `()`
macro_rules! active_tab {
    ($screen:ident, $client_id:ident, $closure:expr) => {
        match $screen.get_active_tab_mut($client_id) {
            Ok(active_tab) => {
                // This could be made more ergonomic by declaring the type of 'active_tab' in the
                // closure, known as "Type Ascription". Then we could hint the type here and forego the
                // "&mut Tab" in all the closures below...
                // See: https://github.com/rust-lang/rust/issues/23416
                $closure(active_tab);
            },
            Err(err) => Err::<(), _>(err).non_fatal(),
        };
    };
    // Same as above, but with an added `?` for when the close returns a `Result` type.
    ($screen:ident, $client_id:ident, $closure:expr, ?) => {
        match $screen.get_active_tab_mut($client_id) {
            Ok(active_tab) => {
            $closure(active_tab)?;
            },
            Err(err) => Err::<(), _>(err).non_fatal(),
        };
    };
}

macro_rules! active_tab_and_connected_client_id {
    ($screen:ident, $client_id:ident, $closure:expr) => {
        match $screen.get_active_tab_mut($client_id) {
            Ok(active_tab) => {
                $closure(active_tab, $client_id);
            },
            Err(_) => {
                if let Some(client_id) = $screen.get_first_client_id() {
                    match $screen.get_active_tab_mut(client_id) {
                        Ok(active_tab) => {
                            $closure(active_tab, client_id);
                        },
                        Err(err) => Err::<(), _>(err).non_fatal(),
                    }
                } else {
                    log::error!("No client ids in screen found");
                };
            },
        }
    };
    // Same as above, but with an added `?` for when the closure returns a `Result` type.
    ($screen:ident, $client_id:ident, $closure:expr, ?) => {
        match $screen.get_active_tab_mut($client_id) {
            Ok(active_tab) => {
                $closure(active_tab, $client_id).non_fatal();
            },
            Err(_) => {
                if let Some(client_id) = $screen.get_first_client_id() {
                    match $screen.get_active_tab_mut(client_id) {
                        Ok(active_tab) => {
                            $closure(active_tab, client_id).non_fatal();
                        },
                        Err(err) => Err::<(), _>(err).non_fatal(),
                    }
                } else {
                    log::error!("No client ids in screen found");
                };
            },
        }
    };
}

macro_rules! active_tab_and_connected_client_id_with_first_tab_fallback {
    ($screen:ident, $client_id:ident, $closure:expr) => {
        match $screen.get_active_tab_mut($client_id) {
            Ok(active_tab) => {
                $closure(active_tab, Some($client_id));
            },
            Err(_) => {
                if let Some(client_id) = $screen.get_first_client_id() {
                    match $screen.get_active_tab_mut(client_id) {
                        Ok(active_tab) => {
                            $closure(active_tab, Some(client_id));
                        },
                        Err(err) => Err::<(), _>(err).non_fatal(),
                    }
                } else {
                    match $screen.get_indexed_tab_mut(0) {
                        Some(first_tab) => {
                            $closure(first_tab, None);
                        },
                        None => {
                            log::error!("Not tabs found!");
                        },
                    }
                };
            },
        }
    };
    // Same as above, but with an added `?` for when the closure returns a `Result` type.
    ($screen:ident, $client_id:ident, $closure:expr, ?) => {
        match $screen.get_active_tab_mut($client_id) {
            Ok(active_tab) => {
                $closure(active_tab, Some($client_id)).non_fatal();
            },
            Err(_) => {
                if let Some(client_id) = $screen.get_first_client_id() {
                    match $screen.get_active_tab_mut(client_id) {
                        Ok(active_tab) => {
                            $closure(active_tab, Some(client_id)).non_fatal();
                        },
                        Err(err) => Err::<(), _>(err).non_fatal(),
                    }
                } else {
                    match $screen.get_indexed_tab_mut(0) {
                        Some(first_tab) => {
                            $closure(first_tab, None).non_fatal();
                        },
                        None => {
                            log::error!("Not tabs found!");
                        },
                    }
                };
            },
        }
    };
}

type InitialTitle = String;
type HoldForCommand = Option<RunCommand>;

/// Result of overriding a single tab's layout
#[derive(Debug, Clone)]
pub struct TabOverrideResult {
    pub tab_index: usize,
    pub tab_name: Option<String>,
    pub tiled_layout: TiledPaneLayout,
    pub floating_layouts: Vec<FloatingPaneLayout>,
    pub swap_tiled_layouts: Option<Vec<SwapTiledLayout>>,
    pub swap_floating_layouts: Option<Vec<SwapFloatingLayout>>,
    pub new_terminal_pids: Vec<(u32, HoldForCommand)>,
    pub new_floating_pane_pids: Vec<(u32, HoldForCommand)>,
    pub plugin_ids: HashMap<RunPluginOrAlias, Vec<u32>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosePaneSource {
    External,
    ChildExit,
}

/// What an off-screen session-rename probe found. The screen thread rechecks
/// this against its caches at commit; it is not a second unlocked preflight.
#[derive(Debug)]
pub struct SessionRenameDiscovery {
    pub resurrectable_sessions: BTreeMap<String, Duration>,
    pub running_session_exists: std::result::Result<bool, String>,
}

/// One rename request's discovery, applied later on the screen thread.
#[derive(Debug)]
pub struct SessionRenameCommit {
    pub name: String,
    pub client_id: ClientId,
    pub discovery: SessionRenameDiscovery,
    pub popup_on_error: bool,
    pub completion: Option<NotificationEnd>,
}

struct SessionRenameDiscoveryJob {
    name: String,
    current_session_name: String,
    client_id: ClientId,
    discovery: SessionRenameDiscoveryHook,
    popup_on_error: bool,
    completion: Option<NotificationEnd>,
}

#[derive(Clone)]
enum SessionRenameDiscoveryHook {
    /// [`discover_session_rename_conflicts`], which calls the real session scan.
    Production,
    #[cfg(test)]
    Override(Arc<dyn Fn(&str, &str) -> SessionRenameDiscovery + Send + Sync>),
}

impl SessionRenameDiscoveryHook {
    fn discover(&self, current_session_name: &str, new_name: &str) -> SessionRenameDiscovery {
        match self {
            SessionRenameDiscoveryHook::Production => {
                discover_session_rename_conflicts(current_session_name, new_name)
            },
            #[cfg(test)]
            SessionRenameDiscoveryHook::Override(discover) => {
                discover(current_session_name, new_name)
            },
        }
    }
}

fn session_probe_error_text(error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::TimedOut || error.get_ref().is_none() {
        format!(
            "A session using this name exists but could not be confirmed responsive: {}",
            error
        )
    } else {
        format!(
            "Could not check whether a session by this name exists: {}",
            error
        )
    }
}

/// Peer scan and `session_exists` for a rename. Both can block on an
/// unresponsive socket, so the screen thread must not call this inline.
fn discover_session_rename_conflicts(
    current_session_name: &str,
    new_name: &str,
) -> SessionRenameDiscovery {
    let (_, resurrectable_sessions) = crate::background_jobs::scan_session_list_default_dirs(
        current_session_name,
        &[],
        &BTreeMap::new(),
    );
    let running_session_exists = match zellij_utils::sessions::session_exists(new_name) {
        Ok(exists) => Ok(exists),
        Err(error) => Err(session_probe_error_text(&error)),
    };
    SessionRenameDiscovery {
        resurrectable_sessions,
        running_session_exists,
    }
}

/// Instructions that can be sent to the [`Screen`].
#[derive(Debug)]
pub enum ScreenInstruction {
    PtyBytes(u32, VteBytes),
    /// PTY output that belongs to one run of the pane's process.
    /// Bytes whose generation is not the pane's current run are dropped.
    PtyRunBytes(u32, u64, VteBytes),
    /// The pty thread is about to read a new process for this terminal.
    /// Output and a deferred exit from the previous run no longer apply.
    TerminalRunStarted(u32, u64),
    /// The reader for this run has delivered every byte it will deliver.
    /// A deferred child exit for the same generation may now close or hold.
    PtyRunDrained(u32, u64),
    /// The child exited. Applied only after `PtyRunDrained` for the same
    /// generation, so the last bytes are parsed before the pane closes.
    /// `hold_command` selects hold instead of close.
    ChildRunExited {
        pane_id: PaneId,
        exit_status: Option<i32>,
        run_generation: u64,
        hold_command: Option<RunCommand>,
    },
    /// Parse one quantum of scrolled PTY backlog for each pane that has one,
    /// then return so other panes' instructions can run. Re-queued while any
    /// backlog remains.
    ApplyScrolledPtyQuantum,
    PluginBytes(Vec<PluginRenderAsset>),
    Render,
    RenderToClients,
    SendVteInstructionToClients(Vec<ClientId>, String),
    NewPane(
        PaneId,
        Option<InitialTitle>,
        HoldForCommand,
        Option<Run>, // invoked with
        NewPanePlacement,
        bool, // start suppressed
        ClientTabIndexOrPaneId,
        Option<NotificationEnd>, // completion signal
        bool,                    // set_blocking
    ),
    OpenInPlaceEditor(PaneId, ClientTabIndexOrPaneId),
    TogglePaneEmbedOrFloating(ClientId, Option<NotificationEnd>),
    ToggleFloatingPanes(ClientId, Option<TerminalAction>, Option<NotificationEnd>),
    ShowFloatingPanes {
        client_id: ClientId,
        tab_id: Option<usize>,
        completion: Option<NotificationEnd>,
    },
    HideFloatingPanes {
        client_id: ClientId,
        tab_id: Option<usize>,
        completion: Option<NotificationEnd>,
    },
    AreFloatingPanesVisible {
        client_id: ClientId,
        tab_id: Option<usize>,
        completion: Option<NotificationEnd>,
    },
    WriteCharacter(
        Option<KeyWithModifier>,
        Vec<u8>,
        bool,
        ClientId,
        Option<NotificationEnd>,
    ), // bool ->
    // is_kitty_keyboard_protocol
    KeyToPopup(
        KeyWithModifier,
        Vec<u8>,
        bool,
        ClientId,
        Option<NotificationEnd>,
    ),
    Resize(ClientId, ResizeStrategy, Option<NotificationEnd>),
    SwitchFocus(ClientId, Option<NotificationEnd>),
    FocusNextPane(ClientId, Option<NotificationEnd>),
    FocusPreviousPane(ClientId, Option<NotificationEnd>),
    FocusLastPane(ClientId, Option<NotificationEnd>),
    MoveFocusLeft(ClientId, Option<NotificationEnd>),
    MoveFocusLeftOrPreviousTab(ClientId, Option<NotificationEnd>),
    MoveFocusDown(ClientId, Option<NotificationEnd>),
    MoveFocusUp(ClientId, Option<NotificationEnd>),
    MoveFocusRight(ClientId, Option<NotificationEnd>),
    MoveFocusRightOrNextTab(ClientId, Option<NotificationEnd>),
    MovePane(ClientId, Option<NotificationEnd>),
    MovePaneBackwards(ClientId, Option<NotificationEnd>),
    MovePaneUp(ClientId, Option<NotificationEnd>),
    MovePaneDown(ClientId, Option<NotificationEnd>),
    MovePaneRight(ClientId, Option<NotificationEnd>),
    MovePaneLeft(ClientId, Option<NotificationEnd>),
    Exit,
    SessionEnding,
    ClearScreen(ClientId, Option<NotificationEnd>),
    DumpScreen(
        Option<String>,
        ClientId,
        bool,
        Option<PaneId>,
        Option<NotificationEnd>,
        Option<ClientId>, // cli_client_id - used to send output to the CLI client's STDOUT
        bool,             // ansi - preserve ANSI styling in the dump output
    ),
    DumpLayout(Option<PathBuf>, ClientId, Option<NotificationEnd>), // PathBuf is the default configured
    // shell
    SaveSession(ClientId, Option<NotificationEnd>),
    DumpLayoutToPlugin {
        plugin_id: PluginId,
        tab_index: Option<usize>,
        response_channel: crossbeam::channel::Sender<DumpSessionLayoutResponse>,
    },
    GetFocusedPaneInfo {
        client_id: ClientId,
        response_channel: crossbeam::channel::Sender<GetFocusedPaneInfoResponse>,
    },
    GetPaneInfo {
        pane_id: PaneId,
        response_channel: crossbeam::channel::Sender<Option<PaneInfo>>,
    },
    GetTabInfo {
        tab_id: usize,
        response_channel: crossbeam::channel::Sender<Option<TabInfo>>,
    },
    EditScrollback(ClientId, bool, Option<NotificationEnd>),
    GetPaneScrollback {
        pane_id: PaneId,
        client_id: ClientId,
        get_full_scrollback: bool,
        response_channel: crossbeam::channel::Sender<PaneScrollbackResponse>,
    },
    ScrollUp(ClientId, Option<NotificationEnd>),
    ScrollUpAt(Position, ClientId, Option<NotificationEnd>),
    ScrollDown(ClientId, Option<NotificationEnd>),
    ScrollDownAt(Position, ClientId, Option<NotificationEnd>),
    ScrollToBottom(ClientId, Option<NotificationEnd>),
    ScrollToTop(ClientId, Option<NotificationEnd>),
    ScrollToPreviousPrompt(ClientId, Option<NotificationEnd>),
    ScrollToNextPrompt(ClientId, Option<NotificationEnd>),
    SelectCommandAtScrollPosition(ClientId, Option<NotificationEnd>),
    CopyLastCommandOutput(ClientId, Option<NotificationEnd>),
    ClearCommandOutputFlash(PaneId),
    PageScrollUp(ClientId, Option<NotificationEnd>),
    PageScrollDown(ClientId, Option<NotificationEnd>),
    HalfPageScrollUp(ClientId, Option<NotificationEnd>),
    HalfPageScrollDown(ClientId, Option<NotificationEnd>),
    ClearScroll(ClientId),
    CloseFocusedPane(ClientId, Option<NotificationEnd>),
    ToggleActiveTerminalFullscreen(ClientId, Option<NotificationEnd>),
    ToggleActiveTerminalNoUiFullscreen(ClientId, Option<NotificationEnd>),
    TogglePaneFrames(Option<NotificationEnd>),
    ToggleStackListOrientation(ClientId, Option<NotificationEnd>),
    ToggleStackListOrientationWithPaneId(PaneId, Option<NotificationEnd>),
    SetPaneFrameStyle(PaneFrameStyle, Option<NotificationEnd>),
    SetSelectable(PaneId, bool),
    ShowPluginCursor(u32, ClientId, Option<(usize, usize)>),
    ClosePane(
        PaneId,
        Option<ClientId>,
        Option<NotificationEnd>,
        Option<i32>,
        ClosePaneSource,
        Option<u64>,
    ), // i32 -> optional exit
    // status
    HoldPane(PaneId, Option<i32>, RunCommand, Option<u64>),
    /// The PTY thread has closed this terminal: no pane will be created for
    /// it, and events that still arrive for it are dropped.
    TerminalClosed(u32),
    UpdatePaneName(Vec<u8>, ClientId, Option<NotificationEnd>),
    UndoRenamePane(ClientId, Option<NotificationEnd>),
    NewTab(
        Option<PathBuf>,
        Option<TerminalAction>,
        Option<TiledPaneLayout>,
        Vec<FloatingPaneLayout>,
        Option<String>,
        // `None` falls back to `Screen::default_layout`'s swap layouts.
        (
            Option<Vec<SwapTiledLayout>>,
            Option<Vec<SwapFloatingLayout>>,
        ),
        Option<Vec<CommandOrPlugin>>, // initial_panes
        bool,                         // block_on_first_terminal
        bool,                         // should_change_focus_to_new_tab
        (ClientId, bool),             // bool -> is_web_client
        Option<NotificationEnd>,      // completion signal
    ),
    /// Apply layout to tab with given stable ID.
    ///
    /// The sixth parameter (usize) is a stable identifier (not position) from the
    /// NewTab → ApplyLayout async flow that passes IDs between threads.
    ApplyLayout(
        TiledPaneLayout,
        Vec<FloatingPaneLayout>,
        Vec<(u32, HoldForCommand)>, // new pane pids
        Vec<(u32, HoldForCommand)>, // new floating pane pids
        HashMap<RunPluginOrAlias, Vec<u32>>,
        usize,                          // tab_id - stable identifier from NewTab instruction
        bool,                           // should change focus to new tab
        (ClientId, bool),               // bool -> is_web_client
        Option<NotificationEnd>,        // regular completion signal
        Option<(u32, NotificationEnd)>, // blocking_terminal (terminal_id, completion_tx)
    ),
    LayoutSpawnFailed(usize),
    SwitchTabNext(ClientId, Option<NotificationEnd>),
    SwitchTabPrev(ClientId, Option<NotificationEnd>),
    ToggleActiveSyncTab(ClientId, Option<NotificationEnd>),
    CloseTab(ClientId, Option<NotificationEnd>),
    GoToTab(u32, Option<ClientId>, Option<NotificationEnd>), // this Option is a hacky workaround, please do not copy this behaviour
    GoToTabName(
        String,
        Option<TerminalAction>, // default_shell
        bool,
        Option<ClientId>,
        Option<NotificationEnd>,
    ),
    ToggleTab(ClientId, Option<NotificationEnd>),
    UpdateTabName(Vec<u8>, ClientId, Option<NotificationEnd>),
    UndoRenameTab(ClientId, Option<NotificationEnd>),
    MoveTabLeft(ClientId, Option<NotificationEnd>),
    MoveTabRight(ClientId, Option<NotificationEnd>),
    GoToTabWithId(usize, Option<ClientId>, Option<NotificationEnd>),
    CloseTabWithId(usize, Option<NotificationEnd>),
    RenameTabWithId(usize, Vec<u8>, Option<NotificationEnd>),
    BreakPanesToTabWithId {
        pane_ids: Vec<PaneId>,
        tab_id: usize,
        should_change_focus_to_target_tab: bool,
        client_id: ClientId,
        completion_tx: Option<NotificationEnd>,
    },
    RecomputeTabSize(ClientId, Size),
    TerminalPixelDimensions(ClientId, PixelDimensions),
    TerminalBackgroundColor(String),
    TerminalForegroundColor(String),
    TerminalColorRegisters(Vec<(usize, String)>),
    SetKittyGraphicsSupport {
        client_id: ClientId,
        supported: bool,
        local_media: bool,
    },
    SetKittyZlibSupport {
        client_id: ClientId,
        supported: bool,
    },
    SetSixelSupport {
        client_id: ClientId,
        supported: bool,
    },
    SetStructuredRenderSupport {
        client_id: ClientId,
        supported: bool,
        row_shifts: bool,
    },
    SetClipboardPasteSupport {
        client_id: ClientId,
        supported: bool,
        shortcut: Option<String>,
    },
    PasteFromClipboard {
        client_id: ClientId,
        pane_id: zellij_utils::data::PaneId,
    },
    RenderFrameAck {
        client_id: ClientId,
        seq: u64,
    },
    /// A pane's Grid intercepted an app-in-pane whitelisted query; Screen
    /// assigns a token, queues the forward, and dispatches to the client.
    /// `query` carries the classified form so Screen can match on it
    /// directly (for cache-fallback synthesis) without re-parsing bytes.
    ForwardHostQuery {
        pane_id: PaneId,
        query: crate::host_query::HostQuery,
        run_generation: Option<u64>,
    },
    NestedSessionMessageFromPane {
        pane_id: PaneId,
        message: NestedSessionMessage,
    },
    NestedGuestPingTick {
        pane_id: PaneId,
    },
    PromptReturnedInPane {
        pane_id: PaneId,
    },
    NestedSessionMessageFromHost {
        client_id: ClientId,
        message: NestedSessionMessage,
    },
    GetNestedSessionKeybinds {
        pane_id: PaneId,
        response_channel: crossbeam::channel::Sender<NestedSessionKeybindsResponse>,
    },
    GuestModalChoice {
        client_id: ClientId,
        pane_id: PaneId,
        outcome: GuestModalOutcome,
    },
    ConfirmQuit(ClientId),
    SetOnQuit(zellij_utils::input::options::OnQuit),
    CloseDialogueAnswer {
        client_id: ClientId,
        request_id: u64,
        result: zellij_utils::prompt::PromptResult,
    },
    /// The client observed the host's reply to a previously forwarded
    /// query (closed by the Primary-DA barrier or the 500 ms timeout).
    /// The reply bytes are written verbatim to the originating pane.
    ForwardedReplyFromHost {
        token: u32,
        reply_bytes: Vec<u8>,
    },
    /// Internal: a forwarded reply (or its cache-fallback synthesis,
    /// or a locally-answered query like `ColorPaletteMode`) is ready
    /// to be delivered to the originating pane. Routed through the
    /// owning Tab so that the bytes are written to PTY *and* any
    /// PTY input that arrived while the pane was forward-paused is
    /// drained and re-fed through vte in stream order. This preserves
    /// query/reply ordering even when sync replies (DA1, DSR, DECQRM)
    /// would otherwise race ahead of an async host round-trip.
    ResumePaneAfterForward {
        pane_id: PaneId,
        reply_bytes: Vec<u8>,
    },
    /// The host terminal reported a color-palette theme mode (DSR 997 reply
    /// to `CSI ? 996 n`, or unsolicited notification while `CSI ? 2031 h`
    /// is enabled). Triggers auto-theme switch (when configured), the
    /// `HostTerminalThemeChanged` plugin event, and per-pane DSR forwarding
    /// for panes that opted in via `CSI ? 2031 h`.
    HostTerminalThemeChanged(HostTerminalThemeMode),
    /// Manual theme actions issued via the CLI (e.g. `zellij action set-dark-theme`)
    /// or a keybinding. They share the same convergence point as
    /// `HostTerminalThemeChanged`, but additionally surface a CLI-friendly error
    /// via `NotificationEnd` if `theme_dark` and `theme_light` are not both set
    /// (the auto-switch gate). "Last one wins": these compete naively with
    /// terminal-driven notifications via the dedupe in
    /// `update_host_terminal_theme_mode`.
    SetDarkTheme(Option<NotificationEnd>),
    SetLightTheme(Option<NotificationEnd>),
    ToggleTheme(Option<NotificationEnd>),
    ChangeMode(
        InputMode,
        Option<InputMode>,
        ClientId,
        Option<NotificationEnd>,
    ),
    ChangeModeForAllClients(InputMode, Option<InputMode>, Option<NotificationEnd>),
    MouseEvent(MouseEvent, ClientId, Option<NotificationEnd>),
    Copy(ClientId, Option<NotificationEnd>),
    AddClient(
        ClientId,
        bool,                // is_web_client
        Size,                // client viewport size
        Option<usize>,       // tab position to focus
        Option<(u32, bool)>, // (pane_id, is_plugin) => pane_id to focus
    ),
    RemoveClient(ClientId),
    UpdateSearch(Vec<u8>, ClientId, Option<NotificationEnd>),
    SearchDown(ClientId, Option<NotificationEnd>),
    SearchUp(ClientId, Option<NotificationEnd>),
    SearchToggleCaseSensitivity(ClientId, Option<NotificationEnd>),
    SearchToggleWholeWord(ClientId, Option<NotificationEnd>),
    SearchToggleWrap(ClientId, Option<NotificationEnd>),
    AddRedPaneFrameColorOverride(Vec<PaneId>, Option<String>), // Option<String> => optional error text
    ClearPaneFrameColorOverride(Vec<PaneId>),
    SetTabBellFlash(usize, bool), // tab_id, is_flashing
    HostTerminalFocusChanged(ClientId, bool),
    SetClientHostTerminalEnv(ClientId, BTreeMap<String, String>),
    ForwardDesktopNotifications {
        pane_id: u32,
        notifications: Vec<PendingNotification>,
    },
    PreviousSwapLayout(ClientId, Option<NotificationEnd>),
    NextSwapLayout(ClientId, Option<NotificationEnd>),
    ApplyTiledSwapLayout(ClientId, String, Option<NotificationEnd>),
    ApplyFloatingSwapLayout(ClientId, String, Option<NotificationEnd>),
    OverrideLayout(
        Option<PathBuf>,        // cwd (applies to all tabs)
        Option<TerminalAction>, // default_shell (applies to all tabs)
        Vec<TabLayoutInfo>,     // layouts for each tab to override
        bool,                   // retain_existing_terminal_panes
        bool,                   // retain_existing_plugin_panes
        bool,                   // apply_only_to_focused_tab
        ClientId,
        Option<NotificationEnd>,
    ),
    OverrideLayoutComplete(
        Vec<TabOverrideResult>, // results for each tab
        Vec<(usize, String)>,   // tabs that failed before reaching the screen
        bool,                   // retain_existing_terminal_panes
        bool,                   // retain_existing_plugin_panes
        ClientId,
        Option<NotificationEnd>,
    ),
    QueryTabNames(ClientId, Option<NotificationEnd>),
    NewTiledPluginPane(
        RunPluginOrAlias,
        Option<String>,
        bool,
        Option<PathBuf>,
        ClientId,
        Option<NotificationEnd>,
        Option<usize>, // tab_id
        bool,
    ), // Option<String> is
    // optional pane title, bool is skip cache, Option<PathBuf> is an optional cwd
    NewFloatingPluginPane(
        RunPluginOrAlias,
        Option<String>,
        bool,
        Option<PathBuf>,
        Option<FloatingPaneCoordinates>,
        ClientId,
        Option<NotificationEnd>,
        Option<usize>, // tab_id
        bool,
    ), // Option<String> is an
    // optional pane title, bool
    // is skip cache, Option<PathBuf> is an optional cwd
    NewInPlacePluginPane(
        RunPluginOrAlias,
        Option<String>,
        PaneId,
        bool,
        bool,
        ClientId,
        Option<NotificationEnd>,
        Option<usize>, // tab_id
        bool,
    ), // Option<String> is an
    // optional pane title, first bool is skip cache, second bool is close_replaced_pane
    StartOrReloadPluginPane(RunPluginOrAlias, Option<String>, Option<NotificationEnd>),
    AddPlugin(
        Option<bool>, // should_float
        bool,         // should be opened in place
        bool,         // close_replaced_pane
        RunPluginOrAlias,
        Option<String>, // pane title
        Option<usize>,  // tab index
        u32,            // plugin id
        Option<PaneId>,
        Option<PathBuf>, // cwd
        bool,            // start suppressed
        Option<FloatingPaneCoordinates>,
        Option<bool>, // should focus plugin
        Option<ClientId>,
        Option<NotificationEnd>, // completion signal
        Option<u64>,             // activation load token; None when there is no context
    ),
    /// Drop one pending LaunchOrFocus activation without emitting PluginActivated.
    /// Used when the load fails or is cancelled before AddPlugin.
    SettlePendingPluginActivation(u64),
    UpdatePluginLoadingStage(u32, LoadingIndication), // u32 - plugin_id
    StartPluginLoadingIndication(u32, LoadingIndication, Option<ClientId>), // u32 - plugin_id
    ProgressPluginLoadingOffset(u32),                 // u32 - plugin id
    RequestStateUpdateForPlugins,
    LaunchOrFocusPlugin(
        RunPluginOrAlias,
        bool,
        bool,
        bool,
        bool,
        Option<PaneId>,
        bool,
        ClientId,
        Option<NotificationEnd>,
        Option<usize>, // tab_id
    ), // bools are: should_float, move_to_focused_tab, should_open_in_place, close_replaced_pane, Option<PaneId> is the pane id to replace, bool following it is skip_cache
    LaunchPlugin(
        RunPluginOrAlias,
        bool,
        bool,
        bool,
        Option<PaneId>,
        bool,
        Option<PathBuf>,
        ClientId,
        Option<NotificationEnd>,
        Option<usize>, // tab_id
        bool,
    ), // bools are: should_float, should_open_in_place, close_replaced_pane, Option<PaneId> is the pane id to replace, Option<PathBuf> is an optional cwd, bool after is skip_cache
    SuppressPane(PaneId, ClientId),
    UnsuppressPane(PaneId, bool), // bool -> should float if hidden
    UnsuppressOrExpandPane(PaneId, bool), // bool -> should float if hidden
    FocusPaneWithId(PaneId, bool, bool, ClientId, Option<NotificationEnd>), // bools:
    // should_float_if_hidden,
    // should_be_in_place_if_hidden
    RenamePane(PaneId, Vec<u8>, Option<NotificationEnd>),
    RenameActivePane(Vec<u8>, ClientId, Option<NotificationEnd>),
    RenameTab(usize, Vec<u8>, Option<NotificationEnd>),
    RequestPluginPermissions(
        u32, // u32 - plugin_id
        PluginPermission,
    ),
    BreakPane(Option<TerminalAction>, ClientId, Option<NotificationEnd>),
    BreakPaneRight(ClientId, Option<NotificationEnd>),
    BreakPaneLeft(ClientId, Option<NotificationEnd>),
    UpdateSessionInfos(
        BTreeMap<String, SessionInfo>, // String is the session name
        BTreeMap<String, Duration>,    // resurrectable sessions - <name, created>
        Option<(u32, ClientId)>,
    ),
    ReplacePane(
        PaneId,
        HoldForCommand,
        Option<InitialTitle>,
        Option<Run>,
        bool, // close replaced pane
        ClientTabIndexOrPaneId,
        Option<NotificationEnd>, // completion signal
    ),
    SerializeLayoutForResurrection(
        /// Set by the periodic scheduler before queueing; cleared when
        /// the screen thread actually runs the pass. Lets at most one
        /// pending serialization exist so ticks cannot pile up behind a
        /// stalled screen thread.
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ),
    RenameSession(String, ClientId, Option<NotificationEnd>), // String -> new name
    /// Off-screen discovery for one [`ScreenInstruction::RenameSession`] finished.
    /// The screen thread rechecks the conflict and commits.
    CommitSessionRename(Box<SessionRenameCommit>),
    UpdateSessionNameDraft(Vec<u8>, ClientId, Option<NotificationEnd>),
    UndoRenameSession(ClientId, Option<NotificationEnd>),
    ListClientsMetadata(Option<PathBuf>, ClientId, Option<NotificationEnd>), // Option<PathBuf> - default shell
    ListPanes {
        show_all: bool,
        response_channel: crossbeam::channel::Sender<ListPanesResponse>,
    },
    ListTabs {
        client_id: ClientId,
        response_channel: crossbeam::channel::Sender<ListTabsResponse>,
    },
    GetCurrentTabInfo {
        client_id: ClientId,
        response_channel: crossbeam::channel::Sender<Option<TabInfo>>,
    },
    Reconfigure {
        client_id: ClientId,
        keybinds: SharedKeybinds,
        default_mode: InputMode,
        theme: Styling,
        /// Resolved styling for `theme_dark`. When both this and
        /// `host_theme_light` are `Some`, Screen auto-switches the active
        /// palette in response to host CSI 2031 / DSR 997 notifications.
        host_theme_dark: Option<Styling>,
        /// Resolved styling for `theme_light`. See `host_theme_dark`.
        host_theme_light: Option<Styling>,
        explicit_theme_hue: Option<ThemeHue>,
        simplified_ui: bool,
        default_shell: Option<PathBuf>,
        pane_frame_style: PaneFrameStyle,
        copy_command: Option<String>,
        copy_to_clipboard: Option<Clipboard>,
        copy_on_select: bool,
        auto_layout: bool,
        rounded_corners: bool,
        hide_session_name: bool,
        border_style: BorderStyle,
        floating_border_style: BorderStyle,
        stacked_resize: bool,
        stacked_pane_list: bool,
        default_editor: Option<PathBuf>,
        advanced_mouse_actions: bool,
        mouse_scroll_resize: bool,
        scroll_mode_sync: bool,
        mouse_hover_effects: bool,
        mouse_hover_tips: bool,
        visual_bell: bool,
        focus_follows_mouse: bool,
        mouse_click_through: bool,
        context_menu_enabled: bool,
        osc133_command_selection: bool,
        word_separators: String,
        host_notification_protocol: HostNotificationProtocol,
        nested_session_handling: NestedSessionHandling,
        dangerously_enable_paste_buffer_read: bool,
    },
    RerunCommandPane(u32, Option<NotificationEnd>), // u32 - terminal pane id
    ResizePaneWithId(ResizeStrategy, PaneId),
    EditScrollbackForPaneWithId(PaneId, Option<NotificationEnd>),
    WriteToPaneId(Vec<u8>, PaneId, Option<ClientId>, Option<NotificationEnd>),
    /// The bool is true for a paste from the CLI, which goes to a pane, never
    /// to the field a client is editing.
    Paste(
        Vec<u8>,
        Option<PaneId>,
        ClientId,
        bool,
        Option<NotificationEnd>,
    ),
    ResetPaneInputModes(Option<PaneId>, ClientId, Option<NotificationEnd>),
    SetPaneColor(
        PaneId,
        Option<String>,
        Option<String>,
        Option<NotificationEnd>,
    ),
    WriteKeyToPaneId(
        Option<KeyWithModifier>,
        Vec<u8>,
        bool, // is_kitty_keyboard_protocol
        PaneId,
        Option<ClientId>,
        Option<NotificationEnd>,
    ),
    CopyTextToClipboard(String, u32), // String - text to copy, u32 - plugin_id
    MovePaneWithPaneId(PaneId),
    MovePaneWithPaneIdInDirection(PaneId, Direction),
    ClearScreenForPaneId(PaneId),
    ScrollUpInPaneId(ClientId, PaneId),
    ScrollDownInPaneId(ClientId, PaneId),
    ScrollToTopInPaneId(PaneId),
    ScrollToBottomInPaneId(PaneId),
    PageScrollUpInPaneId(ClientId, PaneId),
    PageScrollDownInPaneId(ClientId, PaneId),
    TogglePaneIdFullscreen(PaneId),
    SetMobileRenderPreferences {
        client_id: ClientId,
        single_pane: bool,
        fit: bool,
    },
    TogglePaneEmbedOrEjectForPaneId(PaneId),
    MovePaneBetweenLayersForPaneId(PaneId, Option<ClientId>),
    CloseTabWithIndex(usize),
    BreakPanesToNewTab {
        pane_ids: Vec<PaneId>,
        default_shell: Option<TerminalAction>,
        should_change_focus_to_new_tab: bool,
        new_tab_name: Option<String>,
        client_id: ClientId,
        completion_tx: Option<NotificationEnd>,
    },
    BreakPanesToTabWithIndex {
        pane_ids: Vec<PaneId>,
        tab_index: usize,
        should_change_focus_to_new_tab: bool,
        client_id: ClientId,
        completion_tx: Option<NotificationEnd>,
    },
    ListClientsToPlugin(PluginId, ClientId),
    TogglePanePinned(ClientId, Option<NotificationEnd>),
    SetFloatingPanePinned(PaneId, bool),
    StackPanes(Vec<PaneId>, ClientId, Option<NotificationEnd>),
    ChangeFloatingPanesCoordinates(
        Vec<(PaneId, FloatingPaneCoordinates)>,
        bool,
        Option<NotificationEnd>,
    ),
    TogglePaneBorderless(PaneId, Option<NotificationEnd>),
    SetPaneBorderless(PaneId, bool, Option<NotificationEnd>),
    SetPaneBorderStyle(PaneId, BorderStyleOverride, Option<NotificationEnd>),
    AddHighlightPaneFrameColorOverride(Vec<PaneId>, Option<String>), // Option<String> => optional
    // message
    GroupAndUngroupPanes(Vec<PaneId>, Vec<PaneId>, bool, ClientId), // panes_to_group, panes_to_ungroup, bool -> for all clients
    HighlightAndUnhighlightPanes(Vec<PaneId>, Vec<PaneId>, ClientId), // panes_to_highlight, panes_to_unhighlight
    FloatMultiplePanes(Vec<PaneId>, ClientId),
    EmbedMultiplePanes(Vec<PaneId>, ClientId),
    TogglePaneInGroup(ClientId, Option<NotificationEnd>),
    ToggleGroupMarking(ClientId, Option<NotificationEnd>),
    SessionSharingStatusChange(bool),
    SetMouseSelectionSupport(PaneId, bool),
    SetPaneCollapsed(PaneId, bool),
    InterceptKeyPresses(PluginId, ClientId),
    ClearKeyPressesIntercepts(PluginId, ClientId), // only drops an intercept owned by the plugin
    TogglePaneIdInGroup(PaneId, ClientId, Option<NotificationEnd>),
    StartRenamePaneWithPaneId(PaneId, ClientId),
    StartRenameTabWithTabId(usize, ClientId),
    OpenContextMenuFromPlugin {
        plugin_id: u32,
        client_id: ClientId,
        target: ContextMenuTarget,
        line: usize,
        column: usize,
    },
    OpenSessionCard(ClientId, Option<u64>),
    TerminalInputSubmitted(ClientId),
    TerminalEscapePressed(ClientId),
    ToggleSessionCard(ClientId, Option<NotificationEnd>),
    WaitForPaneExit(PaneId, NotificationEnd),
    SetPopupFocused {
        plugin_id: u32,
        focused: bool,
    },
    PopupToFloatingPane {
        plugin_id: u32,
        coordinates: Option<FloatingPaneCoordinates>,
    },
    ShowSwapLayoutNotification(ClientId),
    SetSwapLayoutNotification(bool),
    ToggleBars(Vec<String>, ClientId, Option<NotificationEnd>),
    HideBars(Vec<String>, ClientId, Option<NotificationEnd>),
    ShowBars(ClientId, Option<NotificationEnd>),
    HideBarByPaneId(PaneId, ClientId, Option<NotificationEnd>),
    SetHiddenBarsNotification(bool),
    SetModeHintsWhenBarsHidden(bool),
    SetGraphemeClusters(bool),
    GetSessionPreview {
        tab_index: Option<usize>,
        pane_id: Option<(u32, bool)>,
        anchor: Option<zellij_utils::data::PreviewAnchor>,
        response_channel: crossbeam::channel::Sender<zellij_utils::data::SessionPreview>,
    },
    GetSessionAttention {
        include_command_text: bool,
        response_channel: crossbeam::channel::Sender<zellij_utils::attention::SessionAttention>,
    },
    GlobalAttentionUpdate(zellij_utils::attention::GlobalAttention),
    ClientSessionHistory {
        client_id: ClientId,
        history: zellij_utils::session_history::SessionHistory,
        arrival: Option<zellij_utils::session_history::SessionArrival>,
        arrived_from: Option<String>,
    },
    UpdateClientSessionHistory {
        client_id: ClientId,
        history: zellij_utils::session_history::SessionHistory,
    },
    GoToNextAttention(ClientId, Option<NotificationEnd>),
    MarkPaneSeen {
        session: Option<String>,
        pane_id: Option<zellij_utils::data::PaneId>,
        client_id: ClientId,
        completion: Option<NotificationEnd>,
    },
    MarkAllSeen {
        session: Option<String>,
        this_session: bool,
        completion: Option<NotificationEnd>,
    },
    SessionPaneCommand {
        session_name: Option<String>,
        command: SessionPaneCommand,
        client_id: ClientId,
        completion: Option<NotificationEnd>,
    },
    OpenPluginPopup {
        requesting_plugin_id: u32,
        client_id: ClientId,
        run_plugin_or_alias: RunPluginOrAlias,
        line: usize,
        column: usize,
        width: usize,
        height: usize,
        options: zellij_utils::data::PopupOptions,
    },
    AddPopup {
        plugin_id: u32,
        client_id: ClientId,
        tab_id: usize,
        run_plugin_or_alias: RunPluginOrAlias,
        placement: crate::tab::PopupPlacement,
        behavior: crate::tab::PopupBehavior,
        width: usize,
        height: usize,
        anchor_pane: Option<PaneId>,
    },
    OpenPipePopup {
        pipe_id: String,
        run_plugin_or_alias: RunPluginOrAlias,
        caller_pane_id: Option<PaneId>,
        placement: zellij_utils::data::PipePopupPlacement,
        focused: bool,
        capture_all_keys: bool,
        outside_click: zellij_utils::data::OutsideClick,
    },
    OpenPromptPopup {
        caller: crate::plugins::PromptCaller,
        owner_client_id: ClientId,
        caller_pane_id: Option<PaneId>,
        run_plugin_or_alias: RunPluginOrAlias,
        placement: Option<zellij_utils::prompt::PromptPlacement>,
        focused: bool,
        capture_all_keys: bool,
        outside_click: zellij_utils::data::OutsideClick,
    },
    CloseTopPopup(ClientId),
    ScrollPopup(ClientId, crate::route::PopupScroll),
    DismissInfoPopups(ClientId, Option<NotificationEnd>),
    OpenContextMenu(ClientId, Option<NotificationEnd>),
    SetPopupSize {
        plugin_id: u32,
        width: usize,
        height: usize,
    },
    RevealPopup(u32),
    UpdateContextMenuConfig(ClientId, ContextMenuConfig),
    UpdateMousebinds(ClientId, Arc<Mousebinds>),
    GetContextMenuItemActions {
        plugin_id: u32,
        client_id: ClientId,
        index: usize,
        response_channel: crossbeam::channel::Sender<Vec<Action>>,
    },
    ReplacePaneWithExistingPane(PaneId, PaneId, bool, Option<NotificationEnd>), // bool -> suppress_replaced_pane
    AddWatcherClient(ClientId, Size),
    RemoveWatcherClient(ClientId),
    SetFollowedClient(ClientId),
    WatcherTerminalResize(ClientId, Size),
    ClearMouseHelpText(ClientId),
    UpdateAvailableLayouts(Vec<LayoutInfo>, Vec<LayoutWithError>),
    SetPluginRegexHighlights {
        pane_id: PaneId,
        plugin_id: u32,
        highlights: Vec<RegexHighlight>,
    },
    ClearPluginHighlights {
        pane_id: PaneId,
        plugin_id: u32,
    },
    ClearAllPluginHighlights(u32), // plugin_id — clears across all panes
    SubscribeToPaneRenders {
        client_id: ClientId,
        pane_ids: Vec<zellij_utils::data::PaneId>,
        scrollback: Option<usize>,
        ansi: bool,
    },
    NotifyPaneClosedToSubscribers {
        pane_id: zellij_utils::data::PaneId,
    },
    MirrorAttach {
        subscriber_id: crate::pane_mirror::MirrorSubscriberId,
        attach: zellij_utils::pane_mirror::MirrorAttach,
        outbox: crate::pane_mirror::MirrorOutbox,
    },
    MirrorInput {
        subscriber_id: crate::pane_mirror::MirrorSubscriberId,
        input: zellij_utils::pane_mirror::MirrorInput,
    },
    MirrorResize {
        subscriber_id: crate::pane_mirror::MirrorSubscriberId,
        size: Size,
        focused: bool,
        resize_allowed: bool,
    },
    MirrorFrameAck {
        subscriber_id: crate::pane_mirror::MirrorSubscriberId,
        seq: u64,
    },
    MirrorDetach {
        subscriber_id: crate::pane_mirror::MirrorSubscriberId,
    },
    MirrorPark {
        subscriber_id: crate::pane_mirror::MirrorSubscriberId,
    },
    MirrorUnpark {
        subscriber_id: crate::pane_mirror::MirrorSubscriberId,
        resize_allowed: bool,
    },
    ToggleMirrorResize(ClientId, Option<NotificationEnd>),
    SetMirrorResizesSourcePane(bool),
    MirrorTick,
    MirrorTransportEvent {
        view_id: u32,
        generation: u64,
        event: zellij_utils::pane_mirror::MirrorTransportEvent,
    },
    SetLiveView {
        plugin_pane_id: u32,
        client_id: ClientId,
        view: Option<zellij_utils::data::LiveView>,
    },
    SetLiveViewInput {
        plugin_pane_id: u32,
        client_id: ClientId,
        capture: bool,
    },
    ClearLiveViewsOfPlugin(u32),
    ReleaseLiveViewInputWithKey(ClientId),
    ReportLiveViewCaptureChange,
    SetLiveViewReleaseKey(Option<String>),
    DesktopNotificationResponse(Vec<u8>, ClientId),
    UpdateBackgroundPluginSubscriptions(PluginId, ClientId, HashSet<EventType>),
    /// Deliver the current ModeInfo snapshot to one plugin after it subscribes.
    ReportModeInfoToPlugin(PluginId, ClientId),
    ClearHintTextCache,
    BroadcastModeUpdate(ModeInfo, Option<ClientId>), // ModeInfo, optional specific client_id (None = all clients)
    // Pane-targeting CLI variants
    ScrollUpWithPaneId(ClientId, PaneId, Option<NotificationEnd>),
    ScrollDownWithPaneId(ClientId, PaneId, Option<NotificationEnd>),
    ScrollToTopWithPaneId(PaneId, Option<NotificationEnd>),
    ScrollToBottomWithPaneId(PaneId, Option<NotificationEnd>),
    PageScrollUpWithPaneId(ClientId, PaneId, Option<NotificationEnd>),
    PageScrollDownWithPaneId(ClientId, PaneId, Option<NotificationEnd>),
    HalfPageScrollUpWithPaneId(ClientId, PaneId, Option<NotificationEnd>),
    HalfPageScrollDownWithPaneId(ClientId, PaneId, Option<NotificationEnd>),
    ResizeWithPaneId(PaneId, ResizeStrategy, Option<NotificationEnd>),
    MovePaneWithPaneIdCli(PaneId, Option<Direction>, Option<NotificationEnd>),
    MovePaneBackwardsWithPaneId(PaneId, Option<NotificationEnd>),
    ClearScreenWithPaneId(PaneId, Option<NotificationEnd>),
    EditScrollbackWithPaneId(PaneId, bool, Option<NotificationEnd>),
    ToggleFullscreenWithPaneId(PaneId, Option<NotificationEnd>),
    ToggleNoUiFullscreenWithPaneId(PaneId, Option<NotificationEnd>),
    TogglePaneEmbedOrFloatingWithPaneId(PaneId, Option<ClientId>, Option<NotificationEnd>),
    CloseFocusWithPaneId(PaneId, Option<NotificationEnd>),
    RenamePaneWithPaneId(PaneId, Vec<u8>, Option<NotificationEnd>),
    UndoRenamePaneWithPaneId(PaneId, Option<NotificationEnd>),
    TogglePanePinnedWithPaneId(PaneId, Option<NotificationEnd>),
    // Tab-targeting CLI variants
    UndoRenameTabWithTabId(usize, Option<NotificationEnd>),
    ToggleActiveSyncTabWithTabId(usize, Option<NotificationEnd>),
    ToggleFloatingPanesWithTabId(usize, Option<TerminalAction>, Option<NotificationEnd>),
    PreviousSwapLayoutWithTabId(usize, Option<NotificationEnd>),
    NextSwapLayoutWithTabId(usize, Option<NotificationEnd>),
    ApplyTiledSwapLayoutWithTabId(usize, String, Option<NotificationEnd>),
    ApplyFloatingSwapLayoutWithTabId(usize, String, Option<NotificationEnd>),
    MoveTabWithTabId(usize, Direction, Option<NotificationEnd>),
    MoveTabToPosition(usize, usize, Option<NotificationEnd>),
    SetSoftKeyboard {
        client_id: ClientId,
        on: bool,
    },
    FocusHostSession(ClientId, Option<NotificationEnd>),
    FocusGuestSession(ClientId, Option<NotificationEnd>),
    ToggleHostFullscreen(ClientId, Option<NotificationEnd>),
    AttentionIdleCheck(PaneId),
    AttentionForegroundChanged(PaneId, Option<String>),
    MutePane(
        Option<zellij_utils::data::PaneId>,
        ClientId,
        Option<NotificationEnd>,
    ),
    IgnorePaneOutput(
        Option<zellij_utils::data::PaneId>,
        ClientId,
        Option<NotificationEnd>,
    ),
    WatchPane(
        Option<zellij_utils::data::PaneId>,
        ClientId,
        Option<NotificationEnd>,
    ),
    MuteTab(Option<usize>, ClientId, Option<NotificationEnd>),
    MuteSession(ClientId, Option<NotificationEnd>),
    AttentionCommandPaneStarted(PaneId, Option<String>),
    SetAttentionConfig(zellij_utils::input::attention::AttentionConfig),
}

/// One process invocation of a terminal pane.
struct TerminalRun {
    generation: u64,
    /// The reader has sent `PtyRunDrained` for this generation.
    drained: bool,
    /// Child exit waiting until the reader drains, so the last bytes are
    /// parsed before the pane closes or holds.
    deferred_exit: Option<ScreenInstruction>,
}

/// Record `generation` as the terminal's current run when nothing is recorded.
/// Returns false when a different run is current: the caller drops the bytes.
fn run_generation_accepts(
    runs: &mut HashMap<u32, TerminalRun>,
    terminal_id: u32,
    generation: u64,
) -> bool {
    match runs.get(&terminal_id) {
        Some(run) if run.generation != generation => {
            if generation > run.generation {
                // The new process can produce output before the screen sees
                // its `TerminalRunStarted`; accept it as the current run.
                runs.insert(
                    terminal_id,
                    TerminalRun {
                        generation,
                        drained: false,
                        deferred_exit: None,
                    },
                );
                true
            } else {
                false
            }
        },
        Some(_) => true,
        None => {
            runs.insert(
                terminal_id,
                TerminalRun {
                    generation,
                    drained: false,
                    deferred_exit: None,
                },
            );
            true
        },
    }
}

/// Whether a lifecycle instruction for `generation` still applies. An
/// unknown run is accepted: a child can exit before the screen has seen its
/// `TerminalRunStarted`, and that exit still has to settle the pane.
fn run_generation_matches(
    runs: &HashMap<u32, TerminalRun>,
    terminal_id: u32,
    generation: u64,
) -> bool {
    runs.get(&terminal_id)
        .is_none_or(|run| run.generation == generation)
}

/// Hold a child exit until its run has drained. Returns the instruction when
/// it should be applied now.
fn stage_child_exit(
    runs: &mut HashMap<u32, TerminalRun>,
    terminal_id: u32,
    generation: u64,
    instruction: ScreenInstruction,
) -> Option<ScreenInstruction> {
    match runs.get(&terminal_id).map(|run| run.generation) {
        Some(current) if current != generation => {
            if generation > current {
                // A restarted process can exit before its `TerminalRunStarted`.
                // Remember the exit for the generation that is about to start.
                runs.insert(
                    terminal_id,
                    TerminalRun {
                        generation,
                        drained: false,
                        deferred_exit: Some(instruction),
                    },
                );
            }
            None
        },
        Some(_) => {
            let run = runs.get_mut(&terminal_id).expect("run exists");
            if run.drained {
                Some(instruction)
            } else {
                run.deferred_exit = Some(instruction);
                None
            }
        },
        None => {
            runs.insert(
                terminal_id,
                TerminalRun {
                    generation,
                    drained: false,
                    deferred_exit: Some(instruction),
                },
            );
            None
        },
    }
}

/// Mark the run drained and take a deferred exit, if this generation is current.
fn stage_run_drained(
    runs: &mut HashMap<u32, TerminalRun>,
    terminal_id: u32,
    generation: u64,
) -> Option<ScreenInstruction> {
    let run = runs.get_mut(&terminal_id)?;
    if run.generation != generation {
        return None;
    }
    run.drained = true;
    run.deferred_exit.take()
}

/// A new process replaces the previous run. A deferred exit of the previous
/// run is dropped: it must not close the process that just started.
fn stage_run_started(runs: &mut HashMap<u32, TerminalRun>, terminal_id: u32, generation: u64) {
    if let Some(run) = runs.get(&terminal_id) {
        // A late start for an older run must not replace a newer run that
        // already produced bytes or exited.
        if run.generation >= generation {
            return;
        }
    }
    runs.insert(
        terminal_id,
        TerminalRun {
            generation,
            drained: false,
            deferred_exit: None,
        },
    );
}

impl From<&ScreenInstruction> for ScreenContext {
    fn from(screen_instruction: &ScreenInstruction) -> Self {
        match *screen_instruction {
            ScreenInstruction::PtyBytes(..)
            | ScreenInstruction::PtyRunBytes(..)
            | ScreenInstruction::TerminalRunStarted(..)
            | ScreenInstruction::PtyRunDrained(..) => ScreenContext::HandlePtyBytes,
            ScreenInstruction::ChildRunExited {
                ref hold_command, ..
            } => {
                if hold_command.is_some() {
                    ScreenContext::HoldPane
                } else {
                    ScreenContext::ClosePane
                }
            },
            ScreenInstruction::ApplyScrolledPtyQuantum => ScreenContext::ApplyScrolledPtyQuantum,
            ScreenInstruction::PluginBytes(..) => ScreenContext::PluginBytes,
            ScreenInstruction::Render => ScreenContext::Render,
            ScreenInstruction::RenderToClients => ScreenContext::RenderToClients,
            ScreenInstruction::SendVteInstructionToClients(..) => {
                ScreenContext::SendVteInstructionToClients
            },
            ScreenInstruction::NewPane(..) => ScreenContext::NewPane,
            ScreenInstruction::OpenInPlaceEditor(..) => ScreenContext::OpenInPlaceEditor,
            ScreenInstruction::TogglePaneEmbedOrFloating(..) => {
                ScreenContext::TogglePaneEmbedOrFloating
            },
            ScreenInstruction::ToggleFloatingPanes(..) => ScreenContext::ToggleFloatingPanes,
            ScreenInstruction::ShowFloatingPanes { .. } => ScreenContext::ShowFloatingPanes,
            ScreenInstruction::HideFloatingPanes { .. } => ScreenContext::HideFloatingPanes,
            ScreenInstruction::AreFloatingPanesVisible { .. } => {
                ScreenContext::AreFloatingPanesVisible
            },
            ScreenInstruction::WriteCharacter(..) => ScreenContext::WriteCharacter,
            ScreenInstruction::KeyToPopup(..) => ScreenContext::KeyToPopup,
            ScreenInstruction::Resize(.., strategy, _) => match strategy {
                ResizeStrategy {
                    resize: Resize::Increase,
                    direction,
                    ..
                } => match direction {
                    Some(Direction::Left) => ScreenContext::ResizeIncreaseLeft,
                    Some(Direction::Down) => ScreenContext::ResizeIncreaseDown,
                    Some(Direction::Up) => ScreenContext::ResizeIncreaseUp,
                    Some(Direction::Right) => ScreenContext::ResizeIncreaseRight,
                    None => ScreenContext::ResizeIncreaseAll,
                },
                ResizeStrategy {
                    resize: Resize::Decrease,
                    direction,
                    ..
                } => match direction {
                    Some(Direction::Left) => ScreenContext::ResizeDecreaseLeft,
                    Some(Direction::Down) => ScreenContext::ResizeDecreaseDown,
                    Some(Direction::Up) => ScreenContext::ResizeDecreaseUp,
                    Some(Direction::Right) => ScreenContext::ResizeDecreaseRight,
                    None => ScreenContext::ResizeDecreaseAll,
                },
            },
            ScreenInstruction::SwitchFocus(..) => ScreenContext::SwitchFocus,
            ScreenInstruction::FocusNextPane(..) => ScreenContext::FocusNextPane,
            ScreenInstruction::FocusPreviousPane(..) => ScreenContext::FocusPreviousPane,
            ScreenInstruction::FocusLastPane(..) => ScreenContext::FocusLastPane,
            ScreenInstruction::MoveFocusLeft(..) => ScreenContext::MoveFocusLeft,
            ScreenInstruction::MoveFocusLeftOrPreviousTab(..) => {
                ScreenContext::MoveFocusLeftOrPreviousTab
            },
            ScreenInstruction::MoveFocusDown(..) => ScreenContext::MoveFocusDown,
            ScreenInstruction::MoveFocusUp(..) => ScreenContext::MoveFocusUp,
            ScreenInstruction::MoveFocusRight(..) => ScreenContext::MoveFocusRight,
            ScreenInstruction::MoveFocusRightOrNextTab(..) => {
                ScreenContext::MoveFocusRightOrNextTab
            },
            ScreenInstruction::MovePane(..) => ScreenContext::MovePane,
            ScreenInstruction::MovePaneBackwards(..) => ScreenContext::MovePaneBackwards,
            ScreenInstruction::MovePaneDown(..) => ScreenContext::MovePaneDown,
            ScreenInstruction::MovePaneUp(..) => ScreenContext::MovePaneUp,
            ScreenInstruction::MovePaneRight(..) => ScreenContext::MovePaneRight,
            ScreenInstruction::MovePaneLeft(..) => ScreenContext::MovePaneLeft,
            ScreenInstruction::Exit => ScreenContext::Exit,
            ScreenInstruction::SessionEnding => ScreenContext::SessionEnding,
            ScreenInstruction::ClearScreen(..) => ScreenContext::ClearScreen,
            ScreenInstruction::DumpScreen(..) => ScreenContext::DumpScreen,
            ScreenInstruction::DumpLayout(..) => ScreenContext::DumpLayout,
            ScreenInstruction::SaveSession(..) => ScreenContext::SaveSession,
            ScreenInstruction::DumpLayoutToPlugin { .. } => ScreenContext::DumpLayoutToPlugin,
            ScreenInstruction::GetFocusedPaneInfo { .. } => ScreenContext::GetFocusedPaneInfo,
            ScreenInstruction::GetPaneInfo { .. } => ScreenContext::GetPaneInfo,
            ScreenInstruction::GetTabInfo { .. } => ScreenContext::GetTabInfo,
            ScreenInstruction::EditScrollback(..) => ScreenContext::EditScrollback,
            ScreenInstruction::GetPaneScrollback { .. } => ScreenContext::GetPaneScrollback,
            ScreenInstruction::ScrollUp(..) => ScreenContext::ScrollUp,
            ScreenInstruction::ScrollDown(..) => ScreenContext::ScrollDown,
            ScreenInstruction::ScrollToBottom(..) => ScreenContext::ScrollToBottom,
            ScreenInstruction::ScrollToTop(..) => ScreenContext::ScrollToTop,
            ScreenInstruction::ScrollToPreviousPrompt(..) => ScreenContext::ScrollToPreviousPrompt,
            ScreenInstruction::ScrollToNextPrompt(..) => ScreenContext::ScrollToNextPrompt,
            ScreenInstruction::SelectCommandAtScrollPosition(..) => {
                ScreenContext::SelectCommandAtScrollPosition
            },
            ScreenInstruction::CopyLastCommandOutput(..) => ScreenContext::CopyLastCommandOutput,
            ScreenInstruction::ClearCommandOutputFlash(..) => {
                ScreenContext::ClearCommandOutputFlash
            },
            ScreenInstruction::PageScrollUp(..) => ScreenContext::PageScrollUp,
            ScreenInstruction::PageScrollDown(..) => ScreenContext::PageScrollDown,
            ScreenInstruction::HalfPageScrollUp(..) => ScreenContext::HalfPageScrollUp,
            ScreenInstruction::HalfPageScrollDown(..) => ScreenContext::HalfPageScrollDown,
            ScreenInstruction::ClearScroll(..) => ScreenContext::ClearScroll,
            ScreenInstruction::CloseFocusedPane(..) => ScreenContext::CloseFocusedPane,
            ScreenInstruction::ToggleActiveTerminalFullscreen(..) => {
                ScreenContext::ToggleActiveTerminalFullscreen
            },
            ScreenInstruction::ToggleActiveTerminalNoUiFullscreen(..) => {
                ScreenContext::ToggleActiveTerminalNoUiFullscreen
            },
            ScreenInstruction::TogglePaneFrames(..) => ScreenContext::TogglePaneFrames,
            ScreenInstruction::ToggleStackListOrientation(..) => {
                ScreenContext::ToggleStackListOrientation
            },
            ScreenInstruction::ToggleStackListOrientationWithPaneId(..) => {
                ScreenContext::ToggleStackListOrientationWithPaneId
            },
            ScreenInstruction::SetPaneFrameStyle(..) => ScreenContext::SetPaneFrameStyle,
            ScreenInstruction::SetSelectable(..) => ScreenContext::SetSelectable,
            ScreenInstruction::ShowPluginCursor(..) => ScreenContext::ShowPluginCursor,
            ScreenInstruction::ClosePane(..) => ScreenContext::ClosePane,
            ScreenInstruction::HoldPane(..) => ScreenContext::HoldPane,
            ScreenInstruction::TerminalClosed(..) => ScreenContext::TerminalClosed,
            ScreenInstruction::UpdatePaneName(..) => ScreenContext::UpdatePaneName,
            ScreenInstruction::UndoRenamePane(..) => ScreenContext::UndoRenamePane,
            ScreenInstruction::NewTab(..) => ScreenContext::NewTab,
            ScreenInstruction::ApplyLayout(..) | ScreenInstruction::LayoutSpawnFailed(..) => {
                ScreenContext::ApplyLayout
            },
            ScreenInstruction::SwitchTabNext(..) => ScreenContext::SwitchTabNext,
            ScreenInstruction::SwitchTabPrev(..) => ScreenContext::SwitchTabPrev,
            ScreenInstruction::CloseTab(..) => ScreenContext::CloseTab,
            ScreenInstruction::GoToTab(..) => ScreenContext::GoToTab,
            ScreenInstruction::GoToTabName(..) => ScreenContext::GoToTabName,
            ScreenInstruction::UpdateTabName(..) => ScreenContext::UpdateTabName,
            ScreenInstruction::UndoRenameTab(..) => ScreenContext::UndoRenameTab,
            ScreenInstruction::MoveTabLeft(..) => ScreenContext::MoveTabLeft,
            ScreenInstruction::MoveTabRight(..) => ScreenContext::MoveTabRight,
            ScreenInstruction::GoToTabWithId(..) => ScreenContext::GoToTabWithId,
            ScreenInstruction::CloseTabWithId(..) => ScreenContext::CloseTabWithId,
            ScreenInstruction::RenameTabWithId(..) => ScreenContext::RenameTabWithId,
            ScreenInstruction::BreakPanesToTabWithId { .. } => ScreenContext::BreakPanesToTabWithId,
            ScreenInstruction::RecomputeTabSize(..) => ScreenContext::RecomputeTabSize,
            ScreenInstruction::TerminalPixelDimensions(..) => {
                ScreenContext::TerminalPixelDimensions
            },
            ScreenInstruction::TerminalBackgroundColor(..) => {
                ScreenContext::TerminalBackgroundColor
            },
            ScreenInstruction::TerminalForegroundColor(..) => {
                ScreenContext::TerminalForegroundColor
            },
            ScreenInstruction::TerminalColorRegisters(..) => ScreenContext::TerminalColorRegisters,
            ScreenInstruction::SetKittyGraphicsSupport { .. } => {
                ScreenContext::SetKittyGraphicsSupport
            },
            ScreenInstruction::SetKittyZlibSupport { .. } => ScreenContext::SetKittyZlibSupport,
            ScreenInstruction::SetSixelSupport { .. } => ScreenContext::SetSixelSupport,
            ScreenInstruction::SetStructuredRenderSupport { .. } => {
                ScreenContext::SetStructuredRenderSupport
            },
            ScreenInstruction::SetClipboardPasteSupport { .. } => {
                ScreenContext::SetClipboardPasteSupport
            },
            ScreenInstruction::PasteFromClipboard { .. } => ScreenContext::PasteFromClipboard,
            ScreenInstruction::RenderFrameAck { .. } => ScreenContext::RenderFrameAck,
            ScreenInstruction::ForwardHostQuery { .. } => ScreenContext::ForwardHostQuery,
            ScreenInstruction::PromptReturnedInPane { .. } => ScreenContext::PromptReturnedInPane,
            ScreenInstruction::NestedSessionMessageFromPane { .. } => {
                ScreenContext::NestedSessionMessageFromPane
            },
            ScreenInstruction::NestedGuestPingTick { .. } => ScreenContext::NestedGuestPingTick,
            ScreenInstruction::NestedSessionMessageFromHost { .. } => {
                ScreenContext::NestedSessionMessageFromHost
            },
            ScreenInstruction::GetNestedSessionKeybinds { .. } => {
                ScreenContext::GetNestedSessionKeybinds
            },
            ScreenInstruction::GuestModalChoice { .. } => ScreenContext::GuestModalChoice,
            ScreenInstruction::ConfirmQuit(..) => ScreenContext::ConfirmQuit,
            ScreenInstruction::SetOnQuit(..) => ScreenContext::SetOnQuit,
            ScreenInstruction::CloseDialogueAnswer { .. } => ScreenContext::CloseDialogueAnswer,
            ScreenInstruction::ForwardedReplyFromHost { .. } => {
                ScreenContext::ForwardedReplyFromHost
            },
            ScreenInstruction::ResumePaneAfterForward { .. } => {
                ScreenContext::ResumePaneAfterForward
            },
            ScreenInstruction::HostTerminalThemeChanged(..) => {
                ScreenContext::HostTerminalThemeChanged
            },
            ScreenInstruction::SetDarkTheme(..) => ScreenContext::SetDarkTheme,
            ScreenInstruction::SetLightTheme(..) => ScreenContext::SetLightTheme,
            ScreenInstruction::ToggleTheme(..) => ScreenContext::ToggleTheme,
            ScreenInstruction::ChangeMode(..) => ScreenContext::ChangeMode,
            ScreenInstruction::ChangeModeForAllClients(..) => {
                ScreenContext::ChangeModeForAllClients
            },
            ScreenInstruction::ToggleActiveSyncTab(..) => ScreenContext::ToggleActiveSyncTab,
            ScreenInstruction::ScrollUpAt(..) => ScreenContext::ScrollUpAt,
            ScreenInstruction::ScrollDownAt(..) => ScreenContext::ScrollDownAt,
            ScreenInstruction::MouseEvent(..) => ScreenContext::MouseEvent,
            ScreenInstruction::Copy(..) => ScreenContext::Copy,
            ScreenInstruction::ToggleTab(..) => ScreenContext::ToggleTab,
            ScreenInstruction::AddClient(..) => ScreenContext::AddClient,
            ScreenInstruction::RemoveClient(..) => ScreenContext::RemoveClient,
            ScreenInstruction::UpdateSearch(..) => ScreenContext::UpdateSearch,
            ScreenInstruction::SearchDown(..) => ScreenContext::SearchDown,
            ScreenInstruction::SearchUp(..) => ScreenContext::SearchUp,
            ScreenInstruction::SearchToggleCaseSensitivity(..) => {
                ScreenContext::SearchToggleCaseSensitivity
            },
            ScreenInstruction::SearchToggleWholeWord(..) => ScreenContext::SearchToggleWholeWord,
            ScreenInstruction::SearchToggleWrap(..) => ScreenContext::SearchToggleWrap,
            ScreenInstruction::AddRedPaneFrameColorOverride(..) => {
                ScreenContext::AddRedPaneFrameColorOverride
            },
            ScreenInstruction::ClearPaneFrameColorOverride(..) => {
                ScreenContext::ClearPaneFrameColorOverride
            },
            ScreenInstruction::SetTabBellFlash(..) => ScreenContext::SetTabBellFlash,
            ScreenInstruction::HostTerminalFocusChanged(..) => {
                ScreenContext::HostTerminalFocusChanged
            },
            ScreenInstruction::SetClientHostTerminalEnv(..) => {
                ScreenContext::SetClientHostTerminalEnv
            },
            ScreenInstruction::ForwardDesktopNotifications { .. } => {
                ScreenContext::ForwardDesktopNotifications
            },
            ScreenInstruction::PreviousSwapLayout(..) => ScreenContext::PreviousSwapLayout,
            ScreenInstruction::NextSwapLayout(..) => ScreenContext::NextSwapLayout,
            ScreenInstruction::ApplyTiledSwapLayout(..) => ScreenContext::ApplyTiledSwapLayout,
            ScreenInstruction::ApplyFloatingSwapLayout(..) => {
                ScreenContext::ApplyFloatingSwapLayout
            },
            ScreenInstruction::OverrideLayout(..) => ScreenContext::OverrideLayout,
            ScreenInstruction::OverrideLayoutComplete(..) => ScreenContext::OverrideLayoutComplete,
            ScreenInstruction::QueryTabNames(..) => ScreenContext::QueryTabNames,
            ScreenInstruction::NewTiledPluginPane(..) => ScreenContext::NewTiledPluginPane,
            ScreenInstruction::NewFloatingPluginPane(..) => ScreenContext::NewFloatingPluginPane,
            ScreenInstruction::StartOrReloadPluginPane(..) => {
                ScreenContext::StartOrReloadPluginPane
            },
            ScreenInstruction::AddPlugin(..) => ScreenContext::AddPlugin,
            ScreenInstruction::SettlePendingPluginActivation(..) => {
                ScreenContext::SettlePendingPluginActivation
            },
            ScreenInstruction::UpdatePluginLoadingStage(..) => {
                ScreenContext::UpdatePluginLoadingStage
            },
            ScreenInstruction::ProgressPluginLoadingOffset(..) => {
                ScreenContext::ProgressPluginLoadingOffset
            },
            ScreenInstruction::StartPluginLoadingIndication(..) => {
                ScreenContext::StartPluginLoadingIndication
            },
            ScreenInstruction::RequestStateUpdateForPlugins => {
                ScreenContext::RequestStateUpdateForPlugins
            },
            ScreenInstruction::LaunchOrFocusPlugin(..) => ScreenContext::LaunchOrFocusPlugin,
            ScreenInstruction::LaunchPlugin(..) => ScreenContext::LaunchPlugin,
            ScreenInstruction::SuppressPane(..) => ScreenContext::SuppressPane,
            ScreenInstruction::UnsuppressPane(..) => ScreenContext::UnsuppressPane,
            ScreenInstruction::UnsuppressOrExpandPane(..) => ScreenContext::UnsuppressOrExpandPane,
            ScreenInstruction::FocusPaneWithId(..) => ScreenContext::FocusPaneWithId,
            ScreenInstruction::RenamePane(..) => ScreenContext::RenamePane,
            ScreenInstruction::RenameActivePane(..) => ScreenContext::RenameActivePane,
            ScreenInstruction::RenameTab(..) => ScreenContext::RenameTab,
            ScreenInstruction::RequestPluginPermissions(..) => {
                ScreenContext::RequestPluginPermissions
            },
            ScreenInstruction::BreakPane(..) => ScreenContext::BreakPane,
            ScreenInstruction::BreakPaneRight(..) => ScreenContext::BreakPaneRight,
            ScreenInstruction::BreakPaneLeft(..) => ScreenContext::BreakPaneLeft,
            ScreenInstruction::UpdateSessionInfos(..) => ScreenContext::UpdateSessionInfos,
            ScreenInstruction::ReplacePane(..) => ScreenContext::ReplacePane,
            ScreenInstruction::NewInPlacePluginPane(..) => ScreenContext::NewInPlacePluginPane,
            ScreenInstruction::SerializeLayoutForResurrection(..) => {
                ScreenContext::SerializeLayoutForResurrection
            },
            ScreenInstruction::RenameSession(..) | ScreenInstruction::CommitSessionRename(..) => {
                ScreenContext::RenameSession
            },
            ScreenInstruction::UpdateSessionNameDraft(..) => ScreenContext::UpdateSessionNameDraft,
            ScreenInstruction::UndoRenameSession(..) => ScreenContext::UndoRenameSession,
            ScreenInstruction::ListClientsMetadata(..) => ScreenContext::ListClientsMetadata,
            ScreenInstruction::ListPanes { .. } => ScreenContext::ListPanes,
            ScreenInstruction::ListTabs { .. } => ScreenContext::ListTabs,
            ScreenInstruction::GetCurrentTabInfo { .. } => ScreenContext::GetCurrentTabInfo,
            ScreenInstruction::Reconfigure { .. } => ScreenContext::Reconfigure,
            ScreenInstruction::RerunCommandPane { .. } => ScreenContext::RerunCommandPane,
            ScreenInstruction::ResizePaneWithId(..) => ScreenContext::ResizePaneWithId,
            ScreenInstruction::EditScrollbackForPaneWithId(..) => {
                ScreenContext::EditScrollbackForPaneWithId
            },
            ScreenInstruction::WriteToPaneId(..) => ScreenContext::WriteToPaneId,
            ScreenInstruction::Paste(..) => ScreenContext::Paste,
            ScreenInstruction::ResetPaneInputModes(..) => ScreenContext::ResetPaneInputModes,
            ScreenInstruction::SetPaneColor(..) => ScreenContext::SetPaneColor,
            ScreenInstruction::WriteKeyToPaneId(..) => ScreenContext::WriteKeyToPaneId,
            ScreenInstruction::CopyTextToClipboard(..) => ScreenContext::CopyTextToClipboard,
            ScreenInstruction::MovePaneWithPaneId(..) => ScreenContext::MovePaneWithPaneId,
            ScreenInstruction::MovePaneWithPaneIdInDirection(..) => {
                ScreenContext::MovePaneWithPaneIdInDirection
            },
            ScreenInstruction::ClearScreenForPaneId(..) => ScreenContext::ClearScreenForPaneId,
            ScreenInstruction::ScrollUpInPaneId(..) => ScreenContext::ScrollUpInPaneId,
            ScreenInstruction::ScrollDownInPaneId(..) => ScreenContext::ScrollDownInPaneId,
            ScreenInstruction::ScrollToTopInPaneId(..) => ScreenContext::ScrollToTopInPaneId,
            ScreenInstruction::ScrollToBottomInPaneId(..) => ScreenContext::ScrollToBottomInPaneId,
            ScreenInstruction::PageScrollUpInPaneId(..) => ScreenContext::PageScrollUpInPaneId,
            ScreenInstruction::PageScrollDownInPaneId(..) => ScreenContext::PageScrollDownInPaneId,
            ScreenInstruction::TogglePaneIdFullscreen(..) => ScreenContext::TogglePaneIdFullscreen,
            ScreenInstruction::SetMobileRenderPreferences { .. } => {
                ScreenContext::SetMobileRenderPreferences
            },
            ScreenInstruction::TogglePaneEmbedOrEjectForPaneId(..)
            | ScreenInstruction::MovePaneBetweenLayersForPaneId(..) => {
                ScreenContext::TogglePaneEmbedOrEjectForPaneId
            },
            ScreenInstruction::CloseTabWithIndex(..) => ScreenContext::CloseTabWithIndex,
            ScreenInstruction::BreakPanesToNewTab { .. } => ScreenContext::BreakPanesToNewTab,
            ScreenInstruction::BreakPanesToTabWithIndex { .. } => {
                ScreenContext::BreakPanesToTabWithIndex
            },
            ScreenInstruction::ListClientsToPlugin(..) => ScreenContext::ListClientsToPlugin,
            ScreenInstruction::TogglePanePinned(..) => ScreenContext::TogglePanePinned,
            ScreenInstruction::SetFloatingPanePinned(..) => ScreenContext::SetFloatingPanePinned,
            ScreenInstruction::StackPanes(..) => ScreenContext::StackPanes,
            ScreenInstruction::ChangeFloatingPanesCoordinates(..) => {
                ScreenContext::ChangeFloatingPanesCoordinates
            },
            ScreenInstruction::TogglePaneBorderless(..) => ScreenContext::TogglePaneBorderless,
            ScreenInstruction::SetPaneBorderless(..) => ScreenContext::SetPaneBorderless,
            ScreenInstruction::SetPaneBorderStyle(..) => ScreenContext::SetPaneBorderStyle,
            ScreenInstruction::AddHighlightPaneFrameColorOverride(..) => {
                ScreenContext::AddHighlightPaneFrameColorOverride
            },
            ScreenInstruction::GroupAndUngroupPanes(..) => ScreenContext::GroupAndUngroupPanes,
            ScreenInstruction::HighlightAndUnhighlightPanes(..) => {
                ScreenContext::HighlightAndUnhighlightPanes
            },
            ScreenInstruction::FloatMultiplePanes(..) => ScreenContext::FloatMultiplePanes,
            ScreenInstruction::EmbedMultiplePanes(..) => ScreenContext::EmbedMultiplePanes,
            ScreenInstruction::TogglePaneInGroup(..) => ScreenContext::TogglePaneInGroup,
            ScreenInstruction::ToggleGroupMarking(..) => ScreenContext::ToggleGroupMarking,
            ScreenInstruction::SessionSharingStatusChange(..) => {
                ScreenContext::SessionSharingStatusChange
            },
            ScreenInstruction::SetMouseSelectionSupport(..) => {
                ScreenContext::SetMouseSelectionSupport
            },
            ScreenInstruction::SetPaneCollapsed(..) => ScreenContext::SetPaneCollapsed,
            ScreenInstruction::InterceptKeyPresses(..) => ScreenContext::InterceptKeyPresses,
            ScreenInstruction::ClearKeyPressesIntercepts(..) => {
                ScreenContext::ClearKeyPressesIntercepts
            },
            ScreenInstruction::TogglePaneIdInGroup(..) => ScreenContext::TogglePaneIdInGroup,
            ScreenInstruction::StartRenamePaneWithPaneId(..) => {
                ScreenContext::StartRenamePaneWithPaneId
            },
            ScreenInstruction::StartRenameTabWithTabId(..) => {
                ScreenContext::StartRenameTabWithTabId
            },
            ScreenInstruction::OpenContextMenuFromPlugin { .. } => {
                ScreenContext::OpenContextMenuFromPlugin
            },
            ScreenInstruction::OpenPluginPopup { .. } => ScreenContext::OpenPluginPopup,
            ScreenInstruction::OpenSessionCard(..) => ScreenContext::OpenSessionCard,
            ScreenInstruction::TerminalInputSubmitted(..) => ScreenContext::TerminalInputSubmitted,
            ScreenInstruction::TerminalEscapePressed(..) => ScreenContext::TerminalEscapePressed,
            ScreenInstruction::ToggleSessionCard(..) => ScreenContext::ToggleSessionCard,
            ScreenInstruction::WaitForPaneExit(..) => ScreenContext::WaitForPaneExit,
            ScreenInstruction::SetPopupFocused { .. } => ScreenContext::SetPopupFocused,
            ScreenInstruction::PopupToFloatingPane { .. } => ScreenContext::PopupToFloatingPane,
            ScreenInstruction::ShowSwapLayoutNotification(..) => {
                ScreenContext::ShowSwapLayoutNotification
            },
            ScreenInstruction::SetSwapLayoutNotification(..) => {
                ScreenContext::SetSwapLayoutNotification
            },
            ScreenInstruction::ToggleBars(..) => ScreenContext::ToggleBars,
            ScreenInstruction::HideBars(..) => ScreenContext::HideBars,
            ScreenInstruction::ShowBars(..) => ScreenContext::ShowBars,
            ScreenInstruction::HideBarByPaneId(..) => ScreenContext::HideBarByPaneId,
            ScreenInstruction::SetHiddenBarsNotification(..) => {
                ScreenContext::SetHiddenBarsNotification
            },
            ScreenInstruction::SetModeHintsWhenBarsHidden(..) => {
                ScreenContext::SetModeHintsWhenBarsHidden
            },
            ScreenInstruction::SetGraphemeClusters(..) => ScreenContext::SetGraphemeClusters,
            ScreenInstruction::GetSessionPreview { .. } => ScreenContext::GetSessionPreview,
            ScreenInstruction::GetSessionAttention { .. } => ScreenContext::GetSessionAttention,
            ScreenInstruction::GlobalAttentionUpdate(..) => ScreenContext::GlobalAttentionUpdate,
            ScreenInstruction::ClientSessionHistory { .. }
            | ScreenInstruction::UpdateClientSessionHistory { .. } => {
                ScreenContext::ClientSessionHistory
            },
            ScreenInstruction::GoToNextAttention(..) => ScreenContext::GoToNextAttention,
            ScreenInstruction::MarkPaneSeen { .. } => ScreenContext::MarkPaneSeen,
            ScreenInstruction::MarkAllSeen { .. } => ScreenContext::MarkAllSeen,
            ScreenInstruction::SessionPaneCommand { .. } => ScreenContext::SessionPaneCommand,
            ScreenInstruction::AddPopup { .. } => ScreenContext::AddPopup,
            ScreenInstruction::OpenPipePopup { .. } => ScreenContext::OpenPipePopup,
            ScreenInstruction::OpenPromptPopup { .. } => ScreenContext::OpenPromptPopup,
            ScreenInstruction::SetPopupSize { .. } => ScreenContext::SetPopupSize,
            ScreenInstruction::RevealPopup(..) => ScreenContext::RevealPopup,
            ScreenInstruction::CloseTopPopup(..) => ScreenContext::CloseTopPopup,
            ScreenInstruction::ScrollPopup(..) => ScreenContext::ScrollPopup,
            ScreenInstruction::DismissInfoPopups(..) => ScreenContext::DismissInfoPopups,
            ScreenInstruction::OpenContextMenu(..) => ScreenContext::OpenContextMenu,
            ScreenInstruction::UpdateContextMenuConfig(..) => {
                ScreenContext::UpdateContextMenuConfig
            },
            ScreenInstruction::UpdateMousebinds(..) => ScreenContext::UpdateMousebinds,
            ScreenInstruction::GetContextMenuItemActions { .. } => {
                ScreenContext::GetContextMenuItemActions
            },
            ScreenInstruction::ReplacePaneWithExistingPane(..) => {
                ScreenContext::ReplacePaneWithExistingPane
            },
            ScreenInstruction::AddWatcherClient(..) => ScreenContext::AddWatcherClient,
            ScreenInstruction::RemoveWatcherClient(..) => ScreenContext::RemoveWatcherClient,
            ScreenInstruction::SetFollowedClient(..) => ScreenContext::SetFollowedClient,
            ScreenInstruction::WatcherTerminalResize(..) => ScreenContext::WatcherTerminalResize,
            ScreenInstruction::ClearMouseHelpText(..) => ScreenContext::ClearMouseHelpText,
            ScreenInstruction::UpdateAvailableLayouts(..) => ScreenContext::UpdateAvailableLayouts,
            ScreenInstruction::SetPluginRegexHighlights { .. } => {
                ScreenContext::SetPluginRegexHighlights
            },
            ScreenInstruction::ClearPluginHighlights { .. } => ScreenContext::ClearPluginHighlights,
            ScreenInstruction::ClearAllPluginHighlights(..) => ScreenContext::ClearPluginHighlights,
            ScreenInstruction::DesktopNotificationResponse(..) => {
                ScreenContext::DesktopNotificationResponse
            },
            ScreenInstruction::SubscribeToPaneRenders { .. } => {
                ScreenContext::SubscribeToPaneRenders
            },
            ScreenInstruction::NotifyPaneClosedToSubscribers { .. } => {
                ScreenContext::NotifyPaneClosedToSubscribers
            },
            ScreenInstruction::MirrorAttach { .. }
            | ScreenInstruction::MirrorInput { .. }
            | ScreenInstruction::MirrorResize { .. }
            | ScreenInstruction::MirrorFrameAck { .. }
            | ScreenInstruction::MirrorDetach { .. }
            | ScreenInstruction::MirrorPark { .. }
            | ScreenInstruction::MirrorUnpark { .. }
            | ScreenInstruction::ToggleMirrorResize(..)
            | ScreenInstruction::SetMirrorResizesSourcePane(..)
            | ScreenInstruction::MirrorTick
            | ScreenInstruction::MirrorTransportEvent { .. }
            | ScreenInstruction::SetLiveView { .. }
            | ScreenInstruction::SetLiveViewInput { .. }
            | ScreenInstruction::ClearLiveViewsOfPlugin(..)
            | ScreenInstruction::ReleaseLiveViewInputWithKey(..)
            | ScreenInstruction::ReportLiveViewCaptureChange
            | ScreenInstruction::SetLiveViewReleaseKey(..) => ScreenContext::PaneMirror,
            ScreenInstruction::UpdateBackgroundPluginSubscriptions(..) => {
                ScreenContext::UpdateBackgroundPluginSubscriptions
            },
            ScreenInstruction::ReportModeInfoToPlugin(..) => ScreenContext::ReportModeInfoToPlugin,
            ScreenInstruction::ClearHintTextCache => ScreenContext::ClearHintTextCache,
            ScreenInstruction::BroadcastModeUpdate(..) => ScreenContext::BroadcastModeUpdate,
            // Pane-targeting CLI variants
            ScreenInstruction::ScrollUpWithPaneId(..) => ScreenContext::ScrollUpWithPaneId,
            ScreenInstruction::ScrollDownWithPaneId(..) => ScreenContext::ScrollDownWithPaneId,
            ScreenInstruction::ScrollToTopWithPaneId(..) => ScreenContext::ScrollToTopWithPaneId,
            ScreenInstruction::ScrollToBottomWithPaneId(..) => {
                ScreenContext::ScrollToBottomWithPaneId
            },
            ScreenInstruction::PageScrollUpWithPaneId(..) => ScreenContext::PageScrollUpWithPaneId,
            ScreenInstruction::PageScrollDownWithPaneId(..) => {
                ScreenContext::PageScrollDownWithPaneId
            },
            ScreenInstruction::HalfPageScrollUpWithPaneId(..) => {
                ScreenContext::HalfPageScrollUpWithPaneId
            },
            ScreenInstruction::HalfPageScrollDownWithPaneId(..) => {
                ScreenContext::HalfPageScrollDownWithPaneId
            },
            ScreenInstruction::ResizeWithPaneId(..) => ScreenContext::ResizeWithPaneId,
            ScreenInstruction::MovePaneWithPaneIdCli(..) => ScreenContext::MovePaneWithPaneIdCli,
            ScreenInstruction::MovePaneBackwardsWithPaneId(..) => {
                ScreenContext::MovePaneBackwardsWithPaneId
            },
            ScreenInstruction::ClearScreenWithPaneId(..) => ScreenContext::ClearScreenWithPaneId,
            ScreenInstruction::EditScrollbackWithPaneId(..) => {
                ScreenContext::EditScrollbackWithPaneId
            },
            ScreenInstruction::ToggleFullscreenWithPaneId(..) => {
                ScreenContext::ToggleFullscreenWithPaneId
            },
            ScreenInstruction::ToggleNoUiFullscreenWithPaneId(..) => {
                ScreenContext::ToggleNoUiFullscreenWithPaneId
            },
            ScreenInstruction::TogglePaneEmbedOrFloatingWithPaneId(..) => {
                ScreenContext::TogglePaneEmbedOrFloatingWithPaneId
            },
            ScreenInstruction::CloseFocusWithPaneId(..) => ScreenContext::CloseFocusWithPaneId,
            ScreenInstruction::RenamePaneWithPaneId(..) => ScreenContext::RenamePaneWithPaneId,
            ScreenInstruction::UndoRenamePaneWithPaneId(..) => {
                ScreenContext::UndoRenamePaneWithPaneId
            },
            ScreenInstruction::TogglePanePinnedWithPaneId(..) => {
                ScreenContext::TogglePanePinnedWithPaneId
            },
            // Tab-targeting CLI variants
            ScreenInstruction::UndoRenameTabWithTabId(..) => ScreenContext::UndoRenameTabWithTabId,
            ScreenInstruction::ToggleActiveSyncTabWithTabId(..) => {
                ScreenContext::ToggleActiveSyncTabWithTabId
            },
            ScreenInstruction::ToggleFloatingPanesWithTabId(..) => {
                ScreenContext::ToggleFloatingPanesWithTabId
            },
            ScreenInstruction::PreviousSwapLayoutWithTabId(..) => {
                ScreenContext::PreviousSwapLayoutWithTabId
            },
            ScreenInstruction::NextSwapLayoutWithTabId(..) => {
                ScreenContext::NextSwapLayoutWithTabId
            },
            ScreenInstruction::ApplyTiledSwapLayoutWithTabId(..) => {
                ScreenContext::ApplyTiledSwapLayoutWithTabId
            },
            ScreenInstruction::ApplyFloatingSwapLayoutWithTabId(..) => {
                ScreenContext::ApplyFloatingSwapLayoutWithTabId
            },
            ScreenInstruction::MoveTabWithTabId(..) => ScreenContext::MoveTabWithTabId,
            ScreenInstruction::MoveTabToPosition(..) => ScreenContext::MoveTabToPosition,
            ScreenInstruction::SetSoftKeyboard { .. } => ScreenContext::SetSoftKeyboard,
            ScreenInstruction::FocusHostSession(..) => ScreenContext::FocusHostSession,
            ScreenInstruction::FocusGuestSession(..) => ScreenContext::FocusGuestSession,
            ScreenInstruction::ToggleHostFullscreen(..) => ScreenContext::ToggleHostFullscreen,
            ScreenInstruction::AttentionIdleCheck(..) => ScreenContext::AttentionIdleCheck,
            ScreenInstruction::AttentionForegroundChanged(..) => {
                ScreenContext::AttentionForegroundChanged
            },
            ScreenInstruction::MutePane(..) => ScreenContext::MutePane,
            ScreenInstruction::IgnorePaneOutput(..) => ScreenContext::IgnorePaneOutput,
            ScreenInstruction::WatchPane(..) => ScreenContext::WatchPane,
            ScreenInstruction::MuteTab(..) => ScreenContext::MuteTab,
            ScreenInstruction::MuteSession(..) => ScreenContext::MuteSession,
            ScreenInstruction::AttentionCommandPaneStarted(..) => {
                ScreenContext::AttentionCommandPaneStarted
            },
            ScreenInstruction::SetAttentionConfig(..) => ScreenContext::SetAttentionConfig,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CopyOptions {
    pub command: Option<String>,
    pub clipboard: Clipboard,
    pub copy_on_select: bool,
}

impl CopyOptions {
    pub(crate) fn new(
        copy_command: Option<String>,
        copy_clipboard: Clipboard,
        copy_on_select: bool,
    ) -> Self {
        Self {
            command: copy_command,
            clipboard: copy_clipboard,
            copy_on_select,
        }
    }

    #[cfg(test)]
    pub(crate) fn default() -> Self {
        Self {
            command: None,
            clipboard: Clipboard::default(),
            copy_on_select: true,
        }
    }
}

// We use this to delay rendering when a new tab opens so that we make sure all plugins
// (representing portions of the UI) have been fully loaded before the tab is first rendered (with
// a sensible timeout of 100ms)
#[derive(Debug, Clone)]
pub struct RenderBlocker {
    blocking_plugins: HashMap<u32, Instant>,
    #[cfg_attr(test, allow(dead_code))]
    timeout_ms: u64,
}

impl RenderBlocker {
    pub fn new(timeout_ms: u64) -> Self {
        Self {
            blocking_plugins: HashMap::new(),
            timeout_ms,
        }
    }

    pub fn register_blocking_plugin(&mut self, plugin_id: u32) {
        self.blocking_plugins.insert(plugin_id, Instant::now());
    }

    pub fn remove_blocking_plugin(&mut self, plugin_id: u32) {
        self.blocking_plugins.remove(&plugin_id);
    }

    #[cfg(test)]
    pub fn can_render(&mut self) -> bool {
        // we want the tests to be more deterministic and so we always render without any
        // optimizations
        true
    }

    #[cfg(not(test))]
    pub fn can_render(&mut self) -> bool {
        let ret = if self.blocking_plugins.is_empty() {
            true
        } else {
            let timeout = Duration::from_millis(self.timeout_ms);
            let now = Instant::now();

            self.blocking_plugins
                .values()
                .all(|&registered_at| now.duration_since(registered_at) >= timeout)
        };
        if ret {
            self.blocking_plugins.clear();
        }
        ret
    }
}

#[derive(Debug, Clone)]
pub(crate) struct WatcherState {
    size: Size,
    should_force_render: bool,
}

impl WatcherState {
    pub fn new(size: Size) -> Self {
        WatcherState {
            size,
            should_force_render: true,
        }
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn set_size(&mut self, size: Size) {
        self.size = size;
    }

    pub fn should_force_render(&self) -> bool {
        self.should_force_render
    }

    pub fn clear_force_render(&mut self) {
        self.should_force_render = false;
    }

    pub fn set_force_render(&mut self) {
        self.should_force_render = true;
    }
}

struct PaneRenderSubscription {
    pane_ids: HashSet<zellij_utils::data::PaneId>,
    previous_viewports: HashMap<zellij_utils::data::PaneId, Vec<String>>,
    ansi: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NestedGuestChoice {
    Zoom,
    Descend,
    Dismissed,
}

impl NestedGuestChoice {
    fn enters_passthrough(&self) -> bool {
        matches!(self, NestedGuestChoice::Zoom | NestedGuestChoice::Descend)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GuestModeReport {
    mode: InputMode,
    base_mode: Option<InputMode>,
    session_path: Vec<String>,
    keybinds_generation: u64,
}

#[derive(Debug, Clone)]
pub(crate) enum KeybindsReplyTo {
    Plugin(crossbeam::channel::Sender<NestedSessionKeybindsResponse>),
    Host {
        client_id: ClientId,
        request_id: u64,
    },
}

#[derive(Debug)]
pub(crate) struct PendingKeybindsRequest {
    pane_id: PaneId,
    reply_to: KeybindsReplyTo,
    deadline: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestModalOutcome {
    Zoom,
    Descend,
}

const CLOSE_DETACH: &str = "detach";
const CLOSE_QUIT: &str = "quit";
const CLOSE_CANCEL: &str = "cancel";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseOutcome {
    Detach,
    Quit,
    Cancel,
}

fn close_prompt_quit_label(session_name: &str, other_clients: usize) -> String {
    match other_clients {
        0 => format!("Quit (ends session '{}')", session_name),
        1 => format!(
            "Quit (ends session '{}' and disconnects 1 other client)",
            session_name
        ),
        count => format!(
            "Quit (ends session '{}' and disconnects {} other clients)",
            session_name, count
        ),
    }
}

fn close_prompt_request(
    session_name: &str,
    other_clients: usize,
) -> zellij_utils::prompt::PromptRequest {
    use zellij_utils::prompt::{ChoiceItem, PromptPlacement, PromptRequest};
    PromptRequest::menu([
        ChoiceItem::labeled(CLOSE_DETACH, "Detach (the session keeps running)").emphasize_first(6),
        ChoiceItem::labeled(
            CLOSE_QUIT,
            close_prompt_quit_label(session_name, other_clients),
        )
        .emphasize_first(4),
        ChoiceItem::labeled(CLOSE_CANCEL, "Cancel").emphasize_first(6),
    ])
    .remember(CLOSE_REMEMBER_LABEL)
    .padded()
    .title("Close this window?")
    .placement(PromptPlacement::Center)
    .capture_all_keys(true)
}

const CLOSE_REMEMBER_LABEL: &str = "Always do this";

fn close_choice(value: &str) -> CloseOutcome {
    match value {
        CLOSE_DETACH => CloseOutcome::Detach,
        CLOSE_QUIT => CloseOutcome::Quit,
        _ => CloseOutcome::Cancel,
    }
}

fn close_prompt_outcome(result: &zellij_utils::prompt::PromptResult) -> (CloseOutcome, bool) {
    use zellij_utils::prompt::{PromptResult, PromptValue, MENU_CHOICE_FIELD, MENU_REMEMBER_FIELD};
    match result {
        PromptResult::Answered(PromptValue::Choice(value)) => (close_choice(value), false),
        PromptResult::Answered(PromptValue::Form(fields)) => {
            let outcome = match fields.get(MENU_CHOICE_FIELD) {
                Some(PromptValue::Choice(value)) | Some(PromptValue::Text(value)) => {
                    close_choice(value)
                },
                _ => CloseOutcome::Cancel,
            };
            let always = matches!(
                fields.get(MENU_REMEMBER_FIELD),
                Some(PromptValue::Bool(true))
            );
            (outcome, always && outcome != CloseOutcome::Cancel)
        },
        _ => (CloseOutcome::Cancel, false),
    }
}

fn format_guest_modal_shortcut(keys: &[KeyWithModifier]) -> Vec<String> {
    keys.iter().map(|key| key.to_string()).collect()
}

/// A [`Screen`] holds multiple [`Tab`]s, each one holding multiple [`panes`](crate::client::panes).
/// It only directly controls which tab is active, delegating the rest to the individual `Tab`.
struct RowShiftsWhileRendering;

impl RowShiftsWhileRendering {
    fn new(enabled: bool) -> Self {
        crate::output::set_row_shifts(enabled);
        RowShiftsWhileRendering
    }
}

impl Drop for RowShiftsWhileRendering {
    fn drop(&mut self) {
        crate::output::set_row_shifts(false);
    }
}

pub(crate) struct Screen {
    /// A Bus for sending and receiving messages with the other threads.
    pub bus: Bus<ScreenInstruction>,
    /// An optional maximal amount of panes allowed per [`Tab`] in this [`Screen`] instance.
    max_panes: Option<usize>,
    /// A map between this [`Screen`]'s tabs and their ID/key.
    tabs: BTreeMap<usize, Tab>,
    last_single_pane_tab_names: HashMap<usize, Option<String>>,
    pixel_dimensions: PixelDimensions,
    client_pixel_dimensions: HashMap<ClientId, PixelDimensions>,
    pixel_dimension_provider: Option<ClientId>,
    character_cell_size: Rc<RefCell<Option<SizeInPixels>>>,
    stacked_resize: Rc<RefCell<bool>>,
    stacked_pane_list: Rc<RefCell<bool>>,
    stacked_pane_list_orientation: StackListOrientation,
    sixel_image_store: Rc<RefCell<SixelImageStore>>,
    kitty_image_store: Rc<RefCell<KittyImageStore>>,
    kitty_host_capabilities: Rc<RefCell<HashMap<ClientId, KittyHostCapability>>>,
    kitty_local_media: Rc<RefCell<HashMap<ClientId, bool>>>,
    sixel_host_capabilities: Rc<RefCell<HashMap<ClientId, bool>>>,
    client_kitty_host_state: Rc<RefCell<HashMap<ClientId, HostKittyState>>>,
    structured_render_clients: Rc<RefCell<HashMap<ClientId, StructuredClientState>>>,
    render_waits_for_ack: bool,
    render_lock_wake_due: Option<Instant>,
    /// `ApplyScrolledPtyQuantum` is already sitting on the screen channel.
    scrolled_pty_continuation_queued: bool,
    /// The process run each terminal is reading. Output and a child exit from
    /// any other generation are dropped. The exit is held until that run's
    /// reader reports it has delivered every byte.
    terminal_runs: HashMap<u32, TerminalRun>,
    clipboard_paste_clients: HashMap<ClientId, Option<String>>,
    pending_client_vte_instructions: HashMap<ClientId, Vec<String>>,
    terminal_emulator_colors: Rc<RefCell<Palette>>,
    terminal_emulator_color_codes: Rc<RefCell<HashMap<usize, String>>>,
    connected_clients: Rc<RefCell<HashMap<ClientId, bool>>>, // bool -> is_web_client
    client_display_slots: Rc<RefCell<HashMap<ClientId, usize>>>,
    recently_disconnected_clients: VecDeque<ClientId>,
    /// The indices of this [`Screen`]'s active [`Tab`]s.
    active_tab_ids: BTreeMap<ClientId, usize>,
    client_sizes: HashMap<ClientId, Size>,
    /// Geometry used for detached scripted work after the last client leaves.
    last_client_size: Option<Size>,
    global_last_active_tab_id: usize,
    tab_history: BTreeMap<ClientId, Vec<usize>>,
    pane_history: BTreeMap<ClientId, Vec<PaneId>>,
    mode_info: BTreeMap<ClientId, ModeInfo>,
    default_mode_info: ModeInfo, // TODO: restructure ModeInfo to prevent this duplication
    default_keybinds: SharedKeybinds,
    client_keybinds: BTreeMap<ClientId, SharedKeybinds>,
    default_context_menu_config: ContextMenuConfig,
    context_menu_configs: HashMap<ClientId, ContextMenuConfig>,
    default_mousebinds: Arc<Mousebinds>,
    configured_default_shell: Option<PathBuf>,
    client_mousebinds: HashMap<ClientId, Arc<Mousebinds>>,
    open_context_menus: HashMap<ClientId, (ContextMenuContext, Vec<ContextMenuEntry>)>,
    last_client_input: HashMap<ClientId, std::time::Instant>,
    last_mouse_positions: HashMap<ClientId, Position>,
    rename_pane_targets: HashMap<ClientId, PaneId>,
    rename_tab_targets: HashMap<ClientId, usize>,
    session_rename_drafts: HashMap<ClientId, String>,
    session_rename_discovery: SessionRenameDiscoveryHook,
    session_rename_worker: Option<std::sync::mpsc::SyncSender<SessionRenameDiscoveryJob>>,
    style: Style,
    pane_frame_style: PaneFrameStyle,
    auto_layout: bool,
    session_serialization: bool,
    serialize_pane_viewport: bool,
    scrollback_lines_to_serialize: Option<usize>,
    session_is_mirrored: bool,
    copy_options: CopyOptions,
    debug: bool,
    session_name: String,
    /// Stable session id (socket/pipe filename), decoupled from `session_name`.
    session_id: String,
    peer_sessions_cache: BTreeMap<String, SessionInfo>, // String is the session name, can
    // also be this session
    resurrectable_sessions_cache: BTreeMap<String, Duration>, // String is the session name,
    // duration is its creation time
    default_layout: Box<Layout>,
    default_shell: PathBuf,
    styled_underlines: bool,
    osc8_hyperlinks: bool,
    arrow_fonts: bool,
    #[cfg_attr(test, allow(dead_code))]
    layout_dir: Option<PathBuf>,
    #[cfg_attr(test, allow(dead_code))]
    default_layout_name: Option<String>,
    explicitly_disable_kitty_keyboard_protocol: bool,
    support_kitty_graphics_protocol: bool,
    default_editor: Option<PathBuf>,
    web_clients_allowed: bool,
    web_sharing: WebSharing,
    current_pane_group: Rc<RefCell<PaneGroups>>,
    advanced_mouse_actions: bool,
    osc133_command_selection: bool,
    word_separators: String,
    mouse_scroll_resize: bool,
    scroll_mode_sync: bool,
    mouse_hover_effects: bool,
    mouse_hover_tips: bool,
    visual_bell: bool,
    focus_follows_mouse: bool,
    mouse_click_through: bool,
    context_menu_enabled: bool,
    currently_marking_pane_group: Rc<RefCell<HashMap<ClientId, bool>>>,
    // the below are the configured values - the ones that will be set if and when the web server
    // is brought online
    web_server_ip: IpAddr,
    web_server_port: u16,
    render_blocker: RenderBlocker,
    watcher_clients: HashMap<ClientId, WatcherState>,
    followed_client_id: Option<ClientId>,
    watcher_followed_content: Option<(ClientId, Option<Size>)>,
    cached_layouts: Vec<LayoutInfo>,
    cached_layout_errors: Vec<LayoutWithError>,
    pane_render_subscribers: HashMap<ClientId, PaneRenderSubscription>,
    background_plugin_subscriptions: HashMap<(PluginId, ClientId), HashSet<EventType>>,
    /// Activation context captured at LaunchOrFocusPlugin admission, keyed by the
    /// load token that travels with that load until AddPlugin or settlement.
    pending_plugin_activations: HashMap<u64, PluginActivationContext>,
    next_plugin_activation_token: u64,
    last_reported_plugin_tab_indices: HashMap<PluginId, usize>,
    pub(crate) pending_session_card: Option<ClientId>,
    pub(crate) terminal_command_submitted: bool,
    pub(crate) swap_layout_notification: bool,
    pub(crate) hidden_bars: HiddenBars,
    pub(crate) hidden_bars_notification: bool,
    pub(crate) mode_hints_when_bars_hidden: bool,
    pub(crate) mode_hints_requested: HashSet<ClientId>,
    grapheme_clusters: bool,
    pub(crate) on_quit: zellij_utils::input::options::OnQuit,
    last_reported_client_visible_plugins: HashMap<ClientId, HashSet<PluginId>>,
    pending_selectable_panes: HashMap<PaneId, bool>,
    state_report_target: Option<(PluginId, ClientId)>,
    /// A pane title changed since the last pane-state report. Reports are
    /// coalesced to one per render so programs that alternate their title on
    /// every output chunk cannot force a full pane-manifest build per chunk.
    pane_state_report_pending: bool,
    next_forward_token: u32,
    pending_forwarded_queries: HashMap<u32, PendingForwardEntry>,
    forward_queue: VecDeque<PendingForward>,
    forward_in_flight_token: Option<u32>,
    pending_clipboard_forwards: HashMap<u32, PendingForwardEntry>,
    clipboard_forward_queue: VecDeque<PendingForward>,
    clipboard_forward_in_flight_token: Option<u32>,
    paste_buffer_read_enabled: bool,
    nested_guest_tracker: NestedGuestTracker,
    nested_ancestry: Vec<String>,
    nested_via_client_id: Option<ClientId>,
    nested_fullscreen_panes: HashSet<PaneId>,
    own_fullscreen_requested: bool,
    reported_guest_fullscreen: HashMap<PaneId, bool>,
    host_fullscreen: bool,
    dimmed_clients: HashSet<ClientId>,
    nested_guest_choices: HashMap<(ClientId, PaneId), NestedGuestChoice>,
    close_prompts: HashMap<ClientId, u64>,
    next_close_prompt_id: u64,
    guest_ascend_keys: HashMap<PaneId, Vec<KeyWithModifier>>,
    guest_capabilities: HashMap<PaneId, Vec<NestedSessionCapability>>,
    guest_last_mode: HashMap<PaneId, GuestModeReport>,
    pending_keybinds_requests: HashMap<u64, PendingKeybindsRequest>,
    next_keybinds_request_id: u64,
    host_capabilities: Vec<NestedSessionCapability>,
    held_keybinds_requests: HashMap<ClientId, VecDeque<u64>>,
    own_keybinds_generation: u64,
    upward_generation: u64,
    upward_identity: Option<(Option<PaneId>, Vec<String>, u64)>,
    last_reported_upward: Option<GuestModeReport>,
    host_descend_keys: Vec<KeyWithModifier>,
    host_descended: bool,
    host_terminal_theme_mode: Option<HostTerminalThemeMode>,
    last_host_reported_theme_mode: Option<HostTerminalThemeMode>,
    theme_policy: ThemePolicy,
    configured_explicit_theme_hue: Option<ThemeHue>,
    host_theme_dark_styling: Option<Styling>,
    host_theme_light_styling: Option<Styling>,
    nested_session_handling: NestedSessionHandling,
    last_mobile_state_sent: HashMap<ClientId, MobileStatePayload>,
    pane_output_activity: HashMap<PaneId, Instant>,
    pane_ids_never_created: BTreeSet<PaneId>,
    /// Recently closed terminals without a pane, whose late output and
    /// exit events must not be buffered for a pane that will never exist.
    closed_terminal_ids: HashSet<u32>,
    /// `closed_terminal_ids` in the order they were closed, oldest first.
    closed_terminal_order: VecDeque<u32>,
    pane_not_created_reasons: HashMap<PaneId, PaneNotCreatedReason>,
    mobile_web_prefs: HashMap<ClientId, MobileWebPrefs>,
    client_host_focused: HashMap<ClientId, bool>,
    hidden_plugins: HashSet<u32>,
    client_notification_protocols: HashMap<ClientId, NotificationProtocol>,
    host_notification_protocol: HostNotificationProtocol,
    client_host_terminal_env: HashMap<ClientId, BTreeMap<String, String>>,
    last_forwarded_osc7: HashMap<ClientId, Option<String>>,
    pub attention: crate::attention::AttentionTracker,
    last_session_attention: Option<zellij_utils::attention::SessionAttention>,
    pub(crate) global_attention: Option<zellij_utils::attention::GlobalAttention>,
    pub(crate) client_session_histories: HashMap<ClientId, attention::ClientSessionHistory>,
    last_session_history_infos:
        HashMap<ClientId, zellij_utils::session_history::SessionHistoryInfo>,
    remote_actions: crate::session_link::RemoteActions,
    pub(crate) pending_session_card_away_since: HashMap<ClientId, u64>,
    pane_mirrors: mirror::PaneMirrors,
    mirror_connector: Arc<dyn zellij_utils::pane_mirror::MirrorConnector>,
    live_views: crate::pane_mirror::SharedLiveViews,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionPaneCommand {
    MarkSeen(zellij_utils::data::PaneId),
    Write(zellij_utils::data::PaneId, Vec<u8>),
    Key(zellij_utils::data::PaneId, KeyWithModifier),
    ToggleMute(zellij_utils::data::PaneId),
    ToggleIgnoreOutput(zellij_utils::data::PaneId),
    ToggleWatch(zellij_utils::data::PaneId),
    Focus(zellij_utils::data::PaneId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThemePolicy {
    Auto,
    Pinned(HostTerminalThemeMode),
}

/// A pending forward waiting to be dispatched once the current in-flight
/// forward's barrier reply (or timeout) arrives.
#[derive(Debug, Clone)]
struct PendingForward {
    token: u32,
    pane_id: PaneId,
    query: crate::host_query::HostQuery,
    run_generation: Option<u64>,
}

/// A forward currently in flight (dispatched to the client, waiting
/// for a reply). Retains the `HostQuery` classification so we can
/// fall back to cache-synthesized replies when the live reply is
/// empty (no client attached, client-side timeout, etc.) without
/// re-parsing byte strings.
#[derive(Debug, Clone)]
struct PendingForwardEntry {
    pane_id: PaneId,
    query: crate::host_query::HostQuery,
    run_generation: Option<u64>,
}

/// Reserved sentinel token for Zellij's own startup batch of host
/// queries (pixel dims, bg/fg, sync-output, palette registers). The
/// existing fire-and-forget startup plumbing is unchanged today; the
/// sentinel exists so a future migration can route the startup batch
/// through the same forwarded-query mechanism as per-pane queries
/// while keeping its replies routable to `Screen`'s cached state
/// rather than to a pane's pty. Reserved value 0 is excluded from
/// `next_forward_token` allocation by the wrap-skip in
/// `forward_host_query`.
const STARTUP_SENTINEL_TOKEN: u32 = 0;

/// Server-side deadline for a forwarded host query. If no
/// `ForwardedReplyFromHost` arrives within this window, the server
/// synthesizes an empty reply for itself so the in-flight slot
/// releases and queued forwards continue to drain.
///
/// This recovers the worst-case where the connected client doesn't
/// understand `ServerToClientMsg::ForwardQueryToHost` (an old client
/// against a new server) — without it the slot would deadlock and
/// every app-issued host query would hang. The window is generous
/// relative to the 500 ms client-side deadline so a well-behaved new
/// client always replies first; only the old-client and
/// network-pathological cases ever see this fire.
const SERVER_FORWARD_TIMEOUT_MS: u64 = 1000;

/// Focus-history depth retained per client. Ordered oldest→newest;
/// entries beyond the cap evict the oldest.
const MAX_PANE_HISTORY_ENTRIES: usize = 64;

/// Tab focus-history depth retained per client, same recency
/// semantics as `MAX_PANE_HISTORY_ENTRIES`.
const MAX_TAB_HISTORY_ENTRIES: usize = 64;

/// Only recent tab focus is meaningful; without a bound, repeated tab
/// switching grows the history for the session's lifetime.
fn cap_tab_history(history: &mut Vec<usize>) {
    if history.len() > MAX_TAB_HISTORY_ENTRIES {
        let overflow = history.len() - MAX_TAB_HISTORY_ENTRIES;
        history.drain(..overflow);
    }
}

const SERVER_CLIPBOARD_FORWARD_TIMEOUT_MS: u64 = 35_000;

const RECENTLY_DISCONNECTED_CLIENTS_LIMIT: usize = 256;

pub(crate) const ECHO_WINDOW: Duration = Duration::from_millis(50);

pub(crate) fn answers_typed_input(last_input: Option<Instant>, now: Instant) -> bool {
    match last_input {
        Some(last_input) => now.saturating_duration_since(last_input) <= ECHO_WINDOW,
        None => false,
    }
}

#[derive(Debug, Default)]
pub(crate) struct TypedInput {
    last_input: HashMap<u32, Instant>,
}

impl TypedInput {
    pub fn record(&mut self, terminal_id: u32, now: Instant) {
        self.last_input.insert(terminal_id, now);
    }

    pub fn forget(&mut self, terminal_id: u32) {
        self.last_input.remove(&terminal_id);
    }

    pub fn output_answers_input(&mut self, terminal_id: u32, now: Instant) -> bool {
        answers_typed_input(self.last_input.remove(&terminal_id), now)
    }
}

#[cfg(test)]
mod typed_input_tests {
    use super::*;

    #[test]
    fn output_within_the_echo_window_answers_typed_input() {
        let typed_at = Instant::now();
        assert!(answers_typed_input(
            Some(typed_at),
            typed_at + ECHO_WINDOW - Duration::from_millis(1)
        ));
    }

    #[test]
    fn output_after_the_echo_window_does_not_answer_typed_input() {
        let typed_at = Instant::now();
        assert!(!answers_typed_input(
            Some(typed_at),
            typed_at + ECHO_WINDOW + Duration::from_millis(1)
        ));
    }

    #[test]
    fn output_without_typed_input_does_not_answer_it() {
        assert!(!answers_typed_input(None, Instant::now()));
    }

    #[test]
    fn only_the_first_output_after_a_keystroke_answers_it() {
        let typed_at = Instant::now();
        let mut typed_input = TypedInput::default();
        typed_input.record(7, typed_at);
        let now = typed_at + Duration::from_millis(1);
        assert!(typed_input.output_answers_input(7, now));
        assert!(!typed_input.output_answers_input(7, now));
    }

    #[test]
    fn a_keystroke_only_counts_for_the_terminal_it_was_written_to() {
        let typed_at = Instant::now();
        let mut typed_input = TypedInput::default();
        typed_input.record(7, typed_at);
        let now = typed_at + Duration::from_millis(1);
        assert!(!typed_input.output_answers_input(8, now));
        assert!(typed_input.output_answers_input(7, now));
    }

    #[test]
    fn a_forgotten_terminal_no_longer_answers_typed_input() {
        let typed_at = Instant::now();
        let mut typed_input = TypedInput::default();
        typed_input.record(7, typed_at);
        typed_input.forget(7);
        assert!(!typed_input.output_answers_input(7, typed_at));
    }
}

#[cfg(test)]
mod run_fence_tests {
    use super::*;

    fn child_close(terminal_id: u32) -> ScreenInstruction {
        ScreenInstruction::ClosePane(
            PaneId::Terminal(terminal_id),
            None,
            None,
            Some(0),
            ClosePaneSource::ChildExit,
            Some(1),
        )
    }

    #[test]
    fn a_child_exit_waits_for_the_reader_to_drain() {
        let mut runs = HashMap::new();
        let held = stage_child_exit(&mut runs, 4, 1, child_close(4));
        assert!(held.is_none());
        assert!(stage_run_drained(&mut runs, 4, 1).is_some());
    }

    #[test]
    fn an_exit_after_drain_is_applied_immediately() {
        let mut runs = HashMap::new();
        assert!(stage_run_drained(&mut runs, 4, 1).is_none());
        // Drain of an unknown run does not invent one. The exit records it
        // and, because nothing is drained yet, waits.
        runs.insert(
            4,
            TerminalRun {
                generation: 1,
                drained: true,
                deferred_exit: None,
            },
        );
        assert!(stage_child_exit(&mut runs, 4, 1, child_close(4)).is_some());
    }

    #[test]
    fn a_new_run_drops_the_previous_runs_exit_and_bytes() {
        let mut runs = HashMap::new();
        assert!(stage_child_exit(&mut runs, 4, 1, child_close(4)).is_none());
        stage_run_started(&mut runs, 4, 2);
        assert!(stage_run_drained(&mut runs, 4, 1).is_none());
        assert!(stage_child_exit(&mut runs, 4, 1, child_close(4)).is_none());
        assert!(!run_generation_accepts(&mut runs, 4, 1));
        assert!(run_generation_accepts(&mut runs, 4, 2));
    }

    #[test]
    fn announcing_the_same_run_again_keeps_a_waiting_exit() {
        let mut runs = HashMap::new();
        assert!(stage_child_exit(&mut runs, 4, 2, child_close(4)).is_none());
        stage_run_started(&mut runs, 4, 2);
        assert!(stage_run_drained(&mut runs, 4, 2).is_some());
    }

    #[test]
    fn a_settlement_for_a_replaced_run_no_longer_matches() {
        let mut runs = HashMap::new();
        assert!(run_generation_matches(&runs, 4, 1));
        stage_run_started(&mut runs, 4, 2);
        assert!(!run_generation_matches(&runs, 4, 1));
        assert!(run_generation_matches(&runs, 4, 2));
    }
}

impl Screen {
    /// Creates and returns a new [`Screen`].
    pub fn new(
        bus: Bus<ScreenInstruction>,
        client_attributes: &ClientAttributes,
        max_panes: Option<usize>,
        mut mode_info: ModeInfo,
        pane_frame_style: PaneFrameStyle,
        auto_layout: bool,
        session_is_mirrored: bool,
        copy_options: CopyOptions,
        debug: bool,
        default_layout: Box<Layout>,
        default_layout_name: Option<String>,
        default_shell: PathBuf,
        session_serialization: bool,
        serialize_pane_viewport: bool,
        scrollback_lines_to_serialize: Option<usize>,
        styled_underlines: bool,
        osc8_hyperlinks: bool,
        arrow_fonts: bool,
        layout_dir: Option<PathBuf>,
        explicitly_disable_kitty_keyboard_protocol: bool,
        support_kitty_graphics_protocol: bool,
        stacked_resize: bool,
        stacked_pane_list: bool,
        stacked_pane_list_orientation: StackListOrientation,
        default_editor: Option<PathBuf>,
        web_clients_allowed: bool,
        web_sharing: WebSharing,
        advanced_mouse_actions: bool,
        osc133_command_selection: bool,
        word_separators: String,
        mouse_scroll_resize: bool,
        scroll_mode_sync: bool,
        mouse_hover_effects: bool,
        mouse_hover_tips: bool,
        visual_bell: bool,
        focus_follows_mouse: bool,
        mouse_click_through: bool,
        web_server_ip: IpAddr,
        web_server_port: u16,
        nested_session_handling: NestedSessionHandling,
        session_id: String,
    ) -> Self {
        let session_name = mode_info.session_name.clone().unwrap_or_default();
        let session_info = SessionInfo::new(session_name.clone());
        let mut peer_sessions_cache = BTreeMap::new();
        let resurrectable_sessions_cache = BTreeMap::new();
        peer_sessions_cache.insert(session_name.clone(), session_info);
        let current_pane_group = PaneGroups::new(bus.senders.clone());
        Screen {
            bus,
            max_panes,
            pixel_dimensions: Default::default(),
            client_pixel_dimensions: HashMap::new(),
            pixel_dimension_provider: None,
            character_cell_size: Rc::new(RefCell::new(None)),
            stacked_resize: Rc::new(RefCell::new(stacked_resize)),
            stacked_pane_list: Rc::new(RefCell::new(stacked_pane_list)),
            stacked_pane_list_orientation,
            sixel_image_store: Rc::new(RefCell::new(SixelImageStore::default())),
            kitty_image_store: Rc::new(RefCell::new(KittyImageStore::default())),
            kitty_host_capabilities: Rc::new(RefCell::new(HashMap::new())),
            kitty_local_media: Rc::new(RefCell::new(HashMap::new())),
            sixel_host_capabilities: Rc::new(RefCell::new(HashMap::new())),
            client_kitty_host_state: Rc::new(RefCell::new(HashMap::new())),
            structured_render_clients: Rc::new(RefCell::new(HashMap::new())),
            render_waits_for_ack: false,
            render_lock_wake_due: None,
            scrolled_pty_continuation_queued: false,
            terminal_runs: HashMap::new(),
            clipboard_paste_clients: HashMap::new(),
            pending_client_vte_instructions: HashMap::new(),
            style: client_attributes.style,
            connected_clients: Rc::new(RefCell::new(HashMap::new())),
            client_display_slots: Rc::new(RefCell::new(HashMap::new())),
            recently_disconnected_clients: VecDeque::new(),
            active_tab_ids: BTreeMap::new(),
            client_sizes: HashMap::new(),
            last_client_size: None,
            global_last_active_tab_id: 0,
            tabs: BTreeMap::new(),
            last_single_pane_tab_names: HashMap::new(),
            terminal_emulator_colors: Rc::new(RefCell::new(Palette::default())),
            terminal_emulator_color_codes: Rc::new(RefCell::new(HashMap::new())),
            tab_history: BTreeMap::new(),
            pane_history: BTreeMap::new(),
            mode_info: BTreeMap::new(),
            default_keybinds: Arc::new(std::mem::take(&mut mode_info.keybinds)),
            client_keybinds: BTreeMap::new(),
            default_context_menu_config: ContextMenuConfig::default(),
            context_menu_configs: HashMap::new(),
            configured_default_shell: None,
            default_mousebinds: zellij_utils::input::config_settings::default_config()
                .mousebinds
                .clone(),
            client_mousebinds: HashMap::new(),
            open_context_menus: HashMap::new(),
            last_client_input: HashMap::new(),
            last_mouse_positions: HashMap::new(),
            rename_pane_targets: HashMap::new(),
            rename_tab_targets: HashMap::new(),
            session_rename_drafts: HashMap::new(),
            session_rename_discovery: SessionRenameDiscoveryHook::Production,
            session_rename_worker: None,
            default_mode_info: mode_info,
            pane_frame_style,
            auto_layout,
            session_is_mirrored,
            copy_options,
            debug,
            session_name,
            session_id,
            peer_sessions_cache,
            default_layout,
            default_layout_name,
            default_shell,
            session_serialization,
            serialize_pane_viewport,
            scrollback_lines_to_serialize,
            styled_underlines,
            osc8_hyperlinks,
            arrow_fonts,
            resurrectable_sessions_cache,
            layout_dir,
            explicitly_disable_kitty_keyboard_protocol,
            support_kitty_graphics_protocol,
            default_editor,
            web_clients_allowed,
            web_sharing,
            current_pane_group: Rc::new(RefCell::new(current_pane_group)),
            currently_marking_pane_group: Rc::new(RefCell::new(HashMap::new())),
            advanced_mouse_actions,
            osc133_command_selection,
            word_separators,
            mouse_scroll_resize,
            scroll_mode_sync,
            mouse_hover_effects,
            mouse_hover_tips,
            visual_bell,
            focus_follows_mouse,
            mouse_click_through,
            context_menu_enabled: true,
            web_server_ip,
            web_server_port,
            render_blocker: RenderBlocker::new(100),
            watcher_clients: HashMap::new(),
            followed_client_id: None,
            watcher_followed_content: None,
            cached_layouts: vec![],
            cached_layout_errors: vec![],
            pane_render_subscribers: HashMap::new(),
            pane_mirrors: Default::default(),
            mirror_connector: Arc::new(zellij_utils::pane_mirror::LocalSocketConnector),
            live_views: Default::default(),
            background_plugin_subscriptions: HashMap::new(),
            pending_plugin_activations: HashMap::new(),
            next_plugin_activation_token: 0,
            last_reported_plugin_tab_indices: HashMap::new(),
            pending_session_card: None,
            terminal_command_submitted: false,
            swap_layout_notification: true,
            hidden_bars: HiddenBars::default(),
            hidden_bars_notification: true,
            mode_hints_when_bars_hidden: true,
            mode_hints_requested: HashSet::new(),
            grapheme_clusters: false,
            on_quit: Default::default(),
            last_reported_client_visible_plugins: HashMap::new(),
            pending_selectable_panes: HashMap::new(),
            state_report_target: None,
            pane_state_report_pending: false,
            next_forward_token: 1, // 0 is reserved as the startup sentinel
            pending_forwarded_queries: HashMap::new(),
            forward_queue: VecDeque::new(),
            forward_in_flight_token: None,
            pending_clipboard_forwards: HashMap::new(),
            clipboard_forward_queue: VecDeque::new(),
            clipboard_forward_in_flight_token: None,
            paste_buffer_read_enabled: false,
            nested_guest_tracker: NestedGuestTracker::default(),
            nested_ancestry: vec![],
            nested_via_client_id: None,
            nested_fullscreen_panes: HashSet::new(),
            own_fullscreen_requested: false,
            reported_guest_fullscreen: HashMap::new(),
            host_fullscreen: false,
            dimmed_clients: HashSet::new(),
            nested_guest_choices: HashMap::new(),
            close_prompts: HashMap::new(),
            next_close_prompt_id: 0,
            guest_ascend_keys: HashMap::new(),
            guest_capabilities: HashMap::new(),
            guest_last_mode: HashMap::new(),
            pending_keybinds_requests: HashMap::new(),
            next_keybinds_request_id: 0,
            host_capabilities: vec![],
            held_keybinds_requests: HashMap::new(),
            own_keybinds_generation: 0,
            upward_generation: 0,
            upward_identity: None,
            last_reported_upward: None,
            host_descend_keys: vec![],
            host_descended: false,
            host_terminal_theme_mode: None,
            last_host_reported_theme_mode: None,
            theme_policy: ThemePolicy::Auto,
            configured_explicit_theme_hue: None,
            host_theme_dark_styling: None,
            host_theme_light_styling: None,
            nested_session_handling,
            last_mobile_state_sent: HashMap::new(),
            pane_output_activity: HashMap::new(),
            pane_ids_never_created: BTreeSet::new(),
            closed_terminal_ids: HashSet::new(),
            closed_terminal_order: VecDeque::new(),
            pane_not_created_reasons: HashMap::new(),
            mobile_web_prefs: HashMap::new(),
            client_host_focused: HashMap::new(),
            hidden_plugins: HashSet::new(),
            client_notification_protocols: HashMap::new(),
            host_notification_protocol: HostNotificationProtocol::default(),
            client_host_terminal_env: HashMap::new(),
            last_forwarded_osc7: HashMap::new(),
            attention: crate::attention::AttentionTracker::default(),
            last_session_attention: None,
            global_attention: None,
            client_session_histories: HashMap::new(),
            last_session_history_infos: HashMap::new(),
            remote_actions: crate::session_link::RemoteActions::default(),
            pending_session_card_away_since: HashMap::new(),
        }
    }

    fn client_location(&self, client_id: ClientId) -> Option<String> {
        let empty = BTreeMap::new();
        zellij_utils::input::cli_assets::client_location(
            self.client_host_terminal_env
                .get(&client_id)
                .unwrap_or(&empty),
            self.client_is_web(client_id),
        )
    }

    fn client_is_web(&self, client_id: ClientId) -> bool {
        self.connected_clients
            .borrow()
            .get(&client_id)
            .copied()
            .unwrap_or(false)
    }

    fn get_new_tab_id(&self) -> usize {
        if let Some(id) = self.tabs.keys().last() {
            *id + 1
        } else {
            0
        }
    }

    /// Gets a tab by its stable ID (BTreeMap key).
    ///
    /// Use this when you have a tab ID from active_tab_ids, tab_history, or tab.id.
    fn get_tab_by_id(&self, id: usize) -> Option<&Tab> {
        self.tabs.get(&id)
    }

    /// Gets a mutable tab by its stable ID (BTreeMap key).
    fn get_tab_by_id_mut(&mut self, id: usize) -> Option<&mut Tab> {
        self.tabs.get_mut(&id)
    }

    /// Gets a mutable tab by its display position (0-based).
    fn get_tab_by_position_mut(&mut self, position: usize) -> Option<&mut Tab> {
        self.tabs.values_mut().find(|t| t.position == position)
    }

    /// Gets the stable ID of the tab at the given display position.
    ///
    /// Use this to convert position → ID for BTreeMap lookups.
    fn get_tab_id_at_position(&self, position: usize) -> Option<usize> {
        self.tabs
            .values()
            .find(|t| t.position == position)
            .map(|t| t.id)
    }

    /// Gets the display position of the tab with the given ID.
    ///
    /// Use this to convert ID → position for user-facing operations.
    fn get_tab_position_by_id(&self, id: usize) -> Option<usize> {
        self.tabs.get(&id).map(|t| t.position)
    }

    fn move_clients_from_closed_tab(
        &mut self,
        client_ids_and_mode_infos: Vec<(ClientId, ModeInfo)>,
    ) -> Result<()> {
        let err_context = || "failed to move clients from closed tab".to_string();

        if self.tabs.is_empty() {
            Err::<(), _>(anyhow!(
                "No tabs left, cannot move clients: {:?} from closed tab",
                client_ids_and_mode_infos
            ))
            .with_context(err_context)
            .non_fatal();

            return Ok(());
        }
        let first_tab_index = *self
            .tabs
            .keys()
            .next()
            .context("screen contained no tabs")
            .with_context(err_context)?;
        let mut arriving_client_ids: HashMap<usize, Vec<ClientId>> = HashMap::new();
        for (client_id, client_mode_info) in client_ids_and_mode_infos {
            let client_tab_history = self.tab_history.entry(client_id).or_insert_with(Vec::new);
            if let Some(client_previous_tab) = client_tab_history.pop() {
                if let Some(client_active_tab) = self.tabs.get_mut(&client_previous_tab) {
                    self.active_tab_ids.insert(client_id, client_previous_tab);
                    client_active_tab
                        .add_client(client_id, Some(client_mode_info))
                        .with_context(err_context)?;
                    arriving_client_ids
                        .entry(client_previous_tab)
                        .or_default()
                        .push(client_id);
                    continue;
                }
            }
            self.active_tab_ids.insert(client_id, first_tab_index);
            self.tabs
                .get_mut(&first_tab_index)
                .with_context(err_context)?
                .add_client(client_id, Some(client_mode_info))
                .with_context(err_context)?;
            arriving_client_ids
                .entry(first_tab_index)
                .or_default()
                .push(client_id);
        }
        let destinations_overflowed_by_arriving_clients: HashSet<usize> = arriving_client_ids
            .iter()
            .filter(|(destination_tab_id, client_ids)| {
                self.clients_are_larger_than_tab(**destination_tab_id, client_ids)
            })
            .map(|(destination_tab_id, _client_ids)| *destination_tab_id)
            .collect();
        for destination_tab_id in arriving_client_ids.keys() {
            if let Some(destination_tab) = self.tabs.get_mut(destination_tab_id) {
                destination_tab
                    .update_input_modes()
                    .with_context(err_context)?;
                if destinations_overflowed_by_arriving_clients.contains(destination_tab_id) {
                    destination_tab.set_should_clear_display_before_rendering();
                }
            }
        }
        Ok(())
    }

    fn move_suppressed_panes_from_closed_tab(
        &mut self,
        suppressed_panes: SuppressedPanes,
    ) -> Result<()> {
        // TODO: this is not entirely accurate, these also sometimes contain a pane who's
        // scrollback is being edited - in this case we need to close it or to move it to the
        // appropriate tab
        let err_context = || "Failed to move suppressed panes from closed tab";
        let first_tab_index = *self
            .tabs
            .keys()
            .next()
            .context("screen contains no tabs")
            .with_context(err_context)?;
        self.tabs
            .get_mut(&first_tab_index)
            .with_context(err_context)?
            .add_suppressed_panes(suppressed_panes);
        Ok(())
    }

    fn move_clients_between_tabs(
        &mut self,
        source_tab_index: usize,
        destination_tab_index: usize,
        update_mode_infos: bool,
        clients_to_move: Option<Vec<ClientId>>,
    ) -> Result<()> {
        let err_context = || {
            format!(
                "failed to move clients from tab {source_tab_index} to tab {destination_tab_index}"
            )
        };

        // None ==> move all clients
        let drained_clients = self
            .get_indexed_tab_mut(source_tab_index)
            .map(|t| t.drain_connected_clients(clients_to_move));

        if let Some(client_mode_info_in_source_tab) = drained_clients {
            let arriving_client_ids: Vec<ClientId> = client_mode_info_in_source_tab
                .iter()
                .map(|(client_id, _mode_info)| *client_id)
                .collect();
            let arriving_clients_overflow_destination =
                self.clients_are_larger_than_tab(destination_tab_index, &arriving_client_ids);
            let destination_tab = self
                .get_indexed_tab_mut(destination_tab_index)
                .context("failed to get destination tab by index")
                .with_context(err_context)?;
            destination_tab
                .add_multiple_clients(client_mode_info_in_source_tab)
                .with_context(err_context)?;
            if update_mode_infos {
                destination_tab
                    .update_input_modes()
                    .with_context(err_context)?;
            }
            destination_tab.set_force_render();
            if destination_tab.has_stack_lists() || arriving_clients_overflow_destination {
                destination_tab.set_should_clear_display_before_rendering();
            }
            destination_tab.visible(true).with_context(err_context)?;
        }
        Ok(())
    }

    fn update_client_tab_focus(&mut self, client_id: ClientId, new_tab_index: usize) {
        match self.active_tab_ids.get(&client_id).copied() {
            Some(old_tab_index) if old_tab_index != new_tab_index => {
                self.move_popups_to_new_tab(client_id, old_tab_index, new_tab_index);
            },
            None => {
                self.close_popup_for_client(client_id);
            },
            _ => {},
        }
        match self.active_tab_ids.remove(&client_id) {
            Some(old_active_index) => {
                self.active_tab_ids.insert(client_id, new_tab_index);
                let client_tab_history = self.tab_history.entry(client_id).or_insert_with(Vec::new);
                client_tab_history.retain(|&e| e != new_tab_index);
                client_tab_history.push(old_active_index);
                cap_tab_history(client_tab_history);
            },
            None => {
                self.active_tab_ids.insert(client_id, new_tab_index);
            },
        }
        self.clear_bell_for_focused_pane(client_id);
        self.update_mode_hints(client_id);
    }

    /// A helper function to switch to a new tab at specified position.
    fn switch_active_tab(
        &mut self,
        new_tab_pos: usize,
        should_change_pane_focus: Option<Direction>,
        update_mode_infos: bool,
        client_id: ClientId,
    ) -> Result<()> {
        let err_context = || {
            format!(
            "Failed to switch to active tab at position {new_tab_pos} for client id: {client_id:?}"
        )
        };

        if let Some(new_tab) = self.tabs.values().find(|t| t.position == new_tab_pos) {
            match self.get_active_tab(client_id) {
                Ok(current_tab) => {
                    // If new active tab is same as the current one, do nothing.
                    if current_tab.position == new_tab_pos {
                        return Ok(());
                    }

                    let current_tab_index = current_tab.id;
                    let new_tab_index = new_tab.id;
                    let affected_client_ids: Vec<ClientId> = if self.session_is_mirrored {
                        self.connected_clients
                            .borrow()
                            .iter()
                            .map(|(c, _i)| *c)
                            .collect()
                    } else {
                        vec![client_id]
                    };
                    let old_focused_panes: Vec<(ClientId, Option<PaneId>)> = affected_client_ids
                        .iter()
                        .map(|c| (*c, self.get_active_pane_id(c)))
                        .collect();
                    if self.session_is_mirrored {
                        self.move_clients_between_tabs(
                            current_tab_index,
                            new_tab_index,
                            update_mode_infos,
                            None,
                        )
                        .with_context(err_context)?;
                        let all_connected_clients: Vec<ClientId> = self
                            .connected_clients
                            .borrow()
                            .iter()
                            .map(|(c, _i)| *c)
                            .collect();
                        for client_id in all_connected_clients {
                            self.update_client_tab_focus(client_id, new_tab_index);
                            match (
                                should_change_pane_focus,
                                self.get_indexed_tab_mut(new_tab_index),
                            ) {
                                (Some(direction), Some(new_tab)) => {
                                    new_tab.focus_pane_on_edge(direction, client_id);
                                },
                                _ => {},
                            }
                        }
                    } else {
                        self.move_clients_between_tabs(
                            current_tab_index,
                            new_tab_index,
                            update_mode_infos,
                            Some(vec![client_id]),
                        )
                        .with_context(err_context)?;
                        match (
                            should_change_pane_focus,
                            self.get_indexed_tab_mut(new_tab_index),
                        ) {
                            (Some(direction), Some(new_tab)) => {
                                new_tab.focus_pane_on_edge(direction, client_id);
                            },
                            _ => {},
                        }
                        self.update_client_tab_focus(client_id, new_tab_index);
                    }

                    if let Some(current_tab) = self.get_indexed_tab_mut(current_tab_index) {
                        if current_tab.has_no_connected_clients() {
                            current_tab.visible(false).with_context(err_context)?;
                        }
                    } else {
                        Err::<(), _>(anyhow!("Tab index {:?} not found", current_tab_index))
                            .with_context(err_context)
                            .non_fatal();
                    }

                    // Clear tab bell notification for the newly active tab
                    if let Some(new_tab) = self.tabs.get_mut(&new_tab_index) {
                        let tab_id = new_tab.id;
                        new_tab.clear_tab_bell_notification();
                        let _ = self
                            .bus
                            .senders
                            .send_to_background_jobs(BackgroundJob::StopFlashTabBell(tab_id));
                    }

                    self.recompute_tab_size(current_tab_index)
                        .with_context(err_context)?;
                    self.recompute_tab_size(new_tab_index)
                        .with_context(err_context)?;

                    self.log_and_report_session_state()
                        .with_context(err_context)?;
                    for (affected_client_id, old_pane_id) in old_focused_panes {
                        let new_pane_id = self.get_active_pane_id(&affected_client_id);
                        if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                            self.report_key_passthrough_state(affected_client_id, old, new);
                        }
                        let _ = self.sync_scroll_mode_on_focus(affected_client_id);
                    }
                    return self.render(None).with_context(err_context);
                },
                Err(err) => Err::<(), _>(err).with_context(err_context).non_fatal(),
            }
        }
        Ok(())
    }

    /// A helper function to switch to a new tab with specified name. Return true if tab [name] has
    /// been created, else false.
    fn switch_active_tab_name(&mut self, name: String, client_id: ClientId) -> Result<bool> {
        match self.tabs.values().find(|t| t.name == name) {
            Some(new_tab) => {
                self.switch_active_tab(new_tab.position, None, true, client_id)?;
                Ok(true)
            },
            None => Ok(false),
        }
    }

    /// Sets this [`Screen`]'s active [`Tab`] to the next tab.
    pub fn switch_tab_next(
        &mut self,
        should_change_pane_focus: Option<Direction>,
        update_mode_infos: bool,
        client_id: ClientId,
    ) -> Result<()> {
        let err_context = || format!("failed to switch to next tab for client {client_id}");

        let client_id = if self.get_active_tab(client_id).is_ok() {
            Some(client_id)
        } else {
            self.get_first_client_id()
        };

        if let Some(client_id) = client_id {
            match self.get_active_tab(client_id) {
                Ok(active_tab) => {
                    let active_tab_pos = active_tab.position;
                    let new_tab_pos = (active_tab_pos + 1) % self.tabs.len();
                    return self.switch_active_tab(
                        new_tab_pos,
                        should_change_pane_focus,
                        update_mode_infos,
                        client_id,
                    );
                },
                Err(err) => Err::<(), _>(err).with_context(err_context).non_fatal(),
            }
        }
        Ok(())
    }

    /// Sets this [`Screen`]'s active [`Tab`] to the previous tab.
    pub fn switch_tab_prev(
        &mut self,
        should_change_pane_focus: Option<Direction>,
        update_mode_infos: bool,
        client_id: ClientId,
    ) -> Result<()> {
        let err_context = || format!("failed to switch to previous tab for client {client_id}");

        let client_id = if self.get_active_tab(client_id).is_ok() {
            Some(client_id)
        } else {
            self.get_first_client_id()
        };

        if let Some(client_id) = client_id {
            match self.get_active_tab(client_id) {
                Ok(active_tab) => {
                    let active_tab_pos = active_tab.position;
                    let new_tab_pos = if active_tab_pos == 0 {
                        self.tabs.len() - 1
                    } else {
                        active_tab_pos - 1
                    };

                    return self.switch_active_tab(
                        new_tab_pos,
                        should_change_pane_focus,
                        update_mode_infos,
                        client_id,
                    );
                },
                Err(err) => Err::<(), _>(err).with_context(err_context).non_fatal(),
            }
        }
        Ok(())
    }

    pub fn go_to_tab(&mut self, tab_index: usize, client_id: ClientId) -> Result<()> {
        self.switch_active_tab(tab_index.saturating_sub(1), None, true, client_id)
    }

    pub fn go_to_tab_name(&mut self, name: String, client_id: ClientId) -> Result<bool> {
        self.switch_active_tab_name(name, client_id)
    }

    fn close_tab_by_id(&mut self, tab_id: usize) -> Result<()> {
        let err_context = || format!("failed to close tab at index {tab_id:?}");

        let mut tab_to_close = self.tabs.remove(&tab_id).with_context(err_context)?;
        self.attention.remove_tab(tab_id);
        let popups_of_closed_tab = tab_to_close.drain_popups();
        self.close_popups_of_closed_tab(popups_of_closed_tab);
        let mut pane_ids = tab_to_close.get_all_pane_ids();

        // here we extract the suppressed panes (these are background panes that don't care which
        // tab they are in, and in the future we should probably make them global to screen rather
        // than to each tab) and move them to another tab if there is one
        let suppressed_panes = tab_to_close.extract_suppressed_panes();
        for suppressed_pane_id in suppressed_panes.keys() {
            pane_ids.retain(|p| p != suppressed_pane_id);
        }

        let _ = self.bus.senders.send_to_plugin(PluginInstruction::Update(
            pane_ids
                .iter()
                .copied()
                .map(|p_id| (None, None, Event::PaneClosed(p_id.into())))
                .collect(),
        ));

        // Notify pane render subscribers of each closed pane
        for p_id in &pane_ids {
            self.notify_pane_closed_to_subscribers((*p_id).into());
        }

        // below we don't check the result of sending the CloseTab instruction to the pty thread
        // because this might be happening when the app is closing, at which point the pty thread
        // has already closed and this would result in an error
        self.bus
            .senders
            .send_to_pty(PtyInstruction::CloseTab(pane_ids))
            .with_context(err_context)?;
        if self.tabs.is_empty() {
            self.active_tab_ids.clear();
            self.bus
                .senders
                .send_to_server(ServerInstruction::Render(None))
                .with_context(err_context)
        } else {
            let client_mode_infos_in_closed_tab = tab_to_close.drain_connected_clients(None);
            self.move_clients_from_closed_tab(client_mode_infos_in_closed_tab)
                .with_context(err_context)?;
            self.move_suppressed_panes_from_closed_tab(suppressed_panes)
                .with_context(err_context)?;
            let visible_tab_indices: HashSet<usize> =
                self.active_tab_ids.values().copied().collect();
            for t in self.tabs.values_mut() {
                if visible_tab_indices.contains(&t.id) {
                    t.set_force_render();
                    t.visible(true).with_context(err_context)?;
                }
                if t.position > tab_to_close.position {
                    t.position -= 1;
                }
            }
            for tab_id in visible_tab_indices {
                self.recompute_tab_size(tab_id).with_context(err_context)?;
            }
            self.log_and_report_session_state()
                .with_context(err_context)?;
            self.render(None).with_context(err_context)
        }
    }

    // Closes the client_id's focused tab
    pub fn close_tab(&mut self, client_id: ClientId) -> Result<()> {
        let err_context = || format!("failed to close tab for client {client_id:?}");

        let client_id = if self.get_active_tab(client_id).is_ok() {
            Some(client_id)
        } else {
            self.get_first_client_id()
        };

        match client_id {
            Some(client_id) => {
                let active_tab_index = *self
                    .active_tab_ids
                    .get(&client_id)
                    .with_context(err_context)?;
                self.close_tab_by_id(active_tab_index)
                    .with_context(err_context)
            },
            None => Ok(()),
        }
    }

    pub fn set_client_size(&mut self, client_id: ClientId, size: Size) {
        self.last_client_size = Some(size);
        self.client_sizes.insert(client_id, size);
    }

    fn size_for_client(&self, client_id: Option<ClientId>) -> Size {
        client_id
            .and_then(|client_id| self.client_sizes.get(&client_id).copied())
            .or_else(|| {
                self.get_first_client_id()
                    .and_then(|client_id| self.client_sizes.get(&client_id).copied())
            })
            .or_else(|| self.client_sizes.values().next().copied())
            .or(self.last_client_size)
            .unwrap_or(Size { rows: 24, cols: 80 })
    }

    fn size_of_tab_of_client(&self, client_id: ClientId) -> Size {
        self.active_tab_ids
            .get(&client_id)
            .and_then(|tab_id| self.tabs.get(tab_id))
            .map(|tab| tab.size)
            .unwrap_or_else(|| self.size_for_client(Some(client_id)))
    }

    fn clients_are_larger_than_tab(&self, tab_id: usize, client_ids: &[ClientId]) -> bool {
        let Some(tab_size) = self.tabs.get(&tab_id).map(|tab| tab.size) else {
            return false;
        };
        client_ids.iter().any(|client_id| {
            self.client_sizes
                .get(client_id)
                .map(|client_size| {
                    client_size.rows > tab_size.rows || client_size.cols > tab_size.cols
                })
                .unwrap_or(false)
        })
    }

    pub fn recompute_tab_size(&mut self, tab_id: usize) -> Result<()> {
        let err_context = || format!("failed to recompute size for tab {tab_id}");

        let mut rows: Vec<usize> = Vec::new();
        let mut cols: Vec<usize> = Vec::new();
        let mut fit_disabled_clients: Vec<ClientId> = Vec::new();
        for (client_id, active_tab) in self.active_tab_ids.iter() {
            if *active_tab == tab_id {
                if self
                    .mobile_web_prefs
                    .get(client_id)
                    .map(|prefs| !prefs.fit)
                    .unwrap_or(false)
                {
                    fit_disabled_clients.push(*client_id);
                    continue;
                }
                if let Some(size) = self.client_sizes.get(client_id) {
                    rows.push(size.rows);
                    cols.push(size.cols);
                }
            }
        }
        for client_id in fit_disabled_clients {
            if let Some(reference) = self.reference_size_for_client(client_id) {
                rows.push(reference.rows);
                cols.push(reference.cols);
            }
        }
        if rows.is_empty() || cols.is_empty() {
            return Ok(());
        }
        rows.sort_unstable();
        cols.sort_unstable();
        let new_size = Size {
            rows: rows[0],
            cols: cols[0],
        };
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            if tab.size != new_size {
                tab.resize_whole_tab(new_size).with_context(err_context)?;
                tab.set_force_render();
            }
        }
        Ok(())
    }

    fn recompute_fit_disabled_tabs(&mut self) -> Result<()> {
        let fit_disabled_clients: Vec<ClientId> = self
            .mobile_web_prefs
            .iter()
            .filter(|(_client_id, prefs)| !prefs.fit)
            .map(|(client_id, _)| *client_id)
            .collect();
        let mut tab_ids: HashSet<usize> = HashSet::new();
        for client_id in fit_disabled_clients {
            if let Some(tab_id) = self.active_tab_ids.get(&client_id).copied() {
                tab_ids.insert(tab_id);
            }
        }
        for tab_id in tab_ids {
            self.recompute_tab_size(tab_id)?;
        }
        Ok(())
    }

    // Only clients viewing the same tab are relevant: fullscreen and tab sizing are per-tab, so a
    // client on another tab is neither disturbed by nor a useful size reference for this one.
    fn shares_tab_with(&self, client_id: ClientId, other_id: ClientId) -> bool {
        if other_id == client_id {
            return false;
        }
        match (
            self.active_tab_ids.get(&client_id),
            self.active_tab_ids.get(&other_id),
        ) {
            (Some(tab_id), Some(other_tab_id)) => tab_id == other_tab_id,
            _ => false,
        }
    }

    fn reference_size_for_client(&self, client_id: ClientId) -> Option<Size> {
        let connected = self.connected_clients.borrow();
        connected
            .keys()
            .filter(|other_id| self.shares_tab_with(client_id, **other_id))
            .filter_map(|other_id| self.client_sizes.get(other_id).copied())
            .max_by_key(|size| size.rows * size.cols)
    }

    fn has_reference_client(&self, client_id: ClientId) -> bool {
        let connected = self.connected_clients.borrow();
        connected
            .keys()
            .any(|other_id| self.shares_tab_with(client_id, *other_id))
    }

    fn tab_id_containing_pane(&self, pane_id: PaneId) -> Option<usize> {
        self.tabs
            .values()
            .find(|tab| tab.has_pane_with_pid(&pane_id))
            .map(|tab| tab.id)
    }

    fn ensure_pane_no_ui_fullscreen(&mut self, pane_id: PaneId) {
        let Some(tab_id) = self.tab_id_containing_pane(pane_id) else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return;
        };
        if tab.is_fullscreen_active() {
            if tab.fullscreen_pane_id() == Some(pane_id) {
                if tab.fullscreen_covers_ui() {
                    return;
                }
                tab.toggle_pane_no_ui_fullscreen(pane_id);
                return;
            }
            tab.unset_fullscreen();
        }
        tab.toggle_pane_no_ui_fullscreen(pane_id);
    }

    fn unset_pane_no_ui_fullscreen(&mut self, pane_id: PaneId) {
        let Some(tab_id) = self.tab_id_containing_pane(pane_id) else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return;
        };
        if tab.is_fullscreen_active() && tab.fullscreen_pane_id() == Some(pane_id) {
            tab.unset_fullscreen();
        }
    }

    fn active_pane_id_for_client(&mut self, client_id: ClientId) -> Option<PaneId> {
        self.get_active_tab(client_id)
            .ok()
            .and_then(|tab| tab.get_active_pane_id_or_first_selectable(client_id))
    }

    pub fn set_mobile_render_preferences(
        &mut self,
        client_id: ClientId,
        single_pane: bool,
        fit: bool,
    ) -> Result<()> {
        let reference_client_connected = self.has_reference_client(client_id);
        let fit = if !reference_client_connected {
            true
        } else {
            fit
        };

        let previous = self.mobile_web_prefs.get(&client_id).copied();
        let previous_fullscreen = previous.and_then(|p| p.fullscreened_pane);

        let mut fullscreened_pane = previous_fullscreen;
        if single_pane {
            let target = self.active_pane_id_for_client(client_id);
            if let Some(pane_id) = target {
                if previous_fullscreen != Some(pane_id) {
                    if let Some(previous_pane) = previous_fullscreen {
                        self.unset_pane_no_ui_fullscreen(previous_pane);
                    }
                }
                self.ensure_pane_no_ui_fullscreen(pane_id);
                fullscreened_pane = Some(pane_id);
            }
        } else if let Some(previous_pane) = previous_fullscreen {
            self.unset_pane_no_ui_fullscreen(previous_pane);
            fullscreened_pane = None;
        }

        self.mobile_web_prefs.insert(
            client_id,
            MobileWebPrefs {
                single_pane,
                fit,
                fullscreened_pane,
            },
        );

        if let Some(&tab_id) = self.active_tab_ids.get(&client_id) {
            self.recompute_tab_size(tab_id)?;
        }
        self.render(None)?;
        Ok(())
    }

    fn revert_fit_disabled_without_reference_client(&mut self) -> Result<()> {
        let reverted: Vec<ClientId> = self
            .mobile_web_prefs
            .iter()
            .filter(|(_client_id, prefs)| !prefs.fit)
            .map(|(client_id, _)| *client_id)
            .filter(|client_id| !self.has_reference_client(*client_id))
            .collect();
        if reverted.is_empty() {
            return Ok(());
        }
        let mut tabs_to_recompute: HashSet<usize> = HashSet::new();
        for client_id in reverted {
            if let Some(prefs) = self.mobile_web_prefs.get_mut(&client_id) {
                prefs.fit = true;
            }
            if let Some(&tab_id) = self.active_tab_ids.get(&client_id) {
                tabs_to_recompute.insert(tab_id);
            }
        }
        for tab_id in tabs_to_recompute {
            self.recompute_tab_size(tab_id)?;
        }
        Ok(())
    }

    fn reconcile_all_single_pane_focus(&mut self) {
        let single_pane_clients: Vec<ClientId> = self
            .mobile_web_prefs
            .iter()
            .filter(|(_client_id, prefs)| prefs.single_pane)
            .map(|(client_id, _)| *client_id)
            .collect();
        for client_id in single_pane_clients {
            self.reconcile_single_pane_focus(client_id);
        }
    }

    fn reconcile_single_pane_focus(&mut self, client_id: ClientId) {
        let is_single_pane = self
            .mobile_web_prefs
            .get(&client_id)
            .map(|prefs| prefs.single_pane)
            .unwrap_or(false);
        if !is_single_pane {
            return;
        }
        let Some(target) = self.active_pane_id_for_client(client_id) else {
            return;
        };
        let previous = self
            .mobile_web_prefs
            .get(&client_id)
            .and_then(|prefs| prefs.fullscreened_pane);

        // Tab-global fullscreen is the source of truth. When the tracked pane is still the focused
        // one but the tab is no longer fullscreen on it, another actor deliberately left
        // fullscreen, so single-pane yields rather than fighting for it. A changed focus target
        // (own tap, own new pane, closed pane) is instead re-asserted against the new pane.
        let target_tab_fullscreen_ok = self
            .tab_id_containing_pane(target)
            .and_then(|tab_id| self.tabs.get(&tab_id))
            .map(|tab| {
                tab.is_fullscreen_active()
                    && tab.fullscreen_pane_id() == Some(target)
                    && tab.fullscreen_covers_ui()
            })
            .unwrap_or(false);

        if previous == Some(target) {
            if target_tab_fullscreen_ok {
                return;
            }
            self.demote_single_pane(client_id);
            return;
        }
        if let Some(previous_pane) = previous {
            if previous_pane != target {
                self.unset_pane_no_ui_fullscreen(previous_pane);
            }
        }
        self.ensure_pane_no_ui_fullscreen(target);
        if let Some(prefs) = self.mobile_web_prefs.get_mut(&client_id) {
            prefs.fullscreened_pane = Some(target);
        }
    }

    // Leaves the tab as the other client left it and drops the client's single-pane preference.
    // Fit is disabled alongside it when the tab is shared, otherwise the tab would immediately be
    // shrunk to this client's size by the min-size rule - trading one intrusion for another.
    fn demote_single_pane(&mut self, client_id: ClientId) {
        let disable_fit = self.has_reference_client(client_id);
        let mut fit_changed = false;
        if let Some(prefs) = self.mobile_web_prefs.get_mut(&client_id) {
            prefs.single_pane = false;
            prefs.fullscreened_pane = None;
            if disable_fit && prefs.fit {
                prefs.fit = false;
                fit_changed = true;
            }
        }
        if fit_changed {
            if let Some(&tab_id) = self.active_tab_ids.get(&client_id) {
                if let Err(e) = self.recompute_tab_size(tab_id) {
                    log::error!("Failed to recompute tab size after single-pane demotion: {e:?}");
                }
            }
        }
    }

    fn usable_pixel_size(size: Option<SizeInPixels>) -> Option<SizeInPixels> {
        size.filter(|size| size.width > 0 && size.height > 0)
    }
    fn resolved_pixel_dimensions_for_client(&self, client_id: ClientId) -> Option<PixelDimensions> {
        let reported = *self.client_pixel_dimensions.get(&client_id)?;
        let text_area_size = Self::usable_pixel_size(reported.text_area_size);
        let character_cell_size = if let Some(character_cell_size) =
            Self::usable_pixel_size(reported.character_cell_size)
        {
            Some(character_cell_size)
        } else {
            let text_area_size = text_area_size?;
            let client_size = self.client_sizes.get(&client_id).copied()?;
            if client_size.rows == 0 || client_size.cols == 0 {
                return None;
            }
            Self::usable_pixel_size(Some(SizeInPixels {
                height: text_area_size.height / client_size.rows,
                width: text_area_size.width / client_size.cols,
            }))
        }?;
        Some(PixelDimensions {
            text_area_size,
            character_cell_size: Some(character_cell_size),
        })
    }
    /// Use one client's complete metrics as the provider rather than merging
    /// fields from clients that may have different font sizes. Prefer the
    /// client that just reported usable metrics, then keep the current
    /// provider, then fall back to any other usable client.
    fn select_pixel_dimension_provider(&mut self, preferred: Option<ClientId>) -> bool {
        let previous_character_cell_size = *self.character_cell_size.borrow();
        let selected_client = preferred
            .filter(|client_id| {
                self.resolved_pixel_dimensions_for_client(*client_id)
                    .is_some()
            })
            .or_else(|| {
                self.pixel_dimension_provider.filter(|client_id| {
                    self.resolved_pixel_dimensions_for_client(*client_id)
                        .is_some()
                })
            })
            .or_else(|| {
                self.client_pixel_dimensions
                    .keys()
                    .copied()
                    .find(|client_id| {
                        self.resolved_pixel_dimensions_for_client(*client_id)
                            .is_some()
                    })
            });
        if let Some(client_id) = selected_client {
            if let Some(pixel_dimensions) = self.resolved_pixel_dimensions_for_client(client_id) {
                self.pixel_dimensions = pixel_dimensions;
            }
        }
        self.pixel_dimension_provider = selected_client;
        if let Some(character_cell_size) = self.pixel_dimensions.character_cell_size {
            *self.character_cell_size.borrow_mut() = Some(character_cell_size);
        }
        *self.character_cell_size.borrow() != previous_character_cell_size
    }
    pub fn update_pixel_dimensions(
        &mut self,
        client_id: ClientId,
        mut pixel_dimensions: PixelDimensions,
    ) -> bool {
        pixel_dimensions.character_cell_size =
            Self::usable_pixel_size(pixel_dimensions.character_cell_size);
        pixel_dimensions.text_area_size = Self::usable_pixel_size(pixel_dimensions.text_area_size);
        let reported_usable_metrics = pixel_dimensions.character_cell_size.is_some()
            || pixel_dimensions.text_area_size.is_some();
        if let Some(existing) = self.client_pixel_dimensions.get_mut(&client_id) {
            existing.merge(pixel_dimensions);
        } else {
            self.client_pixel_dimensions
                .insert(client_id, pixel_dimensions);
        }
        self.select_pixel_dimension_provider(reported_usable_metrics.then_some(client_id))
    }

    pub fn resize_pty_all_panes(&mut self) -> Result<()> {
        for tab in self.tabs.values_mut() {
            tab.resize_pty_all_panes()
                .context("failed to re-apply pty sizes")?;
        }
        Ok(())
    }

    pub fn update_grapheme_clusters(&mut self, grapheme_clusters: bool) {
        self.grapheme_clusters = grapheme_clusters;
        for tab in self.tabs.values_mut() {
            tab.update_grapheme_clusters(grapheme_clusters);
        }
    }

    pub fn update_kitty_graphics_support(
        &mut self,
        client_id: ClientId,
        supported: bool,
        local_media: bool,
    ) {
        let supported = supported && self.support_kitty_graphics_protocol;
        self.kitty_host_capabilities
            .borrow_mut()
            .entry(client_id)
            .or_default()
            .graphics = supported;
        self.kitty_local_media
            .borrow_mut()
            .insert(client_id, supported && local_media);
        self.push_kitty_host_support_to_tabs();
    }

    pub fn update_kitty_zlib_support(&mut self, client_id: ClientId, supported: bool) {
        if let Some(capability) = self
            .kitty_host_capabilities
            .borrow_mut()
            .get_mut(&client_id)
        {
            capability.zlib = supported;
        }
    }

    fn release_kitty_host_state(&mut self, client_id: ClientId) {
        if let Some(mut state) = self.client_kitty_host_state.borrow_mut().remove(&client_id) {
            state.release_media();
        }
    }

    fn kitty_host_support_aggregate(&self) -> Option<KittyHostSupport> {
        if !self.support_kitty_graphics_protocol {
            return Some(KittyHostSupport::ProtocolDisabled);
        }
        let capabilities = self.kitty_host_capabilities.borrow();
        if capabilities.is_empty() {
            None
        } else {
            Some(KittyHostSupport::from_host_capability(
                capabilities.values().any(|capability| capability.graphics),
            ))
        }
    }

    fn push_kitty_host_support_to_tabs(&mut self) {
        if let Some(aggregate) = self.kitty_host_support_aggregate() {
            for tab in self.tabs.values_mut() {
                tab.update_kitty_host_support(aggregate);
            }
        }
    }

    pub fn queue_vte_instruction_for_clients(
        &mut self,
        client_ids: Vec<ClientId>,
        vte_instruction: String,
    ) {
        for client_id in client_ids {
            self.pending_client_vte_instructions
                .entry(client_id)
                .or_default()
                .push(vte_instruction.clone());
        }
    }
    pub fn set_row_shift_support(&mut self, client_id: ClientId, row_shifts: bool) {
        if let Some(state) = self
            .structured_render_clients
            .borrow_mut()
            .get_mut(&client_id)
        {
            state.row_shifts = row_shifts;
        }
    }

    fn row_shifts_possible(&self) -> bool {
        if !self.watcher_clients.is_empty() {
            return false;
        }
        let connected = self.connected_clients.borrow();
        let mut clients = connected.keys();
        let (Some(client_id), None) = (clients.next(), clients.next()) else {
            return false;
        };
        self.structured_render_clients
            .borrow()
            .get(client_id)
            .map(|state| state.enabled && state.row_shifts && state.in_flight.is_none())
            .unwrap_or(false)
    }

    pub fn update_structured_render_support(&mut self, client_id: ClientId, supported: bool) {
        if !supported {
            self.release_structured_render_state(client_id);
            return;
        }
        let size = self
            .structured_client_viewport(client_id)
            .unwrap_or_default();
        {
            let mut clients = self.structured_render_clients.borrow_mut();
            let state = clients.entry(client_id).or_default();
            state.enabled = true;
            state.reset_viewport(size);
        }
        if let Some(watcher_state) = self.watcher_clients.get_mut(&client_id) {
            watcher_state.set_force_render();
        }
        for tab in self.tabs.values_mut() {
            tab.set_force_render();
        }
    }

    fn structured_client_viewport(&self, client_id: ClientId) -> Option<Size> {
        self.watcher_clients
            .get(&client_id)
            .map(|watcher_state| watcher_state.size())
            .or_else(|| self.client_sizes.get(&client_id).copied())
    }

    fn sync_structured_client_viewports(&mut self) {
        let clients = self.structured_render_clients.clone();
        let mut clients = clients.borrow_mut();
        for (client_id, state) in clients.iter_mut() {
            if let Some(size) = self.structured_client_viewport(*client_id) {
                if state.size != size {
                    state.reset_viewport(size);
                }
            }
        }
    }

    fn release_structured_delivery_for_tab(&mut self, tab_id: usize) {
        if self.structured_render_clients.borrow().is_empty() {
            return;
        }
        let followed_shows_tab = self
            .followed_client_id
            .and_then(|followed| self.active_tab_ids.get(&followed))
            .map(|active| *active == tab_id)
            .unwrap_or(false);
        let mut released_watchers = vec![];
        {
            let clients = self.structured_render_clients.clone();
            let mut clients = clients.borrow_mut();
            for (client_id, state) in clients.iter_mut() {
                let is_watcher = self.watcher_clients.contains_key(client_id);
                let shows_tab = if is_watcher {
                    followed_shows_tab
                } else {
                    self.active_tab_ids.get(client_id) == Some(&tab_id)
                };
                if !shows_tab {
                    continue;
                }
                let size = state.size;
                state.reset_viewport(size);
                if is_watcher {
                    released_watchers.push(*client_id);
                }
            }
        }
        if let Some(tab) = self.get_tab_by_id_mut(tab_id) {
            tab.set_force_render();
        }
        for client_id in released_watchers {
            if let Some(watcher_state) = self.watcher_clients.get_mut(&client_id) {
                watcher_state.set_force_render();
            }
        }
    }

    fn pace_structured_payloads_shifted(&mut self, client_id: ClientId) {
        if let Some(state) = self
            .structured_render_clients
            .borrow_mut()
            .get_mut(&client_id)
        {
            let size = state.size;
            state.reset_viewport(size);
        }
    }

    fn pace_structured_payloads(
        &mut self,
        payloads: &mut HashMap<ClientId, RenderPayload>,
    ) -> Result<()> {
        let err_context = "failed to pace a structured render frame";
        let structured: Vec<ClientId> = payloads
            .iter()
            .filter(|(_, payload)| matches!(payload, RenderPayload::Frame(_)))
            .map(|(client_id, _)| *client_id)
            .collect();
        let mut abandoned = vec![];
        let mut shifted = vec![];
        {
            let clients = self.structured_render_clients.clone();
            let mut clients = clients.borrow_mut();
            for client_id in structured {
                let Some(state) = clients.get_mut(&client_id) else {
                    continue;
                };
                let Some(RenderPayload::Frame(frame)) = payloads.get(&client_id) else {
                    continue;
                };
                if state.in_flight.is_none() {
                    let seq = structured_render::decode(frame)
                        .map_err(|e| anyhow!("{}: {}", err_context, e))?
                        .header()
                        .seq;
                    state.arm(seq);
                    continue;
                }
                if state.delivery_deadline_expired() {
                    let size = state.size;
                    state.reset_viewport(size);
                    payloads.remove(&client_id);
                    abandoned.push(client_id);
                    continue;
                }
                let view = structured_render::decode(frame)
                    .map_err(|e| anyhow!("{}: {}", err_context, e))?;
                if !view.shifts().is_empty() {
                    payloads.remove(&client_id);
                    abandoned.push(client_id);
                    shifted.push(client_id);
                    continue;
                }
                state.overlay.merge_frame(&view);
                payloads.remove(&client_id);
            }
        }
        if abandoned.is_empty() {
            return Ok(());
        }
        for client_id in shifted {
            self.pace_structured_payloads_shifted(client_id);
            abandoned.retain(|abandoned_id| *abandoned_id != client_id);
            if let Some(watcher_state) = self.watcher_clients.get_mut(&client_id) {
                watcher_state.set_force_render();
            }
        }
        for client_id in abandoned {
            log::warn!(
                "client {} did not acknowledge a render frame within {:?}, repainting it in full",
                client_id,
                STRUCTURED_RENDER_DEADLINE
            );
            if let Some(watcher_state) = self.watcher_clients.get_mut(&client_id) {
                watcher_state.set_force_render();
            }
        }
        for tab in self.tabs.values_mut() {
            tab.set_force_render();
        }
        self.render(None)
    }

    fn handle_render_frame_ack(&mut self, client_id: ClientId, seq: u64) -> Result<()> {
        let clients = self.structured_render_clients.clone();
        let mut clients = clients.borrow_mut();
        let Some(state) = clients.get_mut(&client_id) else {
            return Ok(());
        };
        if state.in_flight != Some(seq) {
            return Ok(());
        }
        state.disarm();
        if state.overlay.is_dirty() {
            let next_seq = state.allocate_seq();
            let frame = state.overlay.drain(next_seq);
            state.arm(next_seq);
            drop(clients);
            let mut payloads = HashMap::new();
            payloads.insert(client_id, RenderPayload::Frame(frame));
            self.bus
                .senders
                .send_to_server(ServerInstruction::Render(Some(payloads)))
                .context("failed to emit a paced render frame")?;
        } else {
            drop(clients);
        }
        if std::mem::take(&mut self.render_waits_for_ack) {
            self.render_to_clients()?;
        }
        self.schedule_render_lock_wake();
        Ok(())
    }

    fn schedule_render_lock_wake(&mut self) {
        let now = Instant::now();
        if self.render_lock_wake_due.is_some_and(|due| due <= now) {
            self.render_lock_wake_due = None;
        }
        let Some(deadline) = self
            .tabs
            .values()
            .filter_map(|tab| tab.next_render_lock_deadline())
            .min()
        else {
            return;
        };
        if self.render_lock_wake_due.is_some_and(|due| due <= deadline) {
            return;
        }
        self.render_lock_wake_due = Some(deadline);
        let senders = self.bus.senders.clone();
        let delay = deadline.saturating_duration_since(now) + Duration::from_millis(1);
        crate::global_async_runtime::get_tokio_runtime().spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = senders.send_to_screen(ScreenInstruction::RenderToClients);
        });
    }

    fn every_client_awaits_a_frame_ack(&self) -> bool {
        if !self.watcher_clients.is_empty() {
            return false;
        }
        let connected = self.connected_clients.borrow();
        if connected.is_empty() {
            return false;
        }
        let structured = self.structured_render_clients.borrow();
        connected.keys().all(|client_id| {
            structured
                .get(client_id)
                .map(|state| {
                    state.enabled && state.in_flight.is_some() && !state.delivery_deadline_expired()
                })
                .unwrap_or(false)
        })
    }

    fn release_structured_render_state(&mut self, client_id: ClientId) {
        self.structured_render_clients
            .borrow_mut()
            .remove(&client_id);
        self.clipboard_paste_clients.remove(&client_id);
    }

    pub fn update_clipboard_paste_support(
        &mut self,
        client_id: ClientId,
        supported: bool,
        shortcut: Option<String>,
    ) {
        if supported {
            self.clipboard_paste_clients.insert(client_id, shortcut);
        } else {
            self.clipboard_paste_clients.remove(&client_id);
        }
    }

    pub fn client_can_paste_from_clipboard(&self, client_id: ClientId) -> bool {
        self.clipboard_paste_clients.contains_key(&client_id)
    }

    pub fn client_paste_shortcut(&self, client_id: ClientId) -> Option<String> {
        self.clipboard_paste_clients
            .get(&client_id)
            .cloned()
            .flatten()
    }

    fn paste_from_clipboard(&self, client_id: ClientId, pane_id: zellij_utils::data::PaneId) {
        if !self.client_can_paste_from_clipboard(client_id) {
            return;
        }
        if let Some(os_input) = &self.bus.os_input {
            let _ = os_input.send_to_client(
                client_id,
                ServerToClientMsg::PasteFromClipboard {
                    pane_id: Some(pane_id),
                },
            );
        }
    }

    pub fn update_sixel_support(&mut self, client_id: ClientId, supported: bool) {
        self.sixel_host_capabilities
            .borrow_mut()
            .insert(client_id, supported);
        self.push_sixel_host_support_to_tabs();
    }

    fn sixel_host_support_aggregate(&self) -> Option<bool> {
        let capabilities = self.sixel_host_capabilities.borrow();
        if capabilities.is_empty() {
            None
        } else {
            Some(capabilities.values().any(|supported| *supported))
        }
    }

    fn push_sixel_host_support_to_tabs(&mut self) {
        if let Some(aggregate) = self.sixel_host_support_aggregate() {
            for tab in self.tabs.values_mut() {
                tab.update_sixel_host_support(aggregate);
            }
        }
    }

    pub fn update_terminal_background_color(&mut self, background_color_instruction: String) {
        if let Some(AnsiCode::RgbCode((r, g, b))) =
            xparse_color(background_color_instruction.as_bytes())
        {
            let bg_palette_color = PaletteColor::Rgb((r, g, b));
            self.terminal_emulator_colors.borrow_mut().bg = bg_palette_color;
        }
    }

    pub fn update_terminal_foreground_color(&mut self, foreground_color_instruction: String) {
        if let Some(AnsiCode::RgbCode((r, g, b))) =
            xparse_color(foreground_color_instruction.as_bytes())
        {
            let fg_palette_color = PaletteColor::Rgb((r, g, b));
            self.terminal_emulator_colors.borrow_mut().fg = fg_palette_color;
        }
    }

    pub fn update_terminal_color_registers(&mut self, color_registers: Vec<(usize, String)>) {
        let mut terminal_emulator_color_codes = self.terminal_emulator_color_codes.borrow_mut();
        for (color_register, color_sequence) in color_registers {
            terminal_emulator_color_codes.insert(color_register, color_sequence);
        }
    }

    /// Enqueue a whitelisted host-terminal query from pane `pane_id`.
    /// Queries are serialized globally: at most one is in flight to the
    /// client at a time; the rest wait in `forward_queue`. Returns the
    /// allocated token so callers (tests) can observe it if useful.
    #[cfg(test)]
    pub fn forward_host_query(
        &mut self,
        pane_id: PaneId,
        query: crate::host_query::HostQuery,
    ) -> u32 {
        self.forward_host_query_with_generation(pane_id, query, None)
    }
    pub fn forward_host_query_with_generation(
        &mut self,
        pane_id: PaneId,
        query: crate::host_query::HostQuery,
        run_generation: Option<u64>,
    ) -> u32 {
        // ColorPaletteMode is answered locally — Zellij already knows
        // the host's mode from its own startup query and from
        // unsolicited DSR 997 updates. Skip the entire forwarding
        // machinery (no token, no in-flight slot, no host round-trip)
        // and write the reply straight to the originating pane's pty.
        if let crate::host_query::HostQuery::ColorPaletteMode = query {
            self.answer_color_palette_mode_query_locally(pane_id, run_generation);
            return STARTUP_SENTINEL_TOKEN; // sentinel: no real forward happened
        }
        if query.is_noop() {
            // Nothing to ask and nothing to wait for. Treat it as a local
            // no-op rather than pausing the pane until the forward timeout.
            let _ = self.resume_pane_after_forward(pane_id, Vec::new(), run_generation);
            return STARTUP_SENTINEL_TOKEN;
        }
        if let crate::host_query::HostQuery::ClipboardContent { .. } = query {
            if !self.paste_buffer_read_enabled {
                let _ = self.resume_pane_after_forward(pane_id, Vec::new(), run_generation);
                return STARTUP_SENTINEL_TOKEN;
            }
            return self.enqueue_clipboard_forward(pane_id, query, run_generation);
        }
        if self.merge_queued_round_trip(pane_id, &query, run_generation) {
            return self
                .forward_queue
                .back()
                .map(|pending| pending.token)
                .unwrap_or(STARTUP_SENTINEL_TOKEN);
        }
        let token = self.next_forward_token;
        // Skip over the reserved sentinel (0) on wrap; allocate a fresh
        // u32 for every forward.
        self.next_forward_token = self.next_forward_token.wrapping_add(1);
        if self.next_forward_token == STARTUP_SENTINEL_TOKEN {
            self.next_forward_token = 1;
        }
        if self.forward_in_flight_token.is_some() {
            self.forward_queue.push_back(PendingForward {
                token,
                pane_id,
                query,
                run_generation,
            });
        } else {
            self.dispatch_forward(token, pane_id, query, run_generation);
        }
        token
    }

    /// Fold a query into the tail of `forward_queue` when that tail is already
    /// a same-pane query that can share its Primary-DA barrier.
    ///
    /// An in-flight query is left alone: its bytes are already on the wire.
    /// A burst that arrives as separate instructions therefore becomes one
    /// queued dispatch after the in-flight one, not one round trip per query.
    fn merge_queued_round_trip(
        &mut self,
        pane_id: PaneId,
        query: &crate::host_query::HostQuery,
        run_generation: Option<u64>,
    ) -> bool {
        use crate::host_query::HostQuery;
        if !query.shares_da_barrier() {
            return false;
        }
        let Some(back) = self.forward_queue.back_mut() else {
            return false;
        };
        if back.pane_id != pane_id
            || back.run_generation != run_generation
            || !back.query.shares_da_barrier()
        {
            return false;
        }
        let mut incoming = match query.clone() {
            HostQuery::RoundTrip(parts) => parts,
            other => vec![other],
        };
        let existing = std::mem::replace(&mut back.query, HostQuery::ColorPaletteMode);
        back.query = HostQuery::RoundTrip(match existing {
            HostQuery::RoundTrip(mut parts) => {
                parts.append(&mut incoming);
                parts
            },
            other => {
                let mut parts = vec![other];
                parts.append(&mut incoming);
                parts
            },
        });
        true
    }

    /// Register a query the pane has just been paused on. Output may have
    /// piled up behind it while the instruction was queued, or while the
    /// pane was being created, so the buffer limit is checked again.
    pub fn handle_forward_host_query(
        &mut self,
        pane_id: PaneId,
        query: crate::host_query::HostQuery,
        run_generation: Option<u64>,
    ) -> u32 {
        let token = self.forward_host_query_with_generation(pane_id, query, run_generation);
        if let PaneId::Terminal(pid) = pane_id {
            self.enforce_forward_buffer_limit(pid);
        }
        token
    }

    fn enqueue_clipboard_forward(
        &mut self,
        pane_id: PaneId,
        query: crate::host_query::HostQuery,
        run_generation: Option<u64>,
    ) -> u32 {
        let token = self.next_forward_token;
        self.next_forward_token = self.next_forward_token.wrapping_add(1);
        if self.next_forward_token == STARTUP_SENTINEL_TOKEN {
            self.next_forward_token = 1;
        }
        if self.clipboard_forward_in_flight_token.is_some() {
            self.clipboard_forward_queue.push_back(PendingForward {
                token,
                pane_id,
                query,
                run_generation,
            });
        } else {
            self.dispatch_clipboard_forward(token, pane_id, query, run_generation);
        }
        token
    }

    fn dispatch_clipboard_forward(
        &mut self,
        token: u32,
        pane_id: PaneId,
        query: crate::host_query::HostQuery,
        run_generation: Option<u64>,
    ) {
        let query_bytes = query.to_query_bytes();
        self.pending_clipboard_forwards.insert(
            token,
            PendingForwardEntry {
                pane_id,
                query,
                run_generation,
            },
        );
        self.clipboard_forward_in_flight_token = Some(token);
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::ForwardQueryToHost(
                token,
                query_bytes,
                true,
            ));
        let senders = self.bus.senders.clone();
        crate::global_async_runtime::get_tokio_runtime().spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(
                SERVER_CLIPBOARD_FORWARD_TIMEOUT_MS,
            ))
            .await;
            let _ = senders.send_to_screen(ScreenInstruction::ForwardedReplyFromHost {
                token,
                reply_bytes: Vec::new(),
            });
        });
    }

    fn handle_clipboard_reply(&mut self, token: u32, reply_bytes: Vec<u8>) -> Result<()> {
        let mut resume_result = Ok(());
        if let Some(PendingForwardEntry {
            pane_id,
            query,
            run_generation,
        }) = self.pending_clipboard_forwards.remove(&token)
        {
            let payload = if reply_bytes.is_empty() {
                query.empty_reply_bytes()
            } else {
                reply_bytes
            };
            resume_result = self.resume_pane_after_forward(pane_id, payload, run_generation);
        }
        self.clipboard_forward_in_flight_token = None;
        while let Some(next) = self.clipboard_forward_queue.pop_front() {
            if !self.pane_exists(&next.pane_id) {
                continue;
            }
            self.dispatch_clipboard_forward(
                next.token,
                next.pane_id,
                next.query,
                next.run_generation,
            );
            break;
        }
        resume_result
    }

    fn pane_exists(&self, pane_id: &PaneId) -> bool {
        self.tabs.values().any(|tab| tab.has_pane_with_pid(pane_id))
    }

    fn answer_color_palette_mode_query_locally(
        &mut self,
        pane_id: PaneId,
        run_generation: Option<u64>,
    ) {
        if matches!(pane_id, PaneId::Plugin(_)) {
            return;
        }
        let code: u8 = match self.effective_host_terminal_theme_mode() {
            HostTerminalThemeMode::Dark => 1,
            HostTerminalThemeMode::Light => 2,
        };
        let reply = format!("\u{1b}[?997;{}n", code).into_bytes();
        // Route via Tab so the reply lands on the pane in the correct
        // stream position and any PTY input the app emitted while
        // waiting is replayed.
        let _ = self.resume_pane_after_forward(pane_id, reply, run_generation);
    }

    fn effective_host_terminal_theme_mode(&self) -> HostTerminalThemeMode {
        self.host_terminal_theme_mode.unwrap_or_else(|| {
            match detect_theme_hue(self.style.colors.text_unselected.background) {
                ThemeHue::Dark => HostTerminalThemeMode::Dark,
                ThemeHue::Light => HostTerminalThemeMode::Light,
            }
        })
    }

    /// Dispatch a forward to the client and mark the slot as in-flight.
    /// Spawns a one-shot timeout task on the global tokio runtime that
    /// synthesizes an empty reply for `token` after
    /// `SERVER_FORWARD_TIMEOUT_MS`. The handler's token-equality guard
    /// makes the timeout a no-op if a real reply arrived first, so no
    /// explicit cancellation is needed.
    fn dispatch_forward(
        &mut self,
        token: u32,
        pane_id: PaneId,
        query: crate::host_query::HostQuery,
        run_generation: Option<u64>,
    ) {
        let query_bytes = query.to_query_bytes();
        self.pending_forwarded_queries.insert(
            token,
            PendingForwardEntry {
                pane_id,
                query,
                run_generation,
            },
        );
        self.forward_in_flight_token = Some(token);
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::ForwardQueryToHost(
                token,
                query_bytes,
                false,
            ));
        let senders = self.bus.senders.clone();
        crate::global_async_runtime::get_tokio_runtime().spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(SERVER_FORWARD_TIMEOUT_MS)).await;
            let _ = senders.send_to_screen(ScreenInstruction::ForwardedReplyFromHost {
                token,
                reply_bytes: Vec::new(),
            });
        });
    }

    /// Handle a host-reply observed by the client for token `token`.
    /// Writes the bytes to the originating pane's pty (if still present)
    /// and releases the in-flight slot so the next queued forward can
    /// dispatch.
    ///
    /// An empty `reply_bytes` is treated as "nobody answered" — either
    /// because no client was attached to forward the query, or the
    /// chosen client's host timed out. In that case we try to answer
    /// from Zellij's cached view of the host (pixel dims, bg/fg,
    /// palette) so the pane still gets a well-formed reply instead of
    /// zero bytes. If the cache has nothing relevant either, the pane
    /// receives an empty write and the app decides what to do.
    pub fn handle_forwarded_reply_from_host(
        &mut self,
        token: u32,
        reply_bytes: Vec<u8>,
    ) -> Result<()> {
        self.handle_forwarded_reply_from_host_with(token, reply_bytes, true)
    }

    fn handle_forwarded_reply_from_host_with(
        &mut self,
        token: u32,
        reply_bytes: Vec<u8>,
        deliver: bool,
    ) -> Result<()> {
        if self.clipboard_forward_in_flight_token == Some(token) {
            return self.handle_clipboard_reply(token, reply_bytes);
        }
        if self.pending_clipboard_forwards.contains_key(&token) {
            log::debug!(
                "Dropping stale clipboard reply (token={}, len={} bytes)",
                token,
                reply_bytes.len(),
            );
            return Ok(());
        }
        // Stale-reply guard. Both the real `ForwardedReplyFromHost`
        // path and the server-side timeout path land here. If a real
        // reply landed first (releasing the slot AND dispatching the
        // next queued forward), the late timeout's empty reply for the
        // already-cleared token must be a no-op — releasing the slot
        // again would clobber the new in-flight forward. The same
        // logic also rejects duplicate replies and replies for tokens
        // belonging to a previously-closed pane.
        if self.forward_in_flight_token != Some(token) {
            log::debug!(
                "Dropping stale forwarded reply (token={}, in-flight={:?}, len={} bytes)",
                token,
                self.forward_in_flight_token,
                reply_bytes.len(),
            );
            return Ok(());
        }
        let mut resume_result = Ok(());
        if let Some(entry) = self.pending_forwarded_queries.remove(&token) {
            let PendingForwardEntry {
                pane_id,
                query,
                run_generation,
            } = entry;
            match pane_id {
                PaneId::Terminal(_) => {
                    if deliver {
                        let payload = if reply_bytes.is_empty() {
                            self.synthesize_cached_reply(&query)
                        } else {
                            reply_bytes
                        };
                        // Route via Tab so the reply lands on the pane in
                        // the correct stream position and any PTY input
                        // the app emitted while waiting is replayed.
                        resume_result =
                            self.resume_pane_after_forward(pane_id, payload, run_generation);
                    }
                },
                PaneId::Plugin(_) => {
                    // Plugin panes do not issue whitelisted host queries;
                    // if we reach here the mapping was populated
                    // erroneously. Drop the reply.
                    log::warn!(
                        "Discarding host reply for plugin pane (token={}); plugins do not forward CSI/OSC queries",
                        token
                    );
                },
            }
        }
        // Release the slot and dispatch the next queued forward, if any.
        self.forward_in_flight_token = None;
        if let Some(next) = self.forward_queue.pop_front() {
            self.dispatch_forward(next.token, next.pane_id, next.query, next.run_generation);
        }
        resume_result
    }

    /// Stop waiting for the host to answer the query `pane_id` is paused
    /// on, exactly as if the server-side timeout had fired: the pane gets
    /// the cache-synthesized (or empty) reply and processes the output it
    /// buffered meanwhile. A reply that arrives later is dropped as stale
    /// by the token guard. Returns `false` if no forward for the pane is
    /// registered yet (its `ForwardHostQuery` is still in the queue).
    pub fn stop_waiting_for_forward_reply(&mut self, pane_id: PaneId) -> Result<bool> {
        self.stop_waiting_for_forward_reply_with(pane_id, true)
    }

    fn stop_waiting_for_forward_reply_with(
        &mut self,
        pane_id: PaneId,
        deliver: bool,
    ) -> Result<bool> {
        let in_flight_token = self
            .forward_in_flight_token
            .into_iter()
            .chain(self.clipboard_forward_in_flight_token)
            .find(|token| {
                [
                    &self.pending_forwarded_queries,
                    &self.pending_clipboard_forwards,
                ]
                .iter()
                .any(|entries| entries.get(token).map(|e| e.pane_id) == Some(pane_id))
            });
        if let Some(token) = in_flight_token {
            if self.clipboard_forward_in_flight_token == Some(token) {
                // The client still has its window open for this query and
                // would attribute the host's late answer to whichever
                // clipboard query it opens next. Resume the pane but keep
                // the slot until the client's reply or timeout for this
                // token arrives; that reply then finds no entry and is
                // dropped, and only then does the next query dispatch.
                if let Some(entry) = self.pending_clipboard_forwards.remove(&token) {
                    if deliver {
                        self.resume_pane_after_forward(
                            pane_id,
                            entry.query.empty_reply_bytes(),
                            entry.run_generation,
                        )?;
                    }
                    return Ok(true);
                }
            }
            self.handle_forwarded_reply_from_host_with(token, Vec::new(), deliver)?;
            return Ok(true);
        }
        // The forward may still be queued behind another pane's.
        if let Some(index) = self.forward_queue.iter().position(|f| f.pane_id == pane_id) {
            if let Some(queued) = self.forward_queue.remove(index) {
                if deliver {
                    let payload = self.synthesize_cached_reply(&queued.query);
                    self.resume_pane_after_forward(pane_id, payload, queued.run_generation)?;
                }
                return Ok(true);
            }
        }
        if let Some(index) = self
            .clipboard_forward_queue
            .iter()
            .position(|f| f.pane_id == pane_id)
        {
            if let Some(queued) = self.clipboard_forward_queue.remove(index) {
                if deliver {
                    self.resume_pane_after_forward(
                        pane_id,
                        queued.query.empty_reply_bytes(),
                        queued.run_generation,
                    )?;
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Settle any queued or in-flight host query for `pane_id` so a
    /// replaced, closed, or reset pane cannot hold the global forward
    /// slot until an unrelated reply or timeout arrives.
    fn cancel_forward_for_pane(&mut self, pane_id: PaneId) {
        loop {
            match self.stop_waiting_for_forward_reply_with(pane_id, false) {
                Ok(true) => continue,
                Ok(false) => break,
                Err(error) => {
                    log::error!(
                        "failed to settle a forwarded query for closed or replaced pane {:?}: \
                         {error:#}",
                        pane_id
                    );
                    break;
                },
            }
        }
    }

    /// Settle a pane's forwarded query while keeping the pane usable.
    fn settle_forward_for_pane(&mut self, pane_id: PaneId) {
        loop {
            match self.stop_waiting_for_forward_reply_with(pane_id, true) {
                Ok(true) => continue,
                Ok(false) => break,
                Err(error) => {
                    log::error!(
                        "failed to settle a forwarded query for pane {:?}: {error:#}",
                        pane_id
                    );
                    break;
                },
            }
        }
    }

    /// Whether `pane_id` still has a query belonging to an older run. An
    /// unstamped query is kept: it was emitted before the first run was
    /// announced and belongs to that run.
    fn forward_is_from_another_run(&self, pane_id: PaneId, generation: u64) -> bool {
        let stale_entry = |entry: &PendingForwardEntry| {
            entry.pane_id == pane_id && entry.run_generation != Some(generation)
        };
        let stale_queued = |pending: &PendingForward| {
            pending.pane_id == pane_id && pending.run_generation != Some(generation)
        };
        self.pending_forwarded_queries
            .values()
            .any(|entry| stale_entry(entry))
            || self
                .pending_clipboard_forwards
                .values()
                .any(|entry| stale_entry(entry))
            || self.forward_queue.iter().any(|entry| stale_queued(entry))
            || self
                .clipboard_forward_queue
                .iter()
                .any(|entry| stale_queued(entry))
    }

    /// A request that was issued before the first run was announced belongs
    /// to that run. Stamp it so a later replacement can identify it as stale.
    fn stamp_unstamped_forwards_for_pane(&mut self, pane_id: PaneId, generation: u64) {
        for entry in self
            .pending_forwarded_queries
            .values_mut()
            .chain(self.pending_clipboard_forwards.values_mut())
        {
            if entry.pane_id == pane_id && entry.run_generation.is_none() {
                entry.run_generation = Some(generation);
            }
        }
        for entry in self
            .forward_queue
            .iter_mut()
            .chain(self.clipboard_forward_queue.iter_mut())
        {
            if entry.pane_id == pane_id && entry.run_generation.is_none() {
                entry.run_generation = Some(generation);
            }
        }
    }

    /// Deliver a forwarded reply (or cache-fallback synthesis, or a
    /// locally-answered query payload) to the originating pane via
    /// the owning Tab. The Tab handler writes the bytes to PTY and
    /// then re-feeds any PTY input that was buffered while the pane
    /// was forward-paused, preserving query/reply ordering.
    pub fn resume_pane_after_forward(
        &mut self,
        pane_id: PaneId,
        reply_bytes: Vec<u8>,
        run_generation: Option<u64>,
    ) -> Result<()> {
        let terminal_id = match pane_id {
            PaneId::Terminal(id) => id,
            PaneId::Plugin(_) => {
                // Plugin panes do not forward queries — dropping is
                // the correct behaviour matching the existing
                // forwarding path's plugin-pane guard.
                return Ok(());
            },
        };
        if let Some(generation) = run_generation {
            if !run_generation_matches(&self.terminal_runs, terminal_id, generation) {
                log::debug!(
                    "Discarding forwarded reply for stale run {generation} in terminal {terminal_id}"
                );
                return Ok(());
            }
        }
        let mut found = false;
        for tab in self.tabs.values_mut() {
            if tab.has_pane_with_pid(&pane_id) {
                tab.resume_pane_after_forward(terminal_id, reply_bytes.clone(), run_generation)
                    .with_context(|| {
                        format!("failed to resume pane {pane_id:?} after a forwarded reply")
                    })?;
                found = true;
                break;
            }
        }
        if !found {
            // Unit tests construct a Screen without tabs to exercise the
            // token machinery directly. Production forwarding always
            // originates from a pane that belongs to a tab, so a missing
            // pane means it was closed and the reply must be discarded.
            #[cfg(test)]
            if self.tabs.is_empty() {
                let _ = self
                    .bus
                    .senders
                    .send_to_pty_writer(PtyWriteInstruction::Write(
                        AdmittedWrite::new(reply_bytes, terminal_id, None, None)
                            .with_run_generation(run_generation),
                    ));
                return Ok(());
            }
            log::debug!(
                "ResumePaneAfterForward: pane {:?} no longer exists; discarding reply",
                pane_id
            );
        }
        Ok(())
    }

    pub fn handle_nested_session_message_from_pane(
        &mut self,
        pane_id: PaneId,
        message: NestedSessionMessage,
    ) {
        match message {
            NestedSessionMessage::Announce {
                session_name,
                capabilities,
            } => {
                self.handle_nested_guest_announce(pane_id, session_name, capabilities);
            },
            NestedSessionMessage::Pong => {
                self.nested_guest_tracker.on_pong(pane_id, Instant::now());
                log::debug!("nested session guest in pane {:?} ponged", pane_id);
            },
            NestedSessionMessage::Bye => {
                log::info!(
                    "nested session guest in pane {:?} sent bye, clearing guest flag",
                    pane_id
                );
                self.clear_nested_guest(pane_id);
            },
            NestedSessionMessage::FocusHost { direction } => {
                let clients_focused_on_pane = self.clients_with_pane_focused(pane_id);
                match direction {
                    None => {
                        self.unset_nested_fullscreen_if_active(pane_id);
                        for client_id in clients_focused_on_pane {
                            self.nested_guest_choices
                                .insert((client_id, pane_id), NestedGuestChoice::Dismissed);
                            self.sync_guest_choice_indicator(client_id, pane_id);
                            self.set_client_dimmed(client_id, false, None);
                            let _ = self.bus.senders.send_to_server(
                                ServerInstruction::KeyPassthroughChanged(
                                    client_id, pane_id, pane_id, false, None, true,
                                ),
                            );
                        }
                        self.report_upward();
                        let _ = self.render(None);
                    },
                    Some(direction) => {
                        for client_id in clients_focused_on_pane {
                            let new_pane_id = self
                                .tabs
                                .values_mut()
                                .find(|tab| tab.has_pane_with_pid(&pane_id))
                                .and_then(|tab| {
                                    tab.focus_pane_adjacent_to(pane_id, direction, client_id)
                                });
                            match new_pane_id {
                                Some(new_pane_id) => {
                                    self.report_key_passthrough_state_with_direction(
                                        client_id,
                                        pane_id,
                                        new_pane_id,
                                        Some(direction),
                                    );
                                    let _ = self.render(None);
                                    let _ = self.log_and_report_session_state();
                                },
                                None => {
                                    self.bubble_focus_to_host(client_id, direction);
                                },
                            }
                        }
                    },
                }
            },
            NestedSessionMessage::ShortcutUpdate { ascend_keys, .. } => {
                if !self.nested_guest_tracker.is_tracked(pane_id) {
                    log::debug!(
                        "ignoring nested shortcut update from non-live guest pane {:?}",
                        pane_id
                    );
                    return;
                }
                self.guest_ascend_keys.insert(pane_id, ascend_keys);
                self.refresh_nested_ascend_keys_for_pane(pane_id);
            },
            NestedSessionMessage::GuestModeUpdate {
                mode,
                base_mode,
                session_path,
                keybinds_generation,
            } => {
                if !self.nested_guest_tracker.is_tracked(pane_id) {
                    log::debug!(
                        "ignoring nested mode update from non-live guest pane {:?}",
                        pane_id
                    );
                    return;
                }
                let report = GuestModeReport {
                    mode,
                    base_mode,
                    session_path,
                    keybinds_generation,
                };
                self.guest_last_mode.insert(pane_id, report.clone());
                let _ = self
                    .bus
                    .senders
                    .send_to_plugin(PluginInstruction::Update(vec![(
                        None,
                        None,
                        Event::NestedSessionModeUpdate {
                            pane_id: pane_id.into(),
                            session_path: report.session_path,
                            mode: report.mode,
                            base_mode: report.base_mode,
                            keybinds_generation: report.keybinds_generation,
                        },
                    )]));
                self.report_upward();
            },
            NestedSessionMessage::GuestKeybindsReply { request_id, result } => {
                let belongs_to_pane = self
                    .pending_keybinds_requests
                    .get(&request_id)
                    .map(|pending| pending.pane_id == pane_id)
                    .unwrap_or(false);
                if !belongs_to_pane {
                    log::debug!(
                        "dropping nested keybinding reply {} from pane {:?} with no matching request",
                        request_id,
                        pane_id
                    );
                    return;
                }
                if let Some(pending) = self.pending_keybinds_requests.remove(&request_id) {
                    self.deliver_keybinds_reply(pending, result);
                }
            },
            NestedSessionMessage::ToggleHostFullscreen { fullscreen } => {
                if !self.nested_guest_tracker.is_tracked(pane_id) {
                    log::debug!(
                        "ignoring nested fullscreen request from non-live guest pane {:?}",
                        pane_id
                    );
                    return;
                }
                self.apply_nested_guest_fullscreen(pane_id, fullscreen);
                if let Some(client_id) = self.nested_via_client_id {
                    let payload = nested_session::encode_payload(
                        &NestedSessionMessage::ToggleHostFullscreen { fullscreen },
                    );
                    let _ = self.bus.senders.send_to_server(
                        ServerInstruction::EmitNestedSessionFrameToClient(client_id, payload),
                    );
                }
                let _ = self.render(None);
                let _ = self.log_and_report_session_state();
            },
            other => {
                log::debug!(
                    "dropping unsupported nested session message from pane {:?}: {:?}",
                    pane_id,
                    other
                );
            },
        }
    }

    pub fn get_nested_session_keybinds(&mut self, pane_id: PaneId, reply_to: KeybindsReplyTo) {
        let now = Instant::now();
        self.pending_keybinds_requests
            .retain(|_, pending| pending.deadline > now);
        let terminal_id = match pane_id {
            PaneId::Terminal(terminal_id) => terminal_id,
            PaneId::Plugin(_) => {
                return self.answer_keybinds_request(
                    reply_to,
                    pane_id,
                    Err(NestedSessionKeybindsError::NotANestedSession),
                );
            },
        };
        if self.nested_guest_tracker.is_dormant(pane_id) {
            return self.answer_keybinds_request(
                reply_to,
                pane_id,
                Err(NestedSessionKeybindsError::GuestUnresponsive),
            );
        }
        if !self.nested_guest_tracker.is_tracked(pane_id) {
            return self.answer_keybinds_request(
                reply_to,
                pane_id,
                Err(NestedSessionKeybindsError::NotANestedSession),
            );
        }
        let guest_supports_hint_reporting = self
            .guest_capabilities
            .get(&pane_id)
            .map(|capabilities| capabilities.contains(&NestedSessionCapability::HintReporting))
            .unwrap_or(false);
        if !guest_supports_hint_reporting {
            return self.answer_keybinds_request(
                reply_to,
                pane_id,
                Err(NestedSessionKeybindsError::NotSupported),
            );
        }
        self.next_keybinds_request_id = self.next_keybinds_request_id.wrapping_add(1);
        let request_id = self.next_keybinds_request_id;
        self.pending_keybinds_requests.insert(
            request_id,
            PendingKeybindsRequest {
                pane_id,
                reply_to,
                deadline: now + nested_session::KEYBINDS_REQUEST_TIMEOUT,
            },
        );
        let _ = self
            .bus
            .senders
            .send_to_pty_writer(PtyWriteInstruction::Write(AdmittedWrite::new(
                nested_session::encode_frame(&NestedSessionMessage::RequestGuestKeybinds {
                    request_id,
                }),
                terminal_id,
                None,
                None,
            )));
    }

    fn answer_keybinds_request(
        &mut self,
        reply_to: KeybindsReplyTo,
        pane_id: PaneId,
        result: NestedSessionKeybindsResponse,
    ) {
        self.deliver_keybinds_reply(
            PendingKeybindsRequest {
                pane_id,
                reply_to,
                deadline: Instant::now(),
            },
            result,
        );
    }

    fn deliver_keybinds_reply(
        &mut self,
        pending: PendingKeybindsRequest,
        result: NestedSessionKeybindsResponse,
    ) {
        match pending.reply_to {
            KeybindsReplyTo::Plugin(response_channel) => {
                let _ = response_channel.send(result);
            },
            KeybindsReplyTo::Host {
                client_id,
                request_id,
            } => {
                let relayed_from_current_source =
                    self.refresh_upward_source() == Some(pending.pane_id);
                let result = result.map(|mut nested_session_keybinds| {
                    nested_session_keybinds
                        .session_path
                        .insert(0, self.session_name.clone());
                    nested_session_keybinds.keybinds_generation = if relayed_from_current_source {
                        self.upward_generation
                    } else {
                        0
                    };
                    nested_session_keybinds
                });
                self.send_keybinds_reply_to_host(client_id, request_id, result);
            },
        }
    }

    fn send_keybinds_reply_to_host(
        &mut self,
        client_id: ClientId,
        request_id: u64,
        result: NestedSessionKeybindsResponse,
    ) {
        if self.nested_via_client_id != Some(client_id) {
            return;
        }
        let payload = nested_session::encode_keybinds_reply_payload(request_id, result);
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::EmitNestedSessionFrameToClient(
                client_id, payload,
            ));
    }

    fn fail_pending_keybinds_requests_for_pane(
        &mut self,
        pane_id: PaneId,
        error: NestedSessionKeybindsError,
    ) {
        let request_ids: Vec<u64> = self
            .pending_keybinds_requests
            .iter()
            .filter(|(_, pending)| pending.pane_id == pane_id)
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in request_ids {
            if let Some(pending) = self.pending_keybinds_requests.remove(&request_id) {
                self.deliver_keybinds_reply(pending, Err(error));
            }
        }
    }

    fn notify_plugins_nested_session_ended(
        &mut self,
        pane_id: PaneId,
        reason: NestedSessionEndReason,
    ) {
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::Update(vec![(
                None,
                None,
                Event::NestedSessionEnded {
                    pane_id: pane_id.into(),
                    reason,
                },
            )]));
    }

    fn answer_keybinds_request_from_host(&mut self, client_id: ClientId, request_id: u64) {
        if !self
            .host_capabilities
            .contains(&NestedSessionCapability::HintReporting)
        {
            return;
        }
        match self.refresh_upward_source() {
            Some(guest_pane_id) => {
                self.get_nested_session_keybinds(
                    guest_pane_id,
                    KeybindsReplyTo::Host {
                        client_id,
                        request_id,
                    },
                );
            },
            None => {
                let (mode, base_mode) = self.own_mode_for_host(client_id);
                let result = Ok(NestedSessionKeybinds {
                    session_path: vec![self.session_name.clone()],
                    mode,
                    base_mode,
                    keybinds: self.keybinds_for_client(client_id),
                    keybinds_generation: self.upward_generation,
                });
                self.send_keybinds_reply_to_host(client_id, request_id, result);
            },
        }
    }

    fn hold_keybinds_request_until_acknowledged(&mut self, client_id: ClientId, request_id: u64) {
        let held = self.held_keybinds_requests.entry(client_id).or_default();
        held.push_back(request_id);
        while held.len() > nested_session::MAX_HELD_KEYBINDS_REQUESTS {
            held.pop_front();
        }
    }

    fn release_held_keybinds_requests(&mut self, acknowledged_client_id: ClientId) {
        let held = self
            .held_keybinds_requests
            .remove(&acknowledged_client_id)
            .unwrap_or_default();
        self.held_keybinds_requests.clear();
        for request_id in held {
            self.answer_keybinds_request_from_host(acknowledged_client_id, request_id);
        }
    }

    fn upward_source_pane(&self) -> Option<PaneId> {
        let client_id = self.nested_via_client_id?;
        let active_pane_id = self.get_active_pane_id(&client_id)?;
        if self.should_route_keys_to_pane(client_id, active_pane_id)
            && self.guest_last_mode.contains_key(&active_pane_id)
        {
            Some(active_pane_id)
        } else {
            None
        }
    }

    fn own_mode_for_host(&self, client_id: ClientId) -> (InputMode, Option<InputMode>) {
        let (mode, base_mode) = self.current_mode_for_client(client_id);
        let base_mode = base_mode
            .or(self.default_mode_info.base_mode)
            .unwrap_or(self.default_mode_info.mode);
        (mode, Some(base_mode))
    }

    fn refresh_upward_source(&mut self) -> Option<PaneId> {
        self.current_upward_report()
            .map(|(source, _)| source)
            .flatten()
    }

    fn current_upward_report(&mut self) -> Option<(Option<PaneId>, GuestModeReport)> {
        let client_id = self.nested_via_client_id?;
        let source = self.upward_source_pane();
        let (mode, base_mode, inner_path, inner_generation) =
            match source.and_then(|pane_id| self.guest_last_mode.get(&pane_id)) {
                Some(guest_report) => (
                    guest_report.mode,
                    guest_report.base_mode,
                    guest_report.session_path.clone(),
                    guest_report.keybinds_generation,
                ),
                None => {
                    let (mode, base_mode) = self.own_mode_for_host(client_id);
                    (mode, base_mode, vec![], self.own_keybinds_generation)
                },
            };
        let identity = (source, inner_path.clone(), inner_generation);
        if self.upward_identity.as_ref() != Some(&identity) {
            self.upward_identity = Some(identity);
            self.upward_generation = self.upward_generation.wrapping_add(1);
        }
        let mut session_path = vec![self.session_name.clone()];
        session_path.extend(inner_path);
        Some((
            source,
            GuestModeReport {
                mode,
                base_mode,
                session_path,
                keybinds_generation: self.upward_generation,
            },
        ))
    }

    fn report_upward(&mut self) {
        let Some(client_id) = self.nested_via_client_id else {
            return;
        };
        if !self
            .host_capabilities
            .contains(&NestedSessionCapability::HintReporting)
        {
            return;
        }
        let Some((_, report)) = self.current_upward_report() else {
            return;
        };
        if self.last_reported_upward.as_ref() == Some(&report) {
            return;
        }
        self.last_reported_upward = Some(report.clone());
        let payload = nested_session::encode_payload(&NestedSessionMessage::GuestModeUpdate {
            mode: report.mode,
            base_mode: report.base_mode,
            session_path: report.session_path,
            keybinds_generation: report.keybinds_generation,
        });
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::EmitNestedSessionFrameToClient(
                client_id, payload,
            ));
    }

    fn handle_nested_guest_announce(
        &mut self,
        pane_id: PaneId,
        guest_session_name: String,
        guest_capabilities: Vec<NestedSessionCapability>,
    ) {
        use crate::nested_guest::AnnounceKind;
        let terminal_id = match pane_id {
            PaneId::Terminal(terminal_id) => terminal_id,
            PaneId::Plugin(_) => return,
        };
        let announce_kind = self
            .nested_guest_tracker
            .on_announce(pane_id, Instant::now());
        let is_fresh = announce_kind == AnnounceKind::New;
        if is_fresh {
            self.nested_guest_choices
                .retain(|(_, choice_pane_id), _| *choice_pane_id != pane_id);
            self.guest_last_mode.remove(&pane_id);
        }
        let connected_client_ids: Vec<ClientId> =
            self.connected_clients.borrow().keys().copied().collect();
        let guest_modal_shortcuts = self.guest_modal_shortcuts();
        let owning_tab = self
            .tabs
            .values_mut()
            .find(|tab| tab.has_pane_with_pid(&pane_id));
        match owning_tab {
            Some(tab) => {
                tab.set_pane_is_nested_guest(pane_id, true);
                tab.set_guest_session_name_on_pane(pane_id, Some(guest_session_name.clone()));
                tab.set_guest_modal_shortcuts_on_pane(pane_id, guest_modal_shortcuts);
                if is_fresh {
                    tab.clear_all_guest_choice_indicators_on_pane(pane_id);
                    if self.nested_session_handling == NestedSessionHandling::Ask {
                        tab.set_guest_modal_on_pane(pane_id, &connected_client_ids);
                    }
                }
            },
            None => {
                self.nested_guest_tracker.remove(pane_id);
                return;
            },
        }
        self.guest_capabilities.insert(pane_id, guest_capabilities);
        let mut ancestry = self.nested_ancestry.clone();
        ancestry.push(self.session_name.clone());
        let announce_ack = NestedSessionMessage::AnnounceAck {
            ancestry,
            capabilities: vec![
                NestedSessionCapability::NestedControl,
                NestedSessionCapability::HintReporting,
            ],
            descend_keys: self.own_descend_shortcut(),
        };
        let _ = self
            .bus
            .senders
            .send_to_pty_writer(PtyWriteInstruction::Write(AdmittedWrite::new(
                nested_session::encode_frame(&announce_ack),
                terminal_id,
                None,
                None,
            )));
        let _ = self
            .bus
            .senders
            .send_to_background_jobs(BackgroundJob::StartNestedGuestPing(pane_id));
        if is_fresh {
            self.auto_apply_nested_session_handling(pane_id, &connected_client_ids);
        } else {
            self.reported_guest_fullscreen.remove(&pane_id);
            self.revive_nested_guest(pane_id);
            self.tell_reannounced_guest_it_has_focus(pane_id, terminal_id);
        }
        let _ = self.render(None);
        if announce_kind != AnnounceKind::Refresh {
            let _ = self.log_and_report_session_state();
        }
        log::info!(
            "nested session handshake ({:?}): guest session {:?} announced in pane {:?}, sent announce_ack",
            announce_kind,
            guest_session_name,
            pane_id
        );
    }

    fn suspend_nested_guest(&mut self, pane_id: PaneId) {
        self.guest_last_mode.remove(&pane_id);
        self.fail_pending_keybinds_requests_for_pane(
            pane_id,
            NestedSessionKeybindsError::GuestUnresponsive,
        );
        self.notify_plugins_nested_session_ended(pane_id, NestedSessionEndReason::Unresponsive);
        let _ = self
            .bus
            .senders
            .send_to_background_jobs(BackgroundJob::StopNestedGuestPing(pane_id));
        self.unset_nested_fullscreen_if_active(pane_id);
        self.reported_guest_fullscreen.remove(&pane_id);
        let affected_clients: Vec<ClientId> = self
            .clients_with_pane_focused(pane_id)
            .into_iter()
            .chain(self.dimmed_clients.iter().copied())
            .collect();
        for tab in self.tabs.values_mut() {
            if tab.has_pane_with_pid(&pane_id) {
                tab.clear_all_guest_modals_on_pane(pane_id);
                break;
            }
        }
        for client_id in affected_clients {
            self.set_client_dimmed(client_id, false, None);
            let _ = self
                .bus
                .senders
                .send_to_server(ServerInstruction::KeyPassthroughChanged(
                    client_id, pane_id, pane_id, false, None, false,
                ));
        }
        self.report_upward();
        let _ = self.log_and_report_session_state();
    }

    fn tell_reannounced_guest_it_has_focus(&self, pane_id: PaneId, terminal_id: u32) {
        let client_ids: Vec<ClientId> = self.connected_clients.borrow().keys().copied().collect();
        let controlled = client_ids.into_iter().any(|client_id| {
            self.get_active_pane_id(&client_id) == Some(pane_id)
                && self.should_route_keys_to_pane(client_id, pane_id)
        });
        if controlled {
            let _ = self
                .bus
                .senders
                .send_to_pty_writer(PtyWriteInstruction::Write(AdmittedWrite::new(
                    nested_session::encode_frame(&NestedSessionMessage::FocusGained {
                        from_direction: None,
                    }),
                    terminal_id,
                    None,
                    None,
                )));
        }
    }

    fn revive_nested_guest(&mut self, pane_id: PaneId) {
        self.broadcast_ancestry_update_to_guests();
        self.sync_nested_guest_fullscreen_state();
        let client_ids: Vec<ClientId> = self.connected_clients.borrow().keys().copied().collect();
        for client_id in client_ids {
            self.sync_guest_choice_indicator(client_id, pane_id);
            if self.get_active_pane_id(&client_id) == Some(pane_id) {
                self.report_key_passthrough_state(client_id, pane_id, pane_id);
            }
        }
    }

    fn detach_client(&self, client_id: ClientId) {
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::DetachSession(vec![client_id], None));
    }

    fn withdraw_close_prompt(&mut self, client_id: ClientId) -> bool {
        match self.close_prompts.remove(&client_id) {
            Some(request_id) => {
                let _ = self
                    .bus
                    .senders
                    .send_to_plugin(PluginInstruction::WithdrawPrompt(
                        PromptCaller::close_dialogue(client_id, request_id),
                    ));
                true
            },
            None => false,
        }
    }

    #[cfg(test)]
    pub fn has_close_prompt(&self, client_id: ClientId) -> bool {
        self.close_prompts.contains_key(&client_id)
    }

    fn quit_client(&self, client_id: ClientId) {
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::ClientExit(client_id, None));
    }

    fn other_clients(&self, client_id: ClientId) -> usize {
        let connected = self.connected_clients.borrow();
        connected
            .keys()
            .chain(self.watcher_clients.keys())
            .filter(|other| **other != client_id)
            .collect::<HashSet<_>>()
            .len()
    }

    fn end_session(&self) {
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::KillSession);
    }

    pub fn confirm_quit(&mut self, client_id: ClientId) {
        use zellij_utils::input::options::OnQuit;
        if self.withdraw_close_prompt(client_id)
            || self.watcher_clients.contains_key(&client_id)
            || self.get_active_tab(client_id).is_err()
        {
            self.quit_client(client_id);
            return;
        }
        match self.on_quit {
            OnQuit::AskQuit => self.open_close_prompt(client_id, CLOSE_QUIT),
            OnQuit::AskDetach => self.open_close_prompt(client_id, CLOSE_DETACH),
            OnQuit::Quit => self.end_session(),
            OnQuit::Detach => self.detach_client(client_id),
        }
    }

    fn open_close_prompt(&mut self, client_id: ClientId, preselected: &str) {
        self.next_close_prompt_id += 1;
        let request_id = self.next_close_prompt_id;
        self.close_prompts.insert(client_id, request_id);
        let request = close_prompt_request(&self.session_name, self.other_clients(client_id))
            .default(preselected);
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::PromptRequest {
                caller: PromptCaller::close_dialogue(client_id, request_id),
                owner_client_id: client_id,
                caller_pane_id: None,
                request,
            });
    }

    pub fn close_dialogue_answer(
        &mut self,
        client_id: ClientId,
        request_id: u64,
        result: zellij_utils::prompt::PromptResult,
    ) {
        if self.close_prompts.get(&client_id) != Some(&request_id) {
            return;
        }
        self.close_prompts.remove(&client_id);
        let (outcome, always) = close_prompt_outcome(&result);
        if always {
            self.remember_on_quit(client_id, outcome);
        }
        match outcome {
            CloseOutcome::Detach => self.detach_client(client_id),
            CloseOutcome::Quit => self.end_session(),
            CloseOutcome::Cancel => {},
        }
    }

    fn remember_on_quit(&mut self, client_id: ClientId, outcome: CloseOutcome) {
        use zellij_utils::input::options::OnQuit;
        let on_quit = match outcome {
            CloseOutcome::Detach => OnQuit::Detach,
            CloseOutcome::Quit => OnQuit::Quit,
            CloseOutcome::Cancel => return,
        };
        self.on_quit = on_quit;
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::Reconfigure {
                client_id,
                config: format!("on_quit \"{}\"", on_quit.as_str()),
                write_config_to_disk: true,
            });
    }

    fn handle_guest_modal_choice(
        &mut self,
        client_id: ClientId,
        pane_id: PaneId,
        outcome: GuestModalOutcome,
    ) {
        for tab in self.tabs.values_mut() {
            if tab.has_pane_with_pid(&pane_id) {
                tab.clear_guest_modal_on_pane(pane_id, client_id);
                break;
            }
        }
        match outcome {
            GuestModalOutcome::Descend => {
                self.nested_guest_choices
                    .insert((client_id, pane_id), NestedGuestChoice::Descend);
                self.sync_guest_choice_indicator(client_id, pane_id);
                if self.get_active_pane_id(&client_id) == Some(pane_id) {
                    self.report_key_passthrough_state(client_id, pane_id, pane_id);
                }
                let _ = self.render(None);
                let _ = self.log_and_report_session_state();
            },
            GuestModalOutcome::Zoom => {
                self.nested_guest_choices
                    .insert((client_id, pane_id), NestedGuestChoice::Zoom);
                self.sync_guest_choice_indicator(client_id, pane_id);
                if self.get_active_pane_id(&client_id) == Some(pane_id) {
                    self.report_key_passthrough_state(client_id, pane_id, pane_id);
                }
                self.apply_nested_guest_fullscreen(pane_id, true);
                self.sync_nested_guest_fullscreen_state();
                if let Some(via_client_id) = self.nested_via_client_id {
                    let payload = nested_session::encode_payload(
                        &NestedSessionMessage::ToggleHostFullscreen { fullscreen: true },
                    );
                    let _ = self.bus.senders.send_to_server(
                        ServerInstruction::EmitNestedSessionFrameToClient(via_client_id, payload),
                    );
                }
                let _ = self.render(None);
                let _ = self.log_and_report_session_state();
            },
        }
    }

    fn record_nested_guest_choice_for_client(
        &mut self,
        client_id: ClientId,
        pane_id: PaneId,
        choice: NestedGuestChoice,
    ) {
        for tab in self.tabs.values_mut() {
            if tab.has_pane_with_pid(&pane_id) {
                tab.clear_guest_modal_on_pane(pane_id, client_id);
                break;
            }
        }
        self.nested_guest_choices
            .insert((client_id, pane_id), choice);
        self.sync_guest_choice_indicator(client_id, pane_id);
        if self.get_active_pane_id(&client_id) == Some(pane_id) {
            self.report_key_passthrough_state(client_id, pane_id, pane_id);
        }
    }

    fn auto_apply_nested_session_handling(&mut self, pane_id: PaneId, client_ids: &[ClientId]) {
        match self.nested_session_handling {
            NestedSessionHandling::Descend => {
                for client_id in client_ids {
                    self.record_nested_guest_choice_for_client(
                        *client_id,
                        pane_id,
                        NestedGuestChoice::Descend,
                    );
                }
            },
            NestedSessionHandling::Fullscreen => {
                for client_id in client_ids {
                    self.record_nested_guest_choice_for_client(
                        *client_id,
                        pane_id,
                        NestedGuestChoice::Zoom,
                    );
                }
                self.apply_nested_guest_fullscreen(pane_id, true);
                self.sync_nested_guest_fullscreen_state();
                if let Some(via_client_id) = self.nested_via_client_id {
                    let payload = nested_session::encode_payload(
                        &NestedSessionMessage::ToggleHostFullscreen { fullscreen: true },
                    );
                    let _ = self.bus.senders.send_to_server(
                        ServerInstruction::EmitNestedSessionFrameToClient(via_client_id, payload),
                    );
                }
            },
            NestedSessionHandling::Ask | NestedSessionHandling::Never => {},
        }
    }

    fn focus_guest_session(&mut self, client_id: ClientId) {
        let focused_pane_id = match self.get_active_pane_id(&client_id) {
            Some(pane_id) => pane_id,
            None => return,
        };
        let is_live_guest = self.tabs.values().any(|tab| {
            tab.has_pane_with_pid(&focused_pane_id) && tab.is_pane_nested_guest(focused_pane_id)
        }) && self.nested_guest_tracker.is_tracked(focused_pane_id);
        if !is_live_guest {
            return;
        }
        self.nested_guest_choices
            .insert((client_id, focused_pane_id), NestedGuestChoice::Descend);
        for tab in self.tabs.values_mut() {
            if tab.has_pane_with_pid(&focused_pane_id) {
                tab.clear_guest_modal_on_pane(focused_pane_id, client_id);
                break;
            }
        }
        self.sync_guest_choice_indicator(client_id, focused_pane_id);
        self.report_key_passthrough_state(client_id, focused_pane_id, focused_pane_id);
        let _ = self.render(None);
        let _ = self.log_and_report_session_state();
    }

    pub fn handle_prompt_returned_in_pane(&mut self, pane_id: PaneId) {
        if !self.nested_guest_tracker.is_known(pane_id) {
            return;
        }
        log::info!(
            "shell prompt returned in pane {:?} while a nested session guest was still registered, treating the guest as gone",
            pane_id
        );
        self.clear_nested_guest(pane_id);
        for tab in self.tabs.values_mut() {
            if let Some(pane) = tab.get_pane_with_id_mut(pane_id) {
                pane.reset_input_modes_left_by_lost_guest();
                break;
            }
        }
    }

    pub fn clear_nested_guest(&mut self, pane_id: PaneId) {
        let was_nested_guest = self.nested_guest_tracker.is_known(pane_id);
        self.nested_guest_tracker.remove(pane_id);
        self.guest_ascend_keys.remove(&pane_id);
        self.guest_capabilities.remove(&pane_id);
        self.guest_last_mode.remove(&pane_id);
        self.fail_pending_keybinds_requests_for_pane(
            pane_id,
            NestedSessionKeybindsError::GuestGone,
        );
        if was_nested_guest {
            self.notify_plugins_nested_session_ended(pane_id, NestedSessionEndReason::Exited);
        }
        let _ = self
            .bus
            .senders
            .send_to_background_jobs(BackgroundJob::StopNestedGuestPing(pane_id));
        self.unset_nested_fullscreen_if_active(pane_id);
        self.reported_guest_fullscreen.remove(&pane_id);
        let mut affected_clients: Vec<ClientId> = self
            .nested_guest_choices
            .iter()
            .filter(|((_, choice_pane_id), choice)| {
                *choice_pane_id == pane_id && choice.enters_passthrough()
            })
            .map(|((choice_client_id, _), _)| *choice_client_id)
            .collect();
        self.nested_guest_choices
            .retain(|(_, choice_pane_id), _| *choice_pane_id != pane_id);
        for tab in self.tabs.values_mut() {
            if tab.has_pane_with_pid(&pane_id) {
                tab.set_pane_is_nested_guest(pane_id, false);
                tab.clear_all_guest_modals_on_pane(pane_id);
                tab.clear_all_guest_choice_indicators_on_pane(pane_id);
                break;
            }
        }

        for client_id in self.clients_with_pane_focused(pane_id) {
            if !affected_clients.contains(&client_id) {
                affected_clients.push(client_id);
            }
        }
        for client_id in affected_clients {
            self.set_client_dimmed(client_id, false, None);
            let _ = self
                .bus
                .senders
                .send_to_server(ServerInstruction::KeyPassthroughChanged(
                    client_id, pane_id, pane_id, false, None, false,
                ));
        }
        if was_nested_guest {
            self.report_upward();
            let _ = self.log_and_report_session_state();
        }
    }

    fn show_guest_modals_for_new_client(&mut self, client_id: ClientId) {
        let mut live_guest_panes = vec![];
        for tab in self.tabs.values() {
            for pane_id in tab.nested_guest_pane_ids() {
                if self.nested_guest_tracker.is_tracked(pane_id) {
                    live_guest_panes.push(pane_id);
                }
            }
        }
        for pane_id in live_guest_panes {
            if self
                .nested_guest_choices
                .contains_key(&(client_id, pane_id))
            {
                continue;
            }
            match self.nested_session_handling {
                NestedSessionHandling::Ask => {
                    for tab in self.tabs.values_mut() {
                        if tab.has_pane_with_pid(&pane_id) {
                            tab.set_guest_modal_on_pane(pane_id, &[client_id]);
                            break;
                        }
                    }
                },
                NestedSessionHandling::Descend => {
                    self.record_nested_guest_choice_for_client(
                        client_id,
                        pane_id,
                        NestedGuestChoice::Descend,
                    );
                },
                NestedSessionHandling::Fullscreen => {
                    self.record_nested_guest_choice_for_client(
                        client_id,
                        pane_id,
                        NestedGuestChoice::Zoom,
                    );
                },
                NestedSessionHandling::Never => {},
            }
        }
    }

    fn should_route_keys_to_pane(&self, client_id: ClientId, pane_id: PaneId) -> bool {
        for tab in self.tabs.values() {
            if tab.has_pane_with_pid(&pane_id) {
                let is_guest = tab.is_pane_nested_guest(pane_id);
                let is_tracked = self.nested_guest_tracker.is_tracked(pane_id);
                let has_descended = self
                    .nested_guest_choices
                    .get(&(client_id, pane_id))
                    .map(|choice| choice.enters_passthrough())
                    .unwrap_or(false);
                return is_guest && is_tracked && has_descended;
            }
        }
        false
    }

    fn downgrade_zoom_choice_to_descend(&mut self, pane_id: PaneId) {
        let mut affected_clients = vec![];
        for ((client_id, choice_pane_id), choice) in self.nested_guest_choices.iter_mut() {
            if *choice_pane_id == pane_id && *choice == NestedGuestChoice::Zoom {
                *choice = NestedGuestChoice::Descend;
                affected_clients.push(*client_id);
            }
        }
        for client_id in affected_clients {
            self.sync_guest_choice_indicator(client_id, pane_id);
        }
    }

    fn guest_choice_indicator_for(
        &self,
        client_id: ClientId,
        pane_id: PaneId,
    ) -> Option<GuestChoiceIndicator> {
        match self.nested_guest_choices.get(&(client_id, pane_id)) {
            Some(NestedGuestChoice::Descend) => Some(GuestChoiceIndicator::Descended),
            Some(NestedGuestChoice::Dismissed) => Some(GuestChoiceIndicator::Dismissed),
            Some(NestedGuestChoice::Zoom) | None => None,
        }
    }

    fn sync_guest_choice_indicator(&mut self, client_id: ClientId, pane_id: PaneId) {
        let indicator = self.guest_choice_indicator_for(client_id, pane_id);
        for tab in self.tabs.values_mut() {
            if tab.has_pane_with_pid(&pane_id) {
                tab.set_guest_choice_indicator_on_pane(pane_id, client_id, indicator);
                break;
            }
        }
    }

    fn report_key_passthrough_state(
        &mut self,
        client_id: ClientId,
        old_pane_id: PaneId,
        new_pane_id: PaneId,
    ) {
        self.report_key_passthrough_state_with_direction(client_id, old_pane_id, new_pane_id, None);
    }

    fn report_key_passthrough_state_with_direction(
        &mut self,
        client_id: ClientId,
        old_pane_id: PaneId,
        new_pane_id: PaneId,
        entered_from_direction: Option<Direction>,
    ) {
        let should_route = self.should_route_keys_to_pane(client_id, new_pane_id);
        let guest_pane_id = if should_route {
            Some(new_pane_id)
        } else {
            None
        };
        self.set_client_dimmed(client_id, should_route, guest_pane_id);
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::KeyPassthroughChanged(
                client_id,
                old_pane_id,
                new_pane_id,
                should_route,
                entered_from_direction,
                true,
            ));
        if self.nested_via_client_id == Some(client_id) {
            self.report_upward();
        }
    }

    fn set_client_dimmed(
        &mut self,
        client_id: ClientId,
        dimmed: bool,
        guest_pane_id: Option<PaneId>,
    ) {
        let changed = if dimmed {
            self.dimmed_clients.insert(client_id)
        } else {
            self.dimmed_clients.remove(&client_id)
        };
        let ascend_keys = if dimmed {
            guest_pane_id
                .and_then(|pane_id| self.guest_ascend_keys.get(&pane_id).cloned())
                .unwrap_or_default()
        } else {
            vec![]
        };
        let ascend_keys_changed = self
            .mode_info
            .get(&client_id)
            .map(|mode_info| mode_info.nested_ascend_keys != ascend_keys)
            .unwrap_or_else(|| !ascend_keys.is_empty());
        if !changed && !ascend_keys_changed {
            return;
        }
        self.ensure_client_keybinds(client_id);
        let mode_info = self
            .mode_info
            .entry(client_id)
            .or_insert_with(|| self.default_mode_info.clone());
        mode_info.session_dimmed = if dimmed { Some(true) } else { None };
        mode_info.nested_ascend_keys = ascend_keys;
        let mode_info = mode_info.clone();
        for tab in self.tabs.values_mut() {
            tab.change_mode_info(mode_info.clone(), client_id);
            tab.mark_active_pane_for_rerender(client_id);
            tab.set_client_dimmed(client_id, dimmed);
        }
        for tab in self.tabs.values_mut() {
            let _ = tab.update_input_modes();
        }
        let _ = self.render(None);
    }

    fn base_input_mode(&self) -> InputMode {
        self.default_mode_info.base_mode.unwrap_or_default()
    }

    fn own_ascend_shortcut(&self) -> Vec<KeyWithModifier> {
        shortcut_for_action(&self.default_keybinds, self.base_input_mode(), |action| {
            matches!(action, Action::FocusHostSession)
        })
        .unwrap_or_default()
    }

    fn own_descend_shortcut(&self) -> Vec<KeyWithModifier> {
        shortcut_for_action(&self.default_keybinds, self.base_input_mode(), |action| {
            matches!(action, Action::FocusGuestSession)
        })
        .unwrap_or_default()
    }

    fn own_host_zoom_shortcut(&self) -> Vec<KeyWithModifier> {
        shortcut_for_action(&self.default_keybinds, self.base_input_mode(), |action| {
            matches!(action, Action::ToggleHostFullscreen)
        })
        .unwrap_or_default()
    }

    fn guest_modal_shortcuts(&self) -> GuestModalShortcuts {
        GuestModalShortcuts {
            zoom: format_guest_modal_shortcut(&self.own_host_zoom_shortcut()),
            ascend: format_guest_modal_shortcut(&self.own_ascend_shortcut()),
            descend: format_guest_modal_shortcut(&self.own_descend_shortcut()),
        }
    }

    fn refresh_nested_ascend_keys_for_pane(&mut self, pane_id: PaneId) {
        let keys = self
            .guest_ascend_keys
            .get(&pane_id)
            .cloned()
            .unwrap_or_default();
        let dimmed_client_ids: Vec<ClientId> = self.dimmed_clients.iter().copied().collect();
        let mut clients_to_update: Vec<(ClientId, ModeInfo)> = vec![];
        for client_id in dimmed_client_ids {
            if self.get_active_pane_id(&client_id) != Some(pane_id) {
                continue;
            }
            if let Some(mode_info) = self.mode_info.get_mut(&client_id) {
                if mode_info.nested_ascend_keys != keys {
                    mode_info.nested_ascend_keys = keys.clone();
                    clients_to_update.push((client_id, mode_info.clone()));
                }
            }
        }
        if clients_to_update.is_empty() {
            return;
        }
        for (client_id, mode_info) in clients_to_update {
            for tab in self.tabs.values_mut() {
                tab.change_mode_info(mode_info.clone(), client_id);
            }
        }
        for tab in self.tabs.values_mut() {
            let _ = tab.update_input_modes();
        }
        let _ = self.render(None);
    }

    fn set_host_descended(&mut self, host_descended: bool) {
        if self.host_descended != host_descended {
            self.host_descended = host_descended;
            self.update_all_clients_nesting_mode_info();
        }
    }

    fn broadcast_nested_shortcuts(&mut self) {
        if let Some(client_id) = self.nested_via_client_id {
            let payload = nested_session::encode_payload(&NestedSessionMessage::ShortcutUpdate {
                ascend_keys: self.own_ascend_shortcut(),
                descend_keys: vec![],
            });
            let _ =
                self.bus
                    .senders
                    .send_to_server(ServerInstruction::EmitNestedSessionFrameToClient(
                        client_id, payload,
                    ));
        }
        let frame = nested_session::encode_frame(&NestedSessionMessage::ShortcutUpdate {
            ascend_keys: vec![],
            descend_keys: self.own_descend_shortcut(),
        });
        for terminal_id in self.nested_guest_terminal_ids() {
            let _ = self
                .bus
                .senders
                .send_to_pty_writer(PtyWriteInstruction::Write(AdmittedWrite::new(
                    frame.clone(),
                    terminal_id,
                    None,
                    None,
                )));
        }
    }

    fn update_all_clients_nesting_mode_info(&mut self) {
        let ancestry = self.nested_ancestry.clone();
        let host_fullscreen = if self.host_fullscreen {
            Some(true)
        } else {
            None
        };
        let session_ascended = if !ancestry.is_empty() && !self.host_descended {
            Some(true)
        } else {
            None
        };
        let descend_keys = self.host_descend_keys.clone();
        self.default_mode_info.session_ancestry = ancestry.clone();
        self.default_mode_info.host_fullscreen = host_fullscreen;
        self.default_mode_info.session_ascended = session_ascended;
        self.default_mode_info.nested_descend_keys = descend_keys.clone();
        let mut client_ids: Vec<ClientId> = self.mode_info.keys().copied().collect();
        for connected_client_id in self.connected_clients.borrow().keys() {
            if !client_ids.contains(connected_client_id) {
                client_ids.push(*connected_client_id);
            }
        }
        for client_id in client_ids {
            self.ensure_client_keybinds(client_id);
            let mode_info = self
                .mode_info
                .entry(client_id)
                .or_insert_with(|| self.default_mode_info.clone());
            mode_info.session_ancestry = ancestry.clone();
            mode_info.host_fullscreen = host_fullscreen;
            mode_info.session_ascended = session_ascended;
            mode_info.nested_descend_keys = descend_keys.clone();
            let mode_info = mode_info.clone();
            for tab in self.tabs.values_mut() {
                tab.change_mode_info(mode_info.clone(), client_id);
            }
        }
        for tab in self.tabs.values_mut() {
            let _ = tab.update_input_modes();
        }
        let _ = self.render(None);
    }

    fn nested_guest_terminal_ids(&self) -> Vec<u32> {
        let mut terminal_ids = vec![];
        for tab in self.tabs.values() {
            for pane_id in tab.nested_guest_pane_ids() {
                if let PaneId::Terminal(terminal_id) = pane_id {
                    if self.nested_guest_tracker.is_tracked(pane_id) {
                        terminal_ids.push(terminal_id);
                    }
                }
            }
        }
        terminal_ids
    }

    fn broadcast_ancestry_update_to_guests(&self) {
        let mut ancestry = self.nested_ancestry.clone();
        ancestry.push(self.session_name.clone());
        let message = NestedSessionMessage::AncestryUpdate { ancestry };
        let frame = nested_session::encode_frame(&message);
        for terminal_id in self.nested_guest_terminal_ids() {
            let _ = self
                .bus
                .senders
                .send_to_pty_writer(PtyWriteInstruction::Write(AdmittedWrite::new(
                    frame.clone(),
                    terminal_id,
                    None,
                    None,
                )));
        }
    }

    fn apply_nested_guest_fullscreen(&mut self, pane_id: PaneId, fullscreen: bool) {
        let mut actually_fullscreen = false;
        let mut displaced_pane_id = None;
        if let Some(tab) = self
            .tabs
            .values_mut()
            .find(|tab| tab.has_pane_with_pid(&pane_id))
        {
            let currently_fullscreen =
                tab.fullscreen_pane_id() == Some(pane_id) && tab.fullscreen_covers_ui();
            if fullscreen && !currently_fullscreen {
                if let Some(existing_fullscreen) = tab
                    .fullscreen_pane_id()
                    .filter(|existing_fullscreen| *existing_fullscreen != pane_id)
                {
                    displaced_pane_id = Some(existing_fullscreen);
                    tab.toggle_pane_no_ui_fullscreen(existing_fullscreen);
                }
                tab.toggle_pane_no_ui_fullscreen(pane_id);
            } else if !fullscreen && currently_fullscreen {
                tab.toggle_pane_no_ui_fullscreen(pane_id);
            }
            actually_fullscreen =
                tab.fullscreen_pane_id() == Some(pane_id) && tab.fullscreen_covers_ui();
        }
        if let Some(displaced_pane_id) = displaced_pane_id {
            self.nested_fullscreen_panes.remove(&displaced_pane_id);
        }
        if actually_fullscreen {
            self.nested_fullscreen_panes.insert(pane_id);
        } else {
            self.nested_fullscreen_panes.remove(&pane_id);
        }
    }

    fn unset_nested_fullscreen_if_active(&mut self, pane_id: PaneId) {
        if !self.nested_fullscreen_panes.contains(&pane_id) {
            return;
        }
        self.apply_nested_guest_fullscreen(pane_id, false);
        if let Some(client_id) = self.nested_via_client_id {
            let payload =
                nested_session::encode_payload(&NestedSessionMessage::ToggleHostFullscreen {
                    fullscreen: false,
                });
            let _ =
                self.bus
                    .senders
                    .send_to_server(ServerInstruction::EmitNestedSessionFrameToClient(
                        client_id, payload,
                    ));
        }
    }

    fn sync_nested_guest_fullscreen_state(&mut self) {
        let mut actual: HashMap<PaneId, bool> = HashMap::new();
        for tab in self.tabs.values() {
            let fullscreen_pane_id = tab.fullscreen_pane_id();
            let covers_ui = tab.fullscreen_covers_ui();
            for pane_id in tab.nested_guest_pane_ids() {
                if !self.nested_guest_tracker.is_tracked(pane_id) {
                    continue;
                }
                let is_fullscreen = covers_ui && fullscreen_pane_id == Some(pane_id);
                actual.insert(pane_id, is_fullscreen);
            }
        }
        let mut updates: Vec<(u32, bool)> = vec![];
        for (pane_id, is_fullscreen) in actual.iter() {
            let previously = self.reported_guest_fullscreen.get(pane_id).copied();
            if previously != Some(*is_fullscreen) {
                if let PaneId::Terminal(terminal_id) = pane_id {
                    updates.push((*terminal_id, *is_fullscreen));
                }
                self.reported_guest_fullscreen
                    .insert(*pane_id, *is_fullscreen);
            }
        }
        self.reported_guest_fullscreen
            .retain(|pane_id, _| actual.contains_key(pane_id));
        for (pane_id, is_fullscreen) in actual.iter() {
            if !is_fullscreen {
                self.downgrade_zoom_choice_to_descend(*pane_id);
            }
        }
        for (terminal_id, fullscreen) in updates {
            let message = NestedSessionMessage::FullscreenState { fullscreen };
            let _ = self
                .bus
                .senders
                .send_to_pty_writer(PtyWriteInstruction::Write(AdmittedWrite::new(
                    nested_session::encode_frame(&message),
                    terminal_id,
                    None,
                    None,
                )));
        }
    }

    fn clients_with_pane_focused(&self, pane_id: PaneId) -> Vec<ClientId> {
        let mut clients = vec![];
        for (client_id, tab_id) in self.active_tab_ids.iter() {
            if let Some(focused) = self
                .tabs
                .get(tab_id)
                .and_then(|t| t.get_active_pane_id(*client_id))
            {
                if focused == pane_id {
                    clients.push(*client_id);
                }
            }
        }
        clients
    }

    fn bubble_focus_to_host(&self, client_id: ClientId, direction: Direction) {
        let payload = nested_session::encode_payload(&NestedSessionMessage::FocusHost {
            direction: Some(direction),
        });
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::EmitNestedSessionFrameToClient(
                client_id, payload,
            ));
    }

    pub fn handle_nested_session_message_from_host(
        &mut self,
        client_id: ClientId,
        message: NestedSessionMessage,
    ) {
        match message {
            NestedSessionMessage::AnnounceAck {
                ancestry,
                capabilities,
                descend_keys,
            } => {
                log::info!(
                    "nested session handshake complete: this session is nested inside ancestry {:?}",
                    ancestry
                );
                self.nested_ancestry = ancestry;
                self.nested_via_client_id = Some(client_id);
                self.host_descend_keys = descend_keys;
                self.update_all_clients_nesting_mode_info();
                self.broadcast_ancestry_update_to_guests();
                let payload =
                    nested_session::encode_payload(&NestedSessionMessage::ShortcutUpdate {
                        ascend_keys: self.own_ascend_shortcut(),
                        descend_keys: vec![],
                    });
                let _ = self.bus.senders.send_to_server(
                    ServerInstruction::EmitNestedSessionFrameToClient(client_id, payload),
                );
                self.host_capabilities = capabilities;
                self.last_reported_upward = None;
                self.release_held_keybinds_requests(client_id);
                self.report_upward();
            },
            NestedSessionMessage::ShortcutUpdate { descend_keys, .. } => {
                if self.host_descend_keys != descend_keys {
                    self.host_descend_keys = descend_keys;
                    self.update_all_clients_nesting_mode_info();
                }
            },
            NestedSessionMessage::RequestGuestKeybinds { request_id } => {
                if self.nested_via_client_id == Some(client_id) {
                    self.answer_keybinds_request_from_host(client_id, request_id);
                } else {
                    self.hold_keybinds_request_until_acknowledged(client_id, request_id);
                }
            },
            NestedSessionMessage::FullscreenState { fullscreen } => {
                self.host_fullscreen = fullscreen;
                self.own_fullscreen_requested = fullscreen;
                self.update_all_clients_nesting_mode_info();
            },
            NestedSessionMessage::AncestryUpdate { ancestry } => {
                self.nested_ancestry = ancestry;
                self.update_all_clients_nesting_mode_info();
                self.broadcast_ancestry_update_to_guests();
            },
            NestedSessionMessage::FocusGained {
                from_direction: Some(direction),
            } => {
                self.set_host_descended(true);
                let old_pane_id = self.get_active_pane_id(&client_id);
                if let Ok(tab) = self.get_active_tab_mut(client_id) {
                    tab.focus_pane_on_edge(direction, client_id);
                }
                let new_pane_id = self.get_active_pane_id(&client_id);
                if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                    self.report_key_passthrough_state_with_direction(
                        client_id,
                        old,
                        new,
                        Some(direction),
                    );
                }
                let _ = self.render(None);
                let _ = self.log_and_report_session_state();
            },
            NestedSessionMessage::FocusGained {
                from_direction: None,
            } => {
                self.set_host_descended(true);
                let _ = self.render(None);
            },
            NestedSessionMessage::FocusLost => {
                self.set_host_descended(false);
                let _ = self.render(None);
            },
            other => {
                log::debug!(
                    "dropping unsupported nested session message from host: {:?}",
                    other
                );
            },
        }
    }

    pub fn handle_nested_guest_ping_tick(&mut self, pane_id: PaneId) {
        use crate::nested_guest::GuestPingTickAction;
        match self.nested_guest_tracker.on_tick(pane_id, Instant::now()) {
            GuestPingTickAction::SendPing => {
                if let PaneId::Terminal(terminal_id) = pane_id {
                    let _ = self
                        .bus
                        .senders
                        .send_to_pty_writer(PtyWriteInstruction::Write(AdmittedWrite::new(
                            nested_session::encode_frame(&NestedSessionMessage::Ping),
                            terminal_id,
                            None,
                            None,
                        )));
                    log::debug!("pinged nested session guest in pane {:?}", pane_id);
                }
            },
            GuestPingTickAction::Suspended => {
                log::info!(
                    "nested session guest in pane {:?} missed the pong timeout, suspending until it re-announces",
                    pane_id
                );
                self.suspend_nested_guest(pane_id);
            },
            GuestPingTickAction::Unknown => {
                let _ = self
                    .bus
                    .senders
                    .send_to_background_jobs(BackgroundJob::StopNestedGuestPing(pane_id));
            },
        }
    }

    /// Build a reply for `query` from whatever host state Zellij has
    /// cached, or an empty `Vec` if nothing relevant is cached. The
    /// classification happened at intercept time (Grid produces a
    /// [`HostQuery`]), so this method is pure structural dispatch —
    /// no re-parsing of bytes.
    fn synthesize_cached_reply(&self, query: &crate::host_query::HostQuery) -> Vec<u8> {
        use crate::host_query::HostQuery;
        match query {
            HostQuery::TextAreaPixelSize => self
                .pixel_dimensions
                .text_area_size
                .map(|dims| format!("\x1b[4;{};{}t", dims.height, dims.width).into_bytes())
                .unwrap_or_default(),
            HostQuery::CharacterCellPixelSize => self
                .pixel_dimensions
                .character_cell_size
                .map(|dims| format!("\x1b[6;{};{}t", dims.height, dims.width).into_bytes())
                .unwrap_or_default(),
            HostQuery::DefaultForeground { terminator }
            | HostQuery::DefaultBackground { terminator } => {
                let palette = self.terminal_emulator_colors.borrow();
                let (channel, color) = if matches!(query, HostQuery::DefaultForeground { .. }) {
                    (10u32, palette.fg)
                } else {
                    (11u32, palette.bg)
                };
                if let PaletteColor::Rgb((r, g, b)) = color {
                    let mut out = format!(
                        "\x1b]{};rgb:{:04x}/{:04x}/{:04x}",
                        channel,
                        (r as u16) * 0x0101,
                        (g as u16) * 0x0101,
                        (b as u16) * 0x0101,
                    )
                    .into_bytes();
                    out.extend_from_slice(terminator.as_bytes());
                    out
                } else {
                    Vec::new()
                }
            },
            HostQuery::PaletteRegister {
                indices,
                terminator,
            } => {
                let codes = self.terminal_emulator_color_codes.borrow();
                let mut parts = Vec::new();
                for index in indices {
                    if let Some(color) = codes.get(&(*index as usize)) {
                        parts.push(format!("{index};{color}"));
                    }
                }
                // A partial answer would not match the registers the app
                // asked for. Missing any cached color falls through to an
                // empty reply, the same as a single missing register did.
                if parts.len() != indices.len() || parts.is_empty() {
                    return Vec::new();
                }
                let mut out = format!("\x1b]4;{}", parts.join(";")).into_bytes();
                out.extend_from_slice(terminator.as_bytes());
                out
            },
            HostQuery::ClipboardContent { .. } => query.empty_reply_bytes(),
            HostQuery::RoundTrip(parts) => {
                let mut out = Vec::new();
                for part in parts {
                    let reply = self.synthesize_cached_reply(part);
                    if reply.is_empty() {
                        // A missing part would slide the later replies onto
                        // the wrong query. Decline the whole batch.
                        return Vec::new();
                    }
                    out.extend(reply);
                }
                out
            },
            // Should not reach here: ColorPaletteMode short-circuits in
            // `forward_host_query` before any cache-fallback path runs.
            HostQuery::ColorPaletteMode => match self.effective_host_terminal_theme_mode() {
                HostTerminalThemeMode::Dark => b"\x1b[?997;1n".to_vec(),
                HostTerminalThemeMode::Light => b"\x1b[?997;2n".to_vec(),
            },
        }
    }

    pub fn render(&mut self, plugin_render_assets: Option<Vec<PluginRenderAsset>>) -> Result<()> {
        // here we schedule the RenderToClients background job which debounces renders every 10ms
        // rather than actually rendering
        //
        // when this job decides to render, it sends back the ScreenInstruction::RenderToClients
        // message, triggering our render_to_clients method which does the actual rendering

        self.sync_nested_guest_fullscreen_state();

        let _ = self
            .bus
            .senders
            .send_to_background_jobs(BackgroundJob::RenderToClients);
        if let Some(plugin_render_assets) = plugin_render_assets {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::UnblockCliPipes(plugin_render_assets))
                .context("failed to unblock input pipe");
        }
        Ok(())
    }

    pub fn render_to_clients(&mut self) -> Result<()> {
        // this method does the actual rendering and is triggered by a debounced BackgroundJob (see
        // the render method for more details)
        let err_context = "failed to render screen";

        self.flush_pending_pane_state_report().non_fatal();

        // Separate rendering for regular clients and watchers
        let has_regular_clients = self
            .connected_clients
            .borrow()
            .keys()
            .any(|id| !self.watcher_clients.contains_key(id));
        let has_watchers = !self.watcher_clients.is_empty(); // No change needed

        self.sync_structured_client_viewports();
        if self.every_client_awaits_a_frame_ack() {
            self.render_waits_for_ack = true;
            return Ok(());
        }
        self.render_waits_for_ack = false;
        self.schedule_render_lock_wake();
        let _row_shifts = RowShiftsWhileRendering::new(self.row_shifts_possible());
        self.sync_attention_visibility();
        self.sync_plugin_visibility();
        self.sync_live_views();
        self.apply_mirror_pins();
        self.deliver_to_mirrors();

        // Track whether non-watcher output was dirty for conditional watcher rendering
        let non_watcher_output_was_dirty;

        let mut tabs_to_close = vec![];

        // === PHASE 1: Render for regular clients ===
        if has_regular_clients {
            let mut output = Output::new(
                self.sixel_image_store.clone(),
                self.character_cell_size.clone(),
                self.styled_underlines,
                self.osc8_hyperlinks,
                self.kitty_image_store.clone(),
                self.kitty_host_capabilities.clone(),
                self.kitty_local_media.clone(),
                self.client_kitty_host_state.clone(),
                self.sixel_host_capabilities.clone(),
                self.structured_render_clients.clone(),
            );

            output.collect_ansi_pane_contents =
                self.pane_render_subscribers.values().any(|s| s.ansi);

            for (tab_index, tab) in &mut self.tabs {
                if tab.has_selectable_tiled_panes() {
                    // Pass None for normal client rendering
                    tab.render(&mut output, None)
                        .context(err_context)
                        .non_fatal();
                } else if !tab.is_pending() {
                    tabs_to_close.push(*tab_index);
                }
            }

            for (client_id, vte_instructions) in self.pending_client_vte_instructions.drain() {
                for vte_instruction in vte_instructions {
                    output.add_post_vte_instruction_to_multiple_clients(
                        std::iter::once(client_id),
                        &vte_instruction,
                    );
                }
            }

            let pane_render_report = output.drain_pane_render_report();

            // Subscriber delivery — gated behind is_empty() for zero overhead
            if !self.pane_render_subscribers.is_empty() {
                self.deliver_to_pane_subscribers_from_report(&pane_render_report);
            }

            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::PaneRenderReport(pane_render_report));

            non_watcher_output_was_dirty = output.is_dirty();

            let mut bell_state_changed = false;
            let mut has_bell = false;

            if self.visual_bell {
                let mut panes_to_flash: Vec<PaneId> = vec![];
                let mut tabs_to_flash: Vec<usize> = vec![];

                let active_tab_ids_snapshot: Vec<usize> =
                    self.active_tab_ids.values().copied().collect();

                for tab in self.tabs.values_mut() {
                    let is_active = active_tab_ids_snapshot.contains(&tab.id);
                    let (new_panes, tab_newly_set) =
                        tab.check_and_handle_bell_notifications(is_active);
                    if !new_panes.is_empty() {
                        panes_to_flash.extend(new_panes);
                        bell_state_changed = true;
                    }
                    if tab_newly_set {
                        tabs_to_flash.push(tab.id);
                        bell_state_changed = true;
                    }
                }

                has_bell = !panes_to_flash.is_empty() || !tabs_to_flash.is_empty();
                if !panes_to_flash.is_empty() {
                    let _ = self
                        .bus
                        .senders
                        .send_to_background_jobs(BackgroundJob::FlashPaneBell(panes_to_flash));
                }
                for tab_id in tabs_to_flash {
                    let _ = self
                        .bus
                        .senders
                        .send_to_background_jobs(BackgroundJob::FlashTabBell(tab_id));
                }
            } else {
                // visual_bell disabled: still detect bell for ANSI BEL forwarding only
                for tab in self.tabs.values_mut() {
                    if tab.check_and_consume_bells_without_visual_notification() {
                        has_bell = true;
                    }
                }
            }

            if has_bell {
                output.add_post_vte_instruction_to_multiple_clients(
                    self.active_tab_ids.keys().copied(),
                    "\u{7}", // ANSI BEL
                );
            }

            for (client_id, tab_index) in &self.active_tab_ids {
                if self.watcher_clients.contains_key(client_id) {
                    continue;
                }
                if let Some(tab) = self.tabs.get(tab_index) {
                    output.set_kitty_visible_panes(*client_id, tab.kitty_visible_pane_ids());
                }
            }

            let mut has_osc7_update = false;

            // Forward OSC 7 (working directory) for each client's focused pane
            for (&client_id, &tab_index) in &self.active_tab_ids {
                if self.watcher_clients.contains_key(&client_id) {
                    continue;
                }
                if let Some(tab) = self.tabs.get(&tab_index) {
                    let current_osc7 = tab
                        .get_active_pane(client_id)
                        .and_then(|pane| pane.osc7_payload());
                    let last = self
                        .last_forwarded_osc7
                        .get(&client_id)
                        .and_then(|s| s.as_deref());
                    if current_osc7 != last {
                        if let Some(uri) = current_osc7 {
                            output.add_post_vte_instruction_to_client(
                                client_id,
                                &format!("\x1b]7;{}\x1b\\", uri),
                            );
                            has_osc7_update = true;
                        }
                        self.last_forwarded_osc7
                            .insert(client_id, current_osc7.map(|s| s.to_owned()));
                    }
                }
            }

            if non_watcher_output_was_dirty || has_bell || has_osc7_update {
                let mut serialized_output = output.serialize().context(err_context)?;
                self.pace_structured_payloads(&mut serialized_output)
                    .context(err_context)?;
                if !serialized_output.is_empty() {
                    let _ = self
                        .bus
                        .senders
                        .send_to_server(ServerInstruction::Render(Some(serialized_output)))
                        .context(err_context);
                }
            }

            let single_pane_names_changed = self.update_single_pane_tab_names();
            if bell_state_changed || single_pane_names_changed {
                self.log_and_report_session_state()?;
            }
        } else {
            // No regular clients, output is not dirty
            non_watcher_output_was_dirty = false;
            self.pending_client_vte_instructions.clear();

            // No regular clients but subscribers exist — query panes directly
            if !self.pane_render_subscribers.is_empty() {
                self.deliver_to_pane_subscribers_directly();
            }
        }

        // === PHASE 2: Render for watchers ===
        if has_watchers {
            if let Some(followed_client_id) = self.followed_client_id {
                // Create fresh output for watchers
                let mut watcher_output = Output::new(
                    self.sixel_image_store.clone(),
                    self.character_cell_size.clone(),
                    self.styled_underlines,
                    self.osc8_hyperlinks,
                    self.kitty_image_store.clone(),
                    self.kitty_host_capabilities.clone(),
                    self.kitty_local_media.clone(),
                    self.client_kitty_host_state.clone(),
                    self.sixel_host_capabilities.clone(),
                    self.structured_render_clients.clone(),
                );

                let focused_tab_index_of_followed_client_id =
                    *self.active_tab_ids.get(&followed_client_id).unwrap_or(&0);
                let followed_content_size = self
                    .tabs
                    .get(&focused_tab_index_of_followed_client_id)
                    .map(|tab| tab.size);

                let followed_content = (followed_client_id, followed_content_size);
                if self.watcher_followed_content != Some(followed_content) {
                    self.watcher_followed_content = Some(followed_content);
                    let mut structured = self.structured_render_clients.borrow_mut();
                    for (watcher_id, watcher_state) in self.watcher_clients.iter_mut() {
                        watcher_state.set_force_render();
                        if let Some(state) = structured.get_mut(watcher_id) {
                            state.force_full_repaint = true;
                        }
                    }
                }

                if let Some(tab) = self
                    .tabs
                    .get_mut(&focused_tab_index_of_followed_client_id)
                    .as_mut()
                {
                    // Only force render if:
                    // 1. Non-watcher output was dirty, OR
                    // 2. Any watcher needs a forced render (first render or after resize), OR
                    // 3. No non-watcher clients are connected
                    let any_watcher_needs_force_render = self
                        .watcher_clients
                        .values()
                        .any(|state| state.should_force_render());
                    let should_force_render = non_watcher_output_was_dirty
                        || any_watcher_needs_force_render
                        || !has_regular_clients;

                    if should_force_render {
                        tab.set_force_render();
                    }
                    tab.render(&mut watcher_output, Some(followed_client_id))
                        .context(err_context)
                        .non_fatal();
                }

                // Send the rendered output to all watcher clients
                if watcher_output.is_dirty() {
                    let mut watcher_render_output: HashMap<ClientId, RenderPayload> =
                        HashMap::new();

                    // For each watcher, clone the output and serialize with size constraints
                    for (watcher_id, watcher_state) in &self.watcher_clients {
                        let mut watcher_specific_output = watcher_output.clone();
                        let structured = self
                            .structured_render_clients
                            .borrow()
                            .get(watcher_id)
                            .map(|state| state.enabled)
                            .unwrap_or(false);

                        if structured {
                            let frame = watcher_specific_output
                                .serialize_watcher_frame(followed_client_id, *watcher_id)
                                .context(err_context)?;
                            watcher_render_output.insert(*watcher_id, RenderPayload::Frame(frame));
                            continue;
                        }

                        // Serialize this watcher's output with size constraints (cropping and padding handled inside)
                        let mut serialized_output = watcher_specific_output
                            .serialize_with_size(Some(watcher_state.size()), followed_content_size)
                            .context(err_context)?;

                        // Get the output for the followed client and map it to this watcher
                        if let Some(followed_output) = serialized_output.remove(&followed_client_id)
                        {
                            watcher_render_output
                                .insert(*watcher_id, RenderPayload::Ansi(followed_output));
                        }
                    }

                    // Clear force render flag for all watchers after successful render
                    for watcher_state in self.watcher_clients.values_mut() {
                        watcher_state.clear_force_render();
                    }

                    self.pace_structured_payloads(&mut watcher_render_output)
                        .context(err_context)?;

                    // Send to server for delivery to watcher clients
                    if !watcher_render_output.is_empty() {
                        let _ = self
                            .bus
                            .senders
                            .send_to_server(ServerInstruction::Render(Some(watcher_render_output)))
                            .context(err_context);
                    }
                }
            }
        }
        for tab_index in tabs_to_close {
            self.close_tab_by_id(tab_index)
                .context(err_context)
                .non_fatal();
        }

        Ok(())
    }

    /// Returns a mutable reference to this [`Screen`]'s tabs.
    pub fn get_tabs_mut(&mut self) -> &mut BTreeMap<usize, Tab> {
        &mut self.tabs
    }

    pub fn get_tabs(&self) -> &BTreeMap<usize, Tab> {
        &self.tabs
    }

    /// Returns an immutable reference to this [`Screen`]'s active [`Tab`].
    pub fn get_active_tab(&self, client_id: ClientId) -> Result<&Tab> {
        match self.active_tab_ids.get(&client_id) {
            Some(tab) => self
                .tabs
                .get(tab)
                .ok_or_else(|| anyhow!("active tab {} does not exist", tab)),
            None => Err(anyhow!("active tab not found for client {:?}", client_id)),
        }
    }

    pub fn get_client_input_mode(&self, client_id: ClientId) -> Option<InputMode> {
        self.get_active_tab(client_id)
            .ok()
            .and_then(|tab| tab.get_client_input_mode(client_id))
    }

    pub fn get_first_client_id(&self) -> Option<ClientId> {
        self.active_tab_ids.keys().next().copied()
    }

    pub fn has_no_client_to_act_for(&self, client_id: ClientId) -> bool {
        self.get_active_tab(client_id).is_err() && self.get_first_client_id().is_none()
    }

    pub fn report_no_client_to_act_for(
        &self,
        client_id: ClientId,
        message: String,
        completion_tx: Option<NotificationEnd>,
    ) {
        log::error!("{}", &message);
        let _ = self.bus.senders.send_to_server(ServerInstruction::LogError(
            vec![message],
            client_id,
            completion_tx,
        ));
    }

    /// Returns an immutable reference to this [`Screen`]'s previous active [`Tab`].
    /// Consumes the last entry in tab history.
    pub fn get_previous_tab(&mut self, client_id: ClientId) -> Result<Option<&Tab>> {
        Ok(
            match self
                .tab_history
                .get_mut(&client_id)
                .with_context(|| {
                    format!("failed to retrieve tab history for client {client_id:?}")
                })?
                .pop()
            {
                Some(tab) => self.tabs.get(&tab),
                None => None,
            },
        )
    }

    /// Returns a mutable reference to this [`Screen`]'s active [`Tab`].
    pub fn get_active_tab_mut(&mut self, client_id: ClientId) -> Result<&mut Tab> {
        match self.active_tab_ids.get(&client_id) {
            Some(tab) => self
                .tabs
                .get_mut(tab)
                .ok_or_else(|| anyhow!("active tab {} does not exist", tab)),
            None => Err(anyhow!("active tab not found for client {:?}", client_id)),
        }
    }

    /// Returns a mutable reference to this [`Screen`]'s indexed [`Tab`].
    pub fn get_indexed_tab_mut(&mut self, tab_index: usize) -> Option<&mut Tab> {
        self.get_tabs_mut().get_mut(&tab_index)
    }

    pub fn host_terminal_focus_changed(&mut self, client_id: ClientId, focused: bool) {
        let was_focused = self.client_host_is_focused(&client_id);
        self.client_host_focused.insert(client_id, focused);
        if was_focused == focused {
            return;
        }
        self.sync_attention_visibility();
        let Some(pane_id) = self.get_active_pane_id(&client_id) else {
            return;
        };
        if self.pane_is_held_focused_by_another_client(&client_id, pane_id) {
            return;
        }
        if let Ok(tab) = self.get_active_tab_mut(client_id) {
            tab.send_host_focus_event_to_pane(pane_id, focused);
        }
    }

    fn pane_is_held_focused_by_another_client(
        &self,
        client_id: &ClientId,
        pane_id: PaneId,
    ) -> bool {
        self.active_tab_ids
            .keys()
            .filter(|other_client_id| {
                *other_client_id != client_id && !self.watcher_clients.contains_key(other_client_id)
            })
            .any(|other_client_id| {
                self.client_host_is_focused(other_client_id)
                    && self.get_active_pane_id(other_client_id) == Some(pane_id)
            })
    }

    pub(crate) fn client_host_is_focused(&self, client_id: &ClientId) -> bool {
        self.client_host_focused
            .get(client_id)
            .copied()
            .unwrap_or(true)
    }

    pub fn set_client_host_terminal_env(
        &mut self,
        client_id: ClientId,
        host_terminal_env: BTreeMap<String, String>,
    ) {
        self.client_notification_protocols.insert(
            client_id,
            NotificationProtocol::resolve(self.host_notification_protocol, &host_terminal_env),
        );
        self.client_host_terminal_env
            .insert(client_id, host_terminal_env);
        let remote = self.client_location(client_id);
        self.ensure_client_keybinds(client_id);
        let mode_info = self
            .mode_info
            .entry(client_id)
            .or_insert_with(|| self.default_mode_info.clone());
        let updated = if mode_info.remote_client != remote {
            mode_info.remote_client = remote;
            Some(mode_info.clone())
        } else {
            None
        };
        if let Some(mode_info) = updated {
            for tab in self.tabs.values_mut() {
                tab.change_mode_info(mode_info.clone(), client_id);
                let _ = tab.update_input_modes();
            }
        }
    }

    pub fn set_host_notification_protocol(
        &mut self,
        host_notification_protocol: HostNotificationProtocol,
    ) {
        self.host_notification_protocol = host_notification_protocol;
        let client_ids: Vec<ClientId> = self.client_host_terminal_env.keys().copied().collect();
        for client_id in client_ids {
            let host_terminal_env = self
                .client_host_terminal_env
                .get(&client_id)
                .cloned()
                .unwrap_or_default();
            self.client_notification_protocols.insert(
                client_id,
                NotificationProtocol::resolve(host_notification_protocol, &host_terminal_env),
            );
        }
    }

    fn notification_protocol_for_client(&self, client_id: &ClientId) -> NotificationProtocol {
        self.client_notification_protocols
            .get(client_id)
            .copied()
            .unwrap_or_else(|| {
                NotificationProtocol::resolve(self.host_notification_protocol, &BTreeMap::new())
            })
    }

    fn forward_desktop_notifications(
        &mut self,
        notifications: Vec<PendingNotification>,
        pane_id: u32,
    ) {
        let all_clients: Vec<ClientId> = self.connected_clients.borrow().keys().copied().collect();
        if all_clients.is_empty() || notifications.is_empty() {
            return;
        }
        let mut emitted_anything = false;
        for client_id in &all_clients {
            let protocol = self.notification_protocol_for_client(client_id);
            for notification in &notifications {
                let raw = match (protocol, notification) {
                    (
                        NotificationProtocol::Osc99,
                        PendingNotification::Osc99 {
                            payload,
                            terminator,
                            wants_report,
                            ..
                        },
                    ) => {
                        let (metadata, rest) = match payload.find(';') {
                            Some(idx) => (
                                payload.get(..idx).unwrap_or_default(),
                                payload.get(idx..).unwrap_or_default(),
                            ),
                            None => (payload.as_str(), ""),
                        };
                        let namespaced_metadata =
                            namespace_notification_id(metadata, pane_id, *wants_report);
                        Some(format!(
                            "\u{1b}]99;{}{}{}",
                            namespaced_metadata, rest, terminator
                        ))
                    },
                    (_, PendingNotification::Osc99 { display, .. }) => display
                        .as_ref()
                        .and_then(|(title, body)| protocol.render(title, body)),
                    _ => {
                        let (title, body) = notification.title_and_body();
                        protocol.render(&title, &body)
                    },
                };
                if let Some(raw) = raw {
                    emitted_anything = true;
                    self.queue_vte_instruction_for_clients(vec![*client_id], raw);
                }
            }
        }
        if !emitted_anything {
            return;
        }
        let _ = self.render(None);
    }

    /// Clear bell notification for the currently focused pane of the given client.
    /// Also cancels any running flash jobs if applicable.
    pub fn clear_bell_for_focused_pane(&mut self, client_id: ClientId) {
        let tab_id_and_pane_id: Option<(usize, PaneId)> =
            self.get_active_tab_mut(client_id).ok().and_then(|tab| {
                tab.get_active_pane_id(client_id)
                    .map(|pane_id| (tab.id, pane_id))
            });
        if let Some((tab_id, focused_pane_id)) = tab_id_and_pane_id {
            if let Some(tab) = self.tabs.get_mut(&tab_id) {
                if tab.panes_with_pending_bell.contains(&focused_pane_id) {
                    let tab_had_bell = tab.tab_has_pending_bell;
                    tab.clear_bell_notification_for_pane(focused_pane_id);
                    let tab_bell_now_cleared = tab_had_bell && !tab.tab_has_pending_bell;
                    let _ =
                        self.bus
                            .senders
                            .send_to_background_jobs(BackgroundJob::StopFlashPaneBell(vec![
                                focused_pane_id,
                            ]));
                    if tab_bell_now_cleared {
                        let _ = self
                            .bus
                            .senders
                            .send_to_background_jobs(BackgroundJob::StopFlashTabBell(tab_id));
                    }
                }
            }
        }
    }

    /// Clear bell notification for a specific pane ID in the given client's active tab.
    pub fn clear_bell_for_pane_id(&mut self, pane_id: PaneId, client_id: ClientId) {
        let tab_id: Option<usize> = self.get_active_tab_mut(client_id).ok().map(|tab| tab.id);
        if let Some(tab_id) = tab_id {
            if let Some(tab) = self.tabs.get_mut(&tab_id) {
                if tab.panes_with_pending_bell.contains(&pane_id) {
                    let tab_had_bell = tab.tab_has_pending_bell;
                    tab.clear_bell_notification_for_pane(pane_id);
                    let tab_bell_now_cleared = tab_had_bell && !tab.tab_has_pending_bell;
                    let _ = self
                        .bus
                        .senders
                        .send_to_background_jobs(BackgroundJob::StopFlashPaneBell(vec![pane_id]));
                    if tab_bell_now_cleared {
                        let _ = self
                            .bus
                            .senders
                            .send_to_background_jobs(BackgroundJob::StopFlashTabBell(tab_id));
                    }
                }
            }
        }
    }

    pub fn show_floating_panes_in_tab(
        &mut self,
        client_id: ClientId,
        tab_id: Option<usize>,
        completion: Option<NotificationEnd>,
    ) -> Result<()> {
        let tab = match tab_id {
            Some(id) => self.tabs.get_mut(&id),
            None => self.get_active_tab_mut(client_id).ok(),
        };
        match tab {
            None => {
                let mut completion = completion;
                if let Some(c) = completion.as_mut() {
                    c.set_exit_status(1);
                    c.set_error_message("Tab not found".to_string());
                }
                drop(completion);
            },
            Some(tab) => tab.show_floating_panes_atomic(completion),
        }
        Ok(())
    }

    pub fn hide_floating_panes_in_tab(
        &mut self,
        client_id: ClientId,
        tab_id: Option<usize>,
        completion: Option<NotificationEnd>,
    ) -> Result<()> {
        let tab = match tab_id {
            Some(id) => self.tabs.get_mut(&id),
            None => self.get_active_tab_mut(client_id).ok(),
        };
        match tab {
            None => {
                let mut completion = completion;
                if let Some(c) = completion.as_mut() {
                    c.set_exit_status(1);
                    c.set_error_message("Tab not found".to_string());
                }
                drop(completion);
            },
            Some(tab) => tab.hide_floating_panes_atomic(completion),
        }
        Ok(())
    }

    pub fn are_floating_panes_visible_in_tab(
        &self,
        client_id: ClientId,
        tab_id: Option<usize>,
        completion: Option<NotificationEnd>,
    ) -> Result<()> {
        let tab = match tab_id {
            Some(id) => self.tabs.get(&id),
            None => self.get_active_tab(client_id).ok(),
        };
        let mut completion = completion;
        match tab {
            None => {
                if let Some(c) = completion.as_mut() {
                    c.set_error_message("Tab not found".to_string());
                }
            },
            Some(tab) => {
                if tab.are_floating_panes_visible() {
                    if let Some(c) = completion.as_mut() {
                        c.set_stdout_message("true".to_string());
                    }
                } else {
                    if let Some(c) = completion.as_mut() {
                        c.set_error_message("false".to_string());
                    }
                }
            },
        }
        drop(completion);
        Ok(())
    }

    /// Creates a new [`Tab`] in this [`Screen`]
    pub fn new_tab(
        &mut self,
        tab_id: usize,
        swap_layouts: (Vec<SwapTiledLayout>, Vec<SwapFloatingLayout>),
        tab_name: Option<String>,
        client_id: Option<ClientId>,
    ) -> Result<()> {
        let err_context = || format!("failed to create new tab for client {client_id:?}",);

        let client_id = client_id.map(|client_id| {
            if self.get_active_tab(client_id).is_ok() {
                client_id
            } else if let Some(first_client_id) = self.get_first_client_id() {
                first_client_id
            } else {
                client_id
            }
        });

        let tab_name = tab_name.unwrap_or_else(|| String::new());

        let position = self.tabs.len();
        let tab_size = self.size_for_client(client_id);
        let mut tab = Tab::new(
            tab_id,
            position,
            tab_name,
            tab_size,
            self.character_cell_size.clone(),
            self.stacked_resize.clone(),
            self.stacked_pane_list.clone(),
            self.stacked_pane_list_orientation,
            self.sixel_image_store.clone(),
            self.kitty_image_store.clone(),
            self.bus
                .os_input
                .as_ref()
                .with_context(err_context)?
                .clone(),
            self.bus.senders.clone(),
            self.max_panes,
            self.style,
            self.default_mode_info.clone(),
            self.pane_frame_style,
            self.auto_layout,
            self.connected_clients.clone(),
            self.client_display_slots.clone(),
            self.session_is_mirrored,
            client_id,
            self.copy_options.clone(),
            self.terminal_emulator_colors.clone(),
            self.terminal_emulator_color_codes.clone(),
            swap_layouts,
            self.default_shell.clone(),
            self.debug,
            self.arrow_fonts,
            self.styled_underlines,
            self.osc8_hyperlinks,
            self.explicitly_disable_kitty_keyboard_protocol,
            self.default_editor.clone(),
            self.web_clients_allowed,
            self.web_sharing,
            self.current_pane_group.clone(),
            self.currently_marking_pane_group.clone(),
            self.advanced_mouse_actions,
            self.mouse_scroll_resize,
            self.mouse_hover_effects,
            self.mouse_hover_tips,
            self.focus_follows_mouse,
            self.mouse_click_through,
            self.web_server_ip,
            self.web_server_port,
        );
        for (client_id, mode_info) in &self.mode_info {
            tab.change_mode_info(mode_info.clone(), *client_id);
        }
        for dimmed_client_id in &self.dimmed_clients {
            tab.set_client_dimmed(*dimmed_client_id, true);
        }
        if let Some(aggregate) = self.kitty_host_support_aggregate() {
            tab.update_kitty_host_support(aggregate);
        }
        if let Some(aggregate) = self.sixel_host_support_aggregate() {
            tab.update_sixel_host_support(aggregate);
        }
        tab.update_selection_options(self.osc133_command_selection, self.word_separators.clone());
        tab.update_context_menu_enabled(self.context_menu_enabled);
        tab.update_grapheme_clusters(self.grapheme_clusters);
        tab.set_live_views(self.live_views.clone());
        self.tabs.insert(tab_id, tab);
        Ok(())
    }
    pub fn apply_layout(
        &mut self,
        layout: TiledPaneLayout,
        floating_panes_layout: Vec<FloatingPaneLayout>,
        new_terminal_ids: Vec<(u32, HoldForCommand)>,
        new_floating_terminal_ids: Vec<(u32, HoldForCommand)>,
        new_plugin_ids: HashMap<RunPluginOrAlias, Vec<u32>>,
        tab_id: usize,
        should_change_client_focus: bool,
        client_id_and_is_web_client: (ClientId, bool),
        blocking_terminal: Option<(u32, NotificationEnd)>,
    ) -> Result<()> {
        if self.tabs.get(&tab_id).is_none() {
            // TODO: we should prevent this situation with a UI - eg. cannot close tabs with a
            // pending state
            log::error!("Tab with index {tab_id} not found. Cannot apply layout!");
            let blocking_terminal_id = blocking_terminal.as_ref().map(|(id, _)| *id);
            for (terminal_id, _) in new_terminal_ids
                .iter()
                .chain(new_floating_terminal_ids.iter())
            {
                if Some(*terminal_id) == blocking_terminal_id {
                    continue;
                }
                self.close_pane_that_was_not_created_without_reporting(
                    PaneId::Terminal(*terminal_id),
                    None,
                    PaneNotCreatedReason::TabNotFound,
                );
            }
            for plugin_id in new_plugin_ids.values().flatten() {
                self.close_pane_that_was_not_created_without_reporting(
                    PaneId::Plugin(*plugin_id),
                    None,
                    PaneNotCreatedReason::TabNotFound,
                );
            }
            if let Some((blocking_terminal_id, notification_end)) = blocking_terminal {
                self.close_pane_that_was_not_created_without_reporting(
                    PaneId::Terminal(blocking_terminal_id),
                    Some(notification_end),
                    PaneNotCreatedReason::TabNotFound,
                );
            }
            return Ok(());
        }
        let (client_id, mut is_web_client) = client_id_and_is_web_client;
        let client_id = if self.get_active_tab(client_id).is_ok() {
            if let Some(connected_client_is_web_client) =
                self.connected_clients.borrow().get(&client_id)
            {
                is_web_client = *connected_client_is_web_client;
            }
            client_id
        } else if let Some(first_client_id) = self.get_first_client_id() {
            if let Some(first_client_is_web_client) =
                self.connected_clients.borrow().get(&first_client_id)
            {
                is_web_client = *first_client_is_web_client;
            }
            first_client_id
        } else {
            client_id
        };
        let err_context = || format!("failed to apply layout for tab {tab_id:?}",);

        let passthrough_affected_client_ids: Vec<ClientId> = if should_change_client_focus {
            if self.session_is_mirrored {
                self.connected_clients
                    .borrow()
                    .iter()
                    .map(|(c, _i)| *c)
                    .collect()
            } else {
                vec![client_id]
            }
        } else {
            vec![]
        };
        let passthrough_old_focused_panes: Vec<(ClientId, Option<PaneId>)> =
            passthrough_affected_client_ids
                .iter()
                .map(|c| (*c, self.get_active_pane_id(c)))
                .collect();
        let mut vacated_tab_ids: Vec<usize> = passthrough_affected_client_ids
            .iter()
            .filter_map(|affected_client_id| self.active_tab_ids.get(affected_client_id).copied())
            .filter(|vacated_tab_id| *vacated_tab_id != tab_id)
            .collect();
        vacated_tab_ids.sort_unstable();
        vacated_tab_ids.dedup();

        // move the relevant clients out of the current tab and place them in the new one
        let drained_clients = if should_change_client_focus {
            if self.session_is_mirrored {
                let client_mode_infos_in_source_tab = if let Ok(active_tab) =
                    self.get_active_tab_mut(client_id)
                {
                    let client_mode_infos_in_source_tab = active_tab.drain_connected_clients(None);
                    if active_tab.has_no_connected_clients() {
                        active_tab
                            .visible(false)
                            .with_context(err_context)
                            .non_fatal();
                    }
                    Some(client_mode_infos_in_source_tab)
                } else {
                    None
                };
                let all_connected_clients: Vec<ClientId> = self
                    .connected_clients
                    .borrow()
                    .iter()
                    .map(|(c, _i)| *c)
                    .collect();
                for client_id in all_connected_clients {
                    self.update_client_tab_focus(client_id, tab_id);
                }
                client_mode_infos_in_source_tab
            } else if let Ok(active_tab) = self.get_active_tab_mut(client_id) {
                let client_mode_info_in_source_tab =
                    active_tab.drain_connected_clients(Some(vec![client_id]));
                if active_tab.has_no_connected_clients() {
                    active_tab
                        .visible(false)
                        .with_context(err_context)
                        .non_fatal();
                }
                self.update_client_tab_focus(client_id, tab_id);
                Some(client_mode_info_in_source_tab)
            } else {
                None
            }
        } else {
            None
        };

        if !self.active_tab_ids.contains_key(&client_id) {
            self.connected_clients
                .borrow_mut()
                .insert(client_id, is_web_client);
        }

        // apply the layout to the new tab
        self.tabs
            .get_mut(&tab_id)
            .context("couldn't find tab with index {tab_id}")
            .and_then(|tab| {
                tab.apply_layout(
                    layout,
                    floating_panes_layout,
                    new_terminal_ids,
                    new_floating_terminal_ids,
                    new_plugin_ids,
                    client_id,
                    blocking_terminal,
                )?;
                if let Some(drained_clients) = drained_clients {
                    tab.visible(true)?;
                    tab.add_multiple_clients(drained_clients)?;
                }
                tab.update_input_modes()?;
                let tab_size = tab.size;
                tab.resize_whole_tab(tab_size).with_context(err_context)?;
                tab.set_force_render();
                Ok(())
            })
            .with_context(err_context)?;

        let client_has_since_disconnected = self.recently_disconnected_clients.contains(&client_id);
        if !self.active_tab_ids.contains_key(&client_id) && !client_has_since_disconnected {
            self.add_client(client_id, is_web_client)
                .with_context(err_context)?;
        }

        self.recompute_tab_size(tab_id).with_context(err_context)?;
        for vacated_tab_id in vacated_tab_ids {
            self.recompute_tab_size(vacated_tab_id)
                .with_context(err_context)?;
        }

        for (affected_client_id, old_pane_id) in passthrough_old_focused_panes {
            let new_pane_id = self.get_active_pane_id(&affected_client_id);
            if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                self.report_key_passthrough_state(affected_client_id, old, new);
            }
        }

        self.log_and_report_session_state()
            .and_then(|_| self.render(None))
            .with_context(err_context)
    }

    pub fn add_client(&mut self, client_id: ClientId, is_web_client: bool) -> Result<()> {
        let err_context = |tab_index| {
            format!("failed to attach client {client_id} to tab with index {tab_index}")
        };

        let followed_client_is_gone = self
            .followed_client_id
            .map(|followed_client_id| {
                !self
                    .connected_clients
                    .borrow()
                    .contains_key(&followed_client_id)
            })
            .unwrap_or(true);
        if followed_client_is_gone && !self.watcher_clients.contains_key(&client_id) {
            self.followed_client_id = Some(client_id);
        }

        let mut tab_history = vec![];
        if let Some((_first_client, first_tab_history)) = self.tab_history.iter().next() {
            tab_history = first_tab_history.clone();
        }

        let is_watcher = self.watcher_clients.contains_key(&client_id);
        let attach_to_first_tab_on_tiled_surface = is_web_client && !is_watcher;
        let first_tab_index = self
            .tabs
            .iter()
            .min_by_key(|(_tab_index, tab)| tab.position)
            .map(|(tab_index, _tab)| *tab_index);

        let tab_index = if let Some(first_tab_index) =
            first_tab_index.filter(|_| attach_to_first_tab_on_tiled_surface)
        {
            first_tab_index
        } else if let Some((_first_client, first_active_tab_index)) =
            self.active_tab_ids.iter().next()
        {
            *first_active_tab_index
        } else if self.tabs.contains_key(&self.global_last_active_tab_id) {
            self.global_last_active_tab_id
        } else if self.tabs.contains_key(&0) {
            0
        } else if let Some(tab_index) = self.tabs.keys().next() {
            tab_index.to_owned()
        } else {
            bail!("Can't find a valid tab to attach client to!");
        };

        self.recently_disconnected_clients
            .retain(|disconnected| *disconnected != client_id);
        self.active_tab_ids.insert(client_id, tab_index);
        self.release_kitty_host_state(client_id);
        self.connected_clients
            .borrow_mut()
            .insert(client_id, is_web_client);
        self.assign_display_slot(client_id);
        if is_web_client {
            self.kitty_host_capabilities
                .borrow_mut()
                .entry(client_id)
                .or_default();
            self.kitty_local_media
                .borrow_mut()
                .entry(client_id)
                .or_insert(false);
            self.push_kitty_host_support_to_tabs();
            self.sixel_host_capabilities
                .borrow_mut()
                .entry(client_id)
                .or_insert(false);
            self.push_sixel_host_support_to_tabs();
        }
        self.tab_history.insert(client_id, tab_history);
        let mut client_mode_info = self
            .mode_info
            .get(&client_id)
            .cloned()
            .unwrap_or_else(|| self.default_mode_info.clone());
        client_mode_info.remote_client = self.client_location(client_id);
        let tab = self
            .tabs
            .get_mut(&tab_index)
            .with_context(|| err_context(tab_index))?;
        let tab_was_empty = tab.has_no_connected_clients();
        tab.add_client(client_id, Some(client_mode_info))
            .with_context(|| err_context(tab_index))?;
        if tab_was_empty {
            tab.visible(true).with_context(|| err_context(tab_index))?;
        }
        if attach_to_first_tab_on_tiled_surface && tab.are_floating_panes_visible() {
            tab.hide_floating_panes();
        }
        self.recompute_tab_size(tab_index)
            .with_context(|| err_context(tab_index))?;
        if !self.nested_ancestry.is_empty() || !self.host_descend_keys.is_empty() {
            self.update_all_clients_nesting_mode_info();
        }
        if let Some(mode) = self.host_terminal_theme_mode {
            let _ =
                self.bus
                    .senders
                    .send_to_server(ServerInstruction::HostTerminalThemeModeChanged(
                        Some(client_id),
                        mode,
                    ));
        }
        Ok(())
    }

    pub fn remove_client(&mut self, client_id: ClientId) -> Result<()> {
        let err_context = || format!("failed to remove client {client_id}");
        self.drop_plugin_activations_for_client(client_id);
        if !self.recently_disconnected_clients.contains(&client_id) {
            if self.recently_disconnected_clients.len() >= RECENTLY_DISCONNECTED_CLIENTS_LIMIT {
                self.recently_disconnected_clients.pop_front();
            }
            self.recently_disconnected_clients.push_back(client_id);
        }

        self.set_client_dimmed(client_id, false, None);
        self.close_popup_for_client(client_id);
        self.rename_pane_targets.remove(&client_id);
        self.rename_tab_targets.remove(&client_id);
        self.session_rename_drafts.remove(&client_id);
        self.context_menu_configs.remove(&client_id);
        self.client_mousebinds.remove(&client_id);
        self.last_client_input.remove(&client_id);
        self.last_mouse_positions.remove(&client_id);
        let passthrough_panes: Vec<PaneId> = self
            .nested_guest_choices
            .iter()
            .filter(|((choice_client_id, _), choice)| {
                *choice_client_id == client_id && choice.enters_passthrough()
            })
            .map(|((_, choice_pane_id), _)| *choice_pane_id)
            .collect();
        for pane_id in passthrough_panes {
            let _ = self
                .bus
                .senders
                .send_to_server(ServerInstruction::KeyPassthroughChanged(
                    client_id, pane_id, pane_id, false, None, true,
                ));
        }
        self.nested_guest_choices
            .retain(|(choice_client_id, _), _| *choice_client_id != client_id);
        for tab in self.tabs.values_mut() {
            tab.clear_guest_modal_for_client_on_all_panes(client_id);
            tab.clear_guest_choice_indicator_for_client_on_all_panes(client_id);
        }
        self.withdraw_close_prompt(client_id);

        // If the followed client disconnected, find the next regular client
        if Some(client_id) == self.followed_client_id {
            // Try to find another regular (non-watcher) client
            self.followed_client_id = self
                .connected_clients
                .borrow()
                .keys()
                .copied()
                .find(|id| !self.watcher_clients.contains_key(id) && id != &client_id);

            // If no regular client remains but we have watchers, keep the old followed_client_id
            // for terminal rendering (plugins will use their last state)
            if self.followed_client_id.is_none() && !self.watcher_clients.is_empty() {
                self.followed_client_id = Some(client_id); // Keep the disconnected client's ID
            }
        }

        if let Some(prefs) = self.mobile_web_prefs.remove(&client_id) {
            if let Some(pane_id) = prefs.fullscreened_pane {
                self.unset_pane_no_ui_fullscreen(pane_id);
            }
        }

        for tab in self.tabs.values_mut() {
            tab.remove_client(client_id);
            if tab.has_no_connected_clients() {
                tab.visible(false).with_context(err_context)?;
            }
        }

        let previously_active_tab_id = self.active_tab_ids.get(&client_id).copied();
        if let Some(prev_tab_id) = previously_active_tab_id {
            self.global_last_active_tab_id = prev_tab_id;
            self.active_tab_ids.remove(&client_id);
        }
        if self.tab_history.contains_key(&client_id) {
            self.tab_history.remove(&client_id);
        }
        self.connected_clients.borrow_mut().remove(&client_id);
        self.release_kitty_host_state(client_id);
        self.kitty_local_media.borrow_mut().remove(&client_id);
        let removed_kitty_capability = self
            .kitty_host_capabilities
            .borrow_mut()
            .remove(&client_id)
            .is_some();
        if removed_kitty_capability {
            self.push_kitty_host_support_to_tabs();
        }
        let removed_sixel_capability = self
            .sixel_host_capabilities
            .borrow_mut()
            .remove(&client_id)
            .is_some();
        if removed_sixel_capability {
            self.push_sixel_host_support_to_tabs();
        }
        self.client_sizes.remove(&client_id);
        if self.client_pixel_dimensions.remove(&client_id).is_some() {
            let character_cell_size_changed = if self.client_pixel_dimensions.is_empty() {
                let had_character_cell_size = self.character_cell_size.borrow().is_some();
                self.pixel_dimensions = PixelDimensions::default();
                self.pixel_dimension_provider = None;
                *self.character_cell_size.borrow_mut() = None;
                had_character_cell_size
            } else {
                self.select_pixel_dimension_provider(None)
            };
            if character_cell_size_changed {
                self.resize_pty_all_panes().non_fatal();
            }
        }
        self.client_display_slots.borrow_mut().remove(&client_id);
        self.release_structured_render_state(client_id);
        self.pane_render_subscribers.remove(&client_id);
        self.background_plugin_subscriptions
            .retain(|(_plugin_id, c_id), _subscriptions| c_id != &client_id);
        self.last_forwarded_osc7.remove(&client_id);
        self.client_host_focused.remove(&client_id);
        self.client_notification_protocols.remove(&client_id);
        self.client_host_terminal_env.remove(&client_id);
        self.revert_fit_disabled_without_reference_client()
            .with_context(err_context)?;
        if let Some(prev_tab_id) = previously_active_tab_id {
            self.recompute_tab_size(prev_tab_id)
                .with_context(err_context)?;
        }
        self.mode_info.remove(&client_id);
        self.client_keybinds.remove(&client_id);
        // Per-client view and interaction state must not outlive the
        // connection, or client churn grows it for the session's lifetime.
        // (last_reported_client_visible_plugins is deliberately kept: it
        // is replaced on the next report, and comparing against it is how
        // plugins learn that this client no longer sees them.)
        self.pane_history.remove(&client_id);
        self.pending_client_vte_instructions.remove(&client_id);
        self.clipboard_paste_clients.remove(&client_id);
        self.client_kitty_host_state.borrow_mut().remove(&client_id);
        self.open_context_menus.remove(&client_id);
        self.currently_marking_pane_group
            .borrow_mut()
            .remove(&client_id);
        self.last_mobile_state_sent.remove(&client_id);
        self.watcher_clients.remove(&client_id);
        self.client_session_histories.remove(&client_id);
        self.last_session_history_infos.remove(&client_id);
        self.pending_session_card_away_since.remove(&client_id);
        self.mode_hints_requested.remove(&client_id);
        self.held_keybinds_requests.remove(&client_id);
        self.pending_keybinds_requests.retain(|_, pending| {
            !matches!(pending.reply_to, KeybindsReplyTo::Host { client_id: host_client_id, .. } if host_client_id == client_id)
        });
        if self.nested_via_client_id == Some(client_id) {
            self.host_capabilities = vec![];
            self.last_reported_upward = None;
            self.nested_via_client_id = None;
            self.nested_ancestry = vec![];
            self.host_descended = false;
            self.host_descend_keys = vec![];
            self.update_all_clients_nesting_mode_info();
            self.broadcast_ancestry_update_to_guests();
        }
        self.log_and_report_session_state().non_fatal();
        Ok(())
    }

    pub(crate) fn sync_plugin_visibility(&mut self) {
        let mut present = HashSet::new();
        let mut shown = HashSet::new();
        for tab in self.tabs.values() {
            present.extend(tab.all_plugin_ids());
            shown.extend(tab.shown_plugin_ids());
        }
        let mut updates = vec![];
        for plugin_id in &present {
            let is_shown = shown.contains(plugin_id);
            let was_hidden = self.hidden_plugins.contains(plugin_id);
            if is_shown == was_hidden {
                updates.push((Some(*plugin_id), None, Event::Visible(is_shown)));
            }
        }
        self.hidden_plugins = present.difference(&shown).copied().collect();
        if updates.is_empty() {
            return;
        }
        self.bus
            .senders
            .send_to_plugin(PluginInstruction::Update(updates))
            .context("failed to update plugin visibility")
            .non_fatal();
    }

    pub fn add_watcher_client(&mut self, client_id: ClientId) -> Result<()> {
        // Initialize with a default size - will be updated when we receive the actual size
        let default_size = Size { rows: 24, cols: 80 }; // Reasonable default
        self.watcher_clients
            .insert(client_id, WatcherState::new(default_size));

        // Force a full render for the new watcher
        // This ensures they get complete state, not just delta
        self.render(None)?;

        Ok(())
    }

    pub fn remove_watcher_client(&mut self, client_id: ClientId) {
        self.watcher_clients.remove(&client_id);
        self.release_structured_render_state(client_id);
    }

    pub fn set_followed_client(&mut self, client_id: ClientId) -> Result<()> {
        self.followed_client_id = Some(client_id);
        // Trigger re-render with new followed client
        self.render(None)?;
        Ok(())
    }

    pub fn set_watcher_size(&mut self, client_id: ClientId, size: Size) {
        // Update size if this client is a watcher
        if let Some(watcher_state) = self.watcher_clients.get_mut(&client_id) {
            watcher_state.set_size(size);
            watcher_state.set_force_render();
        }
    }

    pub fn generate_and_report_tab_state(&mut self) -> Result<Vec<TabInfo>> {
        let mut plugin_updates = vec![];
        let mut tab_infos_for_screen_state = BTreeMap::new();
        for tab in self.tabs.values() {
            let all_focused_clients: Vec<ClientId> = self
                .active_tab_ids
                .iter()
                .filter(|(_c_id, tab_position)| **tab_position == tab.id)
                .map(|(c_id, _)| c_id)
                .copied()
                .collect();
            let (active_swap_layout_name, is_swap_layout_dirty) = tab.swap_layout_info();
            let tab_viewport = tab.get_viewport();
            let tab_display_area = tab.get_display_area();
            let selectable_tiled_panes_count = tab.get_selectable_tiled_panes_count();
            let selectable_floating_panes_count = tab.get_selectable_floating_panes_count();
            let tab_info_for_screen = TabInfo {
                position: tab.position,
                name: tab.name.clone(),
                active: self.active_tab_ids.values().any(|i| i == &tab.id),
                panes_to_hide: tab.panes_to_hide_count(),
                is_fullscreen_active: tab.is_fullscreen_active(),
                is_sync_panes_active: tab.is_sync_panes_active(),
                are_floating_panes_visible: tab.are_floating_panes_visible(),
                other_focused_client_slots: self.display_slots_of_clients(&all_focused_clients),
                other_focused_clients: all_focused_clients,
                active_swap_layout_name,
                is_swap_layout_dirty,
                viewport_rows: tab_viewport.rows,
                viewport_columns: tab_viewport.cols,
                display_area_rows: tab_display_area.rows,
                display_area_columns: tab_display_area.cols,
                selectable_tiled_panes_count,
                selectable_floating_panes_count,
                tab_id: tab.id,
                has_bell_notification: tab.tab_has_pending_bell
                    && !self.active_tab_ids.values().any(|i| i == &tab.id),
                is_flashing_bell: tab.tab_bell_flash
                    && !self.active_tab_ids.values().any(|i| i == &tab.id),
                attention: self.tab_attention(tab),
            };
            tab_infos_for_screen_state.insert(tab.position, tab_info_for_screen);
        }
        for (client_id, active_tab_index) in self.active_tab_ids.iter() {
            let mut plugin_tab_updates = vec![];
            for tab in self.tabs.values() {
                let other_focused_clients: Vec<ClientId> = if self.session_is_mirrored {
                    vec![]
                } else {
                    self.active_tab_ids
                        .iter()
                        .filter(|(c_id, tab_position)| {
                            **tab_position == tab.id && *c_id != client_id
                        })
                        .map(|(c_id, _)| c_id)
                        .copied()
                        .collect()
                };
                let (active_swap_layout_name, is_swap_layout_dirty) = tab.swap_layout_info();
                let tab_viewport = tab.get_viewport();
                let tab_display_area = tab.get_display_area();
                let selectable_tiled_panes_count = tab.get_selectable_tiled_panes_count();
                let selectable_floating_panes_count = tab.get_selectable_floating_panes_count();
                let tab_info_for_plugins = TabInfo {
                    position: tab.position,
                    name: tab
                        .single_pane_tab_name()
                        .unwrap_or_else(|| tab.name.clone()),
                    active: *active_tab_index == tab.id,
                    panes_to_hide: tab.panes_to_hide_count(),
                    is_fullscreen_active: tab.is_fullscreen_active(),
                    is_sync_panes_active: tab.is_sync_panes_active(),
                    are_floating_panes_visible: tab.are_floating_panes_visible(),
                    other_focused_client_slots: self
                        .display_slots_of_clients(&other_focused_clients),
                    other_focused_clients,
                    active_swap_layout_name,
                    is_swap_layout_dirty,
                    viewport_rows: tab_viewport.rows,
                    viewport_columns: tab_viewport.cols,
                    display_area_rows: tab_display_area.rows,
                    display_area_columns: tab_display_area.cols,
                    selectable_tiled_panes_count,
                    selectable_floating_panes_count,
                    tab_id: tab.id,
                    has_bell_notification: tab.tab_has_pending_bell && *active_tab_index != tab.id,
                    is_flashing_bell: tab.tab_bell_flash && *active_tab_index != tab.id,
                    attention: self.tab_attention(tab),
                };
                plugin_tab_updates.push(tab_info_for_plugins);
            }
            plugin_tab_updates.sort_by(|a, b| a.position.cmp(&b.position));
            let target_plugin_ids = self.targeted_plugin_ids(*client_id, EventType::TabUpdate);
            for plugin_id in target_plugin_ids {
                plugin_updates.push((
                    Some(plugin_id),
                    Some(*client_id),
                    Event::TabUpdate(plugin_tab_updates.clone()),
                ));
            }
        }
        self.bus
            .senders
            .send_to_plugin(PluginInstruction::Update(plugin_updates))
            .context("failed to update tabs")?;
        Ok(tab_infos_for_screen_state.values().cloned().collect())
    }
    fn generate_and_report_pane_state(&mut self) -> Result<PaneManifest> {
        // A broadcast report reflects the current pane state, so it also
        // satisfies a pending title-change report. Targeted reports only reach
        // one plugin, so other plugins still need the coalesced broadcast.
        if self.state_report_target.is_none() {
            self.pane_state_report_pending = false;
        }
        let mut pane_manifest = PaneManifest::default();
        for tab in self.tabs.values() {
            let mut pane_infos = tab.pane_infos();
            self.decorate_pane_infos(&mut pane_infos);
            pane_manifest.panes.insert(tab.position, pane_infos);
        }
        let mut plugin_updates = vec![];
        let client_ids: Vec<ClientId> = self.active_tab_ids.keys().copied().collect();
        for client_id in client_ids {
            let target_plugin_ids = self.targeted_plugin_ids(client_id, EventType::PaneUpdate);
            for plugin_id in target_plugin_ids {
                plugin_updates.push((
                    Some(plugin_id),
                    Some(client_id),
                    Event::PaneUpdate(pane_manifest.clone()),
                ));
            }
        }
        if !plugin_updates.is_empty() {
            self.bus
                .senders
                .send_to_plugin(PluginInstruction::Update(plugin_updates))
                .context("failed to update pane state")?;
        }

        Ok(pane_manifest)
    }

    fn flush_pending_pane_state_report(&mut self) -> Result<()> {
        if !self.pane_state_report_pending {
            return Ok(());
        }
        self.generate_and_report_pane_state().map(|_| ())
    }

    fn report_pane_and_tab_state_to_plugin(
        &mut self,
        plugin_id: PluginId,
        client_id: ClientId,
    ) -> Result<()> {
        self.state_report_target = Some((plugin_id, client_id));
        let pane_state = self.generate_and_report_pane_state();
        let tab_state = self.generate_and_report_tab_state();
        self.state_report_target = None;
        pane_state?;
        tab_state?;
        Ok(())
    }

    pub(crate) fn report_mode_info_to_plugin(
        &mut self,
        plugin_id: PluginId,
        client_id: ClientId,
    ) -> Result<()> {
        let mut mode_info = self
            .mode_info
            .get(&client_id)
            .cloned()
            .unwrap_or_else(|| self.default_mode_info.clone());
        mode_info.remote_client = self.client_location(client_id);
        self.bus
            .senders
            .send_to_plugin(PluginInstruction::Update(vec![(
                Some(plugin_id),
                Some(client_id),
                Event::ModeUpdate(mode_info),
            )]))
            .context("failed to report mode info to plugin")
    }

    fn collect_pane_list(&self, show_all: bool) -> Result<ListPanesResponse> {
        fn should_include_pane(pane_info: &PaneInfo, show_all: bool) -> bool {
            pane_info.is_selectable || show_all
        }

        fn create_pane_list_entry(pane_info: PaneInfo, tab: &crate::tab::Tab) -> PaneListEntry {
            PaneListEntry {
                pane_info,
                tab_id: tab.id,
                tab_position: tab.position,
                tab_name: tab.name.clone(),
                pane_command: None,
                pane_cwd: None,
            }
        }

        fn sort_panes_by_tab_and_type(pane_entries: &mut [PaneListEntry]) {
            pane_entries.sort_by_key(|e| (e.tab_position, !e.pane_info.is_plugin, e.pane_info.id));
        }

        let mut pane_entries = Vec::new();

        for tab in self.tabs.values() {
            let mut pane_infos = tab.pane_infos();
            self.decorate_pane_infos(&mut pane_infos);

            for pane_info in pane_infos {
                if should_include_pane(&pane_info, show_all) {
                    pane_entries.push(create_pane_list_entry(pane_info, tab));
                }
            }
        }

        sort_panes_by_tab_and_type(&mut pane_entries);
        Ok(pane_entries)
    }

    fn collect_tab_list(&self, _client_id: ClientId) -> Result<ListTabsResponse> {
        let mut tab_infos = Vec::new();

        for tab in self.tabs.values() {
            if let Some(tab_info) = self.get_tab_info(tab.id) {
                tab_infos.push(tab_info);
            }
        }

        // Sort by position (display order)
        tab_infos.sort_by_key(|t| t.position);

        Ok(tab_infos)
    }

    fn get_current_tab_info(&self, client_id: ClientId) -> Result<Option<TabInfo>> {
        match self.active_tab_ids.get(&client_id) {
            Some(active_tab_id) => Ok(self.get_tab_info(*active_tab_id)),
            None => Ok(None),
        }
    }

    fn update_single_pane_tab_names(&mut self) -> bool {
        let current: HashMap<usize, Option<String>> = self
            .tabs
            .values()
            .map(|tab| (tab.id, tab.single_pane_tab_name()))
            .collect();
        if current != self.last_single_pane_tab_names {
            self.last_single_pane_tab_names = current;
            true
        } else {
            false
        }
    }
    fn assign_display_slot(&mut self, client_id: ClientId) {
        let mut display_slots = self.client_display_slots.borrow_mut();
        if display_slots.contains_key(&client_id) {
            return;
        }
        let taken: HashSet<usize> = display_slots.values().copied().collect();
        let mut slot = 1;
        while taken.contains(&slot) {
            slot += 1;
        }
        display_slots.insert(client_id, slot);
    }
    fn display_slots_of_clients(&self, client_ids: &[ClientId]) -> Vec<usize> {
        let display_slots = self.client_display_slots.borrow();
        client_ids
            .iter()
            .map(|client_id| display_slots.get(client_id).copied().unwrap_or(0))
            .collect()
    }
    fn report_plugin_tab_indices(&mut self) {
        let mut current: HashMap<PluginId, usize> = HashMap::new();
        for tab in self.tabs.values() {
            for plugin_id in tab.get_plugin_ids() {
                current.insert(plugin_id, tab.position);
            }
        }
        if current == self.last_reported_plugin_tab_indices {
            return;
        }
        let tab_indices: Vec<(PluginId, usize)> = current
            .iter()
            .map(|(plugin_id, tab_index)| (*plugin_id, *tab_index))
            .collect();
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::UpdatePluginTabIndices(tab_indices));
        self.last_reported_plugin_tab_indices = current;
    }
    fn apply_pending_selectable_panes(&mut self) {
        if self.pending_selectable_panes.is_empty() {
            return;
        }
        let pending: Vec<(PaneId, bool)> = self.pending_selectable_panes.drain().collect();
        for (pane_id, selectable) in pending {
            let tab = self
                .tabs
                .values_mut()
                .find(|tab| tab.has_pane_with_pid(&pane_id));
            match tab {
                Some(tab) => tab.set_pane_selectable(pane_id, selectable),
                None => {
                    self.pending_selectable_panes.insert(pane_id, selectable);
                },
            }
        }
    }
    fn report_client_visible_plugins(&mut self) {
        let mut visible: HashMap<ClientId, HashSet<PluginId>> = HashMap::new();
        for (client_id, tab_id) in self.active_tab_ids.iter() {
            if let Some(tab) = self.tabs.get(tab_id) {
                visible.insert(
                    *client_id,
                    tab.get_plugin_ids()
                        .into_iter()
                        .chain(tab.popup_plugin_ids_for_client(*client_id))
                        .collect(),
                );
            }
        }
        if visible == self.last_reported_client_visible_plugins {
            return;
        }
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::UpdateClientVisiblePlugins(
                visible.clone(),
            ));
        self.last_reported_client_visible_plugins = visible;
    }
    fn log_and_report_session_state(&mut self) -> Result<()> {
        let err_context = || format!("Failed to log and report session state");
        self.apply_pending_selectable_panes();

        self.update_active_pane_ids();
        self.revert_fit_disabled_without_reference_client()
            .with_context(err_context)?;
        self.reconcile_all_single_pane_focus();
        self.report_plugin_tab_indices();
        self.report_client_visible_plugins();
        self.sync_plugin_visibility();
        // generate own session info
        let pane_manifest = self.generate_and_report_pane_state()?;
        let tab_infos = self.generate_and_report_tab_state()?;

        // Lazy-load layouts on first call if cache is empty
        // After that, cache is updated by watcher via UpdateAvailableLayouts instruction
        if self.cached_layouts.is_empty() {
            #[cfg(not(test))]
            {
                let (layouts, errors) = Layout::list_available_layouts(
                    self.layout_dir.clone(),
                    &self.default_layout_name,
                );
                self.cached_layouts = layouts;
                self.cached_layout_errors = errors;
            }
            #[cfg(test)]
            {
                self.cached_layouts = vec![];
                self.cached_layout_errors = vec![];
            }
        }
        let available_layouts = self.cached_layouts.clone();
        let creation_time = {
            // The socket is named by the stable session id, not the display name.
            let sock_path = zellij_utils::consts::session_id_socket_path(&self.session_id);
            std::fs::metadata(&sock_path)
                .ok()
                .and_then(|f| f.created().ok().or_else(|| f.modified().ok()))
                .and_then(|d| d.elapsed().ok())
                .map(|d| Duration::from_secs(d.as_secs()))
                .unwrap_or_default()
        };
        let session_info = SessionInfo {
            name: self.session_name.clone(),
            tabs: tab_infos,
            panes: pane_manifest,
            connected_clients: self.active_tab_ids.keys().len(),
            is_current_session: true,
            available_layouts,
            web_clients_allowed: self.web_sharing.web_clients_allowed(),
            web_client_count: self
                .connected_clients
                .borrow()
                .iter()
                .filter(|(_client_id, is_web_client)| **is_web_client)
                .count(),
            plugins: Default::default(), // these are filled in by the wasm thread
            tab_history: self.tab_history.clone(),
            pane_history: self
                .pane_history
                .iter()
                .map(|(k, v)| (*k, v.iter().map(|v| (*v).into()).collect()))
                .collect(),
            creation_time,
            attention_muted: self.attention.session_is_muted(),
        };
        self.bus
            .senders
            .send_to_background_jobs(BackgroundJob::ReportSessionInfo(
                self.session_name.to_owned(),
                session_info.clone(),
            ))
            .with_context(err_context)?;

        self.peer_sessions_cache
            .insert(self.session_name.clone(), session_info);
        let mut live_sessions: Vec<SessionInfo> =
            self.peer_sessions_cache.values().cloned().collect();
        for info in live_sessions.iter_mut() {
            info.is_current_session = info.name == self.session_name;
        }
        let resurrectable_sessions: Vec<(String, Duration)> = self
            .resurrectable_sessions_cache
            .iter()
            .map(|(n, d)| (n.clone(), *d))
            .collect();
        self.bus
            .senders
            .send_to_plugin(PluginInstruction::Update(vec![(
                None,
                None,
                Event::SessionUpdate(live_sessions, resurrectable_sessions),
            )]))
            .with_context(err_context)?;

        self.bus
            .senders
            .send_to_background_jobs(BackgroundJob::QueryZellijWebServerStatus)
            .with_context(err_context)?;

        self.report_mobile_state();
        Ok(())
    }
    fn report_mobile_state(&mut self) {
        let structured_clients = self.structured_render_clients.borrow();
        let web_client_ids: Vec<ClientId> = self
            .connected_clients
            .borrow()
            .iter()
            .filter(|(client_id, is_web_client)| {
                **is_web_client
                    && !structured_clients
                        .get(*client_id)
                        .map(|state| state.enabled)
                        .unwrap_or(false)
            })
            .map(|(client_id, _)| *client_id)
            .collect();
        drop(structured_clients);
        if web_client_ids.is_empty() {
            self.last_mobile_state_sent
                .retain(|client_id, _| self.connected_clients.borrow().contains_key(client_id));
            return;
        }

        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let now = Instant::now();
        let mut tabs: Vec<MobileTabPayload> = Vec::new();
        let mut panes: Vec<MobilePanePayload> = Vec::new();
        for tab in self.tabs.values() {
            tabs.push(MobileTabPayload {
                position: tab.position,
                name: tab.name.clone(),
                active: self.active_tab_ids.values().any(|i| i == &tab.id),
            });
            let activity = tab.pane_last_activity();
            for pane_info in tab.pane_infos() {
                if pane_info.is_suppressed || !pane_info.is_selectable {
                    continue;
                }
                let pane_id = if pane_info.is_plugin {
                    PaneId::Plugin(pane_info.id)
                } else {
                    PaneId::Terminal(pane_info.id)
                };
                let last_activity_secs_ago = self
                    .pane_output_activity
                    .get(&pane_id)
                    .map(|instant| now.saturating_duration_since(*instant).as_secs())
                    .or_else(|| activity.get(&pane_id).copied())
                    .unwrap_or_default();
                panes.push(MobilePanePayload {
                    tab_position: tab.position,
                    pane_id: pane_info.id,
                    is_plugin: pane_info.is_plugin,
                    title: pane_info.title.clone(),
                    is_floating: pane_info.is_floating,
                    last_activity_secs_ago,
                });
            }
        }
        tabs.sort_by_key(|t| t.position);

        {
            let live_pane_ids: HashSet<PaneId> = self
                .tabs
                .values()
                .flat_map(|tab| tab.get_all_pane_ids())
                .collect();
            self.pane_output_activity
                .retain(|pane_id, _| live_pane_ids.contains(pane_id));
        }

        let sessions: Vec<MobileSessionPayload> = self
            .peer_sessions_cache
            .values()
            .map(|info| MobileSessionPayload {
                name: info.name.clone(),
                web_clients_allowed: info.web_clients_allowed,
                tab_count: info.tabs.len(),
                pane_count: info.panes.panes.values().map(|p| p.len()).sum(),
                connected_clients: info.connected_clients,
                creation_secs_ago: info.creation_time.as_secs(),
            })
            .collect();

        for client_id in web_client_ids {
            let active_pane = self
                .get_active_tab(client_id)
                .ok()
                .and_then(|tab| {
                    tab.get_active_pane_id_or_first_selectable(client_id)
                        .map(|pane_id| (tab.position, pane_id))
                })
                .map(|(tab_position, pane_id)| {
                    let (id, is_plugin) = match pane_id {
                        PaneId::Terminal(id) => (id, false),
                        PaneId::Plugin(id) => (id, true),
                    };
                    MobileActivePanePayload {
                        pane_id: id,
                        is_plugin,
                        tab_position,
                    }
                });

            let is_welcome_screen = active_pane
                .as_ref()
                .map(|ap| {
                    ap.is_plugin
                        && panes
                            .iter()
                            .find(|p| p.pane_id == ap.pane_id && p.is_plugin)
                            .map(|p| p.title == "welcome-screen")
                            .unwrap_or(false)
                })
                .unwrap_or(false);

            let prefs = self.mobile_web_prefs.get(&client_id).copied();
            let active_pane_is_fullscreen = self
                .get_active_tab(client_id)
                .ok()
                .map(|tab| tab.is_fullscreen_active())
                .unwrap_or(false);
            // Defaults must describe what the server has actually applied: a client that never
            // sent preferences has nothing fullscreened, and participates in the tab min-size
            // rule. Reporting an unapplied `single_pane` desynchronises the browser, which then
            // asserts the stale value on its next unrelated preference change.
            let render_prefs = zellij_utils::ipc::MobileRenderPrefsPayload {
                single_pane: prefs.map(|p| p.single_pane).unwrap_or(false),
                fit: prefs.map(|p| p.fit).unwrap_or(true),
                active_pane_is_fullscreen,
            };

            let desktop_client_connected = self.has_reference_client(client_id);
            let desktop_size =
                self.reference_size_for_client(client_id)
                    .map(|s| MobileSizePayload {
                        cols: s.cols,
                        rows: s.rows,
                    });

            let payload = MobileStatePayload {
                session_name: self.session_name.clone(),
                now_secs,
                is_welcome_screen,
                desktop_client_connected,
                desktop_size,
                active_pane,
                tabs: tabs.clone(),
                panes: panes.clone(),
                sessions: sessions.clone(),
                render_prefs,
            };

            let mut comparable = payload.clone();
            comparable.now_secs = 0;
            for pane in comparable.panes.iter_mut() {
                pane.last_activity_secs_ago = 0;
            }
            if self.last_mobile_state_sent.get(&client_id) == Some(&comparable) {
                continue;
            }

            if let Some(os_input) = &self.bus.os_input {
                let _ =
                    os_input.send_to_client(client_id, ServerToClientMsg::MobileState { payload });
            }
            self.last_mobile_state_sent.insert(client_id, comparable);
        }

        let connected = self.connected_clients.borrow();
        self.last_mobile_state_sent
            .retain(|client_id, _| connected.contains_key(client_id));
    }
    fn dump_layout_to_hd(&mut self) -> Result<bool> {
        let err_context = || format!("Failed to log and report session state");
        let Some(session_layout_metadata) =
            self.publication_layout_metadata(Some(self.default_shell.clone()), None)
        else {
            return Ok(false);
        };
        self.bus
            .senders
            .send_to_plugin(PluginInstruction::LogLayoutToHd(session_layout_metadata))
            .with_context(err_context)?;

        Ok(true)
    }
    fn handle_save_session(
        &mut self,
        client_id: ClientId,
        completion_tx: Option<NotificationEnd>,
    ) -> Result<()> {
        let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
        let result: Result<()> = (|| {
            let err_context = || "Failed to save session";
            let session_layout_metadata = if self.session_serialization {
                self.publication_layout_metadata(Some(self.default_shell.clone()), None)
            } else {
                Some(SessionLayoutMetadata::new(self.default_layout.clone()))
            };
            let Some(session_layout_metadata) = session_layout_metadata else {
                let instruction = ScreenInstruction::SaveSession(client_id, completion_tx.take());
                if let Err((instruction, error)) =
                    self.bus.senders.send_to_screen_recoverable(instruction)
                {
                    if let ScreenInstruction::SaveSession(_, Some(completion)) = instruction {
                        *completion_tx = Some(completion);
                    }
                    return Err(error).with_context(err_context);
                }
                return Ok(());
            };

            self.update_active_pane_ids();
            let pane_manifest = self.generate_and_report_pane_state()?;
            let tab_infos = self.generate_and_report_tab_state()?;

            #[cfg(not(test))]
            let (available_layouts, _layout_errors) =
                Layout::list_available_layouts(self.layout_dir.clone(), &self.default_layout_name);
            #[cfg(test)]
            let available_layouts = vec![];

            let creation_time = {
                // The socket is named by the stable session id, not the display name.
                let sock_path = zellij_utils::consts::session_id_socket_path(&self.session_id);
                std::fs::metadata(&sock_path)
                    .ok()
                    .and_then(|f| f.created().ok().or_else(|| f.modified().ok()))
                    .and_then(|d| d.elapsed().ok())
                    .map(|d| Duration::from_secs(d.as_secs()))
                    .unwrap_or_default()
            };
            let session_info = SessionInfo {
                name: self.session_name.clone(),
                tabs: tab_infos,
                panes: pane_manifest,
                connected_clients: self.active_tab_ids.keys().len(),
                is_current_session: true,
                available_layouts,
                web_clients_allowed: self.web_sharing.web_clients_allowed(),
                web_client_count: self
                    .connected_clients
                    .borrow()
                    .iter()
                    .filter(|(_client_id, is_web_client)| **is_web_client)
                    .count(),
                plugins: Default::default(),
                tab_history: self.tab_history.clone(),
                pane_history: self
                    .pane_history
                    .iter()
                    .map(|(k, v)| (*k, v.iter().map(|v| (*v).into()).collect()))
                    .collect(),
                creation_time,
                attention_muted: self.attention.session_is_muted(),
            };

            let instruction = PtyInstruction::SaveSessionToDisk {
                session_name: self.session_name.clone(),
                session_info,
                session_layout_metadata,
                completion_tx: completion_tx.take(),
            };
            if let Err((instruction, error)) = self.bus.senders.send_to_pty_recoverable(instruction)
            {
                if let PtyInstruction::SaveSessionToDisk {
                    completion_tx: Some(completion),
                    ..
                } = instruction
                {
                    *completion_tx = Some(completion);
                }
                return Err(error).with_context(err_context);
            }
            Ok(())
        })();
        if let Err(error) = result {
            log::error!("Failed to save session: {error:#}");
            if let Some(completion) = completion_tx.as_mut() {
                completion.set_exit_status(1);
                completion.set_error_message(format!("{error:#}"));
            }
        }
        Ok(())
    }
    fn session_infos_changed(
        old_infos: &BTreeMap<String, SessionInfo>,
        new_infos: &BTreeMap<String, SessionInfo>,
        old_resurrectable: &BTreeMap<String, Duration>,
        new_resurrectable: &BTreeMap<String, Duration>,
    ) -> bool {
        old_infos.len() != new_infos.len()
            || old_infos.iter().any(|(name, old)| {
                new_infos.get(name).map_or(true, |new| {
                    old.name != new.name
                        || old.tabs != new.tabs
                        || old.panes != new.panes
                        || old.connected_clients != new.connected_clients
                        || old.is_current_session != new.is_current_session
                        || old.available_layouts != new.available_layouts
                        || old.plugins != new.plugins
                        || old.web_clients_allowed != new.web_clients_allowed
                        || old.web_client_count != new.web_client_count
                        || old.tab_history != new.tab_history
                        || old.pane_history != new.pane_history
                        || old.attention_muted != new.attention_muted
                })
            })
            || !old_resurrectable.keys().eq(new_resurrectable.keys())
    }
    pub fn update_session_infos(
        &mut self,
        new_session_infos: BTreeMap<String, SessionInfo>,
        resurrectable_sessions: BTreeMap<String, Duration>,
        requesting_plugin: Option<(u32, ClientId)>,
    ) -> Result<()> {
        let session_infos_changed = Self::session_infos_changed(
            &self.peer_sessions_cache,
            &new_session_infos,
            &self.resurrectable_sessions_cache,
            &resurrectable_sessions,
        );
        self.peer_sessions_cache = new_session_infos;
        self.resurrectable_sessions_cache = resurrectable_sessions;
        if let Some((plugin_id, client_id)) = requesting_plugin.filter(|_| session_infos_changed) {
            self.bus
                .senders
                .send_to_plugin(PluginInstruction::Update(vec![(
                    Some(plugin_id),
                    Some(client_id),
                    Event::SessionUpdate(
                        self.peer_sessions_cache.values().cloned().collect(),
                        self.resurrectable_sessions_cache
                            .iter()
                            .map(|(n, c)| (n.clone(), c.clone()))
                            .collect(),
                    ),
                )]))
                .context("failed to update session info")?;
        }
        self.report_mobile_state();
        Ok(())
    }

    pub fn update_available_layouts(
        &mut self,
        layouts: Vec<LayoutInfo>,
        errors: Vec<LayoutWithError>,
    ) {
        self.cached_layouts = layouts;
        self.cached_layout_errors = errors;
    }

    pub fn start_rename_pane_with_pane_id(&mut self, pane_id: PaneId, client_id: ClientId) {
        let already_focused = self.get_active_pane_id(&client_id) == Some(pane_id);
        if !already_focused {
            self.focus_pane_with_id(pane_id, true, false, client_id)
                .non_fatal();
        }
        let mut found = false;
        for tab in self.tabs.values_mut() {
            if let Some(pane) = tab.get_pane_with_id_mut(pane_id) {
                pane.store_pane_name();
                pane.update_name("\0");
                pane.set_should_render(true);
                found = true;
                break;
            }
        }
        if found {
            self.rename_pane_targets.insert(client_id, pane_id);
            self.log_and_report_session_state().non_fatal();
        }
    }
    pub fn start_rename_tab_with_tab_id(&mut self, tab_id: usize, client_id: ClientId) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.prev_name = tab.name.clone();
            tab.name = String::new();
            self.rename_tab_targets.insert(client_id, tab_id);
            self.log_and_report_session_state().non_fatal();
        }
    }
    /// Routes an untargeted paste by the client's current mode, which only
    /// the server knows. While the client edits a field it goes to that field
    /// as text, without control characters or line breaks: a lone BS, DEL or
    /// NUL would act as an edit, and a search term with a control character
    /// is discarded. Otherwise, and always from the CLI, it is handed back for
    /// the pane, which scrolls to the bottom. Returns the paste when it is for
    /// the pane.
    fn route_untargeted_paste(
        &mut self,
        bytes: Vec<u8>,
        client_id: ClientId,
        from_cli: bool,
    ) -> Result<Option<Vec<u8>>> {
        let mode = self.get_client_input_mode(client_id);
        let editing_a_field = matches!(
            mode,
            Some(
                InputMode::RenameTab
                    | InputMode::RenameSession
                    | InputMode::RenamePane
                    | InputMode::EnterSearch
            )
        );
        if from_cli || !editing_a_field {
            return Ok(Some(bytes));
        }
        let text =
            clean_string_from_control_and_linebreak(&String::from_utf8_lossy(&bytes)).into_bytes();
        if text.is_empty() {
            return Ok(None);
        }
        match mode {
            Some(InputMode::RenameTab) => self.update_active_tab_name(text, client_id)?,
            Some(InputMode::RenameSession) => self.update_session_name_draft(text, client_id)?,
            Some(InputMode::RenamePane) if self.rename_pane_targets.contains_key(&client_id) => {
                self.update_rename_target_pane_name(text, client_id);
            },
            Some(InputMode::RenamePane) => self
                .get_active_tab_mut(client_id)?
                .update_active_pane_name(text, client_id)?,
            _ => self
                .get_active_tab_mut(client_id)?
                .update_search_term(text, client_id)?,
        }
        self.log_and_report_session_state()?;
        Ok(None)
    }
    fn update_rename_target_pane_name(&mut self, buf: Vec<u8>, client_id: ClientId) -> bool {
        let Some(pane_id) = self.rename_pane_targets.get(&client_id).copied() else {
            return false;
        };
        let Ok(s) = str::from_utf8(&buf) else {
            return true;
        };
        let to_update = match s {
            "\0" | "\u{007F}" | "\u{0008}" => s.to_owned(),
            _ => clean_string_from_control_and_linebreak(s).to_string(),
        };
        for tab in self.tabs.values_mut() {
            if let Some(pane) = tab.get_pane_with_id_mut(pane_id) {
                pane.update_name(&to_update);
                pane.set_should_render(true);
                break;
            }
        }
        true
    }
    fn undo_rename_of_target_pane(&mut self, client_id: ClientId) -> bool {
        let Some(pane_id) = self.rename_pane_targets.get(&client_id).copied() else {
            return false;
        };
        for tab in self.tabs.values_mut() {
            if let Some(pane) = tab.get_pane_with_id_mut(pane_id) {
                pane.load_pane_name();
                pane.set_should_render(true);
                break;
            }
        }
        true
    }
    pub fn update_active_tab_name(&mut self, buf: Vec<u8>, client_id: ClientId) -> Result<()> {
        let err_context =
            || format!("failed to update active tabs name for client id: {client_id:?}");
        if let Some(tab_id) = self.rename_tab_targets.get(&client_id).copied() {
            let s = str::from_utf8(&buf)
                .with_context(|| format!("failed to construct tab name from buf: {buf:?}"))
                .with_context(err_context)?;
            if let Some(tab) = self.tabs.get_mut(&tab_id) {
                match s {
                    "\0" => {
                        tab.name = String::new();
                    },
                    "\u{007F}" | "\u{0008}" => {
                        zellij_utils::graphemes::pop_cluster(&mut tab.name);
                    },
                    c => {
                        tab.name
                            .push_str(&clean_string_from_control_and_linebreak(c));
                    },
                }
            }
            return self
                .log_and_report_session_state()
                .with_context(err_context);
        }

        let client_id = if self.get_active_tab(client_id).is_ok() {
            Some(client_id)
        } else {
            self.get_first_client_id()
        };

        match client_id {
            Some(client_id) => {
                let s = str::from_utf8(&buf)
                    .with_context(|| format!("failed to construct tab name from buf: {buf:?}"))
                    .with_context(err_context)?;
                match self.get_active_tab_mut(client_id) {
                    Ok(active_tab) => {
                        match s {
                            "\0" => {
                                active_tab.name = String::new();
                            },
                            "\u{007F}" | "\u{0008}" => {
                                // delete and backspace keys
                                zellij_utils::graphemes::pop_cluster(&mut active_tab.name);
                            },
                            c => {
                                active_tab
                                    .name
                                    .push_str(&clean_string_from_control_and_linebreak(c));
                            },
                        }
                        self.log_and_report_session_state()
                            .with_context(err_context)
                    },
                    Err(err) => {
                        Err::<(), _>(err).with_context(err_context).non_fatal();
                        Ok(())
                    },
                }
            },
            None => Ok(()),
        }
    }
    pub fn undo_active_rename_tab(&mut self, client_id: ClientId) -> Result<()> {
        let err_context = || format!("failed to undo active tab rename for client {}", client_id);
        if let Some(tab_id) = self.rename_tab_targets.get(&client_id).copied() {
            if let Some(tab) = self.tabs.get_mut(&tab_id) {
                if tab.name != tab.prev_name {
                    tab.name = tab.prev_name.clone();
                }
            }
            return self
                .log_and_report_session_state()
                .context("failed to undo renaming of target tab");
        }

        let client_id = if self.get_active_tab(client_id).is_ok() {
            Some(client_id)
        } else {
            self.get_first_client_id()
        };
        match client_id {
            Some(client_id) => {
                match self.get_active_tab_mut(client_id) {
                    Ok(active_tab) => {
                        if active_tab.name != active_tab.prev_name {
                            active_tab.name = active_tab.prev_name.clone();
                            self.log_and_report_session_state()
                                .context("failed to undo renaming of active tab")?;
                        }
                    },
                    Err(err) => Err::<(), _>(err).with_context(err_context).non_fatal(),
                };
                Ok(())
            },
            None => Ok(()),
        }
    }

    pub fn move_active_tab_to_left(&mut self, client_id: ClientId) -> Result<()> {
        let err_context = || "Failed to move active tab left";
        if self.tabs.len() < 2 {
            debug!("cannot move tab to left: only one tab exists");
            return Ok(());
        }
        let Some(client_id) = self.client_id(client_id) else {
            return Ok(());
        };

        match self.get_active_tab(client_id) {
            Ok(active_tab) => {
                let active_tab_pos = active_tab.position;
                if active_tab_pos == 0 {
                    self.rotate_tab_positions_left();
                } else {
                    self.switch_tabs(active_tab_pos, active_tab_pos.saturating_sub(1));
                }
                self.log_and_report_session_state()
                    .context("failed to move tab to left")?;
            },
            Err(err) => Err::<(), _>(err).with_context(err_context).non_fatal(),
        }
        Ok(())
    }

    fn client_id(&mut self, client_id: ClientId) -> Option<ClientId> {
        if self.get_active_tab(client_id).is_ok() {
            Some(client_id)
        } else {
            self.get_first_client_id()
        }
    }

    /// Switches tabs at two positions, swapping their display order.
    ///
    /// # Arguments
    /// * `active_tab_pos` - Current position of active tab (0-based)
    /// * `other_tab_pos` - Position to swap with (0-based)
    ///
    /// NOTE: this expects positions rather than IDs (see distinction at top of file)
    fn switch_tabs(&mut self, active_tab_pos: usize, other_tab_pos: usize) {
        let Some(active_tab_id) = self
            .tabs
            .values()
            .find(|t| t.position == active_tab_pos)
            .map(|t| t.id)
        else {
            log::error!("Failed to find active tab at position: {}", active_tab_pos);
            return;
        };
        let Some(other_tab_id) = self
            .tabs
            .values()
            .find(|t| t.position == other_tab_pos)
            .map(|t| t.id)
        else {
            log::error!(
                "Failed to find tab to switch to at position: {}",
                other_tab_pos
            );
            return;
        };

        if active_tab_id == other_tab_id {
            log::error!("Cannot switch tab {} with itself", active_tab_id);
            return;
        }
        let Some(mut active_tab) = self.tabs.remove(&active_tab_id) else {
            warn!("failed to switch tabs: tab {} not found", active_tab_id);
            return;
        };
        let Some(mut other_tab) = self.tabs.remove(&other_tab_id) else {
            warn!("failed to switch tabs: tab {} not found", other_tab_id);
            self.tabs.insert(active_tab_id, active_tab);
            return;
        };

        std::mem::swap(&mut active_tab.position, &mut other_tab.position);

        self.tabs.insert(active_tab_id, active_tab);
        self.tabs.insert(other_tab_id, other_tab);
    }

    fn rotate_tab_positions_left(&mut self) {
        let last_position = self.tabs.len().saturating_sub(1);
        for tab in self.tabs.values_mut() {
            tab.position = if tab.position == 0 {
                last_position
            } else {
                tab.position.saturating_sub(1)
            };
        }
    }

    fn rotate_tab_positions_right(&mut self) {
        let num_tabs = self.tabs.len();
        for tab in self.tabs.values_mut() {
            tab.position = (tab.position + 1) % num_tabs;
        }
    }

    pub fn move_active_tab_to_right(&mut self, client_id: ClientId) -> Result<()> {
        let err_context = || "Failed to move active tab right ";
        if self.tabs.len() < 2 {
            debug!("cannot move tab to right: only one tab exists");
            return Ok(());
        }
        let Some(client_id) = self.client_id(client_id) else {
            return Ok(());
        };

        match self.get_active_tab(client_id) {
            Ok(active_tab) => {
                let active_tab_pos = active_tab.position;
                if active_tab_pos == self.tabs.len().saturating_sub(1) {
                    self.rotate_tab_positions_right();
                } else {
                    self.switch_tabs(active_tab_pos, active_tab_pos + 1);
                }
                self.log_and_report_session_state()
                    .context("failed to move tab to the right")?;
            },
            Err(err) => Err::<(), _>(err).with_context(err_context).non_fatal(),
        }
        Ok(())
    }

    pub fn move_tab_by_id(&mut self, tab_id: usize, direction: Direction) -> Result<bool> {
        if !self.tabs.contains_key(&tab_id) {
            log::error!("Tab with id {} not found", tab_id);
            return Ok(false);
        }
        if self.tabs.len() < 2 {
            return Ok(true);
        }
        if let Some(tab) = self.tabs.get(&tab_id) {
            let tab_pos = tab.position;
            let num_tabs = self.tabs.len();
            match direction {
                Direction::Left => {
                    if tab_pos == 0 {
                        self.rotate_tab_positions_left();
                    } else {
                        self.switch_tabs(tab_pos, tab_pos.saturating_sub(1));
                    }
                },
                Direction::Right => {
                    if tab_pos == num_tabs.saturating_sub(1) {
                        self.rotate_tab_positions_right();
                    } else {
                        self.switch_tabs(tab_pos, tab_pos + 1);
                    }
                },
                _ => return Ok(true),
            }
            self.log_and_report_session_state().non_fatal();
        }
        Ok(true)
    }

    pub fn move_tab_to_position(&mut self, tab_id: usize, position: usize) -> bool {
        let Some(current_position) = self.tabs.get(&tab_id).map(|t| t.position) else {
            log::error!("Tab with id {} not found", tab_id);
            return false;
        };
        let target = position.min(self.tabs.len().saturating_sub(1));
        if target == current_position {
            return true;
        }
        for tab in self.tabs.values_mut() {
            if tab.id == tab_id {
                tab.position = target;
            } else if current_position < target
                && tab.position > current_position
                && tab.position <= target
            {
                tab.position -= 1;
            } else if target < current_position
                && tab.position >= target
                && tab.position < current_position
            {
                tab.position += 1;
            }
        }
        self.log_and_report_session_state().non_fatal();
        true
    }

    pub fn change_mode(
        &mut self,
        new_mode: InputMode,
        base_mode: Option<InputMode>,
        client_id: ClientId,
    ) -> Result<()> {
        self.ensure_client_keybinds(client_id);
        let mut mode_info = self
            .mode_info
            .get(&client_id)
            .cloned()
            .unwrap_or_else(|| self.default_mode_info.clone());
        let previous_mode = mode_info.mode;
        mode_info.mode = new_mode;
        mode_info.base_mode = base_mode;
        let pending_session_rename = if new_mode == InputMode::RenameSession {
            if !self.session_rename_drafts.contains_key(&client_id) {
                self.session_rename_drafts
                    .insert(client_id, self.session_name.clone());
            }
            None
        } else {
            self.session_rename_drafts.get(&client_id).cloned()
        };
        if let Some(new_name) = pending_session_rename {
            if new_name != self.session_name {
                self.begin_session_rename(new_name, client_id, true, None)?;
            } else {
                self.session_rename_drafts.remove(&client_id);
            }
        } else if new_mode != InputMode::RenameSession {
            self.session_rename_drafts.remove(&client_id);
        }
        let displayed_session_name = self.displayed_session_name(client_id);
        if mode_info.session_name.as_ref() != Some(&displayed_session_name) {
            mode_info.session_name = Some(displayed_session_name);
        }
        mode_info.remote_client = self.client_location(client_id);

        // If we leave the Search-related modes, we need to clear all previous searches
        let search_related_modes = [InputMode::EnterSearch, InputMode::Search, InputMode::Scroll];
        if search_related_modes.contains(&previous_mode)
            && !search_related_modes.contains(&mode_info.mode)
        {
            active_tab!(self, client_id, |tab: &mut Tab| tab.clear_search(client_id));
        }

        if mode_info.mode != InputMode::RenameTab {
            self.rename_tab_targets.remove(&client_id);
        }
        if mode_info.mode != InputMode::RenamePane {
            self.rename_pane_targets.remove(&client_id);
        }

        if mode_info.mode == InputMode::RenameTab
            && !self.rename_tab_targets.contains_key(&client_id)
        {
            if let Ok(active_tab) = self.get_active_tab_mut(client_id) {
                active_tab.prev_name = active_tab.name.clone();
            }
        }

        if mode_info.mode == InputMode::RenamePane
            && !self.rename_pane_targets.contains_key(&client_id)
        {
            if let Ok(active_tab) = self.get_active_tab_mut(client_id) {
                if let Some(active_pane) =
                    active_tab.get_active_pane_or_floating_pane_mut(client_id)
                {
                    active_pane.store_pane_name();
                }
            }
        }

        self.style = mode_info.style;
        self.propagate_mode_info(mode_info, client_id)?;
        Ok(())
    }

    fn displayed_session_name(&self, client_id: ClientId) -> String {
        self.session_rename_drafts
            .get(&client_id)
            .cloned()
            .unwrap_or_else(|| self.session_name.clone())
    }

    fn refresh_displayed_session_name(&mut self, client_id: ClientId) -> Result<()> {
        let mut mode_info = self
            .mode_info
            .get(&client_id)
            .cloned()
            .unwrap_or_else(|| self.default_mode_info.clone());
        mode_info.session_name = Some(self.displayed_session_name(client_id));
        self.propagate_mode_info(mode_info, client_id)
    }

    pub fn update_session_name_draft(&mut self, buf: Vec<u8>, client_id: ClientId) -> Result<()> {
        let in_rename_mode = self
            .mode_info
            .get(&client_id)
            .map(|mode_info| mode_info.mode == InputMode::RenameSession)
            .unwrap_or(false);
        if !in_rename_mode {
            return Ok(());
        }
        let Ok(s) = str::from_utf8(&buf) else {
            return Ok(());
        };
        let current_name = self.session_name.clone();
        let draft = self
            .session_rename_drafts
            .entry(client_id)
            .or_insert(current_name);
        match s {
            "\0" => draft.clear(),
            "\u{007F}" | "\u{0008}" => {
                zellij_utils::graphemes::pop_cluster(draft);
            },
            c => draft.push_str(&clean_string_from_control_and_linebreak(c)),
        }
        self.refresh_displayed_session_name(client_id)
    }

    pub fn undo_session_rename(&mut self, client_id: ClientId) -> Result<()> {
        if self.session_rename_drafts.remove(&client_id).is_some() {
            self.refresh_displayed_session_name(client_id)?;
        }
        Ok(())
    }

    fn begin_session_rename(
        &mut self,
        name: String,
        client_id: ClientId,
        popup_on_error: bool,
        completion: Option<NotificationEnd>,
    ) -> Result<()> {
        if let Err(error_text) = zellij_utils::sessions::validate_session_name(&name) {
            self.session_rename_drafts.remove(&client_id);
            self.refresh_displayed_session_name(client_id).non_fatal();
            self.report_session_rename_failure(client_id, popup_on_error, error_text.clone());
            let mut completion = crate::route::RecordedCompletion::new(completion);
            Self::record_session_rename_failure(&mut completion, &error_text);
            return Ok(());
        }
        let hook = self.session_rename_discovery.clone();
        let current_session_name = self.session_name.clone();
        let worker = match self.session_rename_worker() {
            Ok(worker) => worker,
            Err(error) => {
                let error_text =
                    format!("Could not check whether a session by this name exists: {error}");
                self.report_session_rename_failure(client_id, popup_on_error, error_text.clone());
                let mut completion = crate::route::RecordedCompletion::new(completion);
                Self::record_session_rename_failure(&mut completion, &error_text);
                return Ok(());
            },
        };
        let job = SessionRenameDiscoveryJob {
            name,
            current_session_name,
            client_id,
            discovery: hook,
            popup_on_error,
            completion,
        };
        match worker.try_send(job) {
            Ok(()) => {},
            Err(std::sync::mpsc::TrySendError::Full(job)) => {
                let error_text =
                    "Could not rename the session: another rename is already being checked";
                self.reject_session_rename_job(job, error_text);
            },
            Err(std::sync::mpsc::TrySendError::Disconnected(job)) => {
                self.session_rename_worker = None;
                let error_text =
                    "Could not check whether a session by this name exists: discovery worker stopped";
                self.reject_session_rename_job(job, error_text);
            },
        }
        Ok(())
    }

    fn session_rename_worker(
        &mut self,
    ) -> Result<std::sync::mpsc::SyncSender<SessionRenameDiscoveryJob>> {
        if let Some(worker) = self.session_rename_worker.as_ref() {
            return Ok(worker.clone());
        }
        let (worker, jobs) = std::sync::mpsc::sync_channel::<SessionRenameDiscoveryJob>(1);
        let senders = self.bus.senders.clone();
        std::thread::Builder::new()
            .name("session-rename-discovery".to_owned())
            .spawn(move || {
                while let Ok(job) = jobs.recv() {
                    let discovery = job.discovery.discover(&job.current_session_name, &job.name);
                    let commit = SessionRenameCommit {
                        name: job.name,
                        client_id: job.client_id,
                        discovery,
                        popup_on_error: job.popup_on_error,
                        completion: job.completion,
                    };
                    if senders
                        .send_to_screen(ScreenInstruction::CommitSessionRename(Box::new(commit)))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .with_context(|| "failed to start session-rename discovery worker")?;
        self.session_rename_worker = Some(worker.clone());
        Ok(worker)
    }

    fn reject_session_rename_job(&mut self, job: SessionRenameDiscoveryJob, error_text: &str) {
        self.session_rename_drafts.remove(&job.client_id);
        self.refresh_displayed_session_name(job.client_id)
            .non_fatal();
        self.report_session_rename_failure(
            job.client_id,
            job.popup_on_error,
            error_text.to_owned(),
        );
        let mut completion = crate::route::RecordedCompletion::new(job.completion);
        Self::record_session_rename_failure(&mut completion, error_text);
    }

    fn commit_session_rename(&mut self, commit: SessionRenameCommit) -> Result<()> {
        let SessionRenameCommit {
            name,
            client_id,
            discovery,
            popup_on_error,
            completion,
        } = commit;
        let mut completion = crate::route::RecordedCompletion::new(completion);
        match self.apply_discovered_session_rename(name, discovery) {
            Ok(Ok(())) => {
                self.session_rename_drafts.remove(&client_id);
            },
            Ok(Err(error_text)) => {
                self.session_rename_drafts.remove(&client_id);
                self.refresh_displayed_session_name(client_id).non_fatal();
                Self::record_session_rename_failure(&mut completion, &error_text);
                self.report_session_rename_failure(client_id, popup_on_error, error_text);
            },
            Err(error) => {
                self.session_rename_drafts.remove(&client_id);
                self.refresh_displayed_session_name(client_id).non_fatal();
                Self::record_session_rename_failure(&mut completion, &error.to_string());
                return Err(error);
            },
        }
        self.render(None)?;
        Ok(())
    }

    fn record_session_rename_failure(
        completion: &mut crate::route::RecordedCompletion,
        error_text: &str,
    ) {
        if let Some(completion) = completion.as_mut() {
            completion.set_exit_status(1);
            completion.set_error_message(error_text.to_owned());
        }
    }

    fn report_session_rename_failure(
        &mut self,
        client_id: ClientId,
        popup_on_error: bool,
        error_text: String,
    ) {
        log::error!("{}", error_text);
        if popup_on_error {
            self.show_session_rename_error(client_id, error_text);
            return;
        }
        if let Some(os_input) = &mut self.bus.os_input {
            let _ = os_input.send_to_client(
                client_id,
                ServerToClientMsg::LogError {
                    lines: vec![error_text],
                },
            );
        }
    }

    /// The off-screen probe can be stale, so read the index and the socket
    /// path here too. The index transaction makes the final decision; this
    /// check only gives the user an earlier, clearer error. A read error is a
    /// failure. This does not call `session_exists`.
    fn rename_target_is_taken(&self, name: &str) -> std::result::Result<bool, String> {
        let indexed_id = zellij_utils::sessions::resolve_session_id(name)?;
        if indexed_id.as_deref() == Some(self.session_id.as_str()) {
            return Ok(false);
        }
        if indexed_id.is_some() {
            return Ok(true);
        }
        let socket_path = zellij_utils::consts::session_socket_path_in(
            &zellij_utils::consts::ZELLIJ_SOCK_DIR,
            name,
        );
        if socket_path == zellij_utils::consts::session_id_socket_path(&self.session_id) {
            return Ok(false);
        }
        match socket_path.try_exists() {
            Ok(exists) => Ok(exists),
            Err(error) => Err(format!(
                "Could not check whether a session by this name exists: {error}"
            )),
        }
    }

    /// Conflict checks and the index write. Discovery already ran off this
    /// thread; caches and the index are read again here so a session that
    /// appeared while the probe was in flight is still rejected. This
    /// function does not probe sockets.
    fn apply_discovered_session_rename(
        &mut self,
        name: String,
        discovery: SessionRenameDiscovery,
    ) -> Result<std::result::Result<(), String>> {
        let running_session_exists = match discovery.running_session_exists {
            Ok(exists) => exists,
            Err(message) => return Ok(Err(message)),
        };
        if self.peer_sessions_cache.contains_key(&name) || running_session_exists {
            return Ok(Err("A session by this name already exists.".to_owned()));
        }
        if self.resurrectable_sessions_cache.contains_key(&name)
            || discovery.resurrectable_sessions.contains_key(&name)
        {
            return Ok(Err(
                "A resurrectable session by this name exists, cannot use this name.".to_owned(),
            ));
        }
        match self.rename_target_is_taken(&name) {
            Ok(true) => return Ok(Err("A session by this name already exists.".to_owned())),
            Ok(false) => {},
            Err(message) => return Ok(Err(message)),
        }
        let err_context = || format!("Failed to rename session");
        let old_session_name = self.session_name.clone();

        if let Err(error) = zellij_utils::sessions::rename_session(&self.session_id, &name) {
            return Ok(Err(error));
        }
        let apply_rename = (|| -> Result<()> {
            self.session_name = name.clone();
            self.default_mode_info.session_name = Some(name.clone());
            for (_client_id, mode_info) in self.mode_info.iter_mut() {
                mode_info.session_name = Some(name.clone());
            }
            for (_, tab) in self.tabs.iter_mut() {
                tab.rename_session(name.clone()).with_context(err_context)?;
            }
            let clients_with_drafts: Vec<ClientId> =
                self.session_rename_drafts.keys().copied().collect();
            for client_id in clients_with_drafts {
                self.refresh_displayed_session_name(client_id)
                    .with_context(err_context)?;
            }
            Ok(())
        })();
        if let Err(error) = apply_rename {
            self.session_name = old_session_name.clone();
            self.default_mode_info.session_name = Some(old_session_name.clone());
            for (_client_id, mode_info) in self.mode_info.iter_mut() {
                mode_info.session_name = Some(old_session_name.clone());
            }
            for (_, tab) in self.tabs.iter_mut() {
                let _ = tab.rename_session(old_session_name.clone());
            }
            if let Err(rollback_error) =
                zellij_utils::sessions::rename_session(&self.session_id, &old_session_name)
            {
                log::error!(
                    "Failed to roll back session index after a failed rename: {}",
                    rollback_error
                );
            }
            return Err(error);
        }

        self.peer_sessions_cache.remove(&old_session_name);
        self.log_and_report_session_state()
            .with_context(err_context)?;

        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::SessionRenamed(name.clone()));
        let _ = self
            .bus
            .senders
            .send_to_background_jobs(BackgroundJob::SessionSuggestions(
                crate::session_suggestions::SessionSuggestionsJob::SessionRenamed {
                    old_name: old_session_name,
                    new_name: name.clone(),
                },
            ));

        set_session_name(name.clone());
        let connected_client_ids: Vec<ClientId> = self.active_tab_ids.keys().copied().collect();
        for client_id in connected_client_ids {
            if let Some(os_input) = &mut self.bus.os_input {
                let _ = os_input.send_to_client(
                    client_id,
                    ServerToClientMsg::RenamedSession { name: name.clone() },
                );
            }
        }
        Ok(Ok(()))
    }

    fn propagate_mode_info(&mut self, mut mode_info: ModeInfo, client_id: ClientId) -> Result<()> {
        mode_info.hidden_bars = self.hidden_bars.clone();
        self.mode_info.insert(client_id, mode_info.clone());
        for tab in self.tabs.values_mut() {
            tab.change_mode_info(mode_info.clone(), client_id);
            tab.mark_active_pane_for_rerender(client_id);
            tab.update_input_modes()?;
        }
        // Notify background plugins subscribed to ModeUpdate
        let mut bg_updates = vec![];
        for ((bg_pid, bg_cid), subs) in &self.background_plugin_subscriptions {
            if subs.contains(&EventType::ModeUpdate) && *bg_cid == client_id {
                bg_updates.push((
                    Some(*bg_pid),
                    Some(*bg_cid),
                    Event::ModeUpdate(mode_info.clone()),
                ));
            }
        }
        if !bg_updates.is_empty() {
            self.bus
                .senders
                .send_to_plugin(PluginInstruction::Update(bg_updates))
                .context("failed to update background plugins with mode info")?;
        }
        if self.nested_via_client_id == Some(client_id) {
            self.report_upward();
        }
        self.report_live_views();
        self.update_mode_hints(client_id);
        Ok(())
    }

    fn current_mode_for_client(&self, client_id: ClientId) -> (InputMode, Option<InputMode>) {
        self.mode_info
            .get(&client_id)
            .map(|mode_info| (mode_info.mode, mode_info.base_mode))
            .unwrap_or((
                self.default_mode_info.mode,
                self.default_mode_info.base_mode,
            ))
    }

    fn keybinds_for_client(&self, client_id: ClientId) -> KeybindsVec {
        self.client_keybinds
            .get(&client_id)
            .unwrap_or(&self.default_keybinds)
            .as_ref()
            .clone()
    }

    fn update_keybinds(&mut self, new_keybinds: SharedKeybinds, client_id: ClientId) {
        self.default_keybinds = new_keybinds.clone();
        if self.connected_clients_contains(&client_id) {
            self.client_keybinds.insert(client_id, new_keybinds);
        }
    }

    fn ensure_client_keybinds(&mut self, client_id: ClientId) {
        if !self.client_keybinds.contains_key(&client_id) {
            self.client_keybinds
                .insert(client_id, self.default_keybinds.clone());
        }
    }

    // Keep the client's mode in sync with the pane it just focused: entering a scrolled
    // pane switches to Scroll so its position is navigable, leaving it returns to the
    // default mode. Only the default<->Scroll pair is touched (Normal by default, Locked
    // under unlock-first), so a client in another mode (Pane, Tab, Search, ...) is never
    // pulled out of it. See #638.
    fn sync_scroll_mode_on_focus(&mut self, client_id: ClientId) -> Result<()> {
        if !self.scroll_mode_sync {
            return Ok(());
        }
        // base_mode is the default config reloads keep current; .mode is the fallback.
        let default_mode = self
            .default_mode_info
            .base_mode
            .unwrap_or(self.default_mode_info.mode);
        if default_mode == InputMode::Scroll {
            return Ok(());
        }
        let current_mode = match self.mode_info.get(&client_id) {
            Some(mode_info) => mode_info.mode,
            None if self.active_tab_ids.contains_key(&client_id) => default_mode,
            None => return Ok(()),
        };
        let active_pane_is_scrolled = self.active_pane_is_scrolled(client_id);
        let new_mode = match (current_mode, active_pane_is_scrolled) {
            (mode, true) if mode == default_mode => InputMode::Scroll,
            (InputMode::Scroll, false) => default_mode,
            _ => return Ok(()),
        };
        // Route through the server like SwitchToMode does, so the client's authoritative
        // input mode (current_input_modes, used for keybind resolution) is updated and not
        // just the mode_info used for rendering. A direct change_mode() would desync the
        // two: the status line would show Scroll while keys still resolved in Normal.
        self.bus
            .senders
            .send_to_server(ServerInstruction::ChangeMode(client_id, new_mode, None))
            .with_context(|| format!("failed to sync scroll mode on focus for client {client_id}"))
    }
    fn active_pane_is_scrolled(&self, client_id: ClientId) -> bool {
        self.get_active_tab(client_id)
            .map(|tab| tab.active_pane_is_scrolled(client_id))
            .unwrap_or(false)
    }
    // Known limitation, with scroll_mode_sync on: a return to the live bottom
    // that takes more than one row quantum, as from deep scrollback, finishes
    // in deferred steps after this check, so the client can stay in Scroll
    // mode at the live prompt until it leaves Scroll mode. Mode sync has
    // related gaps, such as pane-targeted input, other clients on the same
    // pane and ScrollToNextPrompt. Syncing on each deferred step, or counting a pane
    // heading to the bottom as unscrolled, both race with output catch-up,
    // wheel scrolling and focus changes while a mode change is queued. A
    // proper fix decides the mode against the focus and scroll intent that
    // are current when the change is applied, and uses each client's
    // configured default mode, which the server keeps, for all of these
    // decisions, not ModeInfo's base_mode, which SwitchModeForAllClients
    // overwrites.
    fn sync_scroll_mode_if_scroll_changed(
        &mut self,
        client_id: ClientId,
        was_scrolled: bool,
    ) -> Result<()> {
        if self.active_pane_is_scrolled(client_id) == was_scrolled {
            return Ok(());
        }
        self.sync_scroll_mode_on_focus(client_id)
    }
    fn sync_scroll_mode_for_pane_id(&mut self, pane_id: PaneId) -> Result<()> {
        let client_ids: Vec<ClientId> = self.active_tab_ids.keys().copied().collect();
        for client_id in client_ids {
            if self.get_active_pane_id(&client_id) == Some(pane_id) {
                self.sync_scroll_mode_on_focus(client_id)?;
            }
        }
        Ok(())
    }
    pub fn change_mode_for_all_clients(
        &mut self,
        new_mode: InputMode,
        base_mode: Option<InputMode>,
    ) -> Result<()> {
        let err_context = || {
            format!(
                "failed to change input mode to {:?} for all clients",
                new_mode
            )
        };

        let connected_client_ids: Vec<ClientId> = self.active_tab_ids.keys().copied().collect();
        for client_id in connected_client_ids {
            self.change_mode(new_mode, base_mode, client_id)
                .with_context(err_context)?;
        }
        Ok(())
    }
    /// Collect plugin IDs that should receive a broadcast event for a given client.
    /// Returns plugin IDs from the client's active tab plus background plugins
    /// subscribed to the given event type.
    fn targeted_plugin_ids(&self, client_id: ClientId, event_type: EventType) -> Vec<PluginId> {
        if let Some((target_plugin_id, target_client_id)) = self.state_report_target {
            return if target_client_id == client_id {
                vec![target_plugin_id]
            } else {
                vec![]
            };
        }
        let mut plugin_ids = Vec::new();
        // Active-tab plugins, including suppressed ones so they can decide to show themselves
        if let Some(active_tab_id) = self.active_tab_ids.get(&client_id) {
            if let Some(tab) = self.tabs.get(active_tab_id) {
                plugin_ids.extend(tab.get_plugin_ids_including_suppressed());
                for popup_plugin_id in tab.popup_plugin_ids_for_client(client_id) {
                    if !plugin_ids.contains(&popup_plugin_id) {
                        plugin_ids.push(popup_plugin_id);
                    }
                }
            }
        }
        // Background plugins subscribed to this event type
        for ((bg_pid, bg_cid), subs) in &self.background_plugin_subscriptions {
            if subs.contains(&event_type) && *bg_cid == client_id {
                if !plugin_ids.contains(bg_pid) {
                    plugin_ids.push(*bg_pid);
                }
            }
        }
        plugin_ids
    }
    /// Broadcast a ModeUpdate event to active-tab plugins and subscribed background plugins.
    pub fn broadcast_mode_update(
        &mut self,
        mode_info: ModeInfo,
        target_client_id: Option<ClientId>,
    ) -> Result<()> {
        let mut plugin_updates = vec![];
        let client_ids: Vec<ClientId> = if let Some(cid) = target_client_id {
            vec![cid]
        } else {
            self.active_tab_ids.keys().copied().collect()
        };
        for client_id in client_ids {
            let plugin_ids = self.targeted_plugin_ids(client_id, EventType::ModeUpdate);
            for plugin_id in plugin_ids {
                plugin_updates.push((
                    Some(plugin_id),
                    Some(client_id),
                    Event::ModeUpdate(mode_info.clone()),
                ));
            }
        }
        if !plugin_updates.is_empty() {
            self.bus
                .senders
                .send_to_plugin(PluginInstruction::Update(plugin_updates))
                .context("failed to broadcast mode update")?;
        }
        Ok(())
    }
    pub fn move_focus_left_or_previous_tab(&mut self, client_id: ClientId) -> Result<()> {
        let err_context = || {
            format!(
                "failed to move focus left or to previous tab for client {}",
                client_id
            )
        };

        let client_id = if self.get_active_tab(client_id).is_ok() {
            Some(client_id)
        } else {
            self.get_first_client_id()
        };
        if let Some(client_id) = client_id {
            match self.get_active_tab_mut(client_id) {
                Ok(active_tab) => {
                    active_tab
                        .move_focus_left(client_id)
                        .and_then(|success| {
                            if !success {
                                if self.tabs.len() == 1 {
                                    self.bubble_focus_to_host(client_id, Direction::Left);
                                    Ok(())
                                } else {
                                    self.switch_tab_prev(Some(Direction::Left), true, client_id)
                                        .context("failed to move focus to previous tab")
                                }
                            } else {
                                Ok(())
                            }
                        })
                        .with_context(err_context)?;
                },
                Err(err) => Err::<(), _>(err).with_context(err_context).non_fatal(),
            };
        }
        self.log_and_report_session_state()
            .with_context(err_context)?;
        Ok(())
    }
    pub fn move_focus_right_or_next_tab(&mut self, client_id: ClientId) -> Result<()> {
        let err_context = || {
            format!(
                "failed to move focus right or to next tab for client {}",
                client_id
            )
        };

        let client_id = if self.get_active_tab(client_id).is_ok() {
            Some(client_id)
        } else {
            self.get_first_client_id()
        };

        if let Some(client_id) = client_id {
            match self.get_active_tab_mut(client_id) {
                Ok(active_tab) => {
                    active_tab
                        .move_focus_right(client_id)
                        .and_then(|success| {
                            if !success {
                                if self.tabs.len() == 1 {
                                    self.bubble_focus_to_host(client_id, Direction::Right);
                                    Ok(())
                                } else {
                                    self.switch_tab_next(Some(Direction::Right), true, client_id)
                                        .context("failed to move focus to next tab")
                                }
                            } else {
                                Ok(())
                            }
                        })
                        .with_context(err_context)?;
                },
                Err(err) => Err::<(), _>(err).with_context(err_context).non_fatal(),
            };
        }
        self.log_and_report_session_state()
            .with_context(err_context)?;
        Ok(())
    }
    pub fn toggle_tab(&mut self, client_id: ClientId) -> Result<()> {
        let tab = self
            .get_previous_tab(client_id)
            .context("failed to toggle tabs")?;
        if let Some(t) = tab {
            let position = t.position;
            self.go_to_tab(position + 1, client_id)
                .context("failed to toggle tabs")?;
        };

        self.log_and_report_session_state()
            .context("failed to toggle tabs")?;
        self.render(None)
    }

    fn store_pending_plugin_activation(&mut self, context: PluginActivationContext) -> u64 {
        let token = self.next_plugin_activation_token;
        self.next_plugin_activation_token = self.next_plugin_activation_token.wrapping_add(1);
        self.pending_plugin_activations.insert(token, context);
        token
    }

    fn settle_plugin_activation(&mut self, token: u64) {
        self.pending_plugin_activations.remove(&token);
    }

    fn drop_plugin_activations_for_client(&mut self, client_id: ClientId) {
        self.pending_plugin_activations
            .retain(|_, context| context.source_client_id != client_id);
    }

    /// `Ok(Some(token))` starts a load. `Ok(None)` focused an existing plugin
    /// (including id 0) or the focus failed. Failure does not record a pending load.
    fn admit_plugin_focus(
        &mut self,
        focus_result: Result<Option<PluginId>>,
        activation: PluginActivationContext,
        completion_tx: &mut Option<NotificationEnd>,
    ) -> Result<Option<u64>> {
        match focus_result {
            Ok(Some(plugin_id)) => {
                self.send_plugin_activated(plugin_id, activation);
                self.render(None)?;
                self.log_and_report_session_state()?;
                Ok(None)
            },
            Ok(None) => Ok(Some(self.store_pending_plugin_activation(activation))),
            Err(error) => {
                let error_message = format!("Failed to launch or focus plugin: {}", error);
                Err::<(), _>(error).non_fatal();
                mark_action_as_failed(completion_tx, &error_message);
                if let Some(completion) = completion_tx.as_mut() {
                    completion.clear_affected_pane_id();
                }
                self.render(None)?;
                self.log_and_report_session_state()?;
                Ok(None)
            },
        }
    }

    fn activate_plugin_for_load(&mut self, plugin_id: PluginId, token: Option<u64>) {
        let Some(token) = token else {
            return;
        };
        if let Some(context) = self.pending_plugin_activations.remove(&token) {
            self.send_plugin_activated(plugin_id, context);
        }
    }

    fn capture_plugin_activation_context(&self, client_id: ClientId) -> PluginActivationContext {
        PluginActivationContext {
            source_client_id: client_id,
            source_pane_id: self.get_active_pane_id(&client_id).map(Into::into),
            source_tab_id: self.active_tab_ids.get(&client_id).copied(),
        }
    }

    fn send_plugin_activated(&self, plugin_id: PluginId, context: PluginActivationContext) {
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::Update(vec![(
                Some(plugin_id),
                Some(context.source_client_id),
                Event::PluginActivated(context),
            )]));
    }

    fn launch_or_focus_plugin(
        &mut self,
        run_plugin: RunPluginOrAlias,
        should_float: bool,
        move_to_focused_tab: bool,
        should_open_in_place: bool,
        close_replaced_pane: bool,
        pane_id_to_replace: Option<PaneId>,
        skip_cache: bool,
        client_id: ClientId,
        mut completion_tx: Option<NotificationEnd>,
        explicit_tab_id: Option<usize>,
    ) -> Result<()> {
        match pane_id_to_replace {
            Some(pane_id_to_replace) if should_open_in_place => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let resolved_tab_index =
                    explicit_tab_id.or_else(|| self.active_tab_ids.values().next().copied());
                match resolved_tab_index {
                    Some(tab_index) => {
                        let size = Size::default();
                        self.bus.senders.send_to_pty(PtyInstruction::FillPluginCwd(
                            Some(should_float),
                            should_open_in_place,
                            close_replaced_pane,
                            None,
                            run_plugin,
                            tab_index,
                            Some(pane_id_to_replace),
                            client_id,
                            size,
                            skip_cache,
                            None,
                            None,
                            None,
                            completion_tx.take(),
                            None,
                        ))?;
                    },
                    None => {
                        let message =
                            "Could not find an active tab - is there at least 1 connected user?";
                        log::error!("{message}");
                        mark_action_as_failed(&mut completion_tx, message);
                    },
                }
            },
            _ => {
                let client_id = if self.active_tab_ids.contains_key(&client_id) {
                    Some(client_id)
                } else {
                    self.get_first_client_id()
                };
                let client_id_and_focused_tab = client_id.and_then(|client_id| {
                    self.active_tab_ids
                        .get(&client_id)
                        .map(|tab_index| (*tab_index, client_id))
                });
                let resolved_tab_and_client = explicit_tab_id
                    .and_then(|tid| client_id.map(|cid| (tid, cid)))
                    .or(client_id_and_focused_tab);
                match resolved_tab_and_client {
                    Some((tab_index, client_id)) => {
                        // Capture before focus moves so plugins see the triggering pane/tab.
                        let activation = self.capture_plugin_activation_context(client_id);
                        let focus_result = self.focus_plugin_pane(
                            &run_plugin,
                            should_float,
                            move_to_focused_tab,
                            should_open_in_place,
                            client_id,
                            &mut completion_tx,
                        );
                        if let Some(token) =
                            self.admit_plugin_focus(focus_result, activation, &mut completion_tx)?
                        {
                            let floating_session_manager = (should_float
                                && !should_open_in_place
                                && popups::is_session_manager(&run_plugin))
                            .then(|| self.get_active_tab(client_id).ok())
                            .flatten()
                            .map(popups::session_manager_coordinates);
                            let (size, coordinates) = match floating_session_manager {
                                Some((coordinates, content)) => (content, Some(coordinates)),
                                None => (Size::default(), None),
                            };
                            if let Err(err) =
                                self.bus.senders.send_to_pty(PtyInstruction::FillPluginCwd(
                                    Some(should_float),
                                    should_open_in_place,
                                    close_replaced_pane,
                                    None,
                                    run_plugin,
                                    tab_index,
                                    None,
                                    client_id,
                                    size,
                                    skip_cache,
                                    None,
                                    None,
                                    coordinates,
                                    completion_tx,
                                    Some(token),
                                ))
                            {
                                self.settle_plugin_activation(token);
                                return Err(err);
                            }
                        }
                    },
                    None => {
                        let mut completion_tx =
                            crate::route::RecordedCompletion::new(completion_tx);
                        let message = "No connected clients found - cannot load or focus plugin";
                        log::error!("{message}");
                        mark_action_as_failed(&mut completion_tx, message);
                    },
                }
            },
        }
        Ok(())
    }

    pub fn focus_plugin_pane(
        &mut self,
        run_plugin: &RunPluginOrAlias,
        should_float: bool,
        move_to_focused_tab: bool,
        should_be_in_place: bool,
        client_id: ClientId,
        completion_tx: &mut Option<NotificationEnd>,
    ) -> Result<Option<PluginId>> {
        // Some(plugin_id) => found and focused, None => not found
        let err_context = || format!("failed to focus_plugin_pane");
        if let Some(plugin_id) = self.focus_popup_plugin_as_floating_pane(run_plugin, client_id) {
            if let Some(ref mut completion) = completion_tx {
                completion.set_affected_pane_id(PaneId::Plugin(plugin_id));
            }
            return Ok(Some(plugin_id));
        }
        let mut tab_index_and_plugin_pane_id = None;
        let mut plugin_pane_to_move_to_active_tab = None;
        let focused_tab_index = *self.active_tab_ids.get(&client_id).unwrap_or(&0);
        let can_move_to_focused_tab = move_to_focused_tab && self.get_active_tab(client_id).is_ok();
        let all_tabs = self.get_tabs_mut();
        for (tab_index, tab) in all_tabs.iter_mut() {
            let found = tab
                .find_plugin(&run_plugin)
                .filter(|pane_id| match pane_id {
                    PaneId::Plugin(plugin_id) => !tab.has_popup_plugin(*plugin_id),
                    PaneId::Terminal(_) => true,
                });
            if let Some(plugin_pane_id) = found {
                tab_index_and_plugin_pane_id = Some((*tab_index, plugin_pane_id));
                if can_move_to_focused_tab && focused_tab_index != *tab_index {
                    plugin_pane_to_move_to_active_tab = tab.extract_pane(plugin_pane_id, true);
                }

                break;
            }
        }
        if let Some(plugin_pane_to_move_to_active_tab) = plugin_pane_to_move_to_active_tab.take() {
            let pane_id = plugin_pane_to_move_to_active_tab.pid();
            let focused_plugin_id = match pane_id {
                PaneId::Plugin(plugin_id) => Some(plugin_id),
                PaneId::Terminal(_) => None,
            };
            let new_active_tab = self.get_active_tab_mut(client_id)?;

            if should_float {
                new_active_tab.show_floating_panes();
                new_active_tab.add_floating_pane(
                    plugin_pane_to_move_to_active_tab,
                    pane_id,
                    None,
                    true,
                    Some(client_id),
                )?;
            // TODO: also should_be_in_place
            } else {
                new_active_tab.hide_floating_panes();
                new_active_tab.add_tiled_pane(
                    plugin_pane_to_move_to_active_tab,
                    pane_id,
                    false,
                    Some(client_id),
                )?;
            }
            // Set affected pane ID for CLI client output
            if let Some(ref mut completion) = completion_tx {
                completion.set_affected_pane_id(pane_id);
            }
            return Ok(focused_plugin_id);
        }
        match tab_index_and_plugin_pane_id {
            Some((tab_index, plugin_pane_id)) => {
                // tab_index is the stable tab id (BTreeMap key); go_to_tab expects 1-based position
                if let Some(tab_position) = self.get_tab_position_by_id(tab_index) {
                    self.go_to_tab(tab_position + 1, client_id)?;
                }
                self.tabs
                    .get_mut(&tab_index)
                    .with_context(err_context)?
                    .focus_pane_with_id(plugin_pane_id, should_float, should_be_in_place, client_id)
                    .context("failed to focus plugin pane")?;
                self.log_and_report_session_state()
                    .with_context(err_context)?;
                // Set affected pane ID for CLI client output
                if let Some(ref mut completion) = completion_tx {
                    completion.set_affected_pane_id(plugin_pane_id);
                }
                Ok(match plugin_pane_id {
                    PaneId::Plugin(plugin_id) => Some(plugin_id),
                    PaneId::Terminal(_) => None,
                })
            },
            None => Ok(None),
        }
    }

    pub fn focus_pane_with_id(
        &mut self,
        pane_id: PaneId,
        should_float_if_hidden: bool,
        should_open_in_place: bool,
        client_id: ClientId,
    ) -> Result<()> {
        let err_context = || format!("failed to focus_plugin_pane");
        let tab_index = self
            .tabs
            .iter()
            .find(|(_tab_index, tab)| tab.has_pane_with_pid(&pane_id))
            .map(|(_tab_index, tab)| tab.position);
        match tab_index {
            Some(tab_index) => {
                self.go_to_tab(tab_index + 1, client_id)?;
                self.tabs
                    .iter_mut()
                    .find(|(_, t)| t.position == tab_index)
                    .map(|(_, t)| {
                        t.focus_pane_with_id(
                            pane_id,
                            should_float_if_hidden,
                            should_open_in_place,
                            client_id,
                        )
                    })
                    .with_context(err_context)
                    .non_fatal();
                // go_to_tab cleared the bell of the pane focused before; this one is seen now
                self.clear_bell_for_focused_pane(client_id);
            },
            None => {
                log::error!("Could not find pane with id: {:?}", pane_id);
            },
        };
        Ok(())
    }
    pub fn rerun_command_pane_with_id(
        &mut self,
        terminal_pane_id: u32,
        mut completion_tx: Option<NotificationEnd>,
    ) {
        let mut found = false;
        for tab in self.tabs.values_mut() {
            if tab.has_pane_with_pid(&PaneId::Terminal(terminal_pane_id)) {
                tab.rerun_terminal_pane_with_id(terminal_pane_id, completion_tx.take());
                found = true;
                break;
            }
        }
        if !found {
            let message = format!(
                "Failed to find terminal pane with id: {} to run",
                terminal_pane_id
            );
            log::error!("{message}");
            if let Some(mut completion) = completion_tx.take() {
                completion.set_exit_status(1);
                completion.set_error_message(message);
                completion.complete_recorded();
            }
        }
    }
    pub fn resize_pane_with_id(&mut self, resize: ResizeStrategy, pane_id: PaneId) {
        let mut resized_tab_id = None;
        for tab in self.tabs.values_mut() {
            if tab.has_pane_with_pid(&pane_id) {
                tab.resize_pane_with_id(resize, pane_id).non_fatal();
                resized_tab_id = Some(tab.id);
                break;
            }
        }
        match resized_tab_id {
            Some(tab_id) => self.release_structured_delivery_for_tab(tab_id),
            None => log::error!("Failed to find pane with id: {:?} to resize", pane_id),
        }
    }
    pub fn break_pane(
        &mut self,
        default_shell: Option<TerminalAction>,
        default_layout: Box<Layout>,
        client_id: ClientId,
    ) -> Result<()> {
        let err_context = || "failed break pane out of tab".to_string();
        let active_tab = self.get_active_tab_mut(client_id)?;
        let source_tab_id = active_tab.id;
        let active_pane_id = active_tab
            .get_active_pane_id(client_id)
            .with_context(err_context)?;
        if active_tab.get_selectable_tiled_panes_count() > 1
            || active_tab.get_visible_selectable_floating_panes_count() > 0
            || active_tab.pane_is_stack_list_member(&active_pane_id)
        {
            let pane_location = active_tab.pane_location(&active_pane_id);
            let active_pane = active_tab
                .extract_pane(active_pane_id, false)
                .with_context(err_context)?;
            let active_pane_run_instruction = active_pane.invoked_with().clone();
            let tab_index = self.get_new_tab_id();
            let swap_layouts = (
                default_layout.swap_tiled_layouts.clone(),
                default_layout.swap_floating_layouts.clone(),
            );
            if let Err(e) = self.new_tab(tab_index, swap_layouts, None, Some(client_id)) {
                self.return_pane_to_tab(source_tab_id, active_pane, pane_location);
                return Err(e).with_context(err_context);
            }
            let Some(tab) = self.tabs.get_mut(&tab_index) else {
                self.return_pane_to_tab(source_tab_id, active_pane, pane_location);
                return Err(anyhow!("new tab {} not found", tab_index)).with_context(err_context);
            };
            let (mut tiled_panes_layout, floating_panes_layout) = default_layout.new_tab();
            let without_relayout = true;
            tab.add_tiled_pane(
                active_pane,
                active_pane_id,
                without_relayout,
                Some(client_id),
            )?;
            tiled_panes_layout.ignore_run_instruction(active_pane_run_instruction.clone());
            let should_change_focus_to_new_tab = true;
            let is_web_client = self
                .connected_clients
                .borrow()
                .get(&client_id)
                .copied()
                .unwrap_or(false);
            self.bus.senders.send_to_plugin(PluginInstruction::NewTab(
                None,
                default_shell,
                Some(tiled_panes_layout),
                floating_panes_layout,
                tab_index,
                None,  // initial_panes
                false, // block_on_first_terminal
                should_change_focus_to_new_tab,
                (client_id, is_web_client),
                None,
            ))?;
        } else {
            self.bus
                .senders
                .send_to_background_jobs(BackgroundJob::DisplayPaneError(
                    vec![active_pane_id],
                    "Cannot break single pane out!".into(),
                ))
                .with_context(err_context)?;
        }
        Ok(())
    }
    pub fn break_multiple_panes_to_new_tab(
        &mut self,
        pane_ids: Vec<PaneId>,
        default_shell: Option<TerminalAction>,
        should_change_focus_to_new_tab: bool,
        new_tab_name: Option<String>,
        client_id: ClientId,
    ) -> Result<usize> {
        let err_context = || "failed break multiple panes to a new tab".to_string();

        let all_tabs = self.get_tabs_mut();
        let mut extracted_panes = vec![];
        for pane_id in pane_ids {
            for tab in all_tabs.values_mut() {
                // here we pass None instead of the client_id we have because we do not need to
                // necessarily trigger a relayout for this tab
                let pane_location = tab.pane_location(&pane_id);
                if let Some(pane) = tab.extract_pane(pane_id, true).take() {
                    extracted_panes.push((tab.id, pane_location, pane));
                    break;
                }
            }
        }

        let (mut tiled_panes_layout, floating_panes_layout) = self.default_layout.new_tab();
        let tab_index = self.get_new_tab_id();
        let swap_layouts = (
            self.default_layout.swap_tiled_layouts.clone(),
            self.default_layout.swap_floating_layouts.clone(),
        );
        let new_tab_result = if should_change_focus_to_new_tab {
            self.new_tab(tab_index, swap_layouts, None, Some(client_id))
        } else {
            self.new_tab(tab_index, swap_layouts, None, None)
        };
        if let Err(e) = new_tab_result {
            self.return_panes_to_their_tabs(extracted_panes);
            return Err(e).with_context(err_context);
        }
        if !self.tabs.contains_key(&tab_index) {
            self.return_panes_to_their_tabs(extracted_panes);
            return Err(anyhow!("new tab {} not found", tab_index)).with_context(err_context);
        }
        let tab = self.tabs.get_mut(&tab_index).with_context(err_context)?;
        if let Some(new_tab_name) = new_tab_name {
            tab.name = new_tab_name.clone();
        }
        let tab_size = tab.size;
        for (_source_tab_id, _pane_location, mut pane) in extracted_panes {
            let run_instruction = pane.invoked_with().clone();
            let pane_id = pane.pid();
            let without_relayout = true;

            let new_geom = PaneGeom::from(&tab_size);
            pane.set_geom(new_geom);

            // here we pass None instead of the ClientId, because we do not want this pane to be
            // necessarily focused
            tab.add_tiled_pane(pane, pane_id, without_relayout, None)
                .non_fatal();
            tiled_panes_layout.ignore_run_instruction(run_instruction.clone());
        }
        let is_web_client = self
            .connected_clients
            .borrow()
            .get(&client_id)
            .copied()
            .unwrap_or(false);
        self.bus.senders.send_to_plugin(PluginInstruction::NewTab(
            None,
            default_shell,
            Some(tiled_panes_layout),
            floating_panes_layout,
            tab_index,
            None,  // initial_panes
            false, // block_on_first_terminal
            should_change_focus_to_new_tab,
            (client_id, is_web_client),
            None,
        ))?;
        Ok(tab_index)
    }
    pub fn break_pane_to_new_tab(
        &mut self,
        direction: Direction,
        client_id: ClientId,
    ) -> Result<()> {
        let err_context = || "failed break pane out of tab".to_string();
        if self.tabs.len() > 1 {
            let (
                source_tab_id,
                active_pane_id,
                active_pane,
                pane_to_break_is_floating,
                pane_location,
            ) = {
                let active_tab = self.get_active_tab_mut(client_id)?;
                let active_pane_id = active_tab
                    .get_active_pane_id(client_id)
                    .with_context(err_context)?;
                let pane_to_break_is_floating = active_tab.are_floating_panes_visible();
                let pane_location = active_tab.pane_location(&active_pane_id);
                let active_pane = active_tab
                    .extract_pane(active_pane_id, false)
                    .with_context(err_context)?;
                (
                    active_tab.id,
                    active_pane_id,
                    active_pane,
                    pane_to_break_is_floating,
                    pane_location,
                )
            };
            let update_mode_infos = true;
            let switch_result = match direction {
                Direction::Right | Direction::Down => {
                    self.switch_tab_next(None, update_mode_infos, client_id)
                },
                Direction::Left | Direction::Up => {
                    self.switch_tab_prev(None, update_mode_infos, client_id)
                },
            };
            if let Err(e) = switch_result {
                self.return_pane_to_tab(source_tab_id, active_pane, pane_location);
                return Err(e).with_context(err_context);
            }
            let new_active_tab = match self.get_active_tab_mut(client_id) {
                Ok(new_active_tab) => new_active_tab,
                Err(e) => {
                    self.return_pane_to_tab(source_tab_id, active_pane, pane_location);
                    return Err(e).with_context(err_context);
                },
            };

            if pane_to_break_is_floating {
                new_active_tab.show_floating_panes();
                new_active_tab.add_floating_pane(
                    active_pane,
                    active_pane_id,
                    None,
                    true,
                    Some(client_id),
                )?;
            } else {
                new_active_tab.hide_floating_panes();
                new_active_tab.add_tiled_pane(
                    active_pane,
                    active_pane_id,
                    false,
                    Some(client_id),
                )?;
            }

            self.log_and_report_session_state()?;
        } else {
            let active_pane_id = {
                let active_tab = self.get_active_tab_mut(client_id)?;
                active_tab
                    .get_active_pane_id(client_id)
                    .with_context(err_context)?
            };
            self.bus
                .senders
                .send_to_background_jobs(BackgroundJob::DisplayPaneError(
                    vec![active_pane_id],
                    "No other tabs to add pane to!".into(),
                ))
                .with_context(err_context)?;
        }
        self.render(None)?;
        Ok(())
    }
    pub fn break_multiple_panes_to_tab_with_index(
        &mut self,
        pane_ids: Vec<PaneId>,
        tab_index: usize,
        should_change_focus_to_new_tab: bool,
        client_id: ClientId,
    ) -> Result<()> {
        let all_tabs = self.get_tabs_mut();
        let has_tab_with_index = all_tabs
            .values()
            .find(|t| t.position == tab_index)
            .is_some();
        if !has_tab_with_index {
            log::error!("Cannot find tab with index: {tab_index}");
            return Ok(());
        }
        let mut extracted_panes = vec![];
        for pane_id in pane_ids {
            for tab in all_tabs.values_mut() {
                if tab.position == tab_index {
                    continue;
                }
                // here we pass None instead of the client_id we have because we do not need to
                // necessarily trigger a relayout for this tab
                let pane_location = tab.pane_location(&pane_id);
                if let Some(pane) = tab.extract_pane(pane_id, true).take() {
                    extracted_panes.push((tab.id, pane_location, pane));
                    break;
                }
            }
        }

        if should_change_focus_to_new_tab {
            self.go_to_tab(tab_index + 1, client_id).non_fatal();
        }
        if extracted_panes.is_empty() {
            // nothing to do here...
            return Ok(());
        }
        if let Some(new_active_tab) = self.get_indexed_tab_mut(tab_index) {
            let tab_size = new_active_tab.size;
            for (_source_tab_id, pane_location, mut pane) in extracted_panes {
                let pane_id = pane.pid();
                if matches!(pane_location, PaneLocation::Floating { .. }) {
                    let floating_pane_coordinates = FloatingPaneCoordinates {
                        x: Some(PercentOrFixed::Fixed(pane.x())),
                        y: Some(PercentOrFixed::Fixed(pane.y())),
                        width: Some(PercentOrFixed::Fixed(pane.cols())),
                        height: Some(PercentOrFixed::Fixed(pane.rows())),
                        pinned: Some(pane.current_geom().is_pinned),
                        borderless: Some(pane.borderless()),
                        border_style: None,
                    };
                    new_active_tab
                        .add_floating_pane(
                            pane,
                            pane_id,
                            Some(floating_pane_coordinates),
                            false,
                            Some(client_id),
                        )
                        .non_fatal();
                } else {
                    // here we pass None instead of the ClientId, because we do not want this pane to be
                    // necessarily focused

                    let new_geom = PaneGeom::from(&tab_size);
                    pane.set_geom(new_geom);

                    new_active_tab
                        .add_tiled_pane(pane, pane_id, false, None)
                        .non_fatal();
                }
            }
        } else {
            log::error!("Could not find tab with index: {:?}", tab_index);
            self.return_panes_to_their_tabs(extracted_panes);
        }
        self.log_and_report_session_state()?;
        Ok(())
    }
    fn handle_break_pane_result(
        &mut self,
        result: Result<()>,
        completion: &mut Option<NotificationEnd>,
    ) {
        if let Err(e) = result {
            let error_message = format!("Failed to break pane: {}", e);
            Err::<(), _>(e).non_fatal();
            mark_action_as_failed(completion, &error_message);
            self.render(None).non_fatal();
            self.log_and_report_session_state().non_fatal();
        }
    }
    fn return_pane_to_tab(&mut self, tab_id: usize, pane: Box<dyn Pane>, location: PaneLocation) {
        let pane_id = pane.pid();
        log::error!("Returning pane {:?} to tab {}", pane_id, tab_id);
        let fallback_tab_id = self
            .tabs
            .values()
            .find(|t| !t.is_pending())
            .or_else(|| self.tabs.values().next())
            .map(|t| t.id);
        let tab_id = if self.tabs.contains_key(&tab_id) {
            Some(tab_id)
        } else {
            fallback_tab_id
        };
        match tab_id.and_then(|tab_id| self.tabs.get_mut(&tab_id)) {
            Some(tab) => tab.return_pane(pane, location),
            None => {
                log::error!("No tab to return pane {:?} to, closing it", pane_id);
                let mut pane = pane;
                let notification_end = pane.take_notification_end();
                drop(pane);
                self.bus
                    .senders
                    .send_to_plugin(PluginInstruction::Update(vec![(
                        None,
                        None,
                        Event::PaneClosed(pane_id.into()),
                    )]))
                    .non_fatal();
                self.bus
                    .senders
                    .send_to_screen(ScreenInstruction::NotifyPaneClosedToSubscribers {
                        pane_id: pane_id.into(),
                    })
                    .non_fatal();
                self.close_pane_that_was_not_created_without_reporting(
                    pane_id,
                    notification_end,
                    PaneNotCreatedReason::TabNotFound,
                );
            },
        }
    }
    fn return_panes_to_their_tabs(&mut self, panes: Vec<(usize, PaneLocation, Box<dyn Pane>)>) {
        for (tab_id, location, pane) in panes {
            self.return_pane_to_tab(tab_id, pane, location);
        }
    }
    pub fn replace_pane(
        &mut self,
        new_pane_id: PaneId,
        hold_for_command: HoldForCommand,
        run: Option<Run>,
        pane_title: Option<InitialTitle>,
        close_replaced_pane: bool,
        client_id_tab_index_or_pane_id: ClientTabIndexOrPaneId,
    ) -> Result<()> {
        let suppress_pane = |tab: &mut Tab, pane_id: PaneId, new_pane_id: PaneId| {
            let _ = tab.suppress_pane_and_replace_with_pid(
                pane_id,
                new_pane_id,
                close_replaced_pane,
                run,
                None,
                None,
            );
            if let Some(pane_title) = pane_title {
                let _ = tab.rename_pane(pane_title.as_bytes().to_vec(), new_pane_id);
            }
            if let Some(hold_for_command) = hold_for_command {
                let is_first_run = true;
                tab.hold_pane(new_pane_id, None, is_first_run, hold_for_command)
            }
        };
        match client_id_tab_index_or_pane_id {
            ClientTabIndexOrPaneId::ClientId(client_id)
            | ClientTabIndexOrPaneId::ClientIdNoFocus(client_id) => {
                let failure_reason = match self.get_active_tab_mut(client_id) {
                    Ok(tab) => match tab.get_active_pane_id(client_id) {
                        Some(pane_id) => {
                            suppress_pane(tab, pane_id, new_pane_id);
                            None
                        },
                        None => {
                            log::error!(
                                "Failed to find active pane for client id: {:?}",
                                client_id
                            );
                            Some(PaneNotCreatedReason::PaneToReplaceNotFound)
                        },
                    },
                    Err(err) => {
                        Err::<(), _>(err).non_fatal();
                        Some(PaneNotCreatedReason::TabNotFound)
                    },
                };
                if let Some(failure_reason) = failure_reason {
                    self.close_pane_that_was_not_created(new_pane_id, None, failure_reason);
                }
            },
            ClientTabIndexOrPaneId::PaneId(pane_id) => {
                let tab_index = self
                    .tabs
                    .iter()
                    .find(|(_tab_index, tab)| tab.has_pane_with_pid(&pane_id))
                    .map(|(_tab_index, tab)| tab.position);
                match tab_index {
                    Some(tab_index) => {
                        if let Some(tab) =
                            self.tabs.iter_mut().find(|(_, t)| t.position == tab_index)
                        {
                            suppress_pane(tab.1, pane_id, new_pane_id);
                        }
                    },
                    None => {
                        log::error!("Could not find pane with id: {:?}", pane_id);
                        self.close_pane_that_was_not_created(
                            new_pane_id,
                            None,
                            PaneNotCreatedReason::PaneToReplaceNotFound,
                        );
                    },
                };
            },
            ClientTabIndexOrPaneId::TabIndex(_tab_index)
            | ClientTabIndexOrPaneId::TabIndexNoFocus(_tab_index) => {
                log::error!("Cannot replace pane with tab index");
                self.close_pane_that_was_not_created(
                    new_pane_id,
                    None,
                    PaneNotCreatedReason::PaneToReplaceNotFound,
                );
            },
        }
        Ok(())
    }
    pub fn has_pane_with_pid(&self, pane_id: &PaneId) -> bool {
        self.tabs.values().any(|tab| tab.has_pane_with_pid(pane_id))
    }
    fn close_pane_that_was_not_created(
        &mut self,
        pid: PaneId,
        completion: Option<NotificationEnd>,
        reason: PaneNotCreatedReason,
    ) {
        self.close_pane_that_was_not_created_without_reporting(pid, completion, reason);
        self.pane_not_created_reasons.insert(pid, reason);
    }
    fn close_pane_that_was_not_created_without_reporting(
        &mut self,
        pid: PaneId,
        mut completion: Option<NotificationEnd>,
        reason: PaneNotCreatedReason,
    ) {
        log::error!(
            "Pane {:?} was not created ({}), closing it",
            pid,
            reason.message()
        );
        reason.mark_completion(&mut completion);
        // The failure is known here. Dropping the owner inside the close
        // instruction would replace it with abandonment.
        crate::route::settle(completion.take());
        self.remember_pane_never_created(pid);
        self.bus
            .senders
            .send_to_pty(PtyInstruction::ClosePaneThatWasNotCreated(pid, None))
            .non_fatal();
    }
    fn take_pane_not_created_reason(&mut self, pid: &PaneId) -> PaneNotCreatedReason {
        let reason_from_tabs = self
            .tabs
            .values_mut()
            .filter_map(|tab| tab.take_pane_not_created_reason(pid))
            .last();
        self.pane_not_created_reasons
            .remove(pid)
            .or(reason_from_tabs)
            .unwrap_or(PaneNotCreatedReason::Unknown)
    }
    /// If terminal pane `pid` is paused on a host query with more output
    /// buffered than it may hold, stop waiting for the reply, the same as
    /// when the timeout fires. Does nothing while the pane's
    /// `ForwardHostQuery` is still in the queue; it is checked again when
    /// that forward is registered.
    fn enforce_forward_buffer_limit(&mut self, pid: u32) {
        let exceeded = self
            .tabs
            .values()
            .any(|tab| tab.pending_pty_input_exceeds_forward_limit(pid));
        if !exceeded {
            return;
        }
        let stopped = self.stop_waiting_for_forward_reply(PaneId::Terminal(pid));
        if matches!(stopped, Ok(true)) {
            log::warn!(
                "pane {} buffered more than {} bytes of output while waiting for a host \
                 terminal reply; resuming without waiting for it",
                pid,
                crate::panes::terminal_pane::MAX_PENDING_PTY_BYTES_WHILE_FORWARD_PAUSED
            );
        }
        stopped.map(|_| ()).non_fatal();
    }
    fn accept_run_bytes(
        &mut self,
        terminal_id: u32,
        generation: u64,
        bytes: VteBytes,
    ) -> Result<Option<VteBytes>> {
        if self.terminal_was_closed(&PaneId::Terminal(terminal_id)) {
            return Ok(None);
        }
        if !run_generation_accepts(&mut self.terminal_runs, terminal_id, generation) {
            return Ok(None);
        }
        self.apply_pty_bytes_with_generation(terminal_id, bytes, Some(generation))
    }
    fn note_terminal_run_started(&mut self, terminal_id: u32, generation: u64) {
        if self.terminal_was_closed(&PaneId::Terminal(terminal_id)) {
            return;
        }
        stage_run_started(&mut self.terminal_runs, terminal_id, generation);
    }
    fn note_pty_run_drained(&mut self, terminal_id: u32, generation: u64) {
        if let Some(exit) = stage_run_drained(&mut self.terminal_runs, terminal_id, generation) {
            if self.terminal_has_pending_vte(terminal_id) {
                if let Some(run) = self.terminal_runs.get_mut(&terminal_id) {
                    run.deferred_exit = Some(exit);
                }
            } else {
                let _ = self.bus.senders.send_to_screen(exit);
            }
        }
    }
    fn terminal_has_pending_vte(&self, terminal_id: u32) -> bool {
        self.tabs
            .values()
            .any(|tab| tab.has_pending_output(terminal_id))
    }
    fn release_settled_run_exits(&mut self) {
        let ready: Vec<u32> = self
            .terminal_runs
            .iter()
            .filter(|(_, run)| run.drained && run.deferred_exit.is_some())
            .map(|(terminal_id, _)| *terminal_id)
            .collect();
        for terminal_id in ready {
            if self.terminal_has_pending_vte(terminal_id) {
                continue;
            }
            let exit = self
                .terminal_runs
                .get_mut(&terminal_id)
                .and_then(|run| run.deferred_exit.take());
            if let Some(exit) = exit {
                let _ = self.bus.senders.send_to_screen(exit);
            }
        }
    }
    fn note_child_run_exited(
        &mut self,
        pane_id: PaneId,
        exit_status: Option<i32>,
        run_generation: u64,
        hold_command: Option<RunCommand>,
    ) {
        if self.terminal_was_closed(&pane_id) {
            return;
        }
        let instruction = match hold_command {
            Some(command) => {
                ScreenInstruction::HoldPane(pane_id, exit_status, command, Some(run_generation))
            },
            None => ScreenInstruction::ClosePane(
                pane_id,
                None,
                None,
                exit_status,
                ClosePaneSource::ChildExit,
                Some(run_generation),
            ),
        };
        let PaneId::Terminal(terminal_id) = pane_id else {
            let _ = self.bus.senders.send_to_screen(instruction);
            return;
        };
        if let Some(instruction) = stage_child_exit(
            &mut self.terminal_runs,
            terminal_id,
            run_generation,
            instruction,
        ) {
            if self.terminal_has_pending_vte(terminal_id) {
                if let Some(run) = self.terminal_runs.get_mut(&terminal_id) {
                    run.deferred_exit = Some(instruction);
                }
            } else {
                let _ = self.bus.senders.send_to_screen(instruction);
            }
        }
    }
    fn apply_pty_bytes(&mut self, pid: u32, vte_bytes: VteBytes) -> Result<Option<VteBytes>> {
        self.apply_pty_bytes_with_generation(pid, vte_bytes, None)
    }
    fn apply_pty_bytes_with_generation(
        &mut self,
        pid: u32,
        vte_bytes: VteBytes,
        run_generation: Option<u64>,
    ) -> Result<Option<VteBytes>> {
        self.pane_output_activity
            .insert(PaneId::Terminal(pid), Instant::now());
        let mut vte_bytes = Some(vte_bytes);
        let mut title_changed = false;
        let mut answers_typed_input = false;
        for tab in self.get_tabs_mut().values_mut() {
            if tab.has_terminal_pid(pid) {
                if let Some(bytes) = vte_bytes.take() {
                    let title_before = tab
                        .get_pane_with_id(PaneId::Terminal(pid))
                        .map(|pane| pane.current_title());
                    tab.handle_pty_bytes_with_generation(pid, bytes, run_generation)
                        .context("failed to process pty bytes")?;
                    let title_after = tab
                        .get_pane_with_id(PaneId::Terminal(pid))
                        .map(|pane| pane.current_title());
                    title_changed = title_before != title_after;
                    answers_typed_input = tab.output_answers_typed_input(pid, Instant::now());
                }
                break;
            }
        }
        self.enforce_forward_buffer_limit(pid);
        if title_changed {
            self.pane_state_report_pending = true;
        }
        if vte_bytes.is_none() {
            self.attention_output(pid);
        }
        let render_request = if answers_typed_input {
            BackgroundJob::RenderToClientsNow
        } else {
            BackgroundJob::RenderToClients
        };
        let _ = self.bus.senders.send_to_background_jobs(render_request);
        self.schedule_scrolled_pty_continuation();
        Ok(vte_bytes)
    }
    /// One continuation instruction drains one quantum per pane, then yields
    /// so input already queued for other panes is not stuck behind the rest
    /// of this backlog.
    fn schedule_scrolled_pty_continuation(&mut self) {
        if self.scrolled_pty_continuation_queued {
            return;
        }
        if !self.tabs.values().any(|tab| tab.has_deferred_screen_work()) {
            return;
        }
        match self
            .bus
            .senders
            .send_to_screen(ScreenInstruction::ApplyScrolledPtyQuantum)
        {
            Ok(()) => self.scrolled_pty_continuation_queued = true,
            Err(error) => {
                log::error!("failed to schedule scrolled pty continuation: {error}");
            },
        }
    }
}

pub(crate) fn try_admit_uninstalled_terminal(terminal_id: u32) -> bool {
    pending_pane_events::try_admit_uninstalled_terminal(terminal_id)
}

pub(crate) fn release_uninstalled_terminal(terminal_id: u32) {
    pending_pane_events::release_uninstalled_terminal(terminal_id)
}

impl Screen {
    fn finish_pane_creation(
        &mut self,
        pid: PaneId,
        completion: &mut Option<NotificationEnd>,
        pending_events_waiting_for_pane: &mut pending_pane_events::PendingPaneEvents,
    ) {
        // Admitted in spawn/reserve. Both installed and never-created terminal
        // panes pass through here. Plugin panes are not in the set.
        if let PaneId::Terminal(terminal_id) = pid {
            release_uninstalled_terminal(terminal_id);
        }
        if self.has_pane_with_pid(&pid) {
            self.pane_not_created_reasons.remove(&pid);
            for tab in self.tabs.values_mut() {
                tab.take_pane_not_created_reason(&pid);
            }
            self.replay_pending_pane_events(pid, pending_events_waiting_for_pane);
        } else {
            pending_events_waiting_for_pane.discard(pid);
            let reason = self.take_pane_not_created_reason(&pid);
            reason.mark_completion(completion);
            if reason == PaneNotCreatedReason::Unknown {
                self.bus
                    .senders
                    .send_to_pty(PtyInstruction::ClosePaneThatWasNotCreated(pid, None))
                    .non_fatal();
            }
            self.remember_pane_never_created(pid);
        }
        self.pane_not_created_reasons.clear();
        for tab in self.tabs.values_mut() {
            tab.clear_pane_not_created_reasons();
        }
    }
    /// Replay what arrived for a pane (output, exit, hold) before it existed.
    /// Every path that creates panes must do this for the panes it created.
    fn replay_pending_pane_events(
        &mut self,
        pid: PaneId,
        pending_events_waiting_for_pane: &mut pending_pane_events::PendingPaneEvents,
    ) {
        let replay = pending_events_waiting_for_pane.take_replay(pid);
        let event_count = replay.events.len();
        let mut recover_before = replay.recover_before.into_iter().peekable();
        let truncated = replay.output_truncated;
        for (index, event) in replay.events.into_iter().enumerate() {
            while recover_before.peek() == Some(&index) {
                self.discard_unfinished_pane_input(pid);
                recover_before.next();
            }
            match event {
                ScreenInstruction::PtyBytes(terminal_id, vte_bytes) => {
                    self.apply_pty_bytes(terminal_id, vte_bytes).non_fatal();
                },
                ScreenInstruction::PtyRunBytes(terminal_id, generation, vte_bytes) => {
                    self.accept_run_bytes(terminal_id, generation, vte_bytes)
                        .non_fatal();
                },
                event => {
                    self.bus.senders.send_to_screen(event).non_fatal();
                },
            }
        }
        // No bytes followed the last gap. Drop the prefix's open sequence so
        // the pane's own later output does not finish it.
        if recover_before.any(|boundary| boundary == event_count) {
            self.discard_unfinished_pane_input(pid);
        }
        if truncated {
            self.note_pane_output_truncated(pid);
        }
    }
    fn discard_unfinished_pane_input(&mut self, pid: PaneId) {
        for tab in self.tabs.values_mut() {
            if let Some(pane) = tab.get_pane_with_id_mut(pid) {
                pane.discard_unfinished_input();
                return;
            }
        }
    }
    fn note_pane_output_truncated(&mut self, pid: PaneId) {
        for tab in self.tabs.values_mut() {
            if let Some(pane) = tab.get_pane_with_id_mut(pid) {
                pane.note_output_truncated();
                return;
            }
        }
    }
    fn remember_pane_never_created(&mut self, pid: PaneId) {
        if let PaneId::Terminal(_) = pid {
            self.pane_ids_never_created.insert(pid);
            while self.pane_ids_never_created.len() > MAX_REMEMBERED_PANES_NEVER_CREATED {
                self.pane_ids_never_created.pop_first();
            }
        }
    }
    fn pane_will_never_be_created(&self, pid: &PaneId) -> bool {
        self.pane_ids_never_created.contains(pid) || self.terminal_was_closed(pid)
    }
    fn remember_terminal_closed(&mut self, terminal_id: u32) {
        if !self.closed_terminal_ids.insert(terminal_id) {
            return;
        }
        self.closed_terminal_order.push_back(terminal_id);
        while self.closed_terminal_order.len() > MAX_REMEMBERED_CLOSED_TERMINALS {
            if let Some(oldest) = self.closed_terminal_order.pop_front() {
                self.closed_terminal_ids.remove(&oldest);
            }
        }
    }
    fn terminal_was_closed(&self, pid: &PaneId) -> bool {
        match pid {
            PaneId::Terminal(terminal_id) => self.closed_terminal_ids.contains(terminal_id),
            PaneId::Plugin(_) => false,
        }
    }
    fn terminal_run_generation_matches(&self, terminal_id: u32, generation: u64) -> bool {
        run_generation_matches(&self.terminal_runs, terminal_id, generation)
    }
    pub fn replace_pane_with_existing_pane(
        &mut self,
        pane_id_to_replace: PaneId,
        pane_id_of_existing_pane: PaneId,
        suppress_replaced_pane: bool,
        _completion_tx: Option<NotificationEnd>, // ends here
    ) {
        let Some(tab_index_of_pane_id_to_replace) = self
            .tabs
            .iter()
            .find(|(_tab_index, tab)| tab.has_pane_with_pid(&pane_id_to_replace))
            .map(|(_tab_index, tab)| tab.position)
        else {
            log::error!(
                "Could not find tab with pane_id: {:?} to replace",
                pane_id_to_replace
            );
            return;
        };
        let Some(tab_index_of_existing_pane) = self
            .tabs
            .iter()
            .find(|(_tab_index, tab)| tab.has_pane_with_pid(&pane_id_of_existing_pane))
            .map(|(_tab_index, tab)| tab.position)
        else {
            log::error!(
                "Could not find tab with pane_id: {:?} to be replaced by",
                pane_id_of_existing_pane
            );
            return;
        };
        let existing_pane_location = self
            .tabs
            .values()
            .find(|t| t.position == tab_index_of_existing_pane)
            .map(|t| t.pane_location(&pane_id_of_existing_pane))
            .unwrap_or(PaneLocation::Tiled);
        let Some(extracted_pane_from_other_tab) = self
            .tabs
            .iter_mut()
            .find(|(_, t)| t.position == tab_index_of_existing_pane)
            .and_then(|(_, t)| t.extract_pane(pane_id_of_existing_pane, true))
        else {
            log::error!("Failed to find pane");
            return;
        };
        let unplaced_pane = match self
            .tabs
            .iter_mut()
            .find(|(_, t)| t.position == tab_index_of_pane_id_to_replace)
        {
            Some(tab) if suppress_replaced_pane => tab.1.suppress_pane_and_replace_with_other_pane(
                pane_id_to_replace,
                extracted_pane_from_other_tab,
                None,
            ),
            Some(tab) => tab.1.close_pane_and_replace_with_other_pane(
                pane_id_to_replace,
                extracted_pane_from_other_tab,
                None,
            ),
            None => Some(extracted_pane_from_other_tab),
        };
        if let Some(unplaced_pane) = unplaced_pane {
            log::error!(
                "Could not replace pane {:?}, returning pane {:?} to its tab",
                pane_id_to_replace,
                pane_id_of_existing_pane
            );
            if let Some((_, tab)) = self
                .tabs
                .iter_mut()
                .find(|(_, t)| t.position == tab_index_of_existing_pane)
            {
                tab.return_pane(unplaced_pane, existing_pane_location);
            }
        }
        let _ = self.log_and_report_session_state();
    }
    pub fn reconfigure(
        &mut self,
        new_keybinds: SharedKeybinds,
        new_default_mode: InputMode,
        theme: Styling,
        simplified_ui: bool,
        default_shell: Option<PathBuf>,
        pane_frame_style: PaneFrameStyle,
        copy_command: Option<String>,
        copy_to_clipboard: Option<Clipboard>,
        copy_on_select: bool,
        auto_layout: bool,
        rounded_corners: bool,
        hide_session_name: bool,
        border_style: BorderStyle,
        floating_border_style: BorderStyle,
        stacked_resize: bool,
        stacked_pane_list: bool,
        default_editor: Option<PathBuf>,
        advanced_mouse_actions: bool,
        mouse_scroll_resize: bool,
        scroll_mode_sync: bool,
        mouse_hover_effects: bool,
        mouse_hover_tips: bool,
        visual_bell: bool,
        focus_follows_mouse: bool,
        mouse_click_through: bool,
        osc133_command_selection: bool,
        word_separators: String,
        host_notification_protocol: HostNotificationProtocol,
        nested_session_handling: NestedSessionHandling,
        dangerously_enable_paste_buffer_read: bool,
        client_id: ClientId,
    ) -> Result<()> {
        let should_support_arrow_fonts = !simplified_ui;
        self.arrow_fonts = should_support_arrow_fonts;

        // global configuration
        self.style.colors = theme;
        self.default_mode_info.update_theme(theme);
        self.default_mode_info
            .update_rounded_corners(rounded_corners);
        self.default_mode_info
            .update_border_styles(border_style, floating_border_style);
        self.style.border_style = border_style;
        self.style.floating_border_style = floating_border_style;
        // `default_mode_info` is the fallback used by `change_mode` for
        // clients that don't yet have a per-client `mode_info` entry, so its
        // keybinds and base mode must be kept in sync with reconfigures.
        self.update_keybinds(new_keybinds, client_id);
        self.report_live_views();
        self.default_mode_info.update_default_mode(new_default_mode);
        self.default_shell = default_shell.clone().unwrap_or_else(|| get_default_shell());
        self.configured_default_shell = default_shell.clone();
        self.default_editor = default_editor.clone().or_else(|| get_default_editor());
        self.auto_layout = auto_layout;
        self.copy_options.command = copy_command.clone();
        self.copy_options.copy_on_select = copy_on_select;
        self.pane_frame_style = pane_frame_style;
        self.advanced_mouse_actions = advanced_mouse_actions;
        self.mouse_scroll_resize = mouse_scroll_resize;
        self.scroll_mode_sync = scroll_mode_sync;
        self.mouse_hover_effects = mouse_hover_effects;
        self.mouse_hover_tips = mouse_hover_tips;
        self.visual_bell = visual_bell;
        self.focus_follows_mouse = focus_follows_mouse;
        self.mouse_click_through = mouse_click_through;
        self.osc133_command_selection = osc133_command_selection;
        self.word_separators = word_separators;
        self.set_host_notification_protocol(host_notification_protocol);
        self.nested_session_handling = nested_session_handling;
        self.paste_buffer_read_enabled = dangerously_enable_paste_buffer_read;
        self.default_mode_info
            .update_arrow_fonts(should_support_arrow_fonts);
        self.default_mode_info
            .update_hide_session_name(hide_session_name);
        {
            *self.stacked_resize.borrow_mut() = stacked_resize;
        }
        {
            *self.stacked_pane_list.borrow_mut() = stacked_pane_list;
        }
        if let Some(copy_to_clipboard) = copy_to_clipboard {
            self.copy_options.clipboard = copy_to_clipboard;
        }
        for tab in self.tabs.values_mut() {
            tab.update_theme(theme);
            tab.update_rounded_corners(rounded_corners);
            tab.update_border_styles(border_style, floating_border_style);
            tab.update_default_shell(default_shell.clone());
            tab.update_default_editor(self.default_editor.clone());
            tab.update_auto_layout(auto_layout);
            tab.update_copy_options(&self.copy_options);
            tab.set_pane_frames(pane_frame_style);
            tab.update_arrow_fonts(should_support_arrow_fonts);
            tab.update_advanced_mouse_actions(advanced_mouse_actions);
            tab.update_mouse_scroll_resize(mouse_scroll_resize);
            tab.update_mouse_hover_effects(mouse_hover_effects);
            tab.update_mouse_hover_tips(mouse_hover_tips);
            tab.update_focus_follows_mouse(focus_follows_mouse);
            tab.update_mouse_click_through(mouse_click_through);
            tab.update_selection_options(osc133_command_selection, self.word_separators.clone());
            tab.sync_stacked_pane_list_mode();
        }

        // Clear hover state when disabled
        if !mouse_hover_effects {
            for tab in self.tabs.values_mut() {
                tab.clear_mouse_hover_state();
            }
        }

        // client specific configuration
        if self.connected_clients_contains(&client_id) {
            let mode_info = self
                .mode_info
                .entry(client_id)
                .or_insert_with(|| self.default_mode_info.clone());
            mode_info.update_default_mode(new_default_mode);
            mode_info.update_theme(theme);
            mode_info.update_arrow_fonts(should_support_arrow_fonts);
            mode_info.update_hide_session_name(hide_session_name);
            for tab in self.tabs.values_mut() {
                tab.change_mode_info(mode_info.clone(), client_id);
                tab.mark_active_pane_for_rerender(client_id);
            }
        }

        // this needs to be done separately at the end because it applies some of the above changes
        // and propagates them to plugins
        for tab in self.tabs.values_mut() {
            tab.update_input_modes()?;
        }
        self.broadcast_nested_shortcuts();
        self.own_keybinds_generation = self.own_keybinds_generation.wrapping_add(1);
        self.report_upward();
        Ok(())
    }
    pub fn update_host_terminal_theme_mode(&mut self, mode: HostTerminalThemeMode) -> Result<()> {
        self.last_host_reported_theme_mode = Some(mode);
        if matches!(self.theme_policy, ThemePolicy::Pinned(_)) {
            return Ok(());
        }
        self.apply_theme_mode(mode)
    }
    fn apply_theme_mode(&mut self, mode: HostTerminalThemeMode) -> Result<()> {
        let err_context = || "Failed to update host terminal theme mode".to_string();

        // dedupe
        if self.host_terminal_theme_mode == Some(mode) {
            return Ok(());
        }
        self.host_terminal_theme_mode = Some(mode);

        // resolve target styling
        let resolved = match mode {
            HostTerminalThemeMode::Dark => self.host_theme_dark_styling,
            HostTerminalThemeMode::Light => self.host_theme_light_styling,
        };

        // theme propagation when both keys configured and the resolved
        // styling exists. (If only one of theme_dark/theme_light is set,
        // skip auto-switch; the static `theme` stays authoritative.)
        let auto_switch_enabled =
            self.host_theme_dark_styling.is_some() && self.host_theme_light_styling.is_some();
        if auto_switch_enabled {
            if let Some(theme) = resolved {
                self.style.colors = theme;
                self.default_mode_info.update_theme(theme);
                for tab in self.tabs.values_mut() {
                    tab.update_theme(theme);
                }
                // Iterate every connected client (active_tab_ids is the
                // canonical "who is connected" map). Iterating
                // self.mode_info.keys() would skip any client that has
                // never manually changed mode
                let client_ids: Vec<ClientId> = self.active_tab_ids.keys().copied().collect();
                let default_for_new = self.default_mode_info.clone();
                for client_id in client_ids {
                    self.ensure_client_keybinds(client_id);
                    let mode_info = self
                        .mode_info
                        .entry(client_id)
                        .or_insert_with(|| default_for_new.clone());
                    mode_info.update_theme(theme);
                    let mode_info_clone = mode_info.clone();
                    // Push the freshly-themed mode_info into every tab's
                    // per-client mode_info map. `update_input_modes` below
                    // reads from THAT map (not Screen's) when fanning out
                    // ModeUpdate to plugins, so without this step plugins
                    // receive ModeUpdate carrying the *old* style and the
                    // status-bar / tab-bar do not repaint. Also mark the
                    // active pane for rerender so terminal panes refresh
                    // their borders/title using the new palette.
                    for tab in self.tabs.values_mut() {
                        tab.change_mode_info(mode_info_clone.clone(), client_id);
                        tab.mark_active_pane_for_rerender(client_id);
                    }
                }
                for tab in self.tabs.values_mut() {
                    tab.update_input_modes().with_context(err_context)?;
                }
            } else {
                log::warn!(
                    "host theme auto-switch enabled but resolved styling missing for {:?}",
                    mode
                );
            }
        }

        // fan out the plugin event
        self.bus
            .senders
            .send_to_plugin(PluginInstruction::Update(vec![(
                None,
                None,
                Event::HostTerminalThemeChanged(mode),
            )]))
            .with_context(err_context)?;

        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::HostTerminalThemeModeChanged(None, mode));

        // forward DSR to opted-in terminal panes
        let mut pty_writes: Vec<(Vec<u8>, u32)> = vec![];
        for tab in self.tabs.values_mut() {
            for pane_id in tab.get_all_pane_ids() {
                if let PaneId::Terminal(terminal_id) = pane_id {
                    if let Some(pane) = tab.get_pane_with_id_mut(pane_id) {
                        pane.push_color_palette_dsr(mode);
                        for bytes in pane.drain_messages_to_pty() {
                            pty_writes.push((bytes, terminal_id));
                        }
                    }
                }
            }
        }
        for (bytes, terminal_id) in pty_writes {
            let _ = self
                .bus
                .senders
                .send_to_pty_writer(PtyWriteInstruction::Write(AdmittedWrite::new(
                    bytes,
                    terminal_id,
                    None,
                    None,
                )));
        }

        self.render(None)?;
        Ok(())
    }
    /// Apply a manual host-terminal theme mode change requested via the CLI or a
    /// keybinding. Surfaces a clear error to the CLI if the auto-switch gate
    /// (both `theme_dark` and `theme_light` configured) is not satisfied;
    /// otherwise delegates to `update_host_terminal_theme_mode`, which dedupes,
    /// repaints, fans out the plugin event, and forwards DSR to opted-in panes.
    pub fn apply_manual_host_terminal_theme_mode(
        &mut self,
        mode: HostTerminalThemeMode,
        completion_tx: &mut Option<NotificationEnd>,
    ) -> Result<()> {
        let auto_switch_enabled =
            self.host_theme_dark_styling.is_some() && self.host_theme_light_styling.is_some();
        if !auto_switch_enabled {
            if let Some(c) = completion_tx.as_mut() {
                c.set_exit_status(1);
                c.set_error_message(
                    "Manual theme switching requires both `theme_dark` and `theme_light` to be configured."
                        .to_string(),
                );
            }
            return Ok(());
        }
        self.theme_policy = ThemePolicy::Pinned(mode);
        self.apply_theme_mode(mode)
    }
    fn resolve_default_theme_mode(&mut self) -> Result<()> {
        if self.host_terminal_theme_mode.is_some() {
            return Ok(());
        }
        if !matches!(self.theme_policy, ThemePolicy::Auto) {
            return Ok(());
        }
        if self.host_theme_dark_styling.is_some() && self.host_theme_light_styling.is_some() {
            self.apply_theme_mode(HostTerminalThemeMode::Dark)?;
        }
        Ok(())
    }
    fn reapply_effective_theme_mode(&mut self) -> Result<()> {
        let known_mode = match self.theme_policy {
            ThemePolicy::Pinned(mode) => Some(mode),
            ThemePolicy::Auto => self.host_terminal_theme_mode,
        };
        if let Some(mode) = known_mode {
            self.host_terminal_theme_mode = None;
            self.apply_theme_mode(mode)?;
        }
        Ok(())
    }
    fn apply_configured_explicit_theme_hue(
        &mut self,
        explicit_theme_hue: Option<ThemeHue>,
    ) -> Result<()> {
        self.configured_explicit_theme_hue = explicit_theme_hue;
        self.host_terminal_theme_mode = None;
        match explicit_theme_hue {
            Some(hue) => {
                let mode = HostTerminalThemeMode::from(hue);
                self.theme_policy = ThemePolicy::Pinned(mode);
                self.apply_theme_mode(mode)
            },
            None => {
                self.theme_policy = ThemePolicy::Auto;
                match self.last_host_reported_theme_mode {
                    Some(mode) => self.apply_theme_mode(mode),
                    None => Ok(()),
                }
            },
        }
    }
    pub fn toggle_pane_pinned(&mut self, client_id: ClientId) {
        active_tab_and_connected_client_id!(
            self,
            client_id,
            |tab: &mut Tab, client_id: ClientId| {
                tab.toggle_pane_pinned(client_id);
            }
        );
    }
    pub fn set_floating_pane_pinned(&mut self, pane_id: PaneId, should_be_pinned: bool) {
        let mut found = false;
        for tab in self.tabs.values_mut() {
            if tab.has_pane_with_pid(&pane_id) {
                tab.set_floating_pane_pinned(pane_id, should_be_pinned);
                found = true;
                break;
            }
        }
        if !found {
            log::error!(
                "Failed to find pane with id: {:?} to set as pinned",
                pane_id
            );
        }
    }
    pub fn stack_panes(&mut self, mut pane_ids_to_stack: Vec<PaneId>) -> Option<PaneId> {
        // if successful, returns the pane id of the last pane in the stack
        if pane_ids_to_stack.is_empty() {
            log::error!("Got an empty list of pane_ids to stack");
            return None;
        }
        let stack_size = pane_ids_to_stack.len();
        let root_pane_id = pane_ids_to_stack.remove(0);
        let last_pane_id = pane_ids_to_stack.last();
        let Some(root_tab_id) = self
            .tabs
            .iter()
            .find_map(|(tab_id, tab)| {
                if tab.has_pane_with_pid(&root_pane_id) {
                    Some(tab_id)
                } else {
                    None
                }
            })
            .copied()
        else {
            log::error!("Failed to find tab for root_pane_id: {:?}", root_pane_id);
            return None;
        };
        let root_pane_id_is_floating = self
            .tabs
            .get(&root_tab_id)
            .map(|t| t.pane_id_is_floating(&root_pane_id))
            .unwrap_or(false);

        if root_pane_id_is_floating {
            self.tabs.get_mut(&root_tab_id).map(|tab| {
                let _ = tab.toggle_pane_embed_or_floating_for_pane_id(root_pane_id, None);
            });
        }

        let mut panes_to_stack = vec![];
        let target_tab_has_room_for_stack = self
            .tabs
            .get_mut(&root_tab_id)
            .map(|t| t.has_room_for_stack(root_pane_id, stack_size))
            .unwrap_or(false);
        if !target_tab_has_room_for_stack {
            log::error!("No room for stack with root pane id: {:?}", root_pane_id);
            return None;
        }

        for (tab_id, tab) in self.tabs.iter_mut() {
            if tab_id == &root_tab_id {
                // we do this before we extract panes so that the extraction won't trigger a
                // relayout according to the next swapped tiled pane
                tab.set_tiled_panes_damaged();
            }
            for pane_id in &pane_ids_to_stack {
                if tab.has_pane_with_pid(&pane_id) {
                    match tab.extract_pane(*pane_id, false) {
                        Some(pane) => {
                            panes_to_stack.push(pane);
                        },
                        None => {
                            log::error!("Failed to extract pane: {:?}", pane_id);
                        },
                    }
                }
            }
        }
        self.tabs
            .get_mut(&root_tab_id)
            .map(|t| t.stack_panes(root_pane_id, panes_to_stack));
        return last_pane_id.copied();
    }
    pub fn change_floating_panes_coordinates(
        &mut self,
        pane_ids_and_coordinates: Vec<(PaneId, FloatingPaneCoordinates)>,
        float_tiled_panes: bool,
    ) -> Vec<PaneId> {
        let mut failed_pane_ids = vec![];
        for (pane_id, coordinates) in pane_ids_and_coordinates {
            let changed = self
                .tabs
                .values_mut()
                .find(|tab| tab.has_pane_with_pid(&pane_id))
                .map(|tab| {
                    tab.change_floating_pane_coordinates(&pane_id, coordinates, float_tiled_panes)
                });
            match changed {
                Some(Ok(())) => {},
                Some(Err(e)) => {
                    Err::<(), _>(e).non_fatal();
                    failed_pane_ids.push(pane_id);
                },
                None => {
                    log::error!(
                        "Could not find pane {:?} to change its coordinates",
                        pane_id
                    );
                    failed_pane_ids.push(pane_id);
                },
            }
        }
        failed_pane_ids
    }
    pub fn toggle_pane_borderless(&mut self, pane_id: PaneId) {
        for (_tab_id, tab) in self.tabs.iter_mut() {
            if tab.has_pane_with_pid(&pane_id) {
                tab.toggle_pane_borderless(&pane_id).non_fatal();
                break;
            }
        }
    }
    pub fn set_pane_borderless(&mut self, pane_id: PaneId, borderless: bool) {
        for (_tab_id, tab) in self.tabs.iter_mut() {
            if tab.has_pane_with_pid(&pane_id) {
                tab.set_pane_borderless(&pane_id, borderless).non_fatal();
                break;
            }
        }
    }
    pub fn set_pane_border_style(
        &mut self,
        pane_id: PaneId,
        border_style: BorderStyleOverride,
    ) -> bool {
        for (_tab_id, tab) in self.tabs.iter_mut() {
            if tab.has_pane_with_pid(&pane_id) {
                return tab.set_pane_border_style(pane_id, border_style);
            }
        }
        false
    }
    pub fn handle_mouse_event(&mut self, event: MouseEvent, client_id: ClientId) {
        self.record_mouse_position(client_id, event.position);
        if event.event_type == MouseEventType::Press {
            self.record_client_input(client_id);
        }
        if self.handle_live_view_mouse_event(&event, client_id) {
            return;
        }
        if self.handle_popup_mouse_event(&event, client_id) {
            let ends_a_held_gesture = event.event_type == MouseEventType::Release
                && self
                    .get_active_tab(client_id)
                    .map(|tab| tab.mouse_gesture_is_held())
                    .unwrap_or(false);
            if !ends_a_held_gesture {
                return;
            }
        }
        let is_bare_motion = event.event_type == MouseEventType::Motion
            && !event.left
            && !event.right
            && !event.middle
            && !event.wheel_up
            && !event.wheel_down;
        let active_pane_id_before = self
            .get_active_tab(client_id)
            .ok()
            .and_then(|tab| tab.get_active_pane_id(client_id));
        let active_pane_was_scrolled = self.active_pane_is_scrolled(client_id);
        let passthrough_pane_id = active_pane_id_before
            .filter(|pane_id| self.should_route_keys_to_pane(client_id, *pane_id));
        let mousebinds = self
            .client_mousebinds
            .get(&client_id)
            .unwrap_or(&self.default_mousebinds)
            .clone();
        match self.get_active_tab_mut(client_id).and_then(|tab| {
            tab.handle_mouse_event_with_passthrough(
                &event,
                client_id,
                passthrough_pane_id,
                mousebinds,
            )
        }) {
            Ok(mouse_effect) => {
                let mut should_render = false;
                if let Some(actions) = mouse_effect.run_actions.clone() {
                    self.run_mouse_bound_actions(actions, client_id);
                }
                if let Some(pane_id) = mouse_effect.group_toggle {
                    if self.advanced_mouse_actions {
                        self.toggle_pane_id_in_group(pane_id, &client_id);
                        should_render = true;
                    }
                }
                if let Some(pane_id) = mouse_effect.group_add {
                    if self.advanced_mouse_actions {
                        self.add_pane_id_to_group(pane_id, &client_id);
                        should_render = true;
                    }
                }
                if mouse_effect.ungroup {
                    if self.advanced_mouse_actions {
                        self.clear_pane_group(&client_id);
                        should_render = true;
                    }
                }
                if let Some(request) = mouse_effect.open_context_menu {
                    self.open_context_menu_for_pane(request, client_id);
                }
                if mouse_effect.state_changed {
                    if !is_bare_motion {
                        let _ = self.log_and_report_session_state();
                    }
                    let active_pane_id_after = self
                        .get_active_tab(client_id)
                        .ok()
                        .and_then(|tab| tab.get_active_pane_id(client_id));
                    if active_pane_id_before.is_some()
                        && active_pane_id_before != active_pane_id_after
                    {
                        self.clear_bell_for_focused_pane(client_id);
                        if let (Some(old), Some(new)) =
                            (active_pane_id_before, active_pane_id_after)
                        {
                            self.report_key_passthrough_state(client_id, old, new);
                        }
                        // A mouse focus change (click, click-through, focus-follows-mouse)
                        // syncs the scroll mode too, same as a keyboard focus move.
                        let _ = self.sync_scroll_mode_on_focus(client_id);
                    }
                    should_render = true;
                }
                if mouse_effect.pane_resized {
                    if let Some(tab_id) = self.active_tab_ids.get(&client_id).copied() {
                        self.release_structured_delivery_for_tab(tab_id);
                    }
                }
                if !mouse_effect.leave_clipboard_message && !is_bare_motion {
                    let target_plugin_ids =
                        self.targeted_plugin_ids(client_id, EventType::InputReceived);
                    let plugin_updates: Vec<_> = target_plugin_ids
                        .into_iter()
                        .map(|pid| (Some(pid), Some(client_id), Event::InputReceived))
                        .collect();
                    if !plugin_updates.is_empty() {
                        let _ = self
                            .bus
                            .senders
                            .send_to_plugin(PluginInstruction::Update(plugin_updates));
                    }
                    should_render = true;
                }
                let _ =
                    self.sync_scroll_mode_if_scroll_changed(client_id, active_pane_was_scrolled);
                if should_render {
                    self.render(None).non_fatal();
                }
            },
            Err(e) => {
                log::error!("Failed to process MouseEvent: {}", e);
            },
        }
    }
    fn run_mouse_bound_actions(&self, actions: Vec<Action>, client_id: ClientId) {
        let senders = self.bus.senders.clone();
        let default_mode = self
            .mode_info
            .get(&client_id)
            .and_then(|mode_info| mode_info.base_mode)
            .unwrap_or_else(|| self.base_input_mode());
        let default_shell = self.configured_default_shell.clone().map(|command| {
            TerminalAction::RunCommand(RunCommand {
                command,
                use_terminal_title: true,
                ..Default::default()
            })
        });
        std::thread::spawn(move || {
            for action in actions {
                if let Err(e) = crate::route::route_bound_mouse_action(
                    action,
                    client_id,
                    senders.clone(),
                    default_shell.clone(),
                    default_mode,
                ) {
                    log::error!("Failed to run a mouse-bound action: {:?}", e);
                }
            }
        });
    }
    pub fn toggle_pane_in_group(&mut self, client_id: ClientId) -> Result<()> {
        let err_context = "Can't add pane to group";
        let active_tab = self
            .get_active_tab(client_id)
            .with_context(|| err_context)?;
        let active_pane_id = active_tab
            .get_active_pane_id(client_id)
            .with_context(|| err_context)?;
        self.toggle_pane_id_in_group(active_pane_id, &client_id);
        let _ = self.log_and_report_session_state();
        Ok(())
    }
    pub fn toggle_group_marking(&mut self, client_id: ClientId) -> Result<()> {
        let (was_marking_before, marking_pane_group_now) = {
            let mut currently_marking_pane_group = self.currently_marking_pane_group.borrow_mut();
            let previous_value = currently_marking_pane_group
                .remove(&client_id)
                .unwrap_or(false);
            let new_value = !previous_value;
            if new_value {
                currently_marking_pane_group.insert(client_id, true);
            }
            (previous_value, new_value)
        };
        if marking_pane_group_now {
            let active_pane_id = self.get_active_pane_id(&client_id);
            if let Some(active_pane_id) = active_pane_id {
                self.add_pane_id_to_group(active_pane_id, &client_id);
            }
        }
        let value_changed = was_marking_before != marking_pane_group_now;
        if value_changed {
            for tab in self.tabs.values_mut() {
                tab.update_input_modes()?;
            }
            let _ = self.log_and_report_session_state();
        }
        Ok(())
    }
    fn serialize_snapshot_has_more(&self) -> bool {
        if !self.serialize_pane_viewport {
            return false;
        }
        self.tabs.values().any(|tab| {
            tab.get_tiled_panes()
                .any(|(_, pane)| pane.serialize_snapshot_has_more())
                || tab
                    .get_floating_panes()
                    .any(|(_, pane)| pane.serialize_snapshot_has_more())
                || tab
                    .get_suppressed_panes()
                    .any(|(_, (_, pane))| pane.serialize_snapshot_has_more())
        })
    }
    /// One snapshot quantum. `None` means the pass is unfinished: the caller
    /// requeues the same instruction and does not publish this metadata.
    fn publication_layout_metadata(
        &self,
        default_shell: Option<PathBuf>,
        tab_index: Option<usize>,
    ) -> Option<SessionLayoutMetadata> {
        let metadata = self.get_layout_metadata(default_shell, tab_index);
        if self.serialize_snapshot_has_more() {
            None
        } else {
            Some(metadata)
        }
    }
    fn get_layout_metadata(
        &self,
        default_shell: Option<PathBuf>,
        tab_index: Option<usize>,
    ) -> SessionLayoutMetadata {
        let mut session_layout_metadata = SessionLayoutMetadata::new(self.default_layout.clone());
        if let Some(default_shell) = default_shell {
            session_layout_metadata.update_default_shell(default_shell);
        }
        if tab_index.is_none() {
            session_layout_metadata.set_session_attention_muted(self.attention.session_is_muted());
        }
        let first_client_id = self.get_first_client_id();
        let active_tab_index =
            first_client_id.and_then(|client_id| self.active_tab_ids.get(&client_id));

        // Filter tabs based on optional tab_index parameter
        let mut tabs_to_process: Vec<_> = self
            .tabs
            .iter()
            .filter(|(idx, _)| tab_index.map_or(true, |target| **idx == target))
            .collect();
        tabs_to_process.sort_by_key(|(_, tab)| tab.position);

        for (tab_index, tab) in tabs_to_process {
            let tab_is_focused = active_tab_index == Some(&tab_index);
            let hide_floating_panes = !tab.are_floating_panes_visible();
            let mut suppressed_panes = HashMap::new();
            for (triggering_pane_id, p) in tab.get_suppressed_panes() {
                suppressed_panes.insert(*triggering_pane_id, p);
            }

            let all_connected_clients: Vec<ClientId> = self
                .connected_clients
                .borrow()
                .iter()
                .map(|(c, _i)| *c)
                .filter(|c| self.active_tab_ids.get(&c) == Some(&tab_index))
                .collect();

            let mut active_pane_ids: HashMap<ClientId, Option<PaneId>> = HashMap::new();
            for connected_client_id in &all_connected_clients {
                active_pane_ids.insert(
                    *connected_client_id,
                    tab.get_active_pane_id(*connected_client_id),
                );
            }

            let serialization_geoms = tab.tiled_pane_serialization_geoms();
            let tiled_panes: Vec<PaneLayoutMetadata> = tab
                .get_tiled_panes()
                .map(|(pane_id, p)| {
                    // here we look to see if this pane triggers any suppressed pane,
                    // and if so we take that suppressed pane - we do this because this
                    // is currently only the case the scrollback editing panes, and
                    // when dumping the layout we want the "real" pane and not the
                    // editor pane
                    let geom_override = serialization_geoms.get(pane_id).copied();
                    let stack_orientation = tab.stack_list_orientation_for_serialization(pane_id);
                    let (pane_id, p) = match suppressed_panes.remove(pane_id) {
                        Some((is_scrollback_editor, suppressed_pane)) if *is_scrollback_editor => {
                            (suppressed_pane.pid(), suppressed_pane)
                        },
                        _ => (*pane_id, p),
                    };
                    (
                        pane_id,
                        p,
                        geom_override.unwrap_or_else(|| p.position_and_size()),
                        stack_orientation,
                    )
                })
                .chain(tab.hidden_stack_list_members_for_serialization())
                .map(|(pane_id, p, geom, stack_orientation)| {
                    let focused_clients: Vec<ClientId> = active_pane_ids
                        .iter()
                        .filter_map(|(c_id, p_id)| {
                            p_id.and_then(|p_id| if p_id == pane_id { Some(*c_id) } else { None })
                        })
                        .collect();
                    let (default_fg, default_bg) = p.get_pane_default_colors();
                    PaneLayoutMetadata::new(
                        pane_id,
                        geom,
                        p.borderless(),
                        p.invoked_with().clone(),
                        p.custom_title(),
                        !focused_clients.is_empty(),
                        if self.serialize_pane_viewport {
                            p.serialize(self.scrollback_lines_to_serialize)
                        } else {
                            None
                        },
                        focused_clients,
                        default_fg,
                        default_bg,
                        p.border_style_override(),
                    )
                    .with_stack_orientation(stack_orientation)
                    .with_attention_flags(
                        self.attention.pane_is_muted(&pane_id.into()),
                        self.attention.pane_ignores_output(&pane_id.into()),
                    )
                })
                .collect();
            let floating_panes: Vec<PaneLayoutMetadata> = tab
                .get_floating_panes()
                .map(|(pane_id, p)| {
                    // here we look to see if this pane triggers any suppressed pane,
                    // and if so we take that suppressed pane - we do this because this
                    // is currently only the case the scrollback editing panes, and
                    // when dumping the layout we want the "real" pane and not the
                    // editor pane
                    match suppressed_panes.remove(pane_id) {
                        Some((is_scrollback_editor, suppressed_pane)) if *is_scrollback_editor => {
                            (suppressed_pane.pid(), suppressed_pane)
                        },
                        _ => (*pane_id, p),
                    }
                })
                .map(|(pane_id, p)| {
                    let focused_clients: Vec<ClientId> = active_pane_ids
                        .iter()
                        .filter_map(|(c_id, p_id)| {
                            p_id.and_then(|p_id| if p_id == pane_id { Some(*c_id) } else { None })
                        })
                        .collect();
                    let (default_fg, default_bg) = p.get_pane_default_colors();
                    PaneLayoutMetadata::new(
                        pane_id,
                        p.position_and_size(),
                        p.borderless(),
                        p.invoked_with().clone(),
                        p.custom_title(),
                        !focused_clients.is_empty(),
                        if self.serialize_pane_viewport {
                            p.serialize(self.scrollback_lines_to_serialize)
                        } else {
                            None
                        },
                        focused_clients,
                        default_fg,
                        default_bg,
                        p.border_style_override(),
                    )
                    .with_attention_flags(
                        self.attention.pane_is_muted(&pane_id.into()),
                        self.attention.pane_ignores_output(&pane_id.into()),
                    )
                })
                .collect();
            session_layout_metadata.add_tab(
                tab.name.clone(),
                tab_is_focused,
                hide_floating_panes,
                tiled_panes,
                floating_panes,
            );
            session_layout_metadata
                .set_last_tab_attention_muted(self.attention.tab_is_muted(tab.id));
        }
        session_layout_metadata
    }
    fn update_plugin_loading_stage(
        &mut self,
        pid: u32,
        loading_indication: LoadingIndication,
    ) -> bool {
        if loading_indication.is_error() && self.popup_plugin_failed(pid) {
            return true;
        }
        let all_tabs = self.get_tabs_mut();
        let mut found_plugin = false;
        for tab in all_tabs.values_mut() {
            if tab.has_plugin(pid) {
                found_plugin = true;
                tab.update_plugin_loading_stage(pid, loading_indication);
                break;
            }
        }
        found_plugin
    }
    fn connected_clients_contains(&self, client_id: &ClientId) -> bool {
        self.connected_clients.borrow().contains_key(client_id)
    }
    fn get_client_pane_group(&self, client_id: &ClientId) -> HashSet<PaneId> {
        self.current_pane_group
            .borrow()
            .get_client_pane_group(client_id)
    }
    fn clear_pane_group(&mut self, client_id: &ClientId) {
        self.current_pane_group
            .borrow_mut()
            .clear_pane_group(client_id);
        self.currently_marking_pane_group
            .borrow_mut()
            .remove(client_id);
    }
    fn toggle_pane_id_in_group(&mut self, pane_id: PaneId, client_id: &ClientId) {
        let surface_size = self.size_of_tab_of_client(*client_id);
        {
            let mut pane_groups = self.current_pane_group.borrow_mut();
            pane_groups.toggle_pane_id_in_group(pane_id, surface_size, client_id);
        }
        self.retain_only_existing_panes_in_pane_groups();
    }
    fn add_pane_id_to_group(&mut self, pane_id: PaneId, client_id: &ClientId) {
        let surface_size = self.size_of_tab_of_client(*client_id);
        {
            let mut pane_groups = self.current_pane_group.borrow_mut();
            pane_groups.add_pane_id_to_group(pane_id, surface_size, client_id);
        }
        self.retain_only_existing_panes_in_pane_groups();
    }
    fn add_active_pane_to_group_if_marking(&mut self, client_id: &ClientId) {
        {
            if self
                .currently_marking_pane_group
                .borrow()
                .get(client_id)
                .copied()
                .unwrap_or(false)
            {
                let active_pane_id = self.get_active_pane_id(&client_id);
                if let Some(active_pane_id) = active_pane_id {
                    self.add_pane_id_to_group(active_pane_id, &client_id);
                }
            }
        }
        self.retain_only_existing_panes_in_pane_groups();
    }
    fn get_active_pane_id(&self, client_id: &ClientId) -> Option<PaneId> {
        let active_tab = self.get_active_tab(*client_id).ok()?;
        active_tab.get_active_pane_id(*client_id)
    }

    fn get_pane_info(&self, pane_id: PaneId) -> Option<PaneInfo> {
        // Search through all tabs to find the pane
        for tab in self.tabs.values() {
            if let Some(pane_info) = tab.get_pane_info(pane_id) {
                let mut pane_infos = vec![pane_info];
                self.decorate_pane_infos(&mut pane_infos);
                return pane_infos.pop();
            }
        }
        None
    }

    fn get_tab_info(&self, tab_id: usize) -> Option<TabInfo> {
        // Look up tab by its stable ID
        self.tabs.get(&tab_id).map(|tab| {
            let all_focused_clients: Vec<ClientId> = self
                .active_tab_ids
                .iter()
                .filter(|(_c_id, active_tab_id)| **active_tab_id == tab.id)
                .map(|(c_id, _)| c_id)
                .copied()
                .collect();
            let (active_swap_layout_name, is_swap_layout_dirty) = tab.swap_layout_info();
            let tab_viewport = tab.get_viewport();
            let tab_display_area = tab.get_display_area();
            let selectable_tiled_panes_count = tab.get_selectable_tiled_panes_count();
            let selectable_floating_panes_count = tab.get_selectable_floating_panes_count();

            TabInfo {
                position: tab.position,
                name: tab.name.clone(),
                active: self.active_tab_ids.values().any(|i| i == &tab.id),
                panes_to_hide: tab.panes_to_hide_count(),
                is_fullscreen_active: tab.is_fullscreen_active(),
                is_sync_panes_active: tab.is_sync_panes_active(),
                are_floating_panes_visible: tab.are_floating_panes_visible(),
                other_focused_client_slots: self.display_slots_of_clients(&all_focused_clients),
                other_focused_clients: all_focused_clients,
                active_swap_layout_name,
                is_swap_layout_dirty,
                viewport_rows: tab_viewport.rows,
                viewport_columns: tab_viewport.cols,
                display_area_rows: tab_display_area.rows,
                display_area_columns: tab_display_area.cols,
                selectable_tiled_panes_count,
                selectable_floating_panes_count,
                tab_id: tab.id,
                has_bell_notification: tab.tab_has_pending_bell
                    && !self.active_tab_ids.values().any(|i| i == &tab.id),
                is_flashing_bell: tab.tab_bell_flash
                    && !self.active_tab_ids.values().any(|i| i == &tab.id),
                attention: self.tab_attention(tab),
            }
        })
    }

    fn group_and_ungroup_panes(
        &mut self,
        pane_ids_to_group: Vec<PaneId>,
        pane_ids_to_ungroup: Vec<PaneId>,
        for_all_clients: bool,
        client_id: ClientId,
    ) {
        let surface_size = self.size_of_tab_of_client(client_id);
        if for_all_clients {
            {
                let mut current_pane_group = self.current_pane_group.borrow_mut();
                current_pane_group.group_and_ungroup_panes_for_all_clients(
                    pane_ids_to_group,
                    pane_ids_to_ungroup,
                    surface_size,
                );
            }
        } else {
            {
                let mut current_pane_group = self.current_pane_group.borrow_mut();
                current_pane_group.group_and_ungroup_panes(
                    pane_ids_to_group,
                    pane_ids_to_ungroup,
                    surface_size,
                    &client_id,
                );
            }
        }
        self.retain_only_existing_panes_in_pane_groups();
        let _ = self.log_and_report_session_state();
    }
    fn retain_only_existing_panes_in_pane_groups(&mut self) {
        let clients_with_empty_group = {
            let mut clients_with_empty_group = vec![];
            let mut current_pane_group = { self.current_pane_group.borrow().clone_inner() };
            for (client_id, panes_in_group) in current_pane_group.iter_mut() {
                let all_tabs = self.get_tabs();
                panes_in_group.retain(|p_id| {
                    let mut found = false;
                    for tab in all_tabs.values() {
                        if tab.has_pane_with_pid(&p_id) {
                            found = true;
                            break;
                        }
                    }
                    found
                });
                if panes_in_group.is_empty() {
                    clients_with_empty_group.push(*client_id)
                }
            }
            self.current_pane_group
                .borrow_mut()
                .override_groups_with(current_pane_group);
            clients_with_empty_group
        };
        for client_id in &clients_with_empty_group {
            self.currently_marking_pane_group
                .borrow_mut()
                .remove(client_id);
        }
        if !clients_with_empty_group.is_empty() {
            let all_tabs = self.get_tabs_mut();
            for tab in all_tabs.values_mut() {
                let _ = tab.update_input_modes();
            }
        }
    }
    fn update_active_pane_ids(&mut self) {
        let connected_clients: Vec<ClientId> =
            self.connected_clients.borrow().keys().copied().collect();
        for client_id in connected_clients {
            if let Some(active_pane_id) = self.get_active_pane_id(&client_id) {
                let active_pane_id: PaneId = active_pane_id.into();
                let history = self.pane_history.entry(client_id).or_insert_with(|| vec![]);
                history.retain(|e| e != &active_pane_id);
                history.push(active_pane_id.into());
                // Focus history is only meaningful for recency; without
                // a cap it accrues one entry per distinct focus for the
                // session's lifetime.
                if history.len() > MAX_PANE_HISTORY_ENTRIES {
                    let overflow = history.len() - MAX_PANE_HISTORY_ENTRIES;
                    history.drain(..overflow);
                }
            }
        }
    }
    fn subscribe_to_pane_renders(
        &mut self,
        subscriber_client_id: ClientId,
        pane_ids: Vec<zellij_utils::data::PaneId>,
        scrollback: Option<usize>,
        ansi: bool,
    ) {
        let mut previous_viewports = HashMap::new();
        let mut valid_pane_ids = HashSet::new();

        // Get a regular client ID for plugin pane content queries
        let regular_client_id = self
            .connected_clients
            .borrow()
            .keys()
            .find(|id| !self.watcher_clients.contains_key(id))
            .copied();

        // A pane listed more than once is one subscription: answering each
        // occurrence would let a request multiply the snapshots it asks for.
        let mut requested_pane_ids = HashSet::new();
        for pane_id in &pane_ids {
            if !requested_pane_ids.insert(*pane_id) {
                continue;
            }
            let server_pane_id: PaneId = (*pane_id).into();
            let mut found = false;

            for tab in self.tabs.values() {
                if let Some(pane) = tab.get_pane_with_id(server_pane_id) {
                    let get_full_scrollback = scrollback.is_some();
                    let max_lines = scrollback.and_then(|n| if n == 0 { None } else { Some(n) });

                    // For plugin panes, use a regular client_id; for terminal panes, None is fine
                    let query_client_id = match server_pane_id {
                        PaneId::Plugin(_) => regular_client_id,
                        PaneId::Terminal(_) => None,
                    };
                    let contents = if ansi {
                        pane.pane_contents_with_ansi(
                            query_client_id,
                            get_full_scrollback,
                            max_lines,
                        )
                    } else {
                        pane.pane_contents(query_client_id, get_full_scrollback, max_lines)
                    };

                    if let Some(os_input) = &self.bus.os_input {
                        let scrollback_data = if scrollback.is_some() {
                            Some(contents.lines_above_viewport.clone())
                        } else {
                            None
                        };
                        let _ = os_input.send_to_client(
                            subscriber_client_id,
                            ServerToClientMsg::PaneRenderUpdate {
                                pane_id: *pane_id,
                                viewport: contents.viewport.clone(),
                                scrollback: scrollback_data,
                                is_initial: true,
                            },
                        );
                    }

                    previous_viewports.insert(*pane_id, contents.viewport);
                    valid_pane_ids.insert(*pane_id);
                    found = true;
                    break;
                }
            }

            if !found {
                if let Some(os_input) = &self.bus.os_input {
                    let _ = os_input.send_to_client(
                        subscriber_client_id,
                        ServerToClientMsg::LogError {
                            lines: vec![format!("Pane {} not found", pane_id)],
                        },
                    );
                }
            }
        }

        if !valid_pane_ids.is_empty() {
            self.pane_render_subscribers.insert(
                subscriber_client_id,
                PaneRenderSubscription {
                    pane_ids: valid_pane_ids,
                    previous_viewports,
                    ansi,
                },
            );
        }
    }
    fn deliver_to_pane_subscribers_from_report(&mut self, report: &PaneRenderReport) {
        let Some(pane_map) = report.all_pane_contents.values().next() else {
            return;
        };
        let ansi_pane_map = report.all_pane_contents_with_ansi.values().next();
        self.deliver_subscriber_updates_from_map(pane_map, ansi_pane_map);
    }
    fn deliver_to_pane_subscribers_directly(&mut self) {
        // Collect unique pane IDs across all subscribers
        let all_subscribed_ids: HashSet<zellij_utils::data::PaneId> = self
            .pane_render_subscribers
            .values()
            .flat_map(|sub| sub.pane_ids.iter().copied())
            .collect();

        let has_ansi_subscribers = self.pane_render_subscribers.values().any(|s| s.ansi);

        // Query pane contents directly from tabs
        let mut pane_map: HashMap<zellij_utils::data::PaneId, PaneContents> = HashMap::new();
        let mut ansi_pane_map: HashMap<zellij_utils::data::PaneId, PaneContents> = HashMap::new();
        for pane_id in &all_subscribed_ids {
            let server_pane_id: PaneId = (*pane_id).into();
            for tab in self.tabs.values() {
                if let Some(pane) = tab.get_pane_with_id(server_pane_id) {
                    pane_map.insert(*pane_id, pane.pane_contents(None, false, None));
                    if has_ansi_subscribers {
                        ansi_pane_map
                            .insert(*pane_id, pane.pane_contents_with_ansi(None, false, None));
                    }
                    break;
                }
            }
        }

        let ansi_map_ref = if has_ansi_subscribers {
            Some(&ansi_pane_map)
        } else {
            None
        };
        self.deliver_subscriber_updates_from_map(&pane_map, ansi_map_ref);
    }
    fn deliver_subscriber_updates_from_map(
        &mut self,
        pane_map: &HashMap<zellij_utils::data::PaneId, PaneContents>,
        ansi_pane_map: Option<&HashMap<zellij_utils::data::PaneId, PaneContents>>,
    ) {
        // Collect updates to send, avoiding borrow conflicts
        let mut updates_to_send: Vec<(ClientId, ServerToClientMsg)> = Vec::new();
        let mut dead_subscribers: Vec<ClientId> = Vec::new();

        for (subscriber_id, subscription) in &self.pane_render_subscribers {
            let effective_map = if subscription.ansi {
                ansi_pane_map.unwrap_or(pane_map)
            } else {
                pane_map
            };

            for pane_id in &subscription.pane_ids {
                if let Some(contents) = effective_map.get(pane_id) {
                    let changed = subscription
                        .previous_viewports
                        .get(pane_id)
                        .map(|prev| prev != &contents.viewport)
                        .unwrap_or(true);

                    if changed {
                        updates_to_send.push((
                            *subscriber_id,
                            ServerToClientMsg::PaneRenderUpdate {
                                pane_id: *pane_id,
                                viewport: contents.viewport.clone(),
                                scrollback: None,
                                is_initial: false,
                            },
                        ));
                    }
                }
            }
        }

        // Send updates and track dead subscribers
        for (subscriber_id, msg) in &updates_to_send {
            if let Some(os_input) = &self.bus.os_input {
                if os_input
                    .send_to_client(*subscriber_id, msg.clone())
                    .is_err()
                {
                    dead_subscribers.push(*subscriber_id);
                }
            }
        }

        // Update previous viewports for successful sends
        for (subscriber_id, msg) in updates_to_send {
            if dead_subscribers.contains(&subscriber_id) {
                continue;
            }
            if let ServerToClientMsg::PaneRenderUpdate {
                pane_id, viewport, ..
            } = msg
            {
                if let Some(subscription) = self.pane_render_subscribers.get_mut(&subscriber_id) {
                    subscription.previous_viewports.insert(pane_id, viewport);
                }
            }
        }

        for id in dead_subscribers {
            self.pane_render_subscribers.remove(&id);
        }
    }
    fn notify_pane_closed_to_subscribers(&mut self, pane_id: zellij_utils::data::PaneId) {
        self.notify_mirrors_pane_closed(pane_id.into());
        if let zellij_utils::data::PaneId::Plugin(plugin_pane_id) = pane_id {
            self.forget_live_views_of_closed_pane(plugin_pane_id);
        }
        let mut dead_subscribers = Vec::new();

        for (subscriber_id, subscription) in &mut self.pane_render_subscribers {
            if subscription.pane_ids.remove(&pane_id) {
                if let Some(os_input) = &self.bus.os_input {
                    let _ = os_input.send_to_client(
                        *subscriber_id,
                        ServerToClientMsg::SubscribedPaneClosed { pane_id },
                    );
                }
                if subscription.pane_ids.is_empty() {
                    if let Some(os_input) = &self.bus.os_input {
                        let _ = os_input.send_to_client(
                            *subscriber_id,
                            ServerToClientMsg::Exit {
                                exit_reason: ExitReason::Normal,
                            },
                        );
                    }
                    dead_subscribers.push(*subscriber_id);
                }
            }
        }

        for id in dead_subscribers {
            self.pane_render_subscribers.remove(&id);
        }
    }
}

#[cfg(not(test))]
fn get_default_editor() -> Option<PathBuf> {
    std::env::var("EDITOR")
        .or_else(|_| std::env::var("VISUAL"))
        .map(|e| PathBuf::from(e))
        .ok()
}

#[cfg(test)]
fn get_default_editor() -> Option<PathBuf> {
    None
}

fn find_already_running_panes(
    tiled_layout: &TiledPaneLayout,
    floating_layouts: &[FloatingPaneLayout],
    active_tab: &Tab,
) -> (Vec<Option<Run>>, Vec<usize>) {
    let mut layout_tiled_instructions = tiled_layout.extract_run_instructions();
    let running_tiled_instructions: Vec<Option<Run>> = active_tab
        .get_tiled_panes()
        .map(|(_, pane)| pane.invoked_with().clone())
        .chain(
            active_tab
                .suppressed_stack_list_members()
                .map(|(_, pane)| pane.invoked_with().clone()),
        )
        .collect();

    let mut tiled_to_ignore = Vec::new();
    for running_instr in running_tiled_instructions {
        if let Some(pos) = layout_tiled_instructions
            .iter()
            .position(|layout_instr| layout_instr == &running_instr)
        {
            layout_tiled_instructions.remove(pos);
            tiled_to_ignore.push(running_instr);
        }
    }

    let mut running_floating_instructions: Vec<Option<Run>> = active_tab
        .get_floating_panes()
        .map(|(_, pane)| pane.invoked_with().clone())
        .collect();

    let mut floating_indices = Vec::new();
    for (idx, floating_layout) in floating_layouts.iter().enumerate() {
        if let Some(pos) = running_floating_instructions
            .iter()
            .position(|instr| instr == &floating_layout.run)
        {
            running_floating_instructions.remove(pos);
            floating_indices.push(idx);
        }
    }

    (tiled_to_ignore, floating_indices)
}

const MAX_REMEMBERED_PANES_NEVER_CREATED: usize = 1024;
/// Late events for a closed terminal arrive within moments of the close
/// (output already queued, the child's exit), so only recent closes need
/// to be remembered; terminal ids are never reused.
const MAX_REMEMBERED_CLOSED_TERMINALS: usize = 1024;

/// The plugin that receives each client's key presses, if any.
#[derive(Debug, Default)]
struct KeybindIntercepts {
    owners: HashMap<ClientId, PluginId>,
}

impl KeybindIntercepts {
    fn intercept(&mut self, client_id: ClientId, plugin_id: PluginId) {
        self.owners.insert(client_id, plugin_id);
    }
    /// Drop the client's intercept if `plugin_id` holds it. Another plugin's intercept is left
    /// alone, so unloading a plugin that never intercepted anything is harmless.
    fn release(&mut self, plugin_id: PluginId, client_id: ClientId) {
        if self.owners.get(&client_id) == Some(&plugin_id) {
            self.owners.remove(&client_id);
        }
    }
    fn owner(&self, client_id: ClientId) -> Option<PluginId> {
        self.owners.get(&client_id).copied()
    }
}

fn mark_action_as_failed(completion: &mut Option<NotificationEnd>, error_message: &str) {
    if let Some(completion) = completion.as_mut() {
        completion.set_exit_status(1);
        completion.set_error_message(error_message.to_owned());
    }
}

// The box is here in order to make the
// NewClient enum smaller
#[allow(clippy::boxed_local)]
const MAX_PENDING_TAB_EVENTS: usize = 1024;

/// The only way onto `pending_events_waiting_for_tab`. A full queue is not
/// enqueued. A carried completion is failed before drop so `NotificationEnd`
/// does not report success for work that never ran.
fn push_pending_tab_event(queue: &mut Vec<ScreenInstruction>, mut event: ScreenInstruction) {
    if queue.len() < MAX_PENDING_TAB_EVENTS {
        queue.push(event);
        return;
    }
    log::warn!("Dropping a tab-deferred screen instruction: queue is full");
    if let Some(completion) = pending_tab_completion(&mut event) {
        mark_action_as_failed(
            completion,
            "tab event was rejected because the pending queue is full",
        );
        // The failure is known. Dropping the instruction must not replace it
        // with abandonment.
        crate::route::settle(completion.take());
    }
}

fn pending_tab_completion(event: &mut ScreenInstruction) -> Option<&mut Option<NotificationEnd>> {
    match event {
        ScreenInstruction::MoveTabLeft(_, completion)
        | ScreenInstruction::MoveTabRight(_, completion)
        | ScreenInstruction::MoveTabWithTabId(_, _, completion)
        | ScreenInstruction::MoveTabToPosition(_, _, completion) => Some(completion),
        _ => None,
    }
}

pub(crate) fn screen_thread_main(
    bus: Bus<ScreenInstruction>,
    max_panes: Option<usize>,
    client_attributes: ClientAttributes,
    config: Config,
    debug: bool,
    default_layout: Box<Layout>,
    default_keybinds: SharedKeybinds,
    session_id: String,
    live_view_captures: crate::pane_mirror::SharedLiveViewCaptures,
) -> Result<()> {
    // Resolve `theme_dark` / `theme_light` to concrete `Styling` from the
    // bundled themes BEFORE `config.options` is moved out below. These
    // populate Screen's auto-switch state at startup; runtime updates
    // continue to flow through `propagate_configuration_changes`.
    let host_theme_dark_styling = config.theme_dark().map(|theme| theme.palette);
    let host_theme_light_styling = config.theme_light().map(|theme| theme.palette);
    if config.options.theme_dark.is_some() && host_theme_dark_styling.is_none() {
        log::warn!(
            "theme_dark='{}' not found in themes; auto-theme switch disabled for dark.",
            config.options.theme_dark.as_deref().unwrap_or("?")
        );
    }
    if config.options.theme_light.is_some() && host_theme_light_styling.is_none() {
        log::warn!(
            "theme_light='{}' not found in themes; auto-theme switch disabled for light.",
            config.options.theme_light.as_deref().unwrap_or("?")
        );
    }

    let explicit_theme_hue = config.options.explicit_theme_hue;

    let config_options = config.options;
    let host_notification_protocol = config_options
        .host_notification_protocol
        .unwrap_or_default();
    let arrow_fonts = !config_options.simplified_ui.unwrap_or_default();
    let pane_frame_style = PaneFrameStyle::from_options(&config_options);
    let auto_layout = config_options.auto_layout.unwrap_or(true);
    let session_serialization = config_options.session_serialization.unwrap_or(true);
    let serialize_pane_viewport = config_options.serialize_pane_viewport.unwrap_or(false);
    let scrollback_lines_to_serialize = config_options.scrollback_lines_to_serialize;
    let session_is_mirrored = config_options.mirror_session.unwrap_or(false);
    let layout_dir = config_options.layout_dir;
    let configured_default_shell = config_options.default_shell.clone();
    #[cfg(test)]
    let default_shell = config_options
        .default_shell
        .clone()
        .unwrap_or(PathBuf::from("/bin/sh"));
    #[cfg(not(test))]
    let default_shell = config_options
        .default_shell
        .clone()
        .unwrap_or_else(|| get_default_shell());
    let default_editor = config_options
        .scrollback_editor
        .clone()
        .or_else(|| get_default_editor());
    let default_layout_name = config_options
        .default_layout
        .map(|l| format!("{}", l.display()));
    let copy_options = CopyOptions::new(
        config_options.copy_command,
        config_options.copy_clipboard.unwrap_or_default(),
        config_options.copy_on_select.unwrap_or(true),
    );
    let web_server_ip = config_options
        .web_server_ip
        .unwrap_or_else(|| IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
    let web_server_port = config_options.web_server_port.unwrap_or(8082);
    let styled_underlines = config_options.styled_underlines.unwrap_or(true);
    let osc8_hyperlinks = config_options.osc8_hyperlinks.unwrap_or(true);
    let explicitly_disable_kitty_keyboard_protocol = config_options
        .support_kitty_keyboard_protocol
        .map(|e| !e) // this is due to the config options wording, if
        // "support_kitty_keyboard_protocol" is true,
        // explicitly_disable_kitty_keyboard_protocol is false and vice versa
        .unwrap_or(false); // by default, we try to support this if the terminal supports it and
                           // the program running inside a pane requests it
    let support_kitty_graphics_protocol = config_options
        .support_kitty_graphics_protocol
        .unwrap_or(true);
    let stacked_resize = config_options.stacked_resize.unwrap_or(true);
    let stacked_pane_list = config_options.stacked_pane_list.unwrap_or(true);
    let stacked_pane_list_orientation = config_options
        .stacked_pane_list_orientation
        .unwrap_or_default();
    let web_clients_allowed = config_options
        .web_sharing
        .map(|s| s.web_clients_allowed())
        .unwrap_or(false);
    let web_sharing = config_options.web_sharing.unwrap_or_else(Default::default);
    let advanced_mouse_actions = config_options.advanced_mouse_actions.unwrap_or(true);
    let osc133_command_selection = config_options.osc133_command_selection.unwrap_or(true);
    let word_separators = config_options
        .word_separators
        .clone()
        .unwrap_or_else(|| DEFAULT_WORD_SEPARATORS.to_owned());
    let mouse_scroll_resize = config_options.mouse_scroll_resize.unwrap_or(true);
    let scroll_mode_sync = config_options.scroll_mode_sync.unwrap_or(true);
    let mouse_hover_effects = config_options.mouse_hover_effects.unwrap_or(true);
    let mouse_hover_tips = config_options.mouse_hover_tips.unwrap_or(true);
    let visual_bell = config_options.visual_bell.unwrap_or(true);
    let focus_follows_mouse = config_options.focus_follows_mouse.unwrap_or(false);
    let mouse_click_through = config_options.mouse_click_through.unwrap_or(false);
    let nested_session_handling = config_options.nested_session_handling.unwrap_or_default();
    let dangerously_enable_paste_buffer_read = config_options
        .dangerously_enable_paste_buffer_read
        .unwrap_or(false);

    let thread_senders = bus.senders.clone();
    let mut screen = Screen::new(
        bus,
        &client_attributes,
        max_panes,
        get_mode_info(
            config_options.default_mode.unwrap_or_default(),
            &client_attributes,
            PluginCapabilities {
                //  ¯\_(ツ)_/¯
                arrow_fonts: !arrow_fonts,
            },
            &Keybinds::default(),
            config_options.default_mode,
        ),
        pane_frame_style,
        auto_layout,
        session_is_mirrored,
        copy_options,
        debug,
        default_layout,
        default_layout_name,
        default_shell,
        session_serialization,
        serialize_pane_viewport,
        scrollback_lines_to_serialize,
        styled_underlines,
        osc8_hyperlinks,
        arrow_fonts,
        layout_dir,
        explicitly_disable_kitty_keyboard_protocol,
        support_kitty_graphics_protocol,
        stacked_resize,
        stacked_pane_list,
        stacked_pane_list_orientation,
        default_editor,
        web_clients_allowed,
        web_sharing,
        advanced_mouse_actions,
        osc133_command_selection,
        word_separators,
        mouse_scroll_resize,
        scroll_mode_sync,
        mouse_hover_effects,
        mouse_hover_tips,
        visual_bell,
        focus_follows_mouse,
        mouse_click_through,
        web_server_ip,
        web_server_port,
        nested_session_handling,
        session_id,
    );
    screen.default_keybinds = default_keybinds;
    screen.live_views.borrow_mut().captures = live_view_captures;
    screen.default_context_menu_config = config.context_menu.clone();
    screen.default_mousebinds = config.mousebinds.clone();
    screen.configured_default_shell = configured_default_shell;
    screen.update_context_menu_enabled(config_options.context_menu_enabled.unwrap_or(true));
    screen.host_theme_dark_styling = host_theme_dark_styling;
    screen.host_theme_light_styling = host_theme_light_styling;
    screen.paste_buffer_read_enabled = dangerously_enable_paste_buffer_read;
    screen.swap_layout_notification = config_options.swap_layout_notification.unwrap_or(true);
    screen.update_grapheme_clusters(config_options.grapheme_clusters.unwrap_or(true));
    screen
        .set_mirror_resizes_source_pane(config_options.mirror_resizes_source_pane.unwrap_or(true));
    screen.set_live_view_release_key(config_options.live_view_release_key.clone());
    screen.on_quit = config_options.on_quit.unwrap_or_default();
    screen.hidden_bars = config_options
        .bars_hidden_on_start
        .clone()
        .unwrap_or_default();
    screen.hidden_bars_notification = config_options.hidden_bars_notification.unwrap_or(true);
    screen.mode_hints_when_bars_hidden = config_options.mode_hints_when_bars_hidden.unwrap_or(true);
    screen.set_host_notification_protocol(host_notification_protocol);
    screen
        .attention
        .set_config(config.attention.clone(), crate::attention::now_ms());
    if screen.default_layout.session_attention_muted {
        screen
            .attention
            .set_session_muted(true, crate::attention::now_ms());
    }
    if let Some(session_name) = Some(screen.session_name.clone()).filter(|n| !n.is_empty()) {
        let session_id = Some(screen.session_id.clone())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| session_name.clone());
        let previous_metadata = std::fs::read_to_string(
            zellij_utils::consts::session_info_cache_file_name(&session_id),
        )
        .ok()
        .and_then(|raw| SessionInfo::from_string(&raw, &session_name).ok());
        if previous_metadata
            .map(|m| m.attention_muted)
            .unwrap_or(false)
        {
            screen
                .attention
                .set_session_muted(true, crate::attention::now_ms());
        }
    }
    if explicit_theme_hue.is_some() {
        screen
            .apply_configured_explicit_theme_hue(explicit_theme_hue)
            .non_fatal();
    } else {
        screen.resolve_default_theme_mode().non_fatal();
    }

    let mut pending_tab_ids: HashSet<usize> = HashSet::new();
    let mut pending_tab_switches: HashSet<(usize, ClientId)> = HashSet::new(); // usize is the
                                                                               // tab_index
    let mut pending_events_waiting_for_tab: Vec<ScreenInstruction> = vec![];
    let mut pending_events_waiting_for_client: Vec<ScreenInstruction> = vec![];
    let mut pending_events_waiting_for_pane = pending_pane_events::PendingPaneEvents::default();
    let mut plugin_loading_message_cache = HashMap::new();
    let mut keybind_intercepts = KeybindIntercepts::default();
    loop {
        let (event, mut err_ctx) = screen
            .bus
            .recv()
            .context("failed to receive event on channel")?;
        let screen_context: ScreenContext = (&event).into();
        err_ctx.add_call(ContextType::Screen(screen_context));
        let _screen_operation = diagnostics::ScreenOperationGuard::new(screen_context);
        // here we start caching resizes, so that we'll send them in bulk at the end of each event
        // when this cache is Dropped, for more information, see the comments in PtyWriter
        let _resize_cache = ResizeCache::new(thread_senders.clone());
        if screen.pending_session_card.is_some()
            && !matches!(event, ScreenInstruction::OpenSessionCard(..))
            && !screen.tabs.is_empty()
        {
            screen.open_pending_session_card();
        }

        match event {
            ScreenInstruction::PtyBytes(pid, vte_bytes) => {
                if let Some(vte_bytes) = screen.apply_pty_bytes(pid, vte_bytes)? {
                    if !screen.pane_will_never_be_created(&PaneId::Terminal(pid)) {
                        pending_events_waiting_for_pane
                            .push_output(PaneId::Terminal(pid), vte_bytes);
                    }
                }
            },
            ScreenInstruction::PtyRunBytes(pid, generation, vte_bytes) => {
                if let Some(vte_bytes) = screen.accept_run_bytes(pid, generation, vte_bytes)? {
                    if !screen.pane_will_never_be_created(&PaneId::Terminal(pid)) {
                        pending_events_waiting_for_pane.push_run_output(
                            PaneId::Terminal(pid),
                            generation,
                            vte_bytes,
                        );
                    }
                }
            },
            ScreenInstruction::TerminalRunStarted(terminal_id, generation) => {
                let had_previous_run = screen.terminal_runs.contains_key(&terminal_id);
                screen.note_terminal_run_started(terminal_id, generation);
                if screen.terminal_run_generation_matches(terminal_id, generation) {
                    let pane_id = PaneId::Terminal(terminal_id);
                    if !had_previous_run {
                        screen.stamp_unstamped_forwards_for_pane(pane_id, generation);
                    }
                    if screen.forward_is_from_another_run(pane_id, generation) {
                        screen.cancel_forward_for_pane(pane_id);
                    }
                }
            },
            ScreenInstruction::PtyRunDrained(terminal_id, generation) => {
                screen.note_pty_run_drained(terminal_id, generation);
            },
            ScreenInstruction::ChildRunExited {
                pane_id,
                exit_status,
                run_generation,
                hold_command,
            } => {
                screen.note_child_run_exited(pane_id, exit_status, run_generation, hold_command);
            },
            ScreenInstruction::ApplyScrolledPtyQuantum => {
                screen.scrolled_pty_continuation_queued = false;
                for tab in screen.get_tabs_mut().values_mut() {
                    if tab.has_pending_vte_bytes() {
                        tab.apply_pending_vte_quanta()
                            .context("failed to apply scrolled pty quanta")?;
                    }
                    tab.advance_deferred_pane_work();
                }
                screen.release_settled_run_exits();
                screen.schedule_scrolled_pty_continuation();
                let _ = screen
                    .bus
                    .senders
                    .send_to_background_jobs(BackgroundJob::RenderToClients);
            },
            ScreenInstruction::PluginBytes(mut plugin_render_assets) => {
                for plugin_render_asset in plugin_render_assets.iter_mut() {
                    let plugin_id = plugin_render_asset.plugin_id;
                    let client_id = plugin_render_asset.client_id;
                    let vte_bytes: Vec<u8> = plugin_render_asset.bytes.drain(..).collect();

                    let all_tabs = screen.get_tabs_mut();
                    for tab in all_tabs.values_mut() {
                        if let Some((rows, columns)) = plugin_render_asset.rendered_size {
                            if tab.drop_popup_render_of_another_size(plugin_id, rows, columns) {
                                break;
                            }
                        }
                        if tab.has_plugin(plugin_id) {
                            tab.handle_plugin_bytes(plugin_id, client_id, vte_bytes)
                                .context("failed to process plugin bytes")?;
                            break;
                        }
                    }
                    screen.render_blocker.remove_blocking_plugin(plugin_id);
                }
                screen.render(Some(plugin_render_assets))?;
            },
            ScreenInstruction::Render => {
                screen.render(None)?;
            },
            ScreenInstruction::SendVteInstructionToClients(client_ids, vte_instruction) => {
                screen.queue_vte_instruction_for_clients(client_ids, vte_instruction);
                screen.render(None)?;
            },
            ScreenInstruction::RenderToClients => {
                // render_blocker.can_render() returning true means that either all pending plugins
                // (only those waiting for a new tab layout to be applied!) have been rendered or
                // that a 100ms timeout has been reached (more info in the RenderBlocker comment)
                if screen.render_blocker.can_render() {
                    screen.render_to_clients()?;
                } else {
                    screen.render(None)?;
                }
            },
            ScreenInstruction::NewPane(
                pid,
                initial_pane_title,
                hold_for_command,
                invoked_with,
                new_pane_placement,
                start_suppressed,
                client_or_tab_index,
                completion_tx,
                set_blocking,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                completion_tx.as_mut().map(|c| c.set_affected_pane_id(pid));
                let attention_command = match (&invoked_with, &hold_for_command, pid) {
                    (Some(Run::Command(run_command)), None, PaneId::Terminal(terminal_id))
                        if run_command.hold_on_close || run_command.notify =>
                    {
                        Some((terminal_id, run_command.to_string(), run_command.notify))
                    },
                    _ => None,
                };

                let (blocking_notification, completion_tx) = if set_blocking {
                    (completion_tx.take(), None)
                } else {
                    (None, completion_tx.take())
                };
                // The guard above published nothing. These owners still know
                // the outcome, so dropping them must record it.
                let mut blocking_notification =
                    crate::route::RecordedCompletion::new(blocking_notification);
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);

                match client_or_tab_index {
                    ClientTabIndexOrPaneId::ClientId(client_id)
                    | ClientTabIndexOrPaneId::ClientIdNoFocus(client_id) => {
                        let should_focus_pane =
                            matches!(client_or_tab_index, ClientTabIndexOrPaneId::ClientId(_));
                        let mut blocking_notification = blocking_notification;
                        let mut found_tab = false;
                        active_tab_and_connected_client_id_with_first_tab_fallback!(screen, client_id, |tab: &mut Tab, client_id: Option<ClientId>| {
                            found_tab = true;
                            tab.new_pane(pid,
                               initial_pane_title,
                               invoked_with,
                               start_suppressed,
                               should_focus_pane,
                               new_pane_placement,
                               client_id,
                               blocking_notification.take()
                           )
                        }, ?);
                        if !found_tab {
                            screen.close_pane_that_was_not_created(
                                pid,
                                blocking_notification.take(),
                                PaneNotCreatedReason::TabNotFound,
                            );
                        }
                        if let Some(hold_for_command) = hold_for_command {
                            let is_first_run = true;
                            active_tab_and_connected_client_id_with_first_tab_fallback!(
                                screen,
                                client_id,
                                |tab: &mut Tab, _client_id: Option<ClientId>| tab.hold_pane(
                                    pid,
                                    None,
                                    is_first_run,
                                    hold_for_command
                                )
                            )
                        }
                        if should_focus_pane {
                            screen.sync_scroll_mode_on_focus(client_id)?;
                        }
                    },
                    ClientTabIndexOrPaneId::TabIndex(tab_index)
                    | ClientTabIndexOrPaneId::TabIndexNoFocus(tab_index) => {
                        let should_focus_pane =
                            matches!(client_or_tab_index, ClientTabIndexOrPaneId::TabIndex(_));
                        // Some placements (directional split, stacked without a
                        // target pane) need a client_id to know which pane to
                        // split relative to. Only resolve one when required.
                        let needs_client_id = matches!(
                            new_pane_placement,
                            NewPanePlacement::Tiled {
                                direction: Some(_),
                                ..
                            } | NewPanePlacement::Stacked {
                                pane_id_to_stack_under: None,
                                ..
                            }
                        );
                        let client_id = if needs_client_id {
                            screen
                                .active_tab_ids
                                .iter()
                                .find(|(_, tid)| **tid == tab_index)
                                .map(|(cid, _)| *cid)
                                .or_else(|| screen.active_tab_ids.keys().next().copied())
                        } else {
                            None
                        };
                        if let Some(active_tab) = screen.tabs.get_mut(&tab_index) {
                            active_tab.new_pane(
                                pid,
                                initial_pane_title,
                                invoked_with,
                                start_suppressed,
                                should_focus_pane,
                                new_pane_placement,
                                client_id,
                                blocking_notification.take(),
                            )?;
                            if let Some(hold_for_command) = hold_for_command {
                                let is_first_run = true;
                                active_tab.hold_pane(pid, None, is_first_run, hold_for_command);
                            }
                        } else {
                            log::error!("Tab index not found: {:?}", tab_index);
                            screen.close_pane_that_was_not_created(
                                pid,
                                blocking_notification.take(),
                                PaneNotCreatedReason::TabNotFound,
                            );
                        }
                    },
                    ClientTabIndexOrPaneId::PaneId(pane_id) => {
                        let mut blocking_notification = blocking_notification;
                        let mut found = false;
                        let all_tabs = screen.get_tabs_mut();
                        let should_focus_pane = false;
                        for tab in all_tabs.values_mut() {
                            if tab.has_pane_with_pid(&pane_id) {
                                match new_pane_placement {
                                    NewPanePlacement::Tiled {
                                        direction: Some(direction),
                                        borderless,
                                        border_style: None,
                                    } => {
                                        if direction == Direction::Left
                                            || direction == Direction::Right
                                        {
                                            tab.vertical_split_of_pane_id(
                                                pid,
                                                initial_pane_title,
                                                invoked_with,
                                                pane_id,
                                                blocking_notification.take(),
                                                borderless,
                                            )?;
                                        } else {
                                            tab.horizontal_split_of_pane_id(
                                                pid,
                                                initial_pane_title,
                                                invoked_with,
                                                pane_id,
                                                blocking_notification.take(),
                                                borderless,
                                            )?;
                                        }
                                    },
                                    _ => {
                                        tab.new_pane(
                                            pid,
                                            initial_pane_title,
                                            invoked_with,
                                            start_suppressed,
                                            should_focus_pane,
                                            new_pane_placement,
                                            None,
                                            blocking_notification.take(),
                                        )?;
                                    },
                                }
                                if let Some(hold_for_command) = hold_for_command {
                                    let is_first_run = true;
                                    tab.hold_pane(pid, None, is_first_run, hold_for_command);
                                }
                                found = true;
                                break;
                            }
                        }
                        if !found {
                            log::error!(
                                "Failed to find tab containing pane with id: {:?}",
                                pane_id
                            );
                            screen.close_pane_that_was_not_created(
                                pid,
                                blocking_notification.take(),
                                PaneNotCreatedReason::TargetPaneNotFound,
                            );
                        }
                    },
                };
                screen.finish_pane_creation(
                    pid,
                    &mut completion_tx,
                    &mut pending_events_waiting_for_pane,
                );
                drop(completion_tx);
                if let Some((terminal_id, command, notify)) = attention_command {
                    screen.attention_command_pane_started(terminal_id, Some(command));
                    if notify {
                        screen.arm_pane_watch(zellij_utils::data::PaneId::Terminal(terminal_id));
                    }
                }
                screen.log_and_report_session_state()?;

                screen.render(None)?;
            },
            ScreenInstruction::OpenInPlaceEditor(pid, client_tab_index_or_pane_id) => {
                match client_tab_index_or_pane_id {
                    ClientTabIndexOrPaneId::ClientId(client_id)
                    | ClientTabIndexOrPaneId::ClientIdNoFocus(client_id) => {
                        match screen.get_active_tab_mut(client_id) {
                            Ok(tab) => tab
                                .replace_active_pane_with_editor_pane(pid, client_id)
                                .non_fatal(),
                            Err(err) => {
                                Err::<(), _>(err).non_fatal();
                                screen.close_pane_that_was_not_created(
                                    pid,
                                    None,
                                    PaneNotCreatedReason::TabNotFound,
                                );
                            },
                        }
                        screen.log_and_report_session_state()?;
                    },
                    ClientTabIndexOrPaneId::TabIndex(_tab_index)
                    | ClientTabIndexOrPaneId::TabIndexNoFocus(_tab_index) => {
                        log::error!("Cannot OpenInPlaceEditor with a TabIndex");
                        screen.close_pane_that_was_not_created(
                            pid,
                            None,
                            PaneNotCreatedReason::PaneToReplaceNotFound,
                        );
                    },
                    ClientTabIndexOrPaneId::PaneId(pane_id_to_replace) => {
                        let mut found = false;
                        let all_tabs = screen.get_tabs_mut();
                        for tab in all_tabs.values_mut() {
                            if tab.has_pane_with_pid(&pane_id_to_replace) {
                                tab.replace_pane_with_editor_pane(pid, pane_id_to_replace)
                                    .non_fatal();
                                found = true;
                                break;
                            }
                        }
                        if !found {
                            log::error!(
                                "Could not find pane with id {:?} to replace",
                                pane_id_to_replace
                            );
                            screen.close_pane_that_was_not_created(
                                pid,
                                None,
                                PaneNotCreatedReason::PaneToReplaceNotFound,
                            );
                        }
                    },
                }

                screen.finish_pane_creation(pid, &mut None, &mut pending_events_waiting_for_pane);

                screen.render(None)?;
            },
            ScreenInstruction::TogglePaneEmbedOrFloating(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(screen, client_id, |tab: &mut Tab, client_id: ClientId| tab
                    .toggle_pane_embed_or_floating(client_id), ?);
                screen.log_and_report_session_state()?;
                screen.render(None)?;
            },
            ScreenInstruction::ToggleFloatingPanes(client_id, default_shell, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                active_tab_and_connected_client_id!(screen, client_id, |tab: &mut Tab, client_id: ClientId| tab
                    .toggle_floating_panes(Some(client_id), default_shell, completion_tx.take()), ?);
                screen.clear_bell_for_focused_pane(client_id);
                screen.sync_scroll_mode_on_focus(client_id)?;
                screen.log_and_report_session_state()?;

                screen.render(None)?;
            },
            ScreenInstruction::ShowFloatingPanes {
                client_id,
                tab_id,
                completion,
            } => {
                let mut completion = crate::route::RecordedCompletion::new(completion);
                screen.show_floating_panes_in_tab(client_id, tab_id, completion.take())?;
                screen.sync_scroll_mode_on_focus(client_id)?;
                screen.log_and_report_session_state()?;
                screen.render(None)?;
            },
            ScreenInstruction::HideFloatingPanes {
                client_id,
                tab_id,
                completion,
            } => {
                let mut completion = crate::route::RecordedCompletion::new(completion);
                screen.hide_floating_panes_in_tab(client_id, tab_id, completion.take())?;
                screen.sync_scroll_mode_on_focus(client_id)?;
                screen.log_and_report_session_state()?;
                screen.render(None)?;
            },
            ScreenInstruction::AreFloatingPanesVisible {
                client_id,
                tab_id,
                completion,
            } => {
                let mut completion = crate::route::RecordedCompletion::new(completion);
                screen.are_floating_panes_visible_in_tab(client_id, tab_id, completion.take())?;
            },
            ScreenInstruction::KeyToPopup(
                key_with_modifier,
                raw_bytes,
                is_kitty_keyboard_protocol,
                client_id,
                completion,
            ) => {
                let mut completion = crate::route::RecordedCompletion::new(completion);
                screen.record_client_input(client_id);
                screen.release_live_view_if_unreachable(client_id);
                if screen.send_key_to_popup(
                    client_id,
                    key_with_modifier.clone(),
                    raw_bytes.clone(),
                    is_kitty_keyboard_protocol,
                ) {
                    drop(completion);
                    screen.render(None)?;
                } else {
                    let _ = screen
                        .bus
                        .senders
                        .send_to_screen(ScreenInstruction::ClearScroll(client_id));
                    let _ = screen
                        .bus
                        .senders
                        .send_to_screen(ScreenInstruction::WriteCharacter(
                            Some(key_with_modifier),
                            raw_bytes,
                            is_kitty_keyboard_protocol,
                            client_id,
                            completion.take(),
                        ));
                }
            },
            ScreenInstruction::WriteCharacter(
                key_with_modifier,
                raw_bytes,
                is_kitty_keyboard_protocol,
                client_id,
                completion,
            ) => {
                let mut completion = crate::route::RecordedCompletion::new(completion);
                screen.record_client_input(client_id);
                if let Some(plugin_id) = keybind_intercepts.owner(client_id) {
                    if let Some(key_with_modifier) = key_with_modifier {
                        let _ = screen
                            .bus
                            .senders
                            .send_to_plugin(PluginInstruction::Update(vec![(
                                Some(plugin_id),
                                Some(client_id),
                                Event::InterceptedKeyPress(key_with_modifier),
                            )]));
                        continue;
                    }
                }
                if screen.write_to_live_view(
                    client_id,
                    &key_with_modifier,
                    &raw_bytes,
                    is_kitty_keyboard_protocol,
                ) {
                    screen.render(None)?;
                    continue;
                }
                let mut state_changed = false;
                let client_input_mode = screen.get_client_input_mode(client_id);
                match client_input_mode {
                    Some(InputMode::RenameTab) => {
                        if !(raw_bytes == BRACKETED_PASTE_BEGIN || raw_bytes == BRACKETED_PASTE_END)
                        {
                            screen.update_active_tab_name(raw_bytes, client_id)?;
                            state_changed = true;
                        }
                    },
                    Some(InputMode::RenameSession) => {
                        if !(raw_bytes == BRACKETED_PASTE_BEGIN || raw_bytes == BRACKETED_PASTE_END)
                        {
                            screen.update_session_name_draft(raw_bytes, client_id)?;
                            state_changed = true;
                        }
                    },
                    Some(InputMode::RenamePane)
                        if screen.rename_pane_targets.contains_key(&client_id) =>
                    {
                        if !(raw_bytes == BRACKETED_PASTE_BEGIN || raw_bytes == BRACKETED_PASTE_END)
                        {
                            screen.update_rename_target_pane_name(raw_bytes, client_id);
                            state_changed = true;
                        }
                    },
                    _ => {
                        active_tab_and_connected_client_id!(
                            screen,
                            client_id,
                            |tab: &mut Tab, client_id: ClientId| {
                                match client_input_mode {
                                    Some(InputMode::EnterSearch) => {
                                        if !(raw_bytes == BRACKETED_PASTE_BEGIN
                                            || raw_bytes == BRACKETED_PASTE_END)
                                        {
                                            if let Err(e) =
                                                tab.update_search_term(raw_bytes, client_id)
                                            {
                                                log::error!("{}", e);
                                            }
                                        }
                                        state_changed = true;
                                    },
                                    Some(InputMode::RenamePane) => {
                                        if !(raw_bytes == BRACKETED_PASTE_BEGIN
                                            || raw_bytes == BRACKETED_PASTE_END)
                                        {
                                            if let Err(e) =
                                                tab.update_active_pane_name(raw_bytes, client_id)
                                            {
                                                log::error!("{}", e);
                                            }
                                            state_changed = true;
                                        }
                                    },
                                    _ => {
                                        let write_result = match tab.is_sync_panes_active() {
                                            true => tab.write_to_terminals_on_current_tab(
                                                &key_with_modifier,
                                                raw_bytes,
                                                is_kitty_keyboard_protocol,
                                                client_id,
                                            ),
                                            false => tab.write_to_active_terminal(
                                                &key_with_modifier,
                                                raw_bytes,
                                                is_kitty_keyboard_protocol,
                                                client_id,
                                            ),
                                        };
                                        match write_result {
                                            Ok(true) => state_changed = true,
                                            Ok(false) => {},
                                            Err(error) => {
                                                // The pty write's completion is empty, so a
                                                // rejected admission is only visible on this
                                                // CLI owner. The guard publishes that record.
                                                mark_action_as_failed(
                                                    &mut *completion,
                                                    &format!("{error:#}"),
                                                );
                                                Err::<(), _>(error).non_fatal();
                                            },
                                        }
                                    },
                                }
                            }
                        );
                    },
                };
                screen.note_attention_input();
                if state_changed {
                    screen.log_and_report_session_state()?;
                }
                screen.render(None)?;
            },
            ScreenInstruction::Resize(client_id, strategy, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let mut resize_result = Ok(());
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| {
                        resize_result = tab.resize(client_id, strategy);
                    }
                );
                if let Err(e) = resize_result {
                    let error_message = format!("Failed to resize pane: {}", e);
                    Err::<(), _>(e).non_fatal();
                    if let Some(completion_tx) = completion_tx.as_mut() {
                        completion_tx.set_exit_status(1);
                        completion_tx.set_error_message(error_message);
                    }
                }
                drop(completion_tx);
                if let Some(tab_id) = screen.active_tab_ids.get(&client_id).copied() {
                    screen.release_structured_delivery_for_tab(tab_id);
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::SwitchFocus(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let old_pane_id = screen.get_active_pane_id(&client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.focus_next_pane(client_id)
                );
                let new_pane_id = screen.get_active_pane_id(&client_id);
                if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                    screen.report_key_passthrough_state(client_id, old, new);
                }
                screen.sync_scroll_mode_on_focus(client_id)?;
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::FocusNextPane(client_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.get_first_client_id().is_none() {
                    log::error!("No connected clients to change focus for");
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message("No connected clients to change focus for".to_string());
                    }
                } else {
                    let old_pane_id = screen.get_active_pane_id(&client_id);
                    active_tab_and_connected_client_id!(
                        screen,
                        client_id,
                        |tab: &mut Tab, client_id: ClientId| tab.focus_next_pane(client_id)
                    );
                    let new_pane_id = screen.get_active_pane_id(&client_id);
                    if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                        screen.report_key_passthrough_state(client_id, old, new);
                    }
                    screen.sync_scroll_mode_on_focus(client_id)?;
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                }
            },
            ScreenInstruction::FocusPreviousPane(client_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.get_first_client_id().is_none() {
                    log::error!("No connected clients to change focus for");
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message("No connected clients to change focus for".to_string());
                    }
                } else {
                    let old_pane_id = screen.get_active_pane_id(&client_id);
                    active_tab_and_connected_client_id!(
                        screen,
                        client_id,
                        |tab: &mut Tab, client_id: ClientId| tab.focus_previous_pane(client_id)
                    );
                    let new_pane_id = screen.get_active_pane_id(&client_id);
                    if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                        screen.report_key_passthrough_state(client_id, old, new);
                    }
                    screen.sync_scroll_mode_on_focus(client_id)?;
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                }
            },
            ScreenInstruction::FocusLastPane(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let old_pane_id = screen.get_active_pane_id(&client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.focus_last_pane(client_id)
                );
                let new_pane_id = screen.get_active_pane_id(&client_id);
                if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                    screen.report_key_passthrough_state(client_id, old, new);
                }
                screen.sync_scroll_mode_on_focus(client_id)?;
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::MoveFocusLeft(client_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.get_first_client_id().is_none() {
                    log::error!("No connected clients to move focus for");
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message("No connected clients to move focus for".to_string());
                    }
                } else {
                    let old_pane_id = screen.get_active_pane_id(&client_id);
                    active_tab_and_connected_client_id!(
                        screen,
                        client_id,
                        |tab: &mut Tab, client_id: ClientId| tab.move_focus_left(client_id),
                        ?
                    );
                    let new_pane_id = screen.get_active_pane_id(&client_id);
                    if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                        if old == new {
                            screen.bubble_focus_to_host(client_id, Direction::Left);
                        } else {
                            screen.report_key_passthrough_state_with_direction(
                                client_id,
                                old,
                                new,
                                Some(Direction::Left),
                            );
                        }
                    }
                    screen.clear_bell_for_focused_pane(client_id);
                    screen.add_active_pane_to_group_if_marking(&client_id);
                    screen.sync_scroll_mode_on_focus(client_id)?;
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                }
            },
            ScreenInstruction::MoveFocusLeftOrPreviousTab(client_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.get_first_client_id().is_none() {
                    log::error!("No connected clients to move focus for");
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message("No connected clients to move focus for".to_string());
                    }
                } else {
                    let old_pane_id = screen.get_active_pane_id(&client_id);
                    screen.move_focus_left_or_previous_tab(client_id)?;
                    let new_pane_id = screen.get_active_pane_id(&client_id);
                    if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                        if old != new {
                            screen.report_key_passthrough_state_with_direction(
                                client_id,
                                old,
                                new,
                                Some(Direction::Left),
                            );
                        }
                    }
                    screen.clear_bell_for_focused_pane(client_id);
                    screen.add_active_pane_to_group_if_marking(&client_id);
                    screen.sync_scroll_mode_on_focus(client_id)?;
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                }
            },
            ScreenInstruction::MoveFocusDown(client_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.get_first_client_id().is_none() {
                    log::error!("No connected clients to move focus for");
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message("No connected clients to move focus for".to_string());
                    }
                } else {
                    let old_pane_id = screen.get_active_pane_id(&client_id);
                    active_tab_and_connected_client_id!(
                        screen,
                        client_id,
                        |tab: &mut Tab, client_id: ClientId| tab.move_focus_down(client_id),
                        ?
                    );
                    let new_pane_id = screen.get_active_pane_id(&client_id);
                    if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                        if old == new {
                            screen.bubble_focus_to_host(client_id, Direction::Down);
                        } else {
                            screen.report_key_passthrough_state_with_direction(
                                client_id,
                                old,
                                new,
                                Some(Direction::Down),
                            );
                        }
                    }
                    screen.clear_bell_for_focused_pane(client_id);
                    screen.add_active_pane_to_group_if_marking(&client_id);
                    screen.sync_scroll_mode_on_focus(client_id)?;
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                }
            },
            ScreenInstruction::MoveFocusRight(client_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.get_first_client_id().is_none() {
                    log::error!("No connected clients to move focus for");
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message("No connected clients to move focus for".to_string());
                    }
                } else {
                    let old_pane_id = screen.get_active_pane_id(&client_id);
                    active_tab_and_connected_client_id!(
                        screen,
                        client_id,
                        |tab: &mut Tab, client_id: ClientId| tab.move_focus_right(client_id),
                        ?
                    );
                    let new_pane_id = screen.get_active_pane_id(&client_id);
                    if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                        if old == new {
                            screen.bubble_focus_to_host(client_id, Direction::Right);
                        } else {
                            screen.report_key_passthrough_state_with_direction(
                                client_id,
                                old,
                                new,
                                Some(Direction::Right),
                            );
                        }
                    }
                    screen.clear_bell_for_focused_pane(client_id);
                    screen.add_active_pane_to_group_if_marking(&client_id);
                    screen.sync_scroll_mode_on_focus(client_id)?;
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                }
            },
            ScreenInstruction::MoveFocusRightOrNextTab(client_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.get_first_client_id().is_none() {
                    log::error!("No connected clients to move focus for");
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message("No connected clients to move focus for".to_string());
                    }
                } else {
                    let old_pane_id = screen.get_active_pane_id(&client_id);
                    screen.move_focus_right_or_next_tab(client_id)?;
                    let new_pane_id = screen.get_active_pane_id(&client_id);
                    if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                        if old != new {
                            screen.report_key_passthrough_state_with_direction(
                                client_id,
                                old,
                                new,
                                Some(Direction::Right),
                            );
                        }
                    }
                    screen.clear_bell_for_focused_pane(client_id);
                    screen.add_active_pane_to_group_if_marking(&client_id);
                    screen.sync_scroll_mode_on_focus(client_id)?;
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                }
            },
            ScreenInstruction::MoveFocusUp(client_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.get_first_client_id().is_none() {
                    log::error!("No connected clients to move focus for");
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message("No connected clients to move focus for".to_string());
                    }
                } else {
                    let old_pane_id = screen.get_active_pane_id(&client_id);
                    active_tab_and_connected_client_id!(
                        screen,
                        client_id,
                        |tab: &mut Tab, client_id: ClientId| tab.move_focus_up(client_id),
                        ?
                    );
                    let new_pane_id = screen.get_active_pane_id(&client_id);
                    if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                        if old == new {
                            screen.bubble_focus_to_host(client_id, Direction::Up);
                        } else {
                            screen.report_key_passthrough_state_with_direction(
                                client_id,
                                old,
                                new,
                                Some(Direction::Up),
                            );
                        }
                    }
                    screen.clear_bell_for_focused_pane(client_id);
                    screen.add_active_pane_to_group_if_marking(&client_id);
                    screen.sync_scroll_mode_on_focus(client_id)?;
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                }
            },
            ScreenInstruction::ClearScreen(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.clear_active_terminal_screen(
                        client_id,
                    ),
                    ?
                );
                screen.render(None)?;
            },
            ScreenInstruction::DumpScreen(
                file,
                client_id,
                full,
                pane_id,
                completion_tx,
                cli_client_id,
                ansi,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                match file {
                    Some(file_path) => {
                        // Write dump to file (existing behavior)
                        let result: Result<()> = (|| match pane_id {
                            Some(pane_id) => {
                                let mut found = false;
                                for tab in screen.get_tabs_mut().values_mut() {
                                    if tab.has_pane_with_pid(&pane_id) {
                                        found = true;
                                        if ansi {
                                            tab.dump_with_ansi_terminal_screen(
                                                Some(file_path.clone()),
                                                pane_id,
                                                full,
                                            )?;
                                        } else {
                                            tab.dump_terminal_screen(
                                                Some(file_path.clone()),
                                                pane_id,
                                                full,
                                            )?;
                                        }
                                        break;
                                    }
                                }
                                if found {
                                    Ok(())
                                } else {
                                    Err(anyhow!("Pane with id {:?} not found", pane_id))
                                }
                            },
                            None => {
                                let mut dump_error = None;
                                let mut attempted = false;
                                if ansi {
                                    active_tab_and_connected_client_id!(
                                        screen,
                                        client_id,
                                        |tab: &mut Tab, client_id: ClientId| {
                                            attempted = true;
                                            let result = tab.dump_with_ansi_active_terminal_screen(
                                                Some(file_path.to_string()),
                                                client_id,
                                                full
                                            );
                                            if let Err(ref error) = result {
                                                dump_error = Some(anyhow!("{error:#}"));
                                            }
                                            result
                                        },
                                        ?
                                    );
                                } else {
                                    active_tab_and_connected_client_id!(
                                        screen,
                                        client_id,
                                        |tab: &mut Tab, client_id: ClientId| {
                                            attempted = true;
                                            let result = tab.dump_active_terminal_screen(
                                                Some(file_path.to_string()),
                                                client_id,
                                                full
                                            );
                                            if let Err(ref error) = result {
                                                dump_error = Some(anyhow!("{error:#}"));
                                            }
                                            result
                                        },
                                        ?
                                    );
                                }
                                match dump_error {
                                    Some(error) => Err(error),
                                    None if attempted => Ok(()),
                                    None => Err(anyhow!("No active tab or client for dump screen")),
                                }
                            },
                        })();
                        if let Err(error) = result {
                            mark_action_as_failed(
                                &mut completion_tx,
                                &format!("failed to dump screen: {error:#}"),
                            );
                        }
                        screen.render(None)?;
                        drop(completion_tx);
                    },
                    None => {
                        // Dump to STDOUT via Log
                        let mut dump_error = None;
                        let mut attempted = pane_id.is_some();
                        let (dump, found) = match pane_id {
                            Some(pane_id) => {
                                let mut result = String::new();
                                let mut found = false;
                                for tab in screen.get_tabs_mut().values_mut() {
                                    if tab.has_pane_with_pid(&pane_id) {
                                        found = true;
                                        if ansi {
                                            if let Some(dump) = tab
                                                .get_dump_with_ansi_terminal_screen(pane_id, full)
                                            {
                                                result = dump;
                                            }
                                        } else {
                                            if let Some(dump) =
                                                tab.get_dump_terminal_screen(pane_id, full)
                                            {
                                                result = dump;
                                            }
                                        }
                                        break;
                                    }
                                }
                                (result, found)
                            },
                            None => {
                                let mut result = String::new();
                                if ansi {
                                    active_tab_and_connected_client_id!(
                                        screen,
                                        client_id,
                                        |tab: &mut Tab, client_id: ClientId| {
                                            attempted = true;
                                            if tab.get_active_pane_id(client_id).is_none() {
                                                dump_error = Some(anyhow!(
                                                    "No active pane for client {client_id}"
                                                ));
                                                return Ok::<(), anyhow::Error>(());
                                            }
                                            result = tab.get_dump_with_ansi_active_terminal_screen(client_id, full);
                                            Ok::<(), anyhow::Error>(())
                                        },
                                        ?
                                    );
                                } else {
                                    active_tab_and_connected_client_id!(
                                        screen,
                                        client_id,
                                        |tab: &mut Tab, client_id: ClientId| {
                                            attempted = true;
                                            if tab.get_active_pane_id(client_id).is_none() {
                                                dump_error = Some(anyhow!(
                                                    "No active pane for client {client_id}"
                                                ));
                                                return Ok::<(), anyhow::Error>(());
                                            }
                                            result = tab.get_dump_active_terminal_screen(client_id, full);
                                            Ok::<(), anyhow::Error>(())
                                        },
                                        ?
                                    );
                                }
                                (result, true)
                            },
                        };
                        if let Some(error) = dump_error {
                            mark_action_as_failed(
                                &mut completion_tx,
                                &format!("failed to dump screen: {error:#}"),
                            );
                            continue;
                        }
                        if !attempted {
                            mark_action_as_failed(
                                &mut completion_tx,
                                "No active tab or client for dump screen",
                            );
                            continue;
                        }
                        if !found {
                            mark_action_as_failed(
                                &mut completion_tx,
                                &format!("Pane with id {:?} not found", pane_id.unwrap()),
                            );
                            continue;
                        }
                        screen.bus.senders.send_to_server(ServerInstruction::Log(
                            vec![dump],
                            cli_client_id.unwrap_or(client_id),
                            completion_tx.take(),
                        ))?;
                    },
                }
            },
            ScreenInstruction::DumpLayout(default_shell, client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let err_context = || format!("Failed to dump layout");
                if let Some(session_layout_metadata) =
                    screen.publication_layout_metadata(default_shell.clone(), None)
                {
                    screen
                        .bus
                        .senders
                        .send_to_plugin(PluginInstruction::DumpLayout(
                            session_layout_metadata,
                            client_id,
                            completion_tx.take(),
                        ))
                        .with_context(err_context)?;
                } else {
                    screen
                        .bus
                        .senders
                        .send_to_screen(ScreenInstruction::DumpLayout(
                            default_shell,
                            client_id,
                            completion_tx.take(),
                        ))
                        .with_context(err_context)?;
                }
            },
            ScreenInstruction::ListClientsMetadata(default_shell, client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let err_context = || format!("Failed to dump layout");
                if let Some(session_layout_metadata) =
                    screen.publication_layout_metadata(default_shell.clone(), None)
                {
                    screen
                        .bus
                        .senders
                        .send_to_plugin(PluginInstruction::ListClientsMetadata(
                            session_layout_metadata,
                            client_id,
                            completion_tx.take(),
                        ))
                        .with_context(err_context)?;
                } else {
                    screen
                        .bus
                        .senders
                        .send_to_screen(ScreenInstruction::ListClientsMetadata(
                            default_shell,
                            client_id,
                            completion_tx.take(),
                        ))
                        .with_context(err_context)?;
                }
            },
            ScreenInstruction::ListPanes {
                show_all,
                response_channel,
            } => {
                let err_context = || "Failed to list panes";
                let pane_entries = screen
                    .collect_pane_list(show_all)
                    .with_context(err_context)?;
                let _ = response_channel.send(pane_entries);
            },
            ScreenInstruction::ListTabs {
                client_id,
                response_channel,
            } => {
                let err_context = || "Failed to list tabs";
                let tab_infos = screen
                    .collect_tab_list(client_id)
                    .with_context(err_context)?;
                let _ = response_channel.send(tab_infos);
            },
            ScreenInstruction::GetCurrentTabInfo {
                client_id,
                response_channel,
            } => {
                let err_context = || "Failed to get current tab info";
                let tab_info = screen
                    .get_current_tab_info(client_id)
                    .with_context(err_context)?;
                let _ = response_channel.send(tab_info);
            },
            ScreenInstruction::DumpLayoutToPlugin {
                plugin_id,
                tab_index,
                response_channel,
            } => {
                let err_context = || format!("Failed to dump layout");
                if let Some(session_layout_metadata) = screen
                    .publication_layout_metadata(Some(screen.default_shell.clone()), tab_index)
                {
                    screen
                        .bus
                        .senders
                        .send_to_pty(PtyInstruction::DumpLayoutToPlugin {
                            session_layout_metadata,
                            plugin_id,
                            response_channel,
                        })
                        .with_context(err_context)
                        .non_fatal();
                } else {
                    screen
                        .bus
                        .senders
                        .send_to_screen(ScreenInstruction::DumpLayoutToPlugin {
                            plugin_id,
                            tab_index,
                            response_channel,
                        })
                        .with_context(err_context)
                        .non_fatal();
                }
            },
            ScreenInstruction::GetFocusedPaneInfo {
                client_id,
                response_channel,
            } => {
                let response = match screen.active_tab_ids.get(&client_id) {
                    Some(&focused_tab_index) => match screen.get_active_pane_id(&client_id) {
                        Some(focused_pane_id) => GetFocusedPaneInfoResponse::Ok {
                            tab_index: focused_tab_index,
                            pane_id: focused_pane_id.into(),
                        },
                        None => GetFocusedPaneInfoResponse::Err(format!(
                            "No active pane found for client {:?}",
                            client_id
                        )),
                    },
                    None => GetFocusedPaneInfoResponse::Err(format!(
                        "Client {:?} not found in active_tab_indices",
                        client_id
                    )),
                };
                let _ = response_channel.send(response);
            },
            ScreenInstruction::GetPaneInfo {
                pane_id,
                response_channel,
            } => {
                let pane_info = screen.get_pane_info(pane_id);
                let _ = response_channel.send(pane_info);
            },
            ScreenInstruction::GetTabInfo {
                tab_id,
                response_channel,
            } => {
                let tab_info = screen.get_tab_info(tab_id);
                let _ = response_channel.send(tab_info);
            },
            ScreenInstruction::ListClientsToPlugin(plugin_id, client_id) => {
                let err_context = || format!("Failed to dump layout");
                if let Some(session_layout_metadata) =
                    screen.publication_layout_metadata(Some(screen.default_shell.clone()), None)
                {
                    screen
                        .bus
                        .senders
                        .send_to_pty(PtyInstruction::ListClientsToPlugin(
                            session_layout_metadata,
                            plugin_id,
                            client_id,
                        ))
                        .with_context(err_context)
                        .non_fatal();
                } else {
                    screen
                        .bus
                        .senders
                        .send_to_screen(ScreenInstruction::ListClientsToPlugin(
                            plugin_id, client_id,
                        ))
                        .with_context(err_context)
                        .non_fatal();
                }
            },
            ScreenInstruction::EditScrollback(client_id, ansi, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| {
                        if ansi {
                            tab.edit_scrollback_raw(client_id, completion_tx.take())
                        } else {
                            tab.edit_scrollback(client_id, completion_tx.take())
                        }
                    },
                    ?
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::GetPaneScrollback {
                pane_id,
                client_id,
                get_full_scrollback,
                response_channel,
            } => {
                let mut pane_contents: Option<PaneContents> = None;
                for tab in screen.get_tabs_mut().values() {
                    if let Some(pane) = tab.get_pane_with_id(pane_id) {
                        pane_contents =
                            Some(pane.pane_contents(Some(client_id), get_full_scrollback, None));
                        break;
                    }
                }
                // Send response back through channel
                let response = match pane_contents {
                    Some(contents) => PaneScrollbackResponse::Ok(contents),
                    None => {
                        log::warn!(
                            "Plugin requested scrollback for pane {:?} but pane was not found",
                            pane_id
                        );
                        PaneScrollbackResponse::Err(format!("Pane {:?} not found", pane_id))
                    },
                };
                if let Err(_) = response_channel.send(response) {
                    // the plugin likely timed out and dropped the receiver
                    log::debug!(
                        "Plugin timed out before pane scrollback response was sent for pane {:?}",
                        pane_id
                    );
                }
            },
            ScreenInstruction::ScrollUp(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let was_scrolled = screen.active_pane_is_scrolled(client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.scroll_active_terminal_up(client_id)
                );
                screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                screen.render(None)?;
            },
            ScreenInstruction::ScrollToPreviousPrompt(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .scroll_active_terminal_to_previous_prompt(client_id)
                );
                screen.render(None)?;
            },
            ScreenInstruction::ScrollToNextPrompt(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .scroll_active_terminal_to_next_prompt(client_id)
                );
                screen.render(None)?;
            },
            ScreenInstruction::SelectCommandAtScrollPosition(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .select_command_at_scroll_position(client_id)
                );
                screen.render(None)?;
            },
            ScreenInstruction::CopyLastCommandOutput(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.copy_last_command_output(client_id),
                    ?
                );
                screen.render(None)?;
            },
            ScreenInstruction::ClearCommandOutputFlash(pane_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.clear_command_output_flash(pane_id);
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::MovePane(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.move_active_pane(client_id)
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::MovePaneBackwards(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.move_active_pane_backwards(client_id)
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::MovePaneDown(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.move_active_pane_down(client_id)
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::MovePaneUp(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.move_active_pane_up(client_id)
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::MovePaneRight(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.move_active_pane_right(client_id)
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::MovePaneLeft(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.move_active_pane_left(client_id)
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ScrollUpAt(
                point,
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let was_scrolled = screen.active_pane_is_scrolled(client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .handle_scrollwheel_up(&point, 3, client_id), ?
                );
                screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                screen.render(None)?;
            },
            ScreenInstruction::ScrollDown(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let was_scrolled = screen.active_pane_is_scrolled(client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.scroll_active_terminal_down(client_id), ?
                );
                screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                screen.render(None)?;
            },
            ScreenInstruction::ScrollDownAt(
                point,
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let was_scrolled = screen.active_pane_is_scrolled(client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .handle_scrollwheel_down(&point, 3, client_id), ?
                );
                screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                screen.render(None)?;
            },
            ScreenInstruction::ScrollToBottom(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let was_scrolled = screen.active_pane_is_scrolled(client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .scroll_active_terminal_to_bottom(client_id), ?
                );
                screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                screen.render(None)?;
            },
            ScreenInstruction::ScrollToTop(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let was_scrolled = screen.active_pane_is_scrolled(client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .scroll_active_terminal_to_top(client_id), ?
                );
                screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                screen.render(None)?;
            },
            ScreenInstruction::PageScrollUp(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let was_scrolled = screen.active_pane_is_scrolled(client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .scroll_active_terminal_up_page(client_id)
                );
                screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                screen.render(None)?;
            },
            ScreenInstruction::PageScrollDown(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let was_scrolled = screen.active_pane_is_scrolled(client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .scroll_active_terminal_down_page(client_id), ?
                );
                screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                screen.render(None)?;
            },
            ScreenInstruction::HalfPageScrollUp(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let was_scrolled = screen.active_pane_is_scrolled(client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .scroll_active_terminal_up_half_page(client_id)
                );
                screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                screen.render(None)?;
            },
            ScreenInstruction::HalfPageScrollDown(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let was_scrolled = screen.active_pane_is_scrolled(client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .scroll_active_terminal_down_half_page(client_id), ?
                );
                screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                screen.render(None)?;
            },
            ScreenInstruction::ClearScroll(client_id) => {
                let was_scrolled = screen.active_pane_is_scrolled(client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .clear_active_terminal_scroll(client_id), ?
                );
                screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                screen.render(None)?;
            },
            ScreenInstruction::CloseFocusedPane(client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let old_pane_id = screen.get_active_pane_id(&client_id);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.close_focused_pane(client_id, completion_tx.take()), ?
                );
                let new_pane_id = screen.get_active_pane_id(&client_id);
                if let (Some(old), Some(new)) = (old_pane_id, new_pane_id) {
                    screen.report_key_passthrough_state(client_id, old, new);
                }
                screen.close_popups_with_missing_anchor();
                screen.sync_scroll_mode_on_focus(client_id)?;
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::SetSelectable(pid, selectable) => {
                let all_tabs = screen.get_tabs_mut();
                let mut found_plugin = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pid) {
                        tab.set_pane_selectable(pid, selectable);
                        found_plugin = true;
                        break;
                    }
                }
                if found_plugin {
                    screen.pending_selectable_panes.remove(&pid);
                } else {
                    screen.pending_selectable_panes.insert(pid, selectable);
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ShowPluginCursor(pid, client_id, cursor_position) => {
                let all_tabs = screen.get_tabs_mut();
                let mut found_plugin = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_plugin(pid) {
                        tab.show_plugin_cursor(pid, client_id, cursor_position);
                        found_plugin = true;
                        break;
                    }
                }
                if !found_plugin {
                    push_pending_tab_event(
                        &mut pending_events_waiting_for_tab,
                        ScreenInstruction::ShowPluginCursor(pid, client_id, cursor_position),
                    );
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::SetMouseSelectionSupport(pid, selection_support) => {
                let all_tabs = screen.get_tabs_mut();
                let mut found_plugin = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pid) {
                        tab.set_mouse_selection_support(pid, selection_support);
                        found_plugin = true;
                        break;
                    }
                }
                if !found_plugin {
                    push_pending_tab_event(
                        &mut pending_events_waiting_for_tab,
                        ScreenInstruction::SetMouseSelectionSupport(pid, selection_support),
                    );
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::SetPaneCollapsed(pid, collapsed) => {
                let all_tabs = screen.get_tabs_mut();
                let mut found_pane = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pid) {
                        tab.set_pane_collapsed(pid, collapsed);
                        found_pane = true;
                        break;
                    }
                }
                if !found_pane {
                    // a plugin can ask for this before its pane has been placed in a tab. Unlike
                    // the other deferred instructions this one is sent whenever the plugin's
                    // content comes and goes, so only the last word on a given pane is worth
                    // keeping and the queue stays one entry deep per pane
                    pending_events_waiting_for_tab.retain(|event| {
                        !matches!(event, ScreenInstruction::SetPaneCollapsed(pending_pid, _) if *pending_pid == pid)
                    });
                    push_pending_tab_event(
                        &mut pending_events_waiting_for_tab,
                        ScreenInstruction::SetPaneCollapsed(pid, collapsed),
                    );
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ClosePane(
                id,
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                // waiting for it
                exit_status,
                close_pane_source,
                run_generation,
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if let (Some(generation), PaneId::Terminal(terminal_id)) = (run_generation, id) {
                    if !screen.terminal_run_generation_matches(terminal_id, generation) {
                        continue;
                    }
                }
                if let PaneId::Plugin(plugin_id) = id {
                    if screen.close_popup_with_plugin_id(plugin_id) {
                        screen.render(None)?;
                        continue;
                    }
                }
                let mut closed_pane_was_never_created = false;
                match client_id {
                    Some(client_id) => {
                        active_tab!(screen, client_id, |tab: &mut Tab| tab.close_pane(
                            id,
                            false,
                            exit_status
                        ));
                    },
                    None => {
                        let mut found = false;
                        for tab in screen.tabs.values_mut() {
                            if tab.get_all_pane_ids().contains(&id) {
                                tab.close_pane(id, false, exit_status);
                                found = true;
                                break;
                            }
                        }
                        if !found {
                            if screen.pane_ids_never_created.remove(&id) {
                                pending_events_waiting_for_pane.discard(id);
                                closed_pane_was_never_created = true;
                            } else if screen.terminal_was_closed(&id) {
                                // The exit of a child whose terminal was
                                // already closed (e.g. the user closed the
                                // pane): it is fully cleaned up.
                                continue;
                            } else if close_pane_source == ClosePaneSource::ChildExit {
                                // Replayed once the pane exists, which also
                                // cleans up its PTY. Cleaning up now would stop
                                // reading output the command printed before it
                                // exited.
                                pending_events_waiting_for_pane.push_lifecycle(
                                    id,
                                    ScreenInstruction::ClosePane(
                                        id,
                                        None,
                                        None,
                                        exit_status,
                                        ClosePaneSource::ChildExit,
                                        run_generation,
                                    ),
                                );
                                continue;
                            } else if let PaneId::Plugin(_) = id {
                                // A headless plugin has no pane, but closing it
                                // must still unload it (via the PTY cleanup).
                            } else {
                                log::warn!(
                                    "ignoring external close for pane {:?} because it does not exist",
                                    id
                                );
                                continue;
                            }
                        }
                    },
                }

                screen.clear_nested_guest(id);
                screen.close_popups_with_missing_anchor();

                // Clean up PTY-side resources (async reader task, child PID mapping,
                // terminal_id_to_raw_fd entry). This is needed because the natural
                // child exit path (quit_cb) only sends ScreenInstruction::ClosePane
                // and never sends PtyInstruction::ClosePane. The handler in Pty is
                // idempotent, so this is safe even if ClosePane was already sent.
                let pty_cleanup = if closed_pane_was_never_created {
                    PtyInstruction::ClosePaneThatWasNotCreated(id, None)
                } else {
                    PtyInstruction::ClosePane(id, None)
                };
                let _ = screen.bus.senders.send_to_pty(pty_cleanup);

                let connected_client_ids: Vec<ClientId> =
                    screen.active_tab_ids.keys().copied().collect();
                for connected_client_id in connected_client_ids {
                    screen.sync_scroll_mode_on_focus(connected_client_id)?;
                }
                screen.log_and_report_session_state().non_fatal();
                screen.retain_only_existing_panes_in_pane_groups();
            },
            ScreenInstruction::HoldPane(id, exit_status, run_command, run_generation) => {
                if let (Some(generation), PaneId::Terminal(terminal_id)) = (run_generation, id) {
                    if !screen.terminal_run_generation_matches(terminal_id, generation) {
                        continue;
                    }
                }
                let is_first_run = false;
                let mut found = false;
                for tab in screen.tabs.values_mut() {
                    if tab.get_all_pane_ids().contains(&id) {
                        tab.hold_pane(id, exit_status, is_first_run, run_command.clone());
                        found = true;
                        break;
                    }
                }
                if found {
                    screen.attention_pane_exited(id, exit_status);
                }
                if !found && screen.pane_ids_never_created.remove(&id) {
                    pending_events_waiting_for_pane.discard(id);
                } else if !found && screen.terminal_was_closed(&id) {
                    // Held after its terminal was closed: nothing to hold.
                } else if !found {
                    pending_events_waiting_for_pane.push_lifecycle(
                        id,
                        ScreenInstruction::HoldPane(id, exit_status, run_command, run_generation),
                    );
                }
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::TerminalClosed(terminal_id) => {
                // An aborted reader never drains. Dropping the run releases a
                // deferred exit so it cannot pin the pane closed forever.
                screen.terminal_runs.remove(&terminal_id);
                let pid = PaneId::Terminal(terminal_id);
                screen.cancel_forward_for_pane(pid);
                if !screen.has_pane_with_pid(&pid) {
                    screen.remember_terminal_closed(terminal_id);
                    pending_events_waiting_for_pane.discard(pid);
                }
            },
            ScreenInstruction::UpdatePaneName(
                c,
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.update_rename_target_pane_name(c.clone(), client_id) {
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                    continue;
                }
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.update_active_pane_name(c, client_id), ?
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::UndoRenamePane(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.undo_rename_of_target_pane(client_id) {
                    screen.render(None)?;
                    continue;
                }
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.undo_active_rename_pane(client_id), ?
                );
                screen.render(None)?;
            },
            ScreenInstruction::ToggleActiveTerminalFullscreen(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .toggle_active_pane_fullscreen(client_id)
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ToggleActiveTerminalNoUiFullscreen(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .toggle_active_pane_no_ui_fullscreen(client_id)
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::TogglePaneFrames(
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.pane_frame_style = match screen.pane_frame_style {
                    PaneFrameStyle::Full => PaneFrameStyle::Titles,
                    PaneFrameStyle::Titles => PaneFrameStyle::None,
                    PaneFrameStyle::None => PaneFrameStyle::Full,
                };
                for tab in screen.tabs.values_mut() {
                    tab.set_pane_frames(screen.pane_frame_style);
                    tab.update_input_modes()?;
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ToggleStackListOrientation(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| {
                        tab.toggle_stack_list_orientation(client_id);
                    }
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ToggleStackListOrientationWithPaneId(
                pane_id,
                mut _completion_tx,
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let toggled = screen
                    .tabs
                    .values_mut()
                    .any(|tab| tab.toggle_stack_list_orientation_of_pane(pane_id));
                if toggled {
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                } else if let Some(c) = _completion_tx.as_mut() {
                    c.set_exit_status(1);
                    c.set_error_message(format!("Pane {:?} is not in a stack", pane_id));
                }
            },
            ScreenInstruction::SetPaneFrameStyle(pane_frame_style, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.pane_frame_style != pane_frame_style {
                    screen.pane_frame_style = pane_frame_style;
                    for tab in screen.tabs.values_mut() {
                        tab.set_pane_frames(screen.pane_frame_style);
                        tab.update_input_modes()?;
                    }
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                }
            },
            ScreenInstruction::SwitchTabNext(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.switch_tab_next(None, true, client_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::SwitchTabPrev(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.switch_tab_prev(None, true, client_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::CloseTab(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.close_tab(client_id)?;
                let connected_client_ids: Vec<ClientId> =
                    screen.active_tab_ids.keys().copied().collect();
                for connected_client_id in connected_client_ids {
                    screen.sync_scroll_mode_on_focus(connected_client_id)?;
                }
                screen.render(None)?;
            },
            ScreenInstruction::NewTab(
                cwd,
                default_shell,
                layout,
                floating_panes_layout,
                tab_name,
                (swap_tiled_layouts, swap_floating_layouts),
                initial_panes,
                block_on_first_terminal,
                should_change_focus_to_new_tab,
                (client_id, is_web_client),
                completion_tx,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let tab_index = screen.get_new_tab_id();
                pending_tab_ids.insert(tab_index);
                let client_id_for_new_tab = if should_change_focus_to_new_tab {
                    Some(client_id)
                } else {
                    None
                };
                // `is_web_client` may be a placeholder when the NewTab action was
                // initiated over the web control channel (which cannot carry the
                // flag); resolve it from the actual connected-client status.
                let is_web_client = is_web_client || screen.client_is_web(client_id);
                let resolved_swap_layouts = (
                    swap_tiled_layouts
                        .unwrap_or_else(|| screen.default_layout.swap_tiled_layouts.clone()),
                    swap_floating_layouts
                        .unwrap_or_else(|| screen.default_layout.swap_floating_layouts.clone()),
                );
                screen.new_tab(
                    tab_index,
                    resolved_swap_layouts,
                    tab_name.clone(),
                    client_id_for_new_tab,
                )?;
                screen
                    .bus
                    .senders
                    .send_to_plugin(PluginInstruction::NewTab(
                        cwd,
                        default_shell,
                        layout,
                        floating_panes_layout,
                        tab_index,
                        initial_panes,
                        block_on_first_terminal,
                        should_change_focus_to_new_tab,
                        (client_id, is_web_client),
                        completion_tx.take(),
                    ))?;
            },
            ScreenInstruction::ApplyLayout(
                layout,
                floating_panes_layout,
                new_pane_pids,
                new_floating_pane_pids,
                new_plugin_ids,
                tab_id,
                should_change_focus_to_new_tab,
                (client_id, is_web_client),
                completion_tx,
                blocking_terminal,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                log::info!(
                    "ScreenInstruction::ApplyLayout: applying layout for tab {}",
                    tab_id
                );
                if screen.tabs.contains_key(&tab_id) {
                    completion_tx
                        .as_mut()
                        .map(|c| c.set_affected_tab_id(tab_id));
                } else {
                    mark_action_as_failed(&mut completion_tx, "Tab not found");
                }
                let new_terminal_ids: Vec<u32> = new_pane_pids
                    .iter()
                    .chain(new_floating_pane_pids.iter())
                    .map(|(terminal_id, _)| *terminal_id)
                    .collect();
                screen.apply_layout(
                    layout,
                    floating_panes_layout,
                    new_pane_pids.clone(),
                    new_floating_pane_pids,
                    new_plugin_ids.clone(),
                    tab_id,
                    should_change_focus_to_new_tab,
                    (client_id, is_web_client),
                    blocking_terminal,
                )?;
                screen.apply_hidden_bars_to_tab(tab_id);
                // Commands started by the layout may have printed output or
                // exited before their panes existed.
                for terminal_id in new_terminal_ids {
                    let pid = PaneId::Terminal(terminal_id);
                    if screen.has_pane_with_pid(&pid) {
                        screen
                            .replay_pending_pane_events(pid, &mut pending_events_waiting_for_pane);
                    }
                }
                let tab_of_layout = screen.tabs.get(&tab_id);
                let pane_exists_in_tab = |pane_id: &PaneId| {
                    tab_of_layout
                        .map(|tab| tab.has_pane_with_pid(pane_id))
                        .unwrap_or(false)
                };
                let affected_pane_id = new_pane_pids
                    .iter()
                    .map(|(terminal_id, _)| PaneId::Terminal(*terminal_id))
                    .find(|pane_id| pane_exists_in_tab(pane_id))
                    .or_else(|| {
                        new_plugin_ids
                            .values()
                            .flatten()
                            .map(|plugin_id| PaneId::Plugin(*plugin_id))
                            .find(|pane_id| pane_exists_in_tab(pane_id))
                    });
                let plugin_ids_with_panes: Vec<u32> = new_plugin_ids
                    .values()
                    .flatten()
                    .copied()
                    .filter(|plugin_id| pane_exists_in_tab(&PaneId::Plugin(*plugin_id)))
                    .collect();
                if let (Some(affected_pane_id), Some(completion_tx)) =
                    (affected_pane_id, completion_tx.as_mut())
                {
                    completion_tx.set_affected_pane_id(affected_pane_id);
                }
                pending_tab_ids.remove(&tab_id);
                if pending_tab_ids.is_empty() {
                    for (tab_index, client_id) in pending_tab_switches.drain() {
                        screen.go_to_tab(tab_index as usize + 1, client_id)?;
                    }
                    if should_change_focus_to_new_tab {
                        // Convert ID → position for go_to_tab (which expects 1-based position)
                        if let Some(tab_position) = screen.get_tab_position_by_id(tab_id) {
                            screen.go_to_tab(tab_position + 1, client_id)?;
                        }
                    }
                } else if should_change_focus_to_new_tab {
                    let client_id_to_switch = if screen.active_tab_ids.contains_key(&client_id) {
                        Some(client_id)
                    } else {
                        screen.active_tab_ids.keys().next().copied()
                    };
                    if let Some(client_id_to_switch) = client_id_to_switch {
                        // Convert ID → position for pending_tab_switches (which stores positions)
                        if let Some(tab_position) = screen.get_tab_position_by_id(tab_id) {
                            pending_tab_switches.insert((tab_position, client_id_to_switch));
                        }
                    }
                }

                for plugin_id in new_plugin_ids.values().flatten() {
                    if !plugin_ids_with_panes.contains(plugin_id) {
                        plugin_loading_message_cache.remove(plugin_id);
                        continue;
                    }
                    if let Some(loading_indication) = plugin_loading_message_cache.remove(plugin_id)
                    {
                        screen.update_plugin_loading_stage(*plugin_id, loading_indication);
                        screen.render(None)?;
                    }
                    screen.render_blocker.register_blocking_plugin(*plugin_id);
                }

                for event in pending_events_waiting_for_client.drain(..) {
                    screen.bus.senders.send_to_screen(event).non_fatal();
                }

                for event in pending_events_waiting_for_tab.drain(..) {
                    screen.bus.senders.send_to_screen(event).non_fatal();
                }

                screen.render(None)?;
            },
            ScreenInstruction::LayoutSpawnFailed(tab_index) => {
                pending_tab_ids.remove(&tab_index);
                if pending_tab_ids.is_empty() {
                    for event in pending_events_waiting_for_tab.drain(..) {
                        screen.bus.senders.send_to_screen(event).non_fatal();
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::GoToTab(
                tab_index,
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let client_id_to_switch = match client_id {
                    None => None,
                    Some(client_id) if screen.active_tab_ids.contains_key(&client_id) => {
                        Some(client_id)
                    },
                    Some(_) => screen.active_tab_ids.keys().next().copied(),
                };
                match client_id_to_switch {
                    // we must make sure pending_tab_ids is empty because otherwise we cannot be
                    // sure this instruction is applied at the right time (eg. we might have a
                    // pending tab that will become not-pending after this instruction and change
                    // the client focus, which should have happened before this instruction and not
                    // after)
                    Some(client_id) if pending_tab_ids.is_empty() => {
                        screen.go_to_tab(tab_index as usize, client_id)?;
                        screen.render(None)?;
                    },
                    _ => {
                        if let Some(client_id) = client_id {
                            pending_tab_switches.insert((tab_index as usize, client_id));
                        }
                    },
                }
            },
            ScreenInstruction::GoToTabName(
                tab_name,
                default_shell,
                create,
                client_id,
                completion_tx,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let swap_layouts = (
                    screen.default_layout.swap_tiled_layouts.clone(),
                    screen.default_layout.swap_floating_layouts.clone(),
                );
                let client_id = match client_id {
                    None => None,
                    Some(client_id) if screen.active_tab_ids.contains_key(&client_id) => {
                        Some(client_id)
                    },
                    Some(_) => screen.active_tab_ids.keys().next().copied(),
                };
                if let Some(client_id) = client_id {
                    let is_web_client = screen
                        .connected_clients
                        .borrow()
                        .get(&client_id)
                        .copied()
                        .unwrap_or(false);
                    if let Ok(tab_exists) = screen.go_to_tab_name(tab_name.clone(), client_id) {
                        screen.render(None)?;
                        if tab_exists {
                            // Tab already exists - find its ID and set in completion
                            if let Some(existing_tab) =
                                screen.tabs.values().find(|t| t.name == tab_name)
                            {
                                completion_tx
                                    .as_mut()
                                    .map(|c| c.set_affected_tab_id(existing_tab.id));
                            }
                        }
                        if create && !tab_exists {
                            let tab_index = screen.get_new_tab_id();
                            let should_change_focus_to_new_tab = true;
                            screen.new_tab(
                                tab_index,
                                swap_layouts,
                                Some(tab_name),
                                Some(client_id),
                            )?;
                            screen
                                .bus
                                .senders
                                .send_to_plugin(PluginInstruction::NewTab(
                                    None,
                                    default_shell,
                                    None,
                                    vec![],
                                    tab_index,
                                    None,  // initial_panes
                                    false, // block_on_first_terminal
                                    should_change_focus_to_new_tab,
                                    (client_id, is_web_client),
                                    completion_tx.take(),
                                ))?;
                            continue; // so we don't get to the completion signalling below
                        }
                    }
                }
            },
            ScreenInstruction::UpdateTabName(c, client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if screen.has_no_client_to_act_for(client_id) {
                    screen.report_no_client_to_act_for(
                        client_id,
                        "Cannot rename the focused tab: no client is attached to this session. Target a tab explicitly with --tab-id.".to_owned(),
                        completion_tx.take(),
                    );
                } else {
                    screen.update_active_tab_name(c, client_id)?;
                    screen.render(None)?;
                }
            },
            ScreenInstruction::UndoRenameTab(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.undo_active_rename_tab(client_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::MoveTabLeft(client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if pending_tab_ids.is_empty() {
                    screen.move_active_tab_to_left(client_id)?;
                    screen.render(None)?;
                } else {
                    push_pending_tab_event(
                        &mut pending_events_waiting_for_tab,
                        ScreenInstruction::MoveTabLeft(client_id, completion_tx.take()),
                    );
                }
            },
            ScreenInstruction::MoveTabRight(client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if pending_tab_ids.is_empty() {
                    screen.move_active_tab_to_right(client_id)?;
                    screen.render(None)?;
                } else {
                    push_pending_tab_event(
                        &mut pending_events_waiting_for_tab,
                        ScreenInstruction::MoveTabRight(client_id, completion_tx.take()),
                    );
                }
            },
            ScreenInstruction::RecomputeTabSize(client_id, new_size) => {
                screen.set_client_size(client_id, new_size);
                if screen.tabs.is_empty() {
                    continue;
                }
                let active_tab_id = screen.active_tab_ids.get(&client_id).copied();
                if let Some(tab_id) = active_tab_id {
                    screen.recompute_tab_size(tab_id)?;
                }
                if !screen.client_is_web(client_id) {
                    screen.recompute_fit_disabled_tabs()?;
                }
                if active_tab_id.is_some() || !screen.client_is_web(client_id) {
                    screen.log_and_report_session_state()?;
                    screen.render(None)?;
                }
            },
            ScreenInstruction::TerminalPixelDimensions(client_id, pixel_dimensions) => {
                let character_cell_size_changed =
                    screen.update_pixel_dimensions(client_id, pixel_dimensions);
                if character_cell_size_changed {
                    screen.resize_pty_all_panes()?;
                }
            },
            ScreenInstruction::TerminalBackgroundColor(background_color_instruction) => {
                screen.update_terminal_background_color(background_color_instruction);
            },
            ScreenInstruction::TerminalForegroundColor(background_color_instruction) => {
                screen.update_terminal_foreground_color(background_color_instruction);
            },
            ScreenInstruction::TerminalColorRegisters(color_registers) => {
                screen.update_terminal_color_registers(color_registers);
            },
            ScreenInstruction::SetKittyGraphicsSupport {
                client_id,
                supported,
                local_media,
            } => {
                screen.update_kitty_graphics_support(client_id, supported, local_media);
            },
            ScreenInstruction::SetKittyZlibSupport {
                client_id,
                supported,
            } => {
                screen.update_kitty_zlib_support(client_id, supported);
            },
            ScreenInstruction::SetSixelSupport {
                client_id,
                supported,
            } => {
                screen.update_sixel_support(client_id, supported);
            },
            ScreenInstruction::SetStructuredRenderSupport {
                client_id,
                supported,
                row_shifts,
            } => {
                screen.update_structured_render_support(client_id, supported);
                screen.set_row_shift_support(client_id, row_shifts);
                screen.render(None)?;
            },
            ScreenInstruction::SetClipboardPasteSupport {
                client_id,
                supported,
                shortcut,
            } => {
                screen.update_clipboard_paste_support(client_id, supported, shortcut);
            },
            ScreenInstruction::PasteFromClipboard { client_id, pane_id } => {
                screen.paste_from_clipboard(client_id, pane_id);
            },
            ScreenInstruction::RenderFrameAck { client_id, seq } => {
                screen.handle_render_frame_ack(client_id, seq)?;
            },
            ScreenInstruction::ForwardHostQuery {
                pane_id,
                query,
                run_generation,
            } => {
                screen.handle_forward_host_query(pane_id, query, run_generation);
            },
            ScreenInstruction::NestedSessionMessageFromPane { pane_id, message } => {
                screen.handle_nested_session_message_from_pane(pane_id, message);
            },
            ScreenInstruction::NestedGuestPingTick { pane_id } => {
                screen.handle_nested_guest_ping_tick(pane_id);
            },
            ScreenInstruction::PromptReturnedInPane { pane_id } => {
                screen.handle_prompt_returned_in_pane(pane_id);
            },
            ScreenInstruction::NestedSessionMessageFromHost { client_id, message } => {
                screen.handle_nested_session_message_from_host(client_id, message);
            },
            ScreenInstruction::GetNestedSessionKeybinds {
                pane_id,
                response_channel,
            } => {
                screen.get_nested_session_keybinds(
                    pane_id,
                    KeybindsReplyTo::Plugin(response_channel),
                );
            },
            ScreenInstruction::GuestModalChoice {
                client_id,
                pane_id,
                outcome,
            } => {
                screen.handle_guest_modal_choice(client_id, pane_id, outcome);
            },
            ScreenInstruction::ConfirmQuit(client_id) => {
                screen.confirm_quit(client_id);
            },
            ScreenInstruction::CloseDialogueAnswer {
                client_id,
                request_id,
                result,
            } => {
                screen.close_dialogue_answer(client_id, request_id, result);
            },
            ScreenInstruction::ForwardedReplyFromHost { token, reply_bytes } => {
                screen.handle_forwarded_reply_from_host(token, reply_bytes)?;
                // The handler's replay of `pending_pty_input` mutates the
                // grid. Without a render scheduling here the clients
                // keep displaying the pre-reply frame
                screen.render(None)?;
            },
            ScreenInstruction::ResumePaneAfterForward {
                pane_id,
                reply_bytes,
            } => {
                screen.resume_pane_after_forward(pane_id, reply_bytes, None)?;
                // Same rationale as ForwardedReplyFromHost above — the
                // resume's replay paints the grid, so we must schedule
                // a render before yielding back to the screen loop.
                screen.render(None)?;
            },
            ScreenInstruction::HostTerminalThemeChanged(mode) => {
                screen.update_host_terminal_theme_mode(mode)?;
            },
            ScreenInstruction::SetDarkTheme(completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                screen.apply_manual_host_terminal_theme_mode(
                    HostTerminalThemeMode::Dark,
                    &mut completion_tx,
                )?;
            },
            ScreenInstruction::SetLightTheme(completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                screen.apply_manual_host_terminal_theme_mode(
                    HostTerminalThemeMode::Light,
                    &mut completion_tx,
                )?;
            },
            ScreenInstruction::ToggleTheme(completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let next = match screen.host_terminal_theme_mode {
                    Some(HostTerminalThemeMode::Dark) => HostTerminalThemeMode::Light,
                    Some(HostTerminalThemeMode::Light) => HostTerminalThemeMode::Dark,
                    // No prior mode: treat as Dark and toggle to Light.
                    None => HostTerminalThemeMode::Light,
                };
                screen.apply_manual_host_terminal_theme_mode(next, &mut completion_tx)?;
            },
            ScreenInstruction::ChangeMode(
                input_mode,
                base_mode,
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.change_mode(input_mode, base_mode, client_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::ChangeModeForAllClients(
                input_mode,
                base_mode,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.change_mode_for_all_clients(input_mode, base_mode)?;
                screen.render(None)?;
            },
            ScreenInstruction::ToggleActiveSyncTab(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, _client_id: ClientId| tab.toggle_sync_panes_is_active()
                );
                screen.log_and_report_session_state()?;
                screen.render(None)?;
            },
            ScreenInstruction::MouseEvent(
                event,
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.handle_mouse_event(event, client_id);
            },
            ScreenInstruction::Copy(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab!(screen, client_id, |tab: &mut Tab| tab
                    .copy_selection(client_id), ?);
                screen.render(None)?;
            },
            ScreenInstruction::SessionEnding => {
                screen.end_mirrors_with_the_session();
            },
            ScreenInstruction::Exit => {
                screen.close_all_mirror_subscribers(
                    zellij_utils::data::MirrorClosedReason::SessionEnding,
                );
                break;
            },
            ScreenInstruction::ToggleTab(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.toggle_tab(client_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::AddClient(
                client_id,
                is_web_client,
                client_size,
                tab_position_to_focus,
                pane_id_to_focus,
            ) => {
                screen.set_client_size(client_id, client_size);
                screen.add_client(client_id, is_web_client)?;
                let pane_id = pane_id_to_focus.map(|(pane_id, is_plugin)| {
                    if is_plugin {
                        PaneId::Plugin(pane_id)
                    } else {
                        PaneId::Terminal(pane_id)
                    }
                });
                if let Some(pane_id) = pane_id {
                    screen.focus_pane_with_id(pane_id, true, false, client_id)?;
                } else if let Some(tab_position_to_focus) = tab_position_to_focus {
                    screen.go_to_tab(tab_position_to_focus, client_id)?;
                }
                screen.show_guest_modals_for_new_client(client_id);
                screen.show_hidden_bars_notification_on_attach(client_id);
                let focused_pane_id = screen.get_active_pane_id(&client_id);
                if let Some(focused) = focused_pane_id {
                    screen.report_key_passthrough_state(client_id, focused, focused);
                }
                screen.sync_scroll_mode_on_focus(client_id)?;
                for event in pending_events_waiting_for_client.drain(..) {
                    screen.bus.senders.send_to_screen(event).non_fatal();
                }
                screen.log_and_report_session_state()?;

                screen.render(None)?;
            },
            ScreenInstruction::RemoveClient(client_id) => {
                if screen.pending_session_card == Some(client_id) {
                    screen.pending_session_card = None;
                }
                // Per-client history maps are owned by remove_client;
                // see the cleanup ledger there.
                let was_attached = screen.connected_clients.borrow().contains_key(&client_id);
                screen.clear_live_views_of_client(client_id);
                screen.mode_hints_requested.remove(&client_id);
                screen.remove_client(client_id).non_fatal();
                if was_attached {
                    screen.log_and_report_session_state().non_fatal();
                    screen.render(None).non_fatal();
                }
            },
            ScreenInstruction::UpdateSearch(
                c,
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.update_search_term(c, client_id), ?
                );
                screen.render(None)?;
            },
            ScreenInstruction::SearchDown(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.search_down(client_id)
                );
                screen.render(None)?;
            },
            ScreenInstruction::SearchUp(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.search_up(client_id)
                );
                screen.render(None)?;
            },
            ScreenInstruction::SearchToggleCaseSensitivity(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab
                        .toggle_search_case_sensitivity(client_id)
                );
                screen.render(None)?;
            },
            ScreenInstruction::SearchToggleWrap(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.toggle_search_wrap(client_id)
                );
                screen.render(None)?;
            },
            ScreenInstruction::SearchToggleWholeWord(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, client_id: ClientId| tab.toggle_search_whole_words(client_id)
                );
                screen.render(None)?;
            },
            ScreenInstruction::AddRedPaneFrameColorOverride(pane_ids, error_text) => {
                let all_tabs = screen.get_tabs_mut();
                let mut any_changed = false;
                for pane_id in pane_ids {
                    for tab in all_tabs.values_mut() {
                        if tab.has_pane_with_pid(&pane_id) {
                            any_changed |=
                                tab.add_red_pane_frame_color_override(pane_id, error_text.clone());
                            break;
                        }
                    }
                }
                if any_changed {
                    screen.render(None)?;
                }
            },
            ScreenInstruction::AddHighlightPaneFrameColorOverride(pane_ids, error_text) => {
                let all_tabs = screen.get_tabs_mut();
                let mut any_changed = false;
                for pane_id in pane_ids {
                    for tab in all_tabs.values_mut() {
                        if tab.has_pane_with_pid(&pane_id) {
                            any_changed |= tab.add_highlight_pane_frame_color_override(
                                pane_id,
                                error_text.clone(),
                                None,
                            );
                            break;
                        }
                    }
                }
                if any_changed {
                    screen.render(None)?;
                }
            },
            ScreenInstruction::ClearPaneFrameColorOverride(pane_ids) => {
                let all_tabs = screen.get_tabs_mut();
                let mut any_changed = false;
                for pane_id in pane_ids {
                    for tab in all_tabs.values_mut() {
                        if tab.has_pane_with_pid(&pane_id) {
                            any_changed |= tab.clear_pane_frame_color_override(pane_id, None);
                            break;
                        }
                    }
                }
                if any_changed {
                    screen.render(None)?;
                }
            },
            ScreenInstruction::SetTabBellFlash(tab_id, is_flashing) => {
                if let Some(tab) = screen.tabs.values_mut().find(|t| t.id == tab_id) {
                    tab.tab_bell_flash = is_flashing;
                    tab.clear_tab_bell_ring();
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::HostTerminalFocusChanged(client_id, focused) => {
                screen.host_terminal_focus_changed(client_id, focused);
            },
            ScreenInstruction::SetClientHostTerminalEnv(client_id, host_terminal_env) => {
                screen.set_client_host_terminal_env(client_id, host_terminal_env);
            },
            ScreenInstruction::ForwardDesktopNotifications {
                pane_id,
                notifications,
            } => {
                let shown: Vec<(String, String)> = notifications
                    .iter()
                    .filter(|n| {
                        !matches!(
                            n,
                            crate::panes::grid::PendingNotification::Osc99 { display: None, .. }
                        )
                    })
                    .map(|n| n.title_and_body())
                    .collect();
                screen.forward_desktop_notifications(notifications, pane_id);
                for (title, body) in shown {
                    screen.attention_notification(pane_id, title, body);
                }
            },
            ScreenInstruction::PreviousSwapLayout(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, _client_id: ClientId| tab.previous_swap_layout(),
                    ?
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::NextSwapLayout(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, _client_id: ClientId| tab.next_swap_layout(),
                    ?
                );
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ApplyTiledSwapLayout(client_id, layout_name, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let mut applied = false;
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, _client_id: ClientId| {
                        applied = tab.apply_tiled_swap_layout(&layout_name)?;
                        Ok::<(), anyhow::Error>(())
                    },
                    ?
                );
                if !applied {
                    log::error!("Tiled swap layout not found or incompatible: {layout_name}");
                    if let Some(c) = completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!(
                            "Tiled swap layout not found or incompatible: {layout_name}"
                        ));
                    }
                }
                drop(completion_tx);
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ApplyFloatingSwapLayout(client_id, layout_name, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let mut applied = false;
                active_tab_and_connected_client_id!(
                    screen,
                    client_id,
                    |tab: &mut Tab, _client_id: ClientId| {
                        applied = tab.apply_floating_swap_layout(&layout_name)?;
                        Ok::<(), anyhow::Error>(())
                    },
                    ?
                );
                if !applied {
                    log::error!("Floating swap layout not found or incompatible: {layout_name}");
                    if let Some(c) = completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!(
                            "Floating swap layout not found or incompatible: {layout_name}"
                        ));
                    }
                }
                drop(completion_tx);
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::OverrideLayout(
                cwd,
                default_shell,
                mut tab_layouts,
                retain_existing_terminal_panes,
                retain_existing_plugin_panes,
                apply_only_to_focused_tab,
                client_id,
                completion_tx,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if tab_layouts.is_empty() {
                    log::error!("No tab layouts found, cannot override.");
                    mark_action_as_failed(&mut completion_tx, "No tab layouts found");
                    continue;
                }
                // 1. Determine which tabs to close (exist but not in layout)
                let existing_tab_indices: HashSet<usize> = screen.tabs.keys().copied().collect();
                let layout_tab_indices: HashSet<usize> =
                    tab_layouts.iter().map(|tl| tl.tab_index).collect();
                let tabs_to_close: Vec<usize> = existing_tab_indices
                    .difference(&layout_tab_indices)
                    .copied()
                    .collect();

                // 2. Process each tab layout
                let mut processed_tab_layouts = Vec::new();

                if apply_only_to_focused_tab {
                    match screen.get_active_tab_mut(client_id) {
                        Ok(active_tab) => {
                            let mut tab_layout_info = tab_layouts.remove(0);
                            tab_layout_info.tab_index = active_tab.id;
                            // Set the tab name if provided
                            if let Some(name) = tab_layout_info.tab_name.take() {
                                active_tab.name = name;
                            }

                            // Find already-running panes for this tab
                            let (tiled_to_ignore, floating_indices) = find_already_running_panes(
                                &tab_layout_info.tiled_layout,
                                &tab_layout_info.floating_layouts,
                                active_tab,
                            );

                            // Mark run instructions to ignore (prevents re-spawning)
                            for run_instruction in tiled_to_ignore {
                                tab_layout_info
                                    .tiled_layout
                                    .ignore_run_instruction(run_instruction);
                            }

                            for idx in floating_indices {
                                tab_layout_info
                                    .floating_layouts
                                    .get_mut(idx)
                                    .map(|f| f.already_running = true);
                            }

                            processed_tab_layouts.push(tab_layout_info);
                        },
                        Err(e) => {
                            log::error!("Failed to override layout of active tab: {}", e);
                            mark_action_as_failed(&mut completion_tx, "No active tab found");
                            continue;
                        },
                    }
                } else {
                    for mut tab_layout_info in tab_layouts {
                        // Get the tab by index
                        let tab = match screen.tabs.get_mut(&tab_layout_info.tab_index) {
                            Some(t) => t,
                            None => {
                                // no corresponding tab exists, we'll create it
                                processed_tab_layouts.push(tab_layout_info);
                                continue;
                            },
                        };

                        // Set the tab name if provided
                        if let Some(name) = tab_layout_info.tab_name.take() {
                            tab.name = name;
                        }

                        // Find already-running panes for this tab
                        let (tiled_to_ignore, floating_indices) = find_already_running_panes(
                            &tab_layout_info.tiled_layout,
                            &tab_layout_info.floating_layouts,
                            tab,
                        );

                        // Mark run instructions to ignore (prevents re-spawning)
                        for run_instruction in tiled_to_ignore {
                            tab_layout_info
                                .tiled_layout
                                .ignore_run_instruction(run_instruction);
                        }

                        for idx in floating_indices {
                            tab_layout_info
                                .floating_layouts
                                .get_mut(idx)
                                .map(|f| f.already_running = true);
                        }

                        processed_tab_layouts.push(tab_layout_info);
                    }
                }

                // 3. Send to plugin thread with all tab layouts
                screen
                    .bus
                    .senders
                    .send_to_plugin(PluginInstruction::OverrideLayout(
                        cwd,
                        default_shell,
                        processed_tab_layouts,
                        retain_existing_terminal_panes,
                        retain_existing_plugin_panes,
                        client_id,
                        completion_tx.take(),
                    ))?;

                // 4. Close tabs that aren't in the layout
                if !apply_only_to_focused_tab {
                    for tab_index in tabs_to_close {
                        screen.close_tab_by_id(tab_index)?;
                    }
                }
            },
            ScreenInstruction::OverrideLayoutComplete(
                tab_results,
                failed_tabs,
                retain_existing_terminal_panes,
                retain_existing_plugin_panes,
                client_id,
                completion_tx,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let mut failures = failed_tabs;
                // Process each tab result
                for tab_result in tab_results {
                    if let Some(tab) = screen.tabs.get_mut(&tab_result.tab_index) {
                        if let Err(e) = tab.override_layout(
                            tab_result.tiled_layout,
                            tab_result.floating_layouts,
                            tab_result.swap_tiled_layouts.clone(),
                            tab_result.swap_floating_layouts.clone(),
                            tab_result.new_terminal_pids,
                            tab_result.new_floating_pane_pids,
                            tab_result.plugin_ids,
                            retain_existing_terminal_panes,
                            retain_existing_plugin_panes,
                            client_id,
                            None,
                        ) {
                            log::error!(
                                "Failed to override layout for tab {}: {:?}",
                                tab_result.tab_index,
                                e
                            );
                            failures.push((tab_result.tab_index, format!("{e:#}")));
                        }
                    } else {
                        // Tab doesn't exist - create it
                        let swap_layouts = (
                            tab_result.swap_tiled_layouts.clone().unwrap_or_default(),
                            tab_result.swap_floating_layouts.clone().unwrap_or_default(),
                        );
                        if let Err(e) = screen.new_tab(
                            tab_result.tab_index,
                            swap_layouts,
                            tab_result.tab_name.clone(),
                            None,
                        ) {
                            log::error!(
                                "Failed to create new tab {} during override completion: {:?}",
                                tab_result.tab_index,
                                e
                            );
                            failures.push((
                                tab_result.tab_index,
                                format!("failed to create tab: {e:#}"),
                            ));
                            continue;
                        }

                        // Now override the newly created tab's layout
                        if let Some(tab) = screen.tabs.get_mut(&tab_result.tab_index) {
                            if let Err(e) = tab.override_layout(
                                tab_result.tiled_layout,
                                tab_result.floating_layouts,
                                tab_result.swap_tiled_layouts,
                                tab_result.swap_floating_layouts,
                                tab_result.new_terminal_pids,
                                tab_result.new_floating_pane_pids,
                                tab_result.plugin_ids,
                                retain_existing_terminal_panes,
                                retain_existing_plugin_panes,
                                client_id,
                                None,
                            ) {
                                log::error!(
                                    "Failed to override layout for new tab {}: {:?}",
                                    tab_result.tab_index,
                                    e
                                );
                                failures.push((
                                    tab_result.tab_index,
                                    format!("failed to override new tab: {e:#}"),
                                ));
                            }
                        }
                    }
                }

                for event in pending_events_waiting_for_client.drain(..) {
                    screen.bus.senders.send_to_screen(event).non_fatal();
                }

                for event in pending_events_waiting_for_tab.drain(..) {
                    screen.bus.senders.send_to_screen(event).non_fatal();
                }

                screen.apply_hidden_bars_to_all_tabs();
                if !failures.is_empty() {
                    let failure_summary = failures
                        .iter()
                        .map(|(tab_index, error)| format!("tab {tab_index}: {error}"))
                        .collect::<Vec<_>>()
                        .join("; ");
                    if let Some(completion) = completion_tx.as_mut() {
                        completion.set_exit_status(1);
                        completion.set_error_message(format!(
                            "layout override failed for {failure_summary}"
                        ));
                    }
                }
                // Single render and log after all tabs are updated (performance optimization)
                screen.log_and_report_session_state()?;
                let _ = screen.render(None);
                drop(completion_tx); // action ends here, notify the action initiator
            },
            ScreenInstruction::QueryTabNames(client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let tab_names = screen
                    .get_tabs_mut()
                    .values()
                    .map(|tab| tab.name.clone())
                    .collect::<Vec<String>>();
                screen.bus.senders.send_to_server(ServerInstruction::Log(
                    tab_names,
                    client_id,
                    completion_tx.take(),
                ))?;
            },
            ScreenInstruction::NewTiledPluginPane(
                run_plugin,
                pane_title,
                skip_cache,
                cwd,
                client_id,
                completion_tx,
                explicit_tab_id,
                no_focus,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let tab_index = explicit_tab_id
                    .unwrap_or_else(|| *screen.active_tab_ids.values().next().unwrap_or(&1));
                let size = Size::default();
                let should_float = Some(false);
                let should_be_opened_in_place = false;
                let should_focus_plugin = if no_focus { Some(false) } else { None };
                screen
                    .bus
                    .senders
                    .send_to_pty(PtyInstruction::FillPluginCwd(
                        should_float,
                        should_be_opened_in_place,
                        false, // close_replaced_pane
                        pane_title,
                        run_plugin,
                        tab_index,
                        None,
                        client_id,
                        size,
                        skip_cache,
                        cwd,
                        should_focus_plugin,
                        None,
                        completion_tx.take(),
                        None,
                    ))?;
            },
            ScreenInstruction::NewFloatingPluginPane(
                run_plugin,
                pane_title,
                skip_cache,
                cwd,
                floating_pane_coordinates,
                client_id,
                completion_tx,
                explicit_tab_id,
                no_focus,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let resolved_tab_index =
                    explicit_tab_id.or_else(|| screen.active_tab_ids.values().next().copied());
                match resolved_tab_index {
                    Some(tab_index) => {
                        let size = Size::default();
                        let should_float = Some(true);
                        let should_be_opened_in_place = false;
                        let should_focus_plugin = if no_focus { Some(false) } else { None };
                        screen
                            .bus
                            .senders
                            .send_to_pty(PtyInstruction::FillPluginCwd(
                                should_float,
                                should_be_opened_in_place,
                                false, // close_replaced_pane
                                pane_title,
                                run_plugin,
                                tab_index,
                                None,
                                client_id,
                                size,
                                skip_cache,
                                cwd,
                                should_focus_plugin,
                                floating_pane_coordinates,
                                completion_tx.take(),
                                None,
                            ))?;
                    },
                    None => {
                        let message =
                            "Could not find an active tab - is there at least 1 connected user?";
                        log::error!("{message}");
                        mark_action_as_failed(&mut completion_tx, message);
                    },
                }
            },
            ScreenInstruction::NewInPlacePluginPane(
                run_plugin,
                pane_title,
                pane_id_to_replace,
                skip_cache,
                close_replaced_pane,
                client_id,
                completion_tx,
                explicit_tab_id,
                no_focus,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let resolved_tab_index =
                    explicit_tab_id.or_else(|| screen.active_tab_ids.values().next().copied());
                match resolved_tab_index {
                    Some(tab_index) => {
                        let size = Size::default();
                        let should_float = None;
                        let should_be_in_place = true;
                        let should_focus_plugin = if no_focus { Some(false) } else { None };
                        screen
                            .bus
                            .senders
                            .send_to_pty(PtyInstruction::FillPluginCwd(
                                should_float,
                                should_be_in_place,
                                close_replaced_pane,
                                pane_title,
                                run_plugin,
                                tab_index,
                                Some(pane_id_to_replace),
                                client_id,
                                size,
                                skip_cache,
                                None,
                                should_focus_plugin,
                                None,
                                completion_tx.take(),
                                None,
                            ))?;
                    },
                    None => {
                        let message =
                            "Could not find an active tab - is there at least 1 connected user?";
                        log::error!("{message}");
                        mark_action_as_failed(&mut completion_tx, message);
                    },
                }
            },
            ScreenInstruction::StartOrReloadPluginPane(run_plugin, pane_title, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let tab_index = screen.active_tab_ids.values().next().unwrap_or(&1);
                let size = Size::default();
                let should_float = Some(false);

                screen
                    .bus
                    .senders
                    .send_to_plugin(PluginInstruction::Reload(
                        should_float,
                        pane_title,
                        run_plugin,
                        *tab_index,
                        size,
                        completion_tx.take(),
                        None,
                    ))?;
            },
            ScreenInstruction::AddPlugin(
                should_float,
                should_be_in_place,
                close_replaced_pane,
                run_plugin_or_alias,
                pane_title,
                tab_index,
                plugin_id,
                pane_id_to_replace,
                cwd,
                start_suppressed,
                floating_pane_coordinates,
                should_focus_plugin,
                client_id,
                completion_tx,
                activation_token,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let mut new_pane_placement = NewPanePlacement::default();
                let maybe_should_float = should_float;
                let should_be_tiled = maybe_should_float.map(|f| !f).unwrap_or(false);
                let should_float = maybe_should_float.unwrap_or(false);
                if floating_pane_coordinates.is_some() || should_float {
                    new_pane_placement = NewPanePlacement::with_floating_pane_coordinates(
                        floating_pane_coordinates.clone(),
                    );
                }
                if should_be_tiled {
                    new_pane_placement = NewPanePlacement::Tiled {
                        direction: None,
                        borderless: None,
                        border_style: None,
                    };
                }
                if should_be_in_place {
                    new_pane_placement = NewPanePlacement::with_pane_id_to_replace(
                        pane_id_to_replace.map(|id| id.into()),
                        close_replaced_pane,
                    );
                }
                if screen.active_tab_ids.is_empty() && tab_index.is_none() {
                    pending_events_waiting_for_client.push(ScreenInstruction::AddPlugin(
                        maybe_should_float,
                        should_be_in_place,
                        close_replaced_pane,
                        run_plugin_or_alias,
                        pane_title,
                        tab_index,
                        plugin_id,
                        pane_id_to_replace,
                        cwd,
                        start_suppressed,
                        floating_pane_coordinates,
                        should_focus_plugin,
                        client_id,
                        completion_tx.take(),
                        activation_token,
                    ));
                    continue;
                }
                let plugin_location = run_plugin_or_alias.location_string();
                let pane_title = pane_title.unwrap_or_else(|| {
                    format!(
                        "({}) - {}",
                        cwd.map(|cwd| cwd.display().to_string())
                            .unwrap_or(".".to_owned()),
                        &plugin_location
                    )
                });
                let run_plugin = Run::Plugin(run_plugin_or_alias);

                // Set affected pane ID for CLI client output
                if let Some(completion) = completion_tx.as_mut() {
                    completion.set_affected_pane_id(PaneId::Plugin(plugin_id));
                }
                screen.activate_plugin_for_load(plugin_id, activation_token);

                if should_be_in_place {
                    if let Some(pane_id_to_replace) = pane_id_to_replace {
                        let client_tab_index_or_pane_id =
                            ClientTabIndexOrPaneId::PaneId(pane_id_to_replace);
                        screen.replace_pane(
                            PaneId::Plugin(plugin_id),
                            None,
                            Some(run_plugin),
                            Some(pane_title),
                            close_replaced_pane,
                            client_tab_index_or_pane_id,
                        )?;
                    } else if let Some(client_id) = client_id {
                        let client_tab_index_or_pane_id =
                            ClientTabIndexOrPaneId::ClientId(client_id);
                        screen.replace_pane(
                            PaneId::Plugin(plugin_id),
                            None,
                            Some(run_plugin),
                            Some(pane_title),
                            close_replaced_pane,
                            client_tab_index_or_pane_id,
                        )?;
                    } else {
                        log::error!("Must have pane id to replace or connected client_id if replacing a pane");
                        screen.close_pane_that_was_not_created(
                            PaneId::Plugin(plugin_id),
                            None,
                            PaneNotCreatedReason::NoClientOrTargetPane,
                        );
                    }
                } else if let Some(client_id) = client_id {
                    let mut found_tab = false;
                    active_tab_and_connected_client_id!(screen, client_id, |active_tab: &mut Tab, _client_id: ClientId| {
                        found_tab = true;
                        active_tab.new_pane(
                            PaneId::Plugin(plugin_id),
                            Some(pane_title),
                            Some(run_plugin),
                            start_suppressed,
                            should_focus_plugin.unwrap_or(true),
                            new_pane_placement,
                            Some(client_id),
                            None,
                        )
                    }, ?);
                    if !found_tab {
                        screen.close_pane_that_was_not_created(
                            PaneId::Plugin(plugin_id),
                            None,
                            PaneNotCreatedReason::TabNotFound,
                        );
                    }
                } else if let Some(active_tab) =
                    tab_index.and_then(|tab_index| screen.tabs.get_mut(&tab_index))
                {
                    active_tab.new_pane(
                        PaneId::Plugin(plugin_id),
                        Some(pane_title),
                        Some(run_plugin),
                        start_suppressed,
                        should_focus_plugin.unwrap_or(true),
                        new_pane_placement,
                        None,
                        None,
                    )?;
                } else {
                    log::error!("Tab index not found: {:?}", tab_index);
                    screen.close_pane_that_was_not_created(
                        PaneId::Plugin(plugin_id),
                        None,
                        PaneNotCreatedReason::TabNotFound,
                    );
                }
                screen.apply_hidden_bars_to_tab_with_pane(PaneId::Plugin(plugin_id));
                screen.finish_pane_creation(
                    PaneId::Plugin(plugin_id),
                    &mut completion_tx,
                    &mut pending_events_waiting_for_pane,
                );
                drop(completion_tx);
                if let Some(loading_indication) = plugin_loading_message_cache.remove(&plugin_id) {
                    screen.update_plugin_loading_stage(plugin_id, loading_indication);
                    screen.render(None)?;
                }
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::UpdatePluginLoadingStage(pid, loading_indication) => {
                let found_plugin =
                    screen.update_plugin_loading_stage(pid, loading_indication.clone());
                if !found_plugin {
                    plugin_loading_message_cache.insert(pid, loading_indication);
                }
                screen.render(None)?;
            },
            ScreenInstruction::StartPluginLoadingIndication(pid, loading_indication, client_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_plugin(pid) {
                        tab.start_plugin_loading_indication(pid, loading_indication, client_id);
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::ProgressPluginLoadingOffset(pid) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_plugin(pid) {
                        tab.progress_plugin_loading_offset(pid);
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::RequestStateUpdateForPlugins => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    tab.update_input_modes()?;
                }
                screen.log_and_report_session_state()?;
                screen.render(None)?;
            },
            ScreenInstruction::LaunchOrFocusPlugin(
                run_plugin,
                should_float,
                move_to_focused_tab,
                should_open_in_place,
                close_replaced_pane,
                pane_id_to_replace,
                skip_cache,
                client_id,
                completion_tx,
                explicit_tab_id,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                screen.launch_or_focus_plugin(
                    run_plugin,
                    should_float,
                    move_to_focused_tab,
                    should_open_in_place,
                    close_replaced_pane,
                    pane_id_to_replace,
                    skip_cache,
                    client_id,
                    completion_tx.take(),
                    explicit_tab_id,
                )?;
            },
            ScreenInstruction::SettlePendingPluginActivation(token) => {
                screen.settle_plugin_activation(token);
            },
            ScreenInstruction::LaunchPlugin(
                run_plugin,
                should_float,
                should_open_in_place,
                close_replaced_pane,
                pane_id_to_replace,
                skip_cache,
                cwd,
                client_id,
                completion_tx,
                explicit_tab_id,
                no_focus,
            ) => match pane_id_to_replace {
                Some(pane_id_to_replace) => {
                    let resolved_tab_index =
                        explicit_tab_id.or_else(|| screen.active_tab_ids.values().next().copied());
                    match resolved_tab_index {
                        Some(tab_index) => {
                            let size = Size::default();
                            screen
                                .bus
                                .senders
                                .send_to_pty(PtyInstruction::FillPluginCwd(
                                    Some(should_float),
                                    should_open_in_place,
                                    close_replaced_pane,
                                    None,
                                    run_plugin,
                                    tab_index,
                                    Some(pane_id_to_replace),
                                    client_id,
                                    size,
                                    skip_cache,
                                    cwd,
                                    if no_focus { Some(false) } else { None },
                                    None,
                                    completion_tx,
                                    None,
                                ))?;
                        },
                        None => {
                            let mut completion_tx =
                                crate::route::RecordedCompletion::new(completion_tx);
                            let message =
                                "Could not find an active tab - is there at least 1 connected user?";
                            log::error!("{message}");
                            mark_action_as_failed(&mut completion_tx, message);
                        },
                    }
                },
                None => {
                    let client_id = if screen.active_tab_ids.contains_key(&client_id) {
                        Some(client_id)
                    } else {
                        screen.get_first_client_id()
                    };
                    let client_id_and_focused_tab = client_id.and_then(|client_id| {
                        screen
                            .active_tab_ids
                            .get(&client_id)
                            .map(|tab_index| (*tab_index, client_id))
                    });
                    let resolved_tab_and_client = explicit_tab_id
                        .and_then(|tid| client_id.map(|cid| (tid, cid)))
                        .or(client_id_and_focused_tab);
                    match resolved_tab_and_client {
                        Some((tab_index, client_id)) => {
                            screen
                                .bus
                                .senders
                                .send_to_pty(PtyInstruction::FillPluginCwd(
                                    Some(should_float),
                                    should_open_in_place,
                                    close_replaced_pane,
                                    None,
                                    run_plugin,
                                    tab_index,
                                    None,
                                    client_id,
                                    Size::default(),
                                    skip_cache,
                                    cwd,
                                    if no_focus { Some(false) } else { None },
                                    None,
                                    completion_tx,
                                    None,
                                ))?;
                        },
                        None => {
                            let mut completion_tx =
                                crate::route::RecordedCompletion::new(completion_tx);
                            let message =
                                "No connected clients found - cannot load or focus plugin";
                            log::error!("{message}");
                            mark_action_as_failed(&mut completion_tx, message);
                        },
                    }
                },
            },
            ScreenInstruction::SuppressPane(pane_id, client_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_non_suppressed_pane_with_pid(&pane_id) {
                        tab.suppress_pane(pane_id, Some(client_id));
                        drop(screen.render(None));
                        break;
                    }
                }
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::UnsuppressPane(pane_id, should_float_if_hidden) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.unsuppress_pane(pane_id, should_float_if_hidden);
                        drop(screen.render(None));
                        break;
                    }
                }
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::UnsuppressOrExpandPane(pane_id, should_float_if_hidden) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.unsuppress_or_expand_pane(pane_id, should_float_if_hidden);
                        drop(screen.render(None));
                        break;
                    }
                }
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::FocusPaneWithId(
                pane_id,
                should_float_if_hidden,
                should_be_in_place_if_hidden,
                client_id,
                completion_tx,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let pane_exists = screen
                    .tabs
                    .iter()
                    .any(|(_, tab)| tab.has_pane_with_pid(&pane_id));
                if !pane_exists {
                    if let Some(c) = completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                } else {
                    let already_focused = screen
                        .get_active_pane_id(&client_id)
                        .map(|active| active == pane_id)
                        .unwrap_or(false);
                    if already_focused {
                        if let Some(c) = completion_tx.as_mut() {
                            c.set_exit_status(1);
                            c.set_error_message(format!("Pane {:?} is already focused", pane_id));
                        }
                    } else {
                        screen.focus_pane_with_id(
                            pane_id,
                            should_float_if_hidden,
                            should_be_in_place_if_hidden,
                            client_id,
                        )?;
                        screen.clear_bell_for_pane_id(pane_id, client_id);
                        screen.reconcile_single_pane_focus(client_id);
                        screen.sync_scroll_mode_on_focus(client_id)?;
                        screen.log_and_report_session_state()?;
                    }
                }
            },
            ScreenInstruction::RenamePane(
                pane_id,
                new_name,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        match tab.rename_pane(new_name, pane_id) {
                            Ok(()) => drop(screen.render(None)),
                            Err(e) => log::error!("Failed to rename pane: {:?}", e),
                        }
                        break;
                    }
                }
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::RenameActivePane(new_name, client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if screen.has_no_client_to_act_for(client_id) {
                    screen.report_no_client_to_act_for(
                        client_id,
                        "Cannot rename the focused pane: no client is attached to this session. Target a pane explicitly with --pane-id.".to_owned(),
                        completion_tx.take(),
                    );
                } else {
                    active_tab_and_connected_client_id!(
                        screen,
                        client_id,
                        |tab: &mut Tab, client_id: ClientId| tab
                            .rename_active_pane(new_name, client_id),
                        ?
                    );
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                }
            },
            ScreenInstruction::RenameTab(
                tab_index,
                new_name,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                // tab_index here is 1-based user input representing display position
                let tab_position = tab_index.saturating_sub(1); // Convert to 0-based

                match screen.get_tab_by_position_mut(tab_position) {
                    Some(tab) => {
                        tab.name = clean_string_from_control_and_linebreak(
                            &String::from_utf8_lossy(&new_name),
                        );
                    },
                    None => {
                        log::error!("Failed to find tab at position: {}", tab_position);
                    },
                }
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::GoToTabWithId(tab_id, client_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let client_id_to_switch = client_id
                    .and_then(|cid| {
                        if screen.active_tab_ids.contains_key(&cid) {
                            Some(cid)
                        } else {
                            screen.active_tab_ids.keys().next().copied()
                        }
                    })
                    .or_else(|| screen.active_tab_ids.keys().next().copied());

                if let Some(client_id) = client_id_to_switch {
                    // Get the position from the ID
                    if let Some(tab_position) = screen.get_tab_position_by_id(tab_id) {
                        // switch_active_tab expects 0-based position and already updates
                        // tab_history / renders; do not push the destination id again
                        // (that would break ToggleTab — see #5384 / #5385).
                        screen.switch_active_tab(tab_position, None, true, client_id)?;
                    } else {
                        log::error!("Tab with ID {} not found", tab_id);
                        if let Some(c) = _completion_tx.as_mut() {
                            c.set_exit_status(1);
                            c.set_error_message(format!("Tab with id {} not found", tab_id));
                        }
                    }
                }
            },
            ScreenInstruction::RenameTabWithId(tab_id, new_name, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                // Use get_tab_by_id_mut() helper method
                if let Some(tab) = screen.get_tab_by_id_mut(tab_id) {
                    tab.name = clean_string_from_control_and_linebreak(&String::from_utf8_lossy(
                        &new_name,
                    ));
                    screen.log_and_report_session_state()?;
                } else {
                    log::error!("Failed to find tab with ID: {}", tab_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Tab with id {} not found", tab_id));
                    }
                }
            },
            ScreenInstruction::CloseTabWithId(tab_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.get_tab_by_id(tab_id).is_some() {
                    screen.close_tab_by_id(tab_id).non_fatal();
                } else {
                    log::error!("Failed to find tab with ID: {}", tab_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Tab with id {} not found", tab_id));
                    }
                }
            },
            ScreenInstruction::BreakPanesToTabWithId {
                pane_ids,
                tab_id,
                should_change_focus_to_target_tab,
                client_id,
                completion_tx,
            } => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                // Verify tab exists
                if screen.get_tab_by_id(tab_id).is_none() {
                    log::error!("Tab with ID {} not found", tab_id);
                    // Don't set affected_tab_id, it will remain None to signal failure
                } else {
                    // break_multiple_panes_to_tab_with_index uses tab ID
                    screen.break_multiple_panes_to_tab_with_index(
                        pane_ids,
                        tab_id,
                        should_change_focus_to_target_tab,
                        client_id,
                    )?;
                    // Set affected tab ID (tab_id is the ID here)
                    completion_tx
                        .as_mut()
                        .map(|c| c.set_affected_tab_id(tab_id));
                    let pane_group = screen.get_client_pane_group(&client_id);
                    if !pane_group.is_empty() {
                        let _ = screen.bus.senders.send_to_background_jobs(
                            BackgroundJob::HighlightPanesWithMessage(
                                pane_group.iter().copied().collect(),
                                "BROKEN OUT".to_owned(),
                            ),
                        );
                    }
                    screen.clear_pane_group(&client_id);
                }
            },
            ScreenInstruction::RequestPluginPermissions(plugin_id, plugin_permission) => {
                let all_tabs = screen.get_tabs_mut();
                let found = all_tabs.values_mut().any(|tab| {
                    if tab.has_plugin(plugin_id) {
                        tab.request_plugin_permissions(plugin_id, Some(plugin_permission.clone()));
                        true
                    } else {
                        false
                    }
                });

                if found {
                    screen.report_popup_state_for_plugin(plugin_id);
                } else {
                    log::error!("PluginId '{}' not found - caching request", plugin_id);
                    pending_events_waiting_for_client.push(
                        ScreenInstruction::RequestPluginPermissions(plugin_id, plugin_permission),
                    );
                }
            },
            ScreenInstruction::BreakPane(default_shell, client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let default_layout = screen.default_layout.clone();
                let result = screen.break_pane(default_shell, default_layout, client_id);
                screen.handle_break_pane_result(result, &mut completion_tx);
            },
            ScreenInstruction::BreakPaneRight(client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let result = screen.break_pane_to_new_tab(Direction::Right, client_id);
                screen.handle_break_pane_result(result, &mut completion_tx);
            },
            ScreenInstruction::BreakPaneLeft(client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let result = screen.break_pane_to_new_tab(Direction::Left, client_id);
                screen.handle_break_pane_result(result, &mut completion_tx);
            },
            ScreenInstruction::UpdateSessionInfos(
                new_session_infos,
                resurrectable_sessions,
                requesting_plugin,
            ) => {
                screen.update_session_infos(
                    new_session_infos,
                    resurrectable_sessions,
                    requesting_plugin,
                )?;
            },
            ScreenInstruction::UpdateAvailableLayouts(layouts, errors) => {
                screen.update_available_layouts(layouts, errors);
            },
            ScreenInstruction::ReplacePane(
                new_pane_id,
                hold_for_command,
                pane_title,
                invoked_with,
                close_replaced_pane,
                client_id_tab_index_or_pane_id,
                completion_tx,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                completion_tx
                    .as_mut()
                    .map(|c| c.set_affected_pane_id(new_pane_id));
                screen.replace_pane(
                    new_pane_id,
                    hold_for_command,
                    invoked_with,
                    pane_title,
                    close_replaced_pane,
                    client_id_tab_index_or_pane_id,
                )?;
                screen.finish_pane_creation(
                    new_pane_id,
                    &mut completion_tx,
                    &mut pending_events_waiting_for_pane,
                );
                drop(completion_tx);

                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::SerializeLayoutForResurrection(coalesce) => {
                // Clear before doing the work so a tick arriving during
                // this pass queues a genuinely-new pending pass rather
                // than being dropped while we serialize.
                coalesce.store(false, std::sync::atomic::Ordering::SeqCst);
                if screen.session_serialization {
                    let finished = screen.dump_layout_to_hd()?;
                    if !finished {
                        screen.bus.senders.send_to_screen(
                            ScreenInstruction::SerializeLayoutForResurrection(coalesce),
                        )?;
                    }
                }
            },
            ScreenInstruction::SaveSession(client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                screen.handle_save_session(client_id, completion_tx.take())?;
            },
            ScreenInstruction::RenameSession(name, client_id, completion) => {
                screen.begin_session_rename(name, client_id, false, completion)?;
            },
            ScreenInstruction::CommitSessionRename(commit) => {
                screen.commit_session_rename(*commit)?;
            },
            ScreenInstruction::UpdateSessionNameDraft(input, client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.update_session_name_draft(input, client_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::UndoRenameSession(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.undo_session_rename(client_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::Reconfigure {
                client_id,
                keybinds,
                default_mode,
                theme,
                host_theme_dark,
                host_theme_light,
                explicit_theme_hue,
                simplified_ui,
                default_shell,
                pane_frame_style,
                copy_to_clipboard,
                copy_command,
                copy_on_select,
                auto_layout,
                rounded_corners,
                hide_session_name,
                border_style,
                floating_border_style,
                stacked_resize,
                stacked_pane_list,
                default_editor,
                advanced_mouse_actions,
                mouse_scroll_resize,
                scroll_mode_sync,
                mouse_hover_effects,
                mouse_hover_tips,
                visual_bell,
                focus_follows_mouse,
                mouse_click_through,
                context_menu_enabled,
                osc133_command_selection,
                word_separators,
                host_notification_protocol,
                nested_session_handling,
                dangerously_enable_paste_buffer_read,
            } => {
                screen.update_context_menu_enabled(context_menu_enabled);
                screen.host_theme_dark_styling = host_theme_dark;
                screen.host_theme_light_styling = host_theme_light;
                screen
                    .reconfigure(
                        keybinds,
                        default_mode,
                        theme,
                        simplified_ui,
                        default_shell,
                        pane_frame_style,
                        copy_command,
                        copy_to_clipboard,
                        copy_on_select,
                        auto_layout,
                        rounded_corners,
                        hide_session_name,
                        border_style,
                        floating_border_style,
                        stacked_resize,
                        stacked_pane_list,
                        default_editor,
                        advanced_mouse_actions,
                        mouse_scroll_resize,
                        scroll_mode_sync,
                        mouse_hover_effects,
                        mouse_hover_tips,
                        visual_bell,
                        focus_follows_mouse,
                        mouse_click_through,
                        osc133_command_selection,
                        word_separators,
                        host_notification_protocol,
                        nested_session_handling,
                        dangerously_enable_paste_buffer_read,
                        client_id,
                    )
                    .non_fatal();
                if explicit_theme_hue != screen.configured_explicit_theme_hue {
                    screen
                        .apply_configured_explicit_theme_hue(explicit_theme_hue)
                        .non_fatal();
                } else {
                    screen.reapply_effective_theme_mode().non_fatal();
                }
                screen.resolve_default_theme_mode().non_fatal();
            },
            ScreenInstruction::RerunCommandPane(terminal_pane_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                screen.rerun_command_pane_with_id(terminal_pane_id, completion_tx.take())
            },
            ScreenInstruction::ResizePaneWithId(resize, pane_id) => {
                screen.resize_pane_with_id(resize, pane_id)
            },
            ScreenInstruction::EditScrollbackForPaneWithId(pane_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        found = true;
                        tab.edit_scrollback_for_pane_with_id(pane_id, completion_tx.take())
                            .non_fatal();
                        break;
                    }
                }
                if !found {
                    mark_action_as_failed(
                        &mut completion_tx,
                        &format!("Pane with id {:?} not found", pane_id),
                    );
                }
                screen.render(None)?;
            },
            ScreenInstruction::WriteToPaneId(bytes, pane_id, client_id, completion) => {
                // This completion reports admission of the write request, not
                // the pty writer's eventual write. An empty owner is a
                // finished admission; a missing target or rejected admission
                // must record a failure.
                let mut completion = crate::route::RecordedCompletion::new(completion);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        found = true;
                        if tab.is_pane_requesting_permissions(pane_id) {
                            mark_action_as_failed(
                                &mut completion,
                                &format!(
                                    "Failed to write to pane with id {pane_id:?}: the pane is requesting permissions"
                                ),
                            );
                            break;
                        }
                        tab.scroll_to_bottom_by_pane_id(pane_id).non_fatal();
                        if let Err(error) =
                            tab.write_to_pane_id(&None, bytes, false, pane_id, client_id, None)
                        {
                            mark_action_as_failed(&mut completion, &format!("{error:#}"));
                            Err::<(), _>(error).non_fatal();
                        }
                        break;
                    }
                }
                if !found {
                    mark_action_as_failed(
                        &mut completion,
                        &format!("Failed to write to pane with id {pane_id:?}: pane not found"),
                    );
                }
                screen.render(None)?;
            },
            ScreenInstruction::Paste(bytes, pane_id, client_id, from_cli, _completion) => {
                let mut _completion = crate::route::RecordedCompletion::new(_completion);
                screen.record_client_input(client_id);
                match pane_id {
                    Some(pane_id) => {
                        let all_tabs = screen.get_tabs_mut();
                        let mut found = false;
                        for tab in all_tabs.values_mut() {
                            if tab.has_pane_with_pid(&pane_id) {
                                found = true;
                                if let Some(reason) = tab.paste_refusal(pane_id, Some(client_id)) {
                                    mark_action_as_failed(
                                        &mut _completion,
                                        &format!(
                                            "Failed to paste into pane with id {pane_id:?}: {reason}"
                                        ),
                                    );
                                    break;
                                }
                                tab.scroll_to_bottom_by_pane_id(pane_id).non_fatal();
                                tab.paste_to_pane_id(bytes, pane_id, _completion.take())
                                    .non_fatal();
                                break;
                            }
                        }
                        if !found {
                            mark_action_as_failed(
                                &mut _completion,
                                &format!(
                                    "Failed to paste into pane with id {pane_id:?}: pane not found"
                                ),
                            );
                        }
                    },
                    None => {
                        let bytes = match screen.route_untargeted_paste(bytes, client_id, from_cli)
                        {
                            Ok(Some(bytes)) => bytes,
                            Ok(None) => {
                                drop(_completion);
                                screen.render(None)?;
                                continue;
                            },
                            Err(error) => {
                                mark_action_as_failed(&mut _completion, &format!("{error:#}"));
                                screen.render(None)?;
                                continue;
                            },
                        };
                        // A paste for the pane scrolls it to the bottom, as typing does.
                        let was_scrolled = screen.active_pane_is_scrolled(client_id);
                        active_tab_and_connected_client_id!(
                            screen,
                            client_id,
                            |tab: &mut Tab, client_id: ClientId| tab
                                .clear_active_terminal_scroll(client_id),
                            ?
                        );
                        screen.sync_scroll_mode_if_scroll_changed(client_id, was_scrolled)?;
                        if screen.write_paste_to_live_view(client_id, bytes.clone()) {
                            drop(_completion);
                            screen.render(None)?;
                            continue;
                        }
                        active_tab_and_connected_client_id!(
                            screen,
                            client_id,
                            |tab: &mut Tab, _client_id: ClientId| {
                                let result = if tab.is_sync_panes_active() {
                                    tab.paste_to_terminals_on_current_tab(
                                        bytes,
                                        client_id,
                                        _completion.take(),
                                    )
                                } else {
                                    tab.paste_to_active_terminal(
                                        bytes,
                                        client_id,
                                        _completion.take(),
                                    )
                                };
                                if let Err(error) = result {
                                    mark_action_as_failed(&mut _completion, &format!("{error:#}"));
                                }
                            }
                        );
                    },
                }
                screen.note_attention_input();
                screen.render(None)?;
            },
            ScreenInstruction::ResetPaneInputModes(pane_id, client_id, _completion) => {
                let mut _completion = crate::route::RecordedCompletion::new(_completion);
                let forward_target = pane_id.or_else(|| screen.get_active_pane_id(&client_id));
                let result = match pane_id {
                    Some(pane_id) => {
                        let all_tabs = screen.get_tabs_mut();
                        let mut result = Err(anyhow!("Pane with id {:?} not found", pane_id));
                        for tab in all_tabs.values_mut() {
                            if tab.has_pane_with_pid(&pane_id) {
                                result = tab.reset_input_modes_by_pane_id(pane_id);
                                break;
                            }
                        }
                        result
                    },
                    None => {
                        screen.release_live_view_if_unreachable(client_id);
                        let mut result = Err(anyhow!("No active pane found"));
                        active_tab_and_connected_client_id!(
                            screen,
                            client_id,
                            |tab: &mut Tab, client_id: ClientId| {
                                result = tab.reset_input_modes_for_active_terminal(client_id);
                            }
                        );
                        result
                    },
                };
                if let Some(target) = forward_target {
                    screen.settle_forward_for_pane(target);
                }
                if let Err(error) = result {
                    mark_action_as_failed(&mut _completion, &format!("{error:#}"));
                }
                screen.render(None)?;
            },
            ScreenInstruction::SetPaneColor(pane_id, fg, bg, _completion) => {
                let mut _completion = crate::route::RecordedCompletion::new(_completion);
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.set_pane_color(pane_id, fg, bg).non_fatal();
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::WriteKeyToPaneId(
                key_with_modifier,
                bytes,
                is_kitty,
                pane_id,
                client_id,
                _completion,
            ) => {
                let mut _completion = crate::route::RecordedCompletion::new(_completion);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        found = true;
                        if tab.is_pane_requesting_permissions(pane_id) {
                            mark_action_as_failed(
                                &mut _completion,
                                &format!(
                                    "Failed to write a key to pane with id {pane_id:?}: the pane is requesting permissions"
                                ),
                            );
                            break;
                        }
                        tab.scroll_to_bottom_by_pane_id(pane_id).non_fatal();
                        if let Err(error) = tab.write_to_pane_id(
                            &key_with_modifier,
                            bytes,
                            is_kitty,
                            pane_id,
                            client_id,
                            None, // completion handled by instruction
                        ) {
                            mark_action_as_failed(&mut _completion, &format!("{error:#}"));
                            Err::<(), _>(error).non_fatal();
                        }
                        break;
                    }
                }
                if !found {
                    mark_action_as_failed(
                        &mut _completion,
                        &format!(
                            "Failed to write a key to pane with id {pane_id:?}: pane not found"
                        ),
                    );
                }
                screen.render(None)?;
            },
            ScreenInstruction::CopyTextToClipboard(text, plugin_id) => {
                let plugin_pane_id = PaneId::Plugin(plugin_id);
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&plugin_pane_id) {
                        tab.copy_text_to_clipboard(&text)
                            .with_context(|| {
                                format!(
                                    "failed to copy text to clipboard from plugin {}",
                                    plugin_id
                                )
                            })
                            .non_fatal();
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::MovePaneWithPaneId(pane_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.move_pane(pane_id);
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::MovePaneWithPaneIdInDirection(pane_id, direction) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        match direction {
                            Direction::Down => tab.move_pane_down(pane_id),
                            Direction::Up => tab.move_pane_up(pane_id),
                            Direction::Left => tab.move_pane_left(pane_id),
                            Direction::Right => tab.move_pane_right(pane_id),
                        }
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::ClearScreenForPaneId(pane_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.clear_screen_for_pane_id(pane_id);
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::ScrollUpInPaneId(client_id, pane_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        if let PaneId::Terminal(terminal_pane_id) = pane_id {
                            tab.scroll_terminal_up(terminal_pane_id)?;
                        } else {
                            tab.scroll_up_by_pane_id(pane_id, client_id);
                        }
                        break;
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::ScrollDownInPaneId(client_id, pane_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        if let PaneId::Terminal(terminal_pane_id) = pane_id {
                            tab.scroll_terminal_down(terminal_pane_id)?;
                        } else {
                            tab.scroll_down_by_pane_id(pane_id, client_id).non_fatal();
                        }
                        break;
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::ScrollToTopInPaneId(pane_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        if let PaneId::Terminal(terminal_pane_id) = pane_id {
                            tab.scroll_terminal_to_top(terminal_pane_id);
                        } else {
                            // this is because to do this with plugins, we need the client_id -
                            // which we do not have (yet?) in this context...
                            log::error!(
                                "Currently only terminal panes are supported for scrolling to top"
                            );
                        }
                        break;
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::ScrollToBottomInPaneId(pane_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        if let PaneId::Terminal(terminal_pane_id) = pane_id {
                            tab.scroll_terminal_to_bottom(terminal_pane_id);
                        } else {
                            // this is because to do this with plugins, we need the client_id -
                            // which we do not have (yet?) in this context...
                            log::error!("Currently only terminal panes are supported for scrolling to bottom");
                        }
                        break;
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::PageScrollUpInPaneId(client_id, pane_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        if let PaneId::Terminal(terminal_pane_id) = pane_id {
                            tab.scroll_terminal_page_up(terminal_pane_id);
                        } else {
                            tab.page_scroll_up_by_pane_id(pane_id, client_id);
                        }
                        break;
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::PageScrollDownInPaneId(client_id, pane_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        if let PaneId::Terminal(terminal_pane_id) = pane_id {
                            tab.scroll_terminal_page_down(terminal_pane_id);
                        } else {
                            tab.page_scroll_down_by_pane_id(pane_id, client_id)
                                .non_fatal();
                        }
                        break;
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::TogglePaneIdFullscreen(pane_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.toggle_pane_fullscreen(pane_id);
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::SetMobileRenderPreferences {
                client_id,
                single_pane,
                fit,
            } => {
                screen.set_mobile_render_preferences(client_id, single_pane, fit)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::TogglePaneEmbedOrEjectForPaneId(pane_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.toggle_pane_embed_or_floating_for_pane_id(pane_id, None)
                            .non_fatal();
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::MovePaneBetweenLayersForPaneId(pane_id, client_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.move_pane_between_layers(pane_id, client_id).non_fatal();
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::CloseTabWithIndex(tab_index) => {
                // tab_index here means display position (0-based) per API convention
                // Must map to stable ID for close_tab_by_id()

                if let Some(tab_id) = screen.get_tab_id_at_position(tab_index) {
                    screen.close_tab_by_id(tab_id).non_fatal();
                } else {
                    log::error!("Failed to find tab at position: {}", tab_index);
                }
            },
            ScreenInstruction::BreakPanesToNewTab {
                pane_ids,
                default_shell,
                should_change_focus_to_new_tab,
                new_tab_name,
                client_id,
                completion_tx,
            } => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                match screen.break_multiple_panes_to_new_tab(
                    pane_ids,
                    default_shell,
                    should_change_focus_to_new_tab,
                    new_tab_name,
                    client_id,
                ) {
                    Ok(tab_id) => {
                        completion_tx
                            .as_mut()
                            .map(|c| c.set_affected_tab_id(tab_id));
                    },
                    Err(e) => {
                        let error_message = format!("Failed to break panes to a new tab: {}", e);
                        Err::<(), _>(e).non_fatal();
                        if let Some(completion_tx) = completion_tx.as_mut() {
                            completion_tx.set_exit_status(1);
                            completion_tx.set_error_message(error_message);
                        }
                    },
                }
                // TODO: is this a race?
                let pane_group = screen.get_client_pane_group(&client_id);
                if !pane_group.is_empty() {
                    let _ = screen.bus.senders.send_to_background_jobs(
                        BackgroundJob::HighlightPanesWithMessage(
                            pane_group.iter().copied().collect(),
                            "BROKEN OUT".to_owned(),
                        ),
                    );
                }
                screen.clear_pane_group(&client_id);
            },
            ScreenInstruction::BreakPanesToTabWithIndex {
                pane_ids,
                tab_index,
                should_change_focus_to_new_tab,
                client_id,
                completion_tx,
            } => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                // tab_index is the target tab ID
                screen.break_multiple_panes_to_tab_with_index(
                    pane_ids,
                    tab_index,
                    should_change_focus_to_new_tab,
                    client_id,
                )?;
                // Set affected tab ID (tab_index is the ID here)
                completion_tx
                    .as_mut()
                    .map(|c| c.set_affected_tab_id(tab_index));
                let pane_group = screen.get_client_pane_group(&client_id);
                if !pane_group.is_empty() {
                    let _ = screen.bus.senders.send_to_background_jobs(
                        BackgroundJob::HighlightPanesWithMessage(
                            pane_group.iter().copied().collect(),
                            "BROKEN OUT".to_owned(),
                        ),
                    );
                }
                screen.clear_pane_group(&client_id);
            },
            ScreenInstruction::TogglePanePinned(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.toggle_pane_pinned(client_id);
            },
            ScreenInstruction::SetFloatingPanePinned(pane_id, should_be_pinned) => {
                screen.set_floating_pane_pinned(pane_id, should_be_pinned);
            },
            ScreenInstruction::StackPanes(
                pane_ids_to_stack,
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if let Some(last_pane_id) = screen.stack_panes(pane_ids_to_stack) {
                    let _ = screen.focus_pane_with_id(last_pane_id, false, false, client_id);
                    let _ = screen.render(None);
                    let pane_group = screen.get_client_pane_group(&client_id);
                    if !pane_group.is_empty() {
                        let _ = screen.bus.senders.send_to_background_jobs(
                            BackgroundJob::HighlightPanesWithMessage(
                                pane_group.iter().copied().collect(),
                                "STACKED".to_owned(),
                            ),
                        );
                    }
                    screen.clear_pane_group(&client_id);
                }
            },
            ScreenInstruction::ChangeFloatingPanesCoordinates(
                pane_ids_and_coordinates,
                float_tiled_panes,
                completion_tx,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let failed_pane_ids = screen
                    .change_floating_panes_coordinates(pane_ids_and_coordinates, float_tiled_panes);
                if !failed_pane_ids.is_empty() {
                    if let Some(completion_tx) = completion_tx.as_mut() {
                        completion_tx.set_exit_status(1);
                        completion_tx.set_error_message(format!(
                            "Failed to change the coordinates of panes: {:?}",
                            failed_pane_ids
                        ));
                    }
                }
                drop(completion_tx);
                let _ = screen.render(None);
                screen.log_and_report_session_state().non_fatal();
            },
            ScreenInstruction::TogglePaneBorderless(pane_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.toggle_pane_borderless(pane_id);
                let _ = screen.render(None);
            },
            ScreenInstruction::SetPaneBorderless(pane_id, borderless, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.set_pane_borderless(pane_id, borderless);
                let _ = screen.render(None);
            },
            ScreenInstruction::SetPaneBorderStyle(pane_id, border_style, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if !screen.set_pane_border_style(pane_id, border_style) {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                let _ = screen.render(None);
            },
            ScreenInstruction::GroupAndUngroupPanes(
                pane_ids_to_group,
                pane_ids_to_ungroup,
                for_all_clients,
                client_id,
            ) => {
                screen.group_and_ungroup_panes(
                    pane_ids_to_group,
                    pane_ids_to_ungroup,
                    for_all_clients,
                    client_id,
                );
                let _ = screen.log_and_report_session_state();
            },
            ScreenInstruction::TogglePaneInGroup(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.toggle_pane_in_group(client_id).non_fatal();
            },
            ScreenInstruction::ToggleGroupMarking(
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything
                                // waiting for it
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.toggle_group_marking(client_id).non_fatal();
            },
            ScreenInstruction::SessionSharingStatusChange(web_sharing) => {
                if web_sharing {
                    screen.web_sharing = WebSharing::On;
                } else {
                    screen.web_sharing = WebSharing::Off;
                }

                for tab in screen.tabs.values_mut() {
                    tab.update_web_sharing(screen.web_sharing);
                }
                let _ = screen.log_and_report_session_state();
                let _ = screen.render(None);
            },
            ScreenInstruction::HighlightAndUnhighlightPanes(
                pane_ids_to_highlight,
                pane_ids_to_unhighlight,
                client_id,
            ) => {
                {
                    let all_tabs = screen.get_tabs_mut();
                    for pane_id in pane_ids_to_highlight {
                        for tab in all_tabs.values_mut() {
                            if tab.has_pane_with_pid(&pane_id) {
                                tab.add_highlight_pane_frame_color_override(
                                    pane_id,
                                    None,
                                    Some(client_id),
                                );
                            }
                        }
                    }
                    for pane_id in pane_ids_to_unhighlight {
                        for tab in all_tabs.values_mut() {
                            if tab.has_pane_with_pid(&pane_id) {
                                tab.clear_pane_frame_color_override(pane_id, Some(client_id));
                            }
                        }
                    }
                    screen.render(None)?;
                }
                let _ = screen.log_and_report_session_state();
            },
            ScreenInstruction::FloatMultiplePanes(pane_ids_to_float, client_id) => {
                {
                    let all_tabs = screen.get_tabs_mut();
                    let mut ejected_panes_in_group = vec![];
                    for pane_id in pane_ids_to_float {
                        for tab in all_tabs.values_mut() {
                            if tab.has_pane_with_pid(&pane_id) {
                                if !tab.pane_id_is_floating(&pane_id) {
                                    ejected_panes_in_group.push(pane_id);
                                    tab.toggle_pane_embed_or_floating_for_pane_id(
                                        pane_id,
                                        Some(client_id),
                                    )
                                    .non_fatal();
                                }
                                tab.show_floating_panes();
                            }
                        }
                    }
                    screen.render(None)?;
                    if !ejected_panes_in_group.is_empty() {
                        let _ = screen.bus.senders.send_to_background_jobs(
                            BackgroundJob::HighlightPanesWithMessage(
                                ejected_panes_in_group,
                                "EJECTED".to_owned(),
                            ),
                        );
                    }
                }
                let _ = screen.log_and_report_session_state();
            },
            ScreenInstruction::EmbedMultiplePanes(pane_ids_to_float, client_id) => {
                {
                    let all_tabs = screen.get_tabs_mut();
                    let mut embedded_panes_in_group = vec![];
                    for pane_id in pane_ids_to_float {
                        for tab in all_tabs.values_mut() {
                            if tab.has_pane_with_pid(&pane_id) {
                                if tab.pane_id_is_floating(&pane_id) {
                                    embedded_panes_in_group.push(pane_id);
                                    tab.toggle_pane_embed_or_floating_for_pane_id(
                                        pane_id,
                                        Some(client_id),
                                    )
                                    .non_fatal();
                                }
                                tab.hide_floating_panes();
                            }
                        }
                    }
                    screen.render(None)?;
                    if !embedded_panes_in_group.is_empty() {
                        let _ = screen.bus.senders.send_to_background_jobs(
                            BackgroundJob::HighlightPanesWithMessage(
                                embedded_panes_in_group,
                                "EMBEDDED".to_owned(),
                            ),
                        );
                    }
                }
                let _ = screen.log_and_report_session_state();
            },
            ScreenInstruction::InterceptKeyPresses(plugin_id, client_id) => {
                keybind_intercepts.intercept(client_id, plugin_id);
            },
            ScreenInstruction::TogglePaneIdInGroup(pane_id, client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.toggle_pane_id_in_group(pane_id, &client_id);
                screen.log_and_report_session_state().non_fatal();
                screen.render(None)?;
            },
            ScreenInstruction::StartRenamePaneWithPaneId(pane_id, client_id) => {
                screen.start_rename_pane_with_pane_id(pane_id, client_id);
                screen.render(None)?;
            },
            ScreenInstruction::StartRenameTabWithTabId(tab_id, client_id) => {
                screen.start_rename_tab_with_tab_id(tab_id, client_id);
                screen.render(None)?;
            },
            ScreenInstruction::OpenContextMenuFromPlugin {
                plugin_id,
                client_id,
                target,
                line,
                column,
            } => {
                screen.open_context_menu_from_plugin(plugin_id, client_id, target, line, column);
            },
            ScreenInstruction::OpenSessionCard(client_id, away_since_ms) => {
                match away_since_ms {
                    Some(away_since_ms) => {
                        screen
                            .pending_session_card_away_since
                            .insert(client_id, away_since_ms);
                    },
                    None => {
                        screen.pending_session_card_away_since.remove(&client_id);
                    },
                }
                screen.open_session_card(client_id);
            },
            ScreenInstruction::TerminalInputSubmitted(client_id) => {
                screen.terminal_input_submitted(client_id);
            },
            ScreenInstruction::TerminalEscapePressed(client_id) => {
                screen.terminal_escape_pressed(client_id);
            },
            ScreenInstruction::ToggleSessionCard(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.toggle_session_card(client_id);
            },
            ScreenInstruction::WaitForPaneExit(pane_id, waiter) => {
                screen.wait_for_pane_exit(pane_id, waiter);
            },
            ScreenInstruction::SetPopupFocused { plugin_id, focused } => {
                screen.set_popup_focused(plugin_id, focused);
            },
            ScreenInstruction::PopupToFloatingPane {
                plugin_id,
                coordinates,
            } => {
                screen.popup_to_floating_pane(plugin_id, coordinates);
            },
            ScreenInstruction::ShowSwapLayoutNotification(client_id) => {
                screen.show_swap_layout_notification(client_id);
            },
            ScreenInstruction::SetSwapLayoutNotification(enabled) => {
                screen.swap_layout_notification = enabled;
            },
            ScreenInstruction::ToggleBars(bars, client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.toggle_bars(&bars, client_id);
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::HideBars(bars, client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.hide_bars(&bars, client_id);
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ShowBars(_client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.show_bars();
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::HideBarByPaneId(pane_id, client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.hide_bar_by_pane_id(pane_id, client_id);
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::SetHiddenBarsNotification(enabled) => {
                screen.hidden_bars_notification = enabled;
            },
            ScreenInstruction::SetModeHintsWhenBarsHidden(enabled) => {
                screen.mode_hints_when_bars_hidden = enabled;
                screen.update_mode_hints_for_all_clients();
                screen.render(None)?;
            },
            ScreenInstruction::SetGraphemeClusters(enabled) => {
                screen.update_grapheme_clusters(enabled);
            },
            ScreenInstruction::SetOnQuit(on_quit) => {
                screen.on_quit = on_quit;
            },
            ScreenInstruction::GetSessionPreview {
                tab_index,
                pane_id,
                anchor,
                response_channel,
            } => {
                let preview = screen.session_preview(tab_index, pane_id, anchor);
                let _ = response_channel.send(preview);
            },
            ScreenInstruction::GetSessionAttention {
                include_command_text,
                response_channel,
            } => {
                let attention = screen.session_attention();
                let attention = if include_command_text {
                    attention
                } else {
                    attention.without_command_text()
                };
                let _ = response_channel.send(attention);
            },
            ScreenInstruction::GlobalAttentionUpdate(global) => {
                screen.set_global_attention(global);
            },
            ScreenInstruction::ClientSessionHistory {
                client_id,
                history,
                arrival,
                arrived_from,
            } => {
                screen.set_client_session_history(client_id, history, arrival, arrived_from);
            },
            ScreenInstruction::UpdateClientSessionHistory { client_id, history } => {
                screen.update_client_session_history(client_id, history);
            },
            ScreenInstruction::GoToNextAttention(client_id, completion) => {
                let mut completion = crate::route::RecordedCompletion::new(completion);
                if !screen.go_to_next_attention(client_id) {
                    completion.as_mut().map(|c| {
                        c.set_error_message("Nothing needs attention".to_owned());
                        c.set_exit_status(2)
                    });
                }
            },
            ScreenInstruction::MarkPaneSeen {
                session,
                pane_id,
                client_id,
                completion,
            } => {
                let mut completion = crate::route::RecordedCompletion::new(completion);
                if !screen.mark_pane_seen(session, pane_id, client_id) {
                    completion.as_mut().map(|c| {
                        c.set_error_message("Pane not found".to_owned());
                        c.set_exit_status(2)
                    });
                }
            },
            ScreenInstruction::MarkAllSeen {
                session,
                this_session,
                completion: _completion,
            } => {
                let mut _completion = crate::route::RecordedCompletion::new(_completion);
                screen.mark_all_seen(session, this_session);
            },
            ScreenInstruction::SessionPaneCommand {
                session_name,
                command,
                client_id,
                completion,
            } => {
                let mut completion = crate::route::RecordedCompletion::new(completion);
                if !screen.session_pane_command(session_name, command, client_id) {
                    completion.as_mut().map(|c| {
                        c.set_error_message("Pane not found".to_owned());
                        c.set_exit_status(2)
                    });
                }
            },
            ScreenInstruction::OpenPluginPopup {
                requesting_plugin_id,
                client_id,
                run_plugin_or_alias,
                line,
                column,
                width,
                height,
                options,
            } => {
                screen.open_plugin_popup_for_plugin(
                    requesting_plugin_id,
                    client_id,
                    run_plugin_or_alias,
                    line,
                    column,
                    width,
                    height,
                    options,
                );
            },
            ScreenInstruction::AddPopup {
                plugin_id,
                client_id,
                tab_id,
                run_plugin_or_alias,
                placement,
                behavior,
                width,
                height,
                anchor_pane,
            } => {
                screen.add_popup(
                    plugin_id,
                    client_id,
                    tab_id,
                    run_plugin_or_alias,
                    placement,
                    behavior,
                    width,
                    height,
                    anchor_pane,
                )?;
                if let Some(loading_indication) = plugin_loading_message_cache.remove(&plugin_id) {
                    screen.update_plugin_loading_stage(plugin_id, loading_indication);
                    screen.render(None)?;
                }
            },
            ScreenInstruction::OpenPipePopup {
                pipe_id,
                run_plugin_or_alias,
                caller_pane_id,
                placement,
                focused,
                capture_all_keys,
                outside_click,
            } => {
                screen.open_pipe_popup(
                    pipe_id,
                    run_plugin_or_alias,
                    caller_pane_id,
                    placement,
                    focused,
                    capture_all_keys,
                    outside_click,
                );
            },
            ScreenInstruction::OpenPromptPopup {
                caller,
                owner_client_id,
                caller_pane_id,
                run_plugin_or_alias,
                placement,
                focused,
                capture_all_keys,
                outside_click,
            } => {
                screen.open_prompt_popup(
                    caller,
                    owner_client_id,
                    caller_pane_id,
                    run_plugin_or_alias,
                    placement,
                    focused,
                    capture_all_keys,
                    outside_click,
                );
            },
            ScreenInstruction::CloseTopPopup(client_id) => {
                if screen.close_top_popup_for_client(client_id) {
                    screen.render(None)?;
                }
            },
            ScreenInstruction::ScrollPopup(client_id, scroll) => {
                screen.scroll_popup(client_id, scroll);
            },
            ScreenInstruction::DismissInfoPopups(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if screen.dismiss_info_popups(client_id) {
                    screen.render(None)?;
                }
            },
            ScreenInstruction::OpenContextMenu(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.open_context_menu_for_focused_pane(client_id);
            },
            ScreenInstruction::SetPopupSize {
                plugin_id,
                width,
                height,
            } => {
                screen.set_popup_size(plugin_id, width, height)?;
            },
            ScreenInstruction::RevealPopup(plugin_id) => {
                screen.reveal_popup(plugin_id)?;
            },
            ScreenInstruction::UpdateContextMenuConfig(client_id, context_menu_config) => {
                screen.update_context_menu_config(client_id, context_menu_config);
            },
            ScreenInstruction::UpdateMousebinds(client_id, mousebinds) => {
                screen.client_mousebinds.insert(client_id, mousebinds);
            },
            ScreenInstruction::GetContextMenuItemActions {
                plugin_id,
                client_id,
                index,
                response_channel,
            } => {
                let actions = screen.context_menu_item_actions(plugin_id, client_id, index);
                let _ = response_channel.send(actions);
            },
            ScreenInstruction::ClearKeyPressesIntercepts(plugin_id, client_id) => {
                keybind_intercepts.release(plugin_id, client_id);
            },
            ScreenInstruction::ReplacePaneWithExistingPane(
                old_pane_id,
                new_pane_id,
                suppress_replaced_pane,
                completion_tx,
            ) => screen.replace_pane_with_existing_pane(
                old_pane_id,
                new_pane_id,
                suppress_replaced_pane,
                completion_tx,
            ),
            ScreenInstruction::AddWatcherClient(client_id, size) => {
                screen
                    .add_watcher_client(client_id)
                    .context("failed to add watcher client")?;
                screen.set_watcher_size(client_id, size);
                screen.render(None)?;
            },
            ScreenInstruction::RemoveWatcherClient(client_id) => {
                screen.remove_watcher_client(client_id);
            },
            ScreenInstruction::SetFollowedClient(client_id) => {
                screen
                    .set_followed_client(client_id)
                    .context("failed to set followed client")?;
            },
            ScreenInstruction::WatcherTerminalResize(client_id, size) => {
                screen.set_watcher_size(client_id, size);
                screen.render(None)?;
            },
            ScreenInstruction::ClearMouseHelpText(client_id) => {
                if let Ok(tab) = screen.get_active_tab_mut(client_id) {
                    tab.clear_mouse_help_text(client_id);
                    screen.render(None)?;
                }
            },
            ScreenInstruction::SetPluginRegexHighlights {
                pane_id,
                plugin_id,
                highlights,
            } => {
                let style = screen.style.clone();
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.set_plugin_regex_highlights_for_pane(
                            pane_id, plugin_id, highlights, &style,
                        );
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::ClearPluginHighlights { pane_id, plugin_id } => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.clear_plugin_highlights_for_pane(pane_id, plugin_id);
                        break;
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::ClearAllPluginHighlights(plugin_id) => {
                let all_tabs = screen.get_tabs_mut();
                for tab in all_tabs.values_mut() {
                    tab.clear_all_plugin_highlights(plugin_id);
                }
                screen.render(None)?;
            },
            ScreenInstruction::DesktopNotificationResponse(raw_bytes, client_id) => {
                if let Some(response) = denormalize_notification_response(&raw_bytes) {
                    let pane_id = PaneId::Terminal(response.terminal_id);
                    if response.forward_to_pane {
                        let all_tabs = screen.get_tabs_mut();
                        for tab in all_tabs.values_mut() {
                            if tab.has_pane_with_pid(&pane_id) {
                                tab.write_to_pane_id(
                                    &None,
                                    response.bytes,
                                    false,
                                    pane_id,
                                    None,
                                    None,
                                )
                                .non_fatal();
                                break;
                            }
                        }
                    }
                    if response.focus_pane {
                        screen
                            .focus_pane_with_id(pane_id, false, false, client_id)
                            .non_fatal();
                    }
                    screen.render(None)?;
                    screen.log_and_report_session_state()?;
                }
            },
            ScreenInstruction::SubscribeToPaneRenders {
                client_id,
                pane_ids,
                scrollback,
                ansi,
            } => {
                screen.subscribe_to_pane_renders(client_id, pane_ids, scrollback, ansi);
            },
            ScreenInstruction::NotifyPaneClosedToSubscribers { pane_id } => {
                screen.notify_pane_closed_to_subscribers(pane_id);
            },
            ScreenInstruction::MirrorAttach {
                subscriber_id,
                attach,
                outbox,
            } => {
                screen.mirror_attach(subscriber_id, attach, outbox);
            },
            ScreenInstruction::MirrorInput {
                subscriber_id,
                input,
            } => {
                screen.mirror_input(subscriber_id, input);
            },
            ScreenInstruction::MirrorResize {
                subscriber_id,
                size,
                focused,
                resize_allowed,
            } => {
                screen.mirror_resize(subscriber_id, size, focused, resize_allowed);
            },
            ScreenInstruction::MirrorFrameAck { subscriber_id, seq } => {
                screen.mirror_frame_ack(subscriber_id, seq);
            },
            ScreenInstruction::MirrorDetach { subscriber_id } => {
                screen.mirror_detach(subscriber_id);
            },
            ScreenInstruction::MirrorPark { subscriber_id } => {
                screen.mirror_park(subscriber_id);
            },
            ScreenInstruction::MirrorUnpark {
                subscriber_id,
                resize_allowed,
            } => {
                screen.mirror_unpark(subscriber_id, resize_allowed);
            },
            ScreenInstruction::ToggleMirrorResize(client_id, completion) => {
                let mut completion = crate::route::RecordedCompletion::new(completion);
                screen.toggle_live_view_resize(client_id, completion.take());
            },
            ScreenInstruction::SetMirrorResizesSourcePane(resizes_source_pane) => {
                screen.set_mirror_resizes_source_pane(resizes_source_pane);
            },
            ScreenInstruction::MirrorTick => {
                screen.mirror_tick();
            },
            ScreenInstruction::MirrorTransportEvent {
                view_id,
                generation,
                event,
            } => {
                screen.handle_live_view_transport_event(view_id, generation, event);
            },
            ScreenInstruction::SetLiveView {
                plugin_pane_id,
                client_id,
                view,
            } => {
                screen.set_live_view(plugin_pane_id, client_id, view);
            },
            ScreenInstruction::SetLiveViewInput {
                plugin_pane_id,
                client_id,
                capture,
            } => {
                screen.set_live_view_input(plugin_pane_id, client_id, capture);
            },
            ScreenInstruction::ClearLiveViewsOfPlugin(plugin_pane_id) => {
                screen.clear_live_views_of_plugin(plugin_pane_id);
            },
            ScreenInstruction::ReleaseLiveViewInputWithKey(client_id) => {
                screen.release_live_view_input(client_id, zellij_utils::data::LiveViewRelease::Key);
            },
            ScreenInstruction::ReportLiveViewCaptureChange => {
                screen.after_live_view_capture_change();
            },
            ScreenInstruction::SetLiveViewReleaseKey(release_key) => {
                screen.set_live_view_release_key(release_key);
            },
            ScreenInstruction::UpdateBackgroundPluginSubscriptions(
                plugin_id,
                client_id,
                subscriptions,
            ) => {
                if subscriptions.is_empty() {
                    screen
                        .background_plugin_subscriptions
                        .remove(&(plugin_id, client_id));
                } else {
                    let wants_mode_update = subscriptions.contains(&EventType::ModeUpdate);
                    screen
                        .background_plugin_subscriptions
                        .entry((plugin_id, client_id))
                        .or_default()
                        .extend(subscriptions);
                    screen.report_pane_and_tab_state_to_plugin(plugin_id, client_id)?;
                    if wants_mode_update {
                        screen.report_mode_info_to_plugin(plugin_id, client_id)?;
                    }
                }
            },
            ScreenInstruction::ReportModeInfoToPlugin(plugin_id, client_id) => {
                screen.report_mode_info_to_plugin(plugin_id, client_id)?;
            },
            ScreenInstruction::ClearHintTextCache => {
                for tab in screen.tabs.values_mut() {
                    tab.clear_hint_text_cache();
                }
                screen.render(None)?;
            },
            ScreenInstruction::BroadcastModeUpdate(mode_info, target_client_id) => {
                screen.broadcast_mode_update(mode_info, target_client_id)?;
            },
            // Pane-targeting CLI handlers
            ScreenInstruction::ScrollUpWithPaneId(client_id, pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.scroll_up_by_pane_id(pane_id, client_id);
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::ScrollDownWithPaneId(client_id, pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.scroll_down_by_pane_id(pane_id, client_id).non_fatal();
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::ScrollToTopWithPaneId(pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.scroll_to_top_by_pane_id(pane_id).non_fatal();
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::ScrollToBottomWithPaneId(pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.scroll_to_bottom_by_pane_id(pane_id).non_fatal();
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::PageScrollUpWithPaneId(client_id, pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.page_scroll_up_by_pane_id(pane_id, client_id);
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::PageScrollDownWithPaneId(client_id, pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.page_scroll_down_by_pane_id(pane_id, client_id)
                            .non_fatal();
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::HalfPageScrollUpWithPaneId(
                client_id,
                pane_id,
                mut _completion_tx,
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.half_page_scroll_up_by_pane_id(pane_id, client_id);
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::HalfPageScrollDownWithPaneId(
                client_id,
                pane_id,
                mut _completion_tx,
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.half_page_scroll_down_by_pane_id(pane_id, client_id)
                            .non_fatal();
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.sync_scroll_mode_for_pane_id(pane_id)?;
                screen.render(None)?;
            },
            ScreenInstruction::ResizeWithPaneId(pane_id, strategy, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.resize_by_pane_id(pane_id, strategy);
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::MovePaneWithPaneIdCli(pane_id, direction, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.move_pane_by_pane_id(pane_id, direction);
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::MovePaneBackwardsWithPaneId(pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.move_pane_backwards_by_pane_id(pane_id);
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ClearScreenWithPaneId(pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.clear_screen_by_pane_id(pane_id).non_fatal();
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::EditScrollbackWithPaneId(pane_id, ansi, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        if ansi {
                            tab.edit_scrollback_raw_for_pane_with_id(pane_id, completion_tx.take())
                                .non_fatal();
                        } else {
                            tab.edit_scrollback_for_pane_with_id(pane_id, completion_tx.take())
                                .non_fatal();
                        }
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::ToggleFullscreenWithPaneId(pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.toggle_fullscreen_by_pane_id(pane_id);
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ToggleNoUiFullscreenWithPaneId(pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.toggle_no_ui_fullscreen_by_pane_id(pane_id);
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::TogglePaneEmbedOrFloatingWithPaneId(
                pane_id,
                client_id,
                mut _completion_tx,
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.move_pane_between_layers(pane_id, client_id).non_fatal();
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.log_and_report_session_state()?;
                screen.render(None)?;
            },
            ScreenInstruction::CloseFocusWithPaneId(pane_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.close_pane_by_pane_id(pane_id, completion_tx.take())
                            .non_fatal();
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::RenamePaneWithPaneId(pane_id, name, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.rename_pane_by_pane_id(pane_id, name).non_fatal();
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::UndoRenamePaneWithPaneId(pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.undo_rename_pane_by_pane_id(pane_id);
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::TogglePanePinnedWithPaneId(pane_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let all_tabs = screen.get_tabs_mut();
                let mut found = false;
                for tab in all_tabs.values_mut() {
                    if tab.has_pane_with_pid(&pane_id) {
                        tab.toggle_pane_pinned_by_pane_id(pane_id);
                        found = true;
                        break;
                    }
                }
                if !found {
                    log::error!("Pane with id {:?} not found", pane_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Pane with id {:?} not found", pane_id));
                    }
                }
            },
            // Tab-targeting CLI handlers
            ScreenInstruction::UndoRenameTabWithTabId(tab_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if let Some(tab) = screen.tabs.get_mut(&tab_id) {
                    if tab.name != tab.prev_name {
                        tab.name = tab.prev_name.clone();
                        screen.log_and_report_session_state()?;
                    }
                } else {
                    log::error!("Tab with id {} not found", tab_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Tab with id {} not found", tab_id));
                    }
                }
                screen.render(None)?;
            },
            ScreenInstruction::ToggleActiveSyncTabWithTabId(tab_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if let Some(tab) = screen.tabs.get_mut(&tab_id) {
                    tab.toggle_sync_panes_is_active();
                } else {
                    log::error!("Tab with id {} not found", tab_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Tab with id {} not found", tab_id));
                    }
                }
                screen.log_and_report_session_state()?;
                screen.render(None)?;
            },
            ScreenInstruction::ToggleFloatingPanesWithTabId(
                tab_id,
                default_shell,
                completion_tx,
            ) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if let Some(tab) = screen.tabs.get_mut(&tab_id) {
                    // Pass None as client_id so that if a new floating pane must be spawned,
                    // it targets this tab (via TabIndex) rather than the focused tab of some client.
                    tab.toggle_floating_panes(None, default_shell, completion_tx.take())
                        .non_fatal();
                } else {
                    log::error!("Tab with id {} not found", tab_id);
                    if let Some(c) = completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Tab with id {} not found", tab_id));
                    }
                    drop(completion_tx);
                }
                screen.log_and_report_session_state()?;
                screen.render(None)?;
            },
            ScreenInstruction::PreviousSwapLayoutWithTabId(tab_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if let Some(tab) = screen.tabs.get_mut(&tab_id) {
                    tab.previous_swap_layout().non_fatal();
                } else {
                    log::error!("Tab with id {} not found", tab_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Tab with id {} not found", tab_id));
                    }
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::NextSwapLayoutWithTabId(tab_id, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if let Some(tab) = screen.tabs.get_mut(&tab_id) {
                    tab.next_swap_layout().non_fatal();
                } else {
                    log::error!("Tab with id {} not found", tab_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Tab with id {} not found", tab_id));
                    }
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ApplyTiledSwapLayoutWithTabId(
                tab_id,
                layout_name,
                mut _completion_tx,
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if let Some(tab) = screen.tabs.get_mut(&tab_id) {
                    let applied = tab.apply_tiled_swap_layout(&layout_name)?;
                    if !applied {
                        log::error!("Tiled swap layout not found or incompatible: {layout_name}");
                        if let Some(c) = _completion_tx.as_mut() {
                            c.set_exit_status(1);
                            c.set_error_message(format!(
                                "Tiled swap layout not found or incompatible: {layout_name}"
                            ));
                        }
                    }
                } else {
                    log::error!("Tab with id {} not found", tab_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Tab with id {} not found", tab_id));
                    }
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::ApplyFloatingSwapLayoutWithTabId(
                tab_id,
                layout_name,
                mut _completion_tx,
            ) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if let Some(tab) = screen.tabs.get_mut(&tab_id) {
                    let applied = tab.apply_floating_swap_layout(&layout_name)?;
                    if !applied {
                        log::error!(
                            "Floating swap layout not found or incompatible: {layout_name}"
                        );
                        if let Some(c) = _completion_tx.as_mut() {
                            c.set_exit_status(1);
                            c.set_error_message(format!(
                                "Floating swap layout not found or incompatible: {layout_name}"
                            ));
                        }
                    }
                } else {
                    log::error!("Tab with id {} not found", tab_id);
                    if let Some(c) = _completion_tx.as_mut() {
                        c.set_exit_status(1);
                        c.set_error_message(format!("Tab with id {} not found", tab_id));
                    }
                }
                screen.render(None)?;
                screen.log_and_report_session_state()?;
            },
            ScreenInstruction::MoveTabWithTabId(tab_id, direction, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if pending_tab_ids.is_empty() {
                    let tab_found = screen.move_tab_by_id(tab_id, direction).unwrap_or(true);
                    if !tab_found {
                        mark_action_as_failed(
                            &mut _completion_tx,
                            &format!("Tab with id {} not found", tab_id),
                        );
                    }
                    screen.render(None)?;
                } else {
                    push_pending_tab_event(
                        &mut pending_events_waiting_for_tab,
                        ScreenInstruction::MoveTabWithTabId(
                            tab_id,
                            direction,
                            _completion_tx.take(),
                        ),
                    );
                }
            },
            ScreenInstruction::MoveTabToPosition(tab_id, position, mut _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                if pending_tab_ids.is_empty() {
                    let tab_found = screen.move_tab_to_position(tab_id, position);
                    if !tab_found {
                        mark_action_as_failed(
                            &mut _completion_tx,
                            &format!("Tab with id {} not found", tab_id),
                        );
                    }
                    screen.render(None)?;
                } else {
                    push_pending_tab_event(
                        &mut pending_events_waiting_for_tab,
                        ScreenInstruction::MoveTabToPosition(
                            tab_id,
                            position,
                            _completion_tx.take(),
                        ),
                    );
                }
            },
            ScreenInstruction::SetSoftKeyboard { client_id, on } => {
                if let Some(os_input) = &screen.bus.os_input {
                    let _ = os_input
                        .send_to_client(client_id, ServerToClientMsg::SetSoftKeyboard { on });
                }
            },
            ScreenInstruction::FocusHostSession(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                let payload = nested_session::encode_payload(&NestedSessionMessage::FocusHost {
                    direction: None,
                });
                let _ = screen.bus.senders.send_to_server(
                    ServerInstruction::EmitNestedSessionFrameToClient(client_id, payload),
                );
            },
            ScreenInstruction::FocusGuestSession(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.focus_guest_session(client_id);
            },
            ScreenInstruction::ToggleHostFullscreen(client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.own_fullscreen_requested = !screen.own_fullscreen_requested;
                let fullscreen = screen.own_fullscreen_requested;
                let payload =
                    nested_session::encode_payload(&NestedSessionMessage::ToggleHostFullscreen {
                        fullscreen,
                    });
                let _ = screen.bus.senders.send_to_server(
                    ServerInstruction::EmitNestedSessionFrameToClient(client_id, payload),
                );
            },
            ScreenInstruction::AttentionIdleCheck(pane_id) => {
                screen.attention_idle_check(pane_id.into());
            },
            ScreenInstruction::AttentionForegroundChanged(pane_id, command) => {
                screen.attention_foreground_changed(pane_id.into(), command);
            },
            ScreenInstruction::MutePane(pane_id, client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if !screen.toggle_pane_mute(pane_id, client_id) {
                    completion_tx.as_mut().map(|c| {
                        c.set_error_message("Pane not found".to_owned());
                        c.set_exit_status(2)
                    });
                }
                screen.log_and_report_session_state().non_fatal();
            },
            ScreenInstruction::IgnorePaneOutput(pane_id, client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if !screen.toggle_pane_ignore_output(pane_id, client_id) {
                    completion_tx.as_mut().map(|c| {
                        c.set_error_message("Pane not found".to_owned());
                        c.set_exit_status(2)
                    });
                }
                screen.log_and_report_session_state().non_fatal();
            },
            ScreenInstruction::WatchPane(pane_id, client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if !screen.toggle_pane_watch(pane_id, client_id) {
                    completion_tx.as_mut().map(|c| {
                        c.set_error_message("Pane not found".to_owned());
                        c.set_exit_status(2)
                    });
                }
            },
            ScreenInstruction::MuteTab(tab_id, client_id, completion_tx) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if !screen.toggle_tab_mute(tab_id, client_id) {
                    completion_tx.as_mut().map(|c| {
                        c.set_error_message("Tab not found".to_owned());
                        c.set_exit_status(2)
                    });
                }
                screen.log_and_report_session_state().non_fatal();
            },
            ScreenInstruction::MuteSession(_client_id, _completion_tx) => {
                let mut _completion_tx = crate::route::RecordedCompletion::new(_completion_tx);
                screen.toggle_session_mute();
                screen.log_and_report_session_state().non_fatal();
            },
            ScreenInstruction::AttentionCommandPaneStarted(pane_id, command) => {
                if let PaneId::Terminal(terminal_id) = pane_id {
                    screen.attention_command_pane_started(terminal_id, command);
                }
            },
            ScreenInstruction::SetAttentionConfig(config) => {
                screen.reconfigure_attention(config);
            },
        }
        screen.process_attention();
        // A forward reply or a timeout can drain the last buffered bytes
        // without scheduling another scrolled-pty continuation. Settlement
        // must not depend on that continuation being queued.
        screen.release_settled_run_exits();
        screen.schedule_scrolled_pty_continuation();
    }
    Ok(())
}

#[path = "./unit/screen_tests.rs"]
#[cfg(test)]
mod screen_tests;
