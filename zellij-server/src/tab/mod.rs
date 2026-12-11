//! `Tab`s holds multiple panes. It tracks their coordinates (x/y) and size,
//! as well as how they should be resized

mod clipboard;
mod copy_command;
mod layout_applier;
mod mouse_handler;
mod popup;
mod swap_layouts;

use crate::plugins::PluginId;
use copy_command::CopyCommand;
pub use mouse_handler::{ContextMenuRequest, MouseEffect, MouseHandler, PaneEdge, PaneResizeState};
pub use popup::{place_popup, PopupBehavior, PopupMouseOutcome, PopupPlacement, POPUP_Z_INDEX};
use std::env::temp_dir;
use std::net::IpAddr;
use std::path::PathBuf;
use uuid::Uuid;
use zellij_utils::data::PaneContents;
use zellij_utils::data::{
    bar_role_label, bar_shows_mode, BareKey, BorderStyle, BorderStyleOverride, Direction,
    HiddenBars, KeyModifier, KeyWithModifier, NewPanePlacement, PaneInfo, PermissionStatus,
    PermissionType, PluginPermission, RegexHighlight, ResizeStrategy, Style, StyledText,
    WebSharing,
};
use zellij_utils::errors::prelude::*;
use zellij_utils::input::command::RunCommand;
use zellij_utils::input::mouse::MouseEvent;
use zellij_utils::input::mousebinds::Mousebinds;
use zellij_utils::input::options::{StackListOrientation, DEFAULT_WORD_SEPARATORS};
use zellij_utils::position::Position;
use zellij_utils::position::{Column, Line};
use zellij_utils::shared::clean_string_from_control_and_linebreak;
use zellij_utils::structured_render::{
    PaneRect, PANE_FOCUSED, PANE_FRAMED, PANE_PLUGIN_UI, PANE_SELECTABLE, PANE_WANTS_MOUSE,
};

use crate::background_jobs::BackgroundJob;
use crate::pane_groups::PaneGroups;
use crate::panes::CoveredPanes;
use crate::pty_writer::{AdmittedWrite, PtyWriteInstruction};
use crate::screen::{CopyOptions, GuestModalOutcome, ScreenInstruction, TypedInput};
use crate::thread_bus::is_pty_write_admission_refusal;
use crate::ui::hint_text::{held_hint_variants, HintExitStatus};
use crate::ui::{
    boundaries::boundary_type,
    loading_indication::LoadingIndication,
    pane_boundaries_frame::{stack_list_row_filler, FrameParams, StackListEntry},
    pane_contents_and_ui::PaneContentsAndUi,
};
use layout_applier::LayoutApplier;
use swap_layouts::SwapLayouts;

use self::clipboard::ClipboardProvider;
use crate::route::NotificationEnd;
use crate::{
    os_input_output::ServerOsApi,
    output::{CharacterChunk, KittyImageChunk, Output, SixelImageChunk},
    panes::floating_panes::floating_pane_grid::half_size_middle_geom,
    panes::grid::PendingNotification,
    panes::kitty_graphics::{KittyHostSupport, KittyImageStore},
    panes::nested_session_modal::GuestModalShortcuts,
    panes::sixel::SixelImageStore,
    panes::{FloatingPanes, TiledPanes},
    panes::{
        LinkHandler, PaneId, PluginPane, TerminalCharacter, TerminalPane, EMPTY_TERMINAL_CHARACTER,
    },
    plugins::PluginInstruction,
    pty::{ClientTabIndexOrPaneId, PtyInstruction, VteBytes},
    thread_bus::ThreadSenders,
    ClientId,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    str,
    sync::Arc,
};
use zellij_utils::{
    data::{Event, FloatingPaneCoordinates, InputMode, ModeInfo, Palette, PaletteColor, Styling},
    input::{
        command::TerminalAction,
        layout::{
            FloatingPaneLayout, Run, RunPluginOrAlias, SplitDirection, SwapFloatingLayout,
            SwapTiledLayout, TiledPaneLayout,
        },
        options::PaneFrameStyle,
        parse_keys,
    },
    nested_session::NestedSessionMessage,
    pane_size::{Dimension, Offset, PaneGeom, Size, SizeInPixels, Viewport},
};

#[macro_export]
macro_rules! resize_pty {
    ($pane:expr, $os_input:expr, $senders:expr) => {{
        match $pane.pid() {
            PaneId::Terminal(ref pid) => {
                $senders
                    .send_to_pty_writer(PtyWriteInstruction::ResizePty(
                        *pid,
                        $pane.program_columns() as u16,
                        $pane.program_rows() as u16,
                        None,
                        None,
                    ))
                    .with_context(err_context);
            },
            PaneId::Plugin(ref pid) => {
                let err_context = || format!("failed to resize plugin {pid}");
                $senders
                    .send_to_plugin(PluginInstruction::Resize(
                        *pid,
                        $pane.get_content_columns(),
                        $pane.get_content_rows(),
                    ))
                    .with_context(err_context)
            },
        }
    }};
    ($pane:expr, $os_input:expr, $senders:expr, $character_cell_size:expr) => {{
        let (width_in_pixels, height_in_pixels) = {
            let character_cell_size = $character_cell_size.borrow();
            match *character_cell_size {
                Some(size_in_pixels) => {
                    let width_in_pixels = (size_in_pixels.width * $pane.program_columns()) as u16;
                    let height_in_pixels = (size_in_pixels.height * $pane.program_rows()) as u16;
                    (Some(width_in_pixels), Some(height_in_pixels))
                },
                None => (None, None),
            }
        };
        match $pane.pid() {
            PaneId::Terminal(ref pid) => {
                use crate::PtyWriteInstruction;
                let err_context = || format!("Failed to send resize pty instruction");
                $senders
                    .send_to_pty_writer(PtyWriteInstruction::ResizePty(
                        *pid,
                        $pane.program_columns() as u16,
                        $pane.program_rows() as u16,
                        width_in_pixels,
                        height_in_pixels,
                    ))
                    .with_context(err_context)
            },
            PaneId::Plugin(ref pid) => {
                let err_context = || format!("failed to resize plugin {pid}");
                $senders
                    .send_to_plugin(PluginInstruction::Resize(
                        *pid,
                        $pane.get_content_columns(),
                        $pane.get_content_rows(),
                    ))
                    .with_context(err_context)
            },
        }
    }};
}

// FIXME: This should be replaced by `RESIZE_PERCENT` at some point
pub const MIN_TERMINAL_HEIGHT: usize = 5;
pub const MIN_TERMINAL_WIDTH: usize = 5;

/// Bytes of a scrolled pane's PTY output parsed on one screen-thread turn.
/// The rest stays pending and is continued by `ScreenInstruction::ApplyScrolledPtyQuantum`.
pub(crate) const SCROLLED_PTY_QUANTUM_BYTES: usize = 64 * 1024;
/// Hard ceiling on bytes not yet parsed for one pane. Quanta drain this in the
/// steady state, so a busy scrolled pane does not replay its backlog in one
/// turn. If the screen thread still cannot keep up, the pane's whole unparsed
/// queue is rejected and its parser reset, so a suffix cannot complete a
/// sequence from before the gap. The loss is counted in
/// `Tab::pending_vte_bytes_dropped` and shown in the pane title.
pub(crate) const MAX_PENDING_VTE_BYTES: usize = 1024 * 1024;

/// Unparsed PTY bytes for one scrolled pane, in arrival order. `head` is the
/// consumed prefix of the first chunk so a quantum can split a chunk without
/// copying the rest of the backlog.
#[derive(Debug, Default)]
struct PendingPtyBacklog {
    chunks: VecDeque<PendingPtyChunk>,
    head: usize,
    len: usize,
}

#[derive(Debug)]
struct PendingPtyChunk {
    run_generation: Option<u64>,
    bytes: Vec<u8>,
}

impl PendingPtyBacklog {
    fn push(&mut self, bytes: Vec<u8>, run_generation: Option<u64>) {
        if bytes.is_empty() {
            return;
        }
        self.len = self.len.saturating_add(bytes.len());
        self.chunks.push_back(PendingPtyChunk {
            run_generation,
            bytes,
        });
    }

    fn take(&mut self, max: usize) -> Vec<(Option<u64>, Vec<u8>)> {
        let mut out = Vec::new();
        let mut remaining = max;
        while remaining > 0 {
            let Some(front) = self.chunks.front() else {
                break;
            };
            let available = front.bytes.len().saturating_sub(self.head);
            if available == 0 {
                self.chunks.pop_front();
                self.head = 0;
                continue;
            }
            let take_n = available.min(remaining);
            let start = self.head;
            out.push((
                front.run_generation,
                front.bytes[start..start + take_n].to_vec(),
            ));
            self.head += take_n;
            self.len = self.len.saturating_sub(take_n);
            remaining -= take_n;
            if self.head >= front.bytes.len() {
                self.chunks.pop_front();
                self.head = 0;
            }
        }
        out
    }

    fn clear(&mut self) -> usize {
        let dropped = self.len;
        self.chunks.clear();
        self.head = 0;
        self.len = 0;
        dropped
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneNotCreatedReason {
    NoRoom,
    FloatingPanesVisible,
    TargetPaneNotFound,
    TabNotFound,
    PaneToReplaceNotFound,
    PluginThreadUnavailable,
    EditingNotSupportedInPluginPanes,
    SplitNotSupportedForPluginPanes,
    NoClientOrTargetPane,
    Unknown,
}

impl PaneNotCreatedReason {
    pub fn message(&self) -> &'static str {
        match self {
            PaneNotCreatedReason::NoRoom => "No room for a new pane",
            PaneNotCreatedReason::FloatingPanesVisible => {
                "Cannot split a pane while floating panes are visible"
            },
            PaneNotCreatedReason::TargetPaneNotFound => "Target pane not found",
            PaneNotCreatedReason::TabNotFound => "Tab not found",
            PaneNotCreatedReason::PaneToReplaceNotFound => "Pane to replace not found",
            PaneNotCreatedReason::PluginThreadUnavailable => "Plugin thread is not available",
            PaneNotCreatedReason::EditingNotSupportedInPluginPanes => {
                "Editing is not supported in plugin panes"
            },
            PaneNotCreatedReason::SplitNotSupportedForPluginPanes => {
                "Splitting is only supported for terminal panes"
            },
            PaneNotCreatedReason::NoClientOrTargetPane => {
                "A connected client or a target pane is required"
            },
            PaneNotCreatedReason::Unknown => "Pane was not created",
        }
    }
    pub fn pane_error_text(&self) -> Option<&'static str> {
        match self {
            PaneNotCreatedReason::NoRoom => Some("CAN'T SPLIT!"),
            PaneNotCreatedReason::FloatingPanesVisible => Some("FLOATING PANES VISIBLE!"),
            _ => None,
        }
    }
    pub fn mark_completion(&self, completion: &mut Option<NotificationEnd>) {
        if let Some(completion) = completion.as_mut() {
            completion.set_exit_status(1);
            completion.set_error_message(self.message().to_owned());
            completion.clear_affected_pane_id();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneLocation {
    Tiled,
    Floating { visible: bool },
    Suppressed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneLayer {
    Tiled,
    Floating,
}

type HoldForCommand = Option<RunCommand>;
pub type SuppressedPanes = HashMap<PaneId, (bool, Box<dyn Pane>)>; // bool => is scrollback editor

/// PID-first mutable pane lookup. Kept as a free function so callers can
/// borrow the pane containers independently of the other `Tab` fields (for
/// example while the resize macro reads the OS API and senders).
fn pane_by_pid_mut<'a>(
    floating_panes: &'a mut FloatingPanes,
    tiled_panes: &'a mut TiledPanes,
    suppressed_panes: &'a mut SuppressedPanes,
    pane_id: PaneId,
) -> Option<&'a mut Box<dyn Pane>> {
    if suppressed_panes
        .values()
        .any(|(_, pane)| pane.pid() == pane_id)
    {
        return suppressed_panes
            .values_mut()
            .find(|(_, pane)| pane.pid() == pane_id)
            .map(|(_, pane)| pane);
    }
    floating_panes
        .get_pane_mut(pane_id)
        .or_else(|| tiled_panes.get_pane_mut(pane_id))
}

pub type StackListId = usize;

#[derive(Debug, Clone)]
pub struct StackList {
    pub members: Vec<PaneId>,
    pub visible: PaneId,
    pub orientation: StackListOrientation,
}

struct StackListEntryLayout {
    member: PaneId,
    x: usize,
    label_width: usize,
    width: usize,
}

struct StackListRowLayout {
    entries: Vec<StackListEntryLayout>,
    hidden_before: usize,
    hidden_after: usize,
}

fn stack_list_row_overflow_marker(hidden: usize, before: bool) -> String {
    match (hidden, before) {
        (0, _) => String::new(),
        (hidden, true) => format!("‹{} ", hidden),
        (hidden, false) => format!(" {}›", hidden),
    }
}

fn stack_list_row_overflow_width(hidden: usize) -> usize {
    stack_list_row_overflow_marker(hidden, true).chars().count()
}

fn layout_stack_list_row(
    members: &[(PaneId, usize)],
    selected: usize,
    cols: usize,
) -> StackListRowLayout {
    let empty = StackListRowLayout {
        entries: vec![],
        hidden_before: 0,
        hidden_after: 0,
    };
    if members.is_empty() || cols == 0 {
        return empty;
    }
    let natural_width = |label_width: usize| label_width + StackListEntry::ROW_OVERHEAD;
    let total_width: usize = members
        .iter()
        .map(|(_, label_width)| natural_width(*label_width))
        .sum::<usize>()
        + members.len()
        - 1;
    if total_width <= cols {
        let mut x = (cols - total_width) / 2;
        let entries = members
            .iter()
            .map(|(member, label_width)| {
                let width = natural_width(*label_width);
                let entry = StackListEntryLayout {
                    member: *member,
                    x,
                    label_width: *label_width,
                    width,
                };
                x += width + 1;
                entry
            })
            .collect();
        return StackListRowLayout { entries, ..empty };
    }
    let count = members.len();
    let selected = selected.min(count - 1);
    let widths: Vec<usize> = members
        .iter()
        .map(|(_, label_width)| natural_width(*label_width))
        .collect();
    let before_marker = stack_list_row_overflow_width(selected);
    let after_marker = stack_list_row_overflow_width(count - 1 - selected);
    let selected_room = cols.saturating_sub(before_marker + after_marker);
    if widths[selected] > selected_room {
        let (member, label_width) = members[selected];
        let (x, width) = if selected_room == 0 {
            (0, cols)
        } else {
            (before_marker, selected_room)
        };
        return StackListRowLayout {
            entries: vec![StackListEntryLayout {
                member,
                x,
                label_width,
                width,
            }],
            hidden_before: selected,
            hidden_after: count - 1 - selected,
        };
    }
    let fit = |indices: &mut dyn Iterator<Item = usize>, budget: usize| -> (usize, usize) {
        let mut used = 0;
        let mut shown = 0;
        for index in indices {
            let needed = widths[index] + 1;
            if used + needed > budget {
                break;
            }
            used += needed;
            shown += 1;
        }
        (shown, used)
    };
    let fill_left = |budget: usize| -> (usize, usize) {
        let (shown, used) = fit(&mut (0..selected).rev(), budget);
        if shown < selected {
            fit(
                &mut (0..selected).rev(),
                budget.saturating_sub(before_marker),
            )
        } else {
            (shown, used)
        }
    };
    let fill_right = |budget: usize| -> (usize, usize) {
        let after_count = count - 1 - selected;
        let (shown, used) = fit(&mut (selected + 1..count), budget);
        if shown < after_count {
            fit(
                &mut (selected + 1..count),
                budget.saturating_sub(after_marker),
            )
        } else {
            (shown, used)
        }
    };
    let left_half = (cols - widths[selected]) / 2;
    let right_half = cols - widths[selected] - left_half;
    let (mut shown_left, used_left) = fill_left(left_half);
    let (mut shown_right, used_right) = fill_right(right_half);
    let mut selected_x = left_half;
    if shown_left == selected && shown_right < count - 1 - selected {
        let slack = left_half - used_left;
        (shown_right, _) = fill_right(right_half + slack);
        selected_x = used_left;
    } else if shown_right == count - 1 - selected && shown_left < selected {
        let slack = right_half - used_right;
        (shown_left, _) = fill_left(left_half + slack);
        selected_x = cols - widths[selected] - used_right;
    }
    let first = selected - shown_left;
    let last = selected + shown_right;
    let mut x = selected_x;
    let mut entries = vec![];
    for index in (first..selected).rev() {
        x -= widths[index] + 1;
        entries.push((index, x));
    }
    entries.reverse();
    let mut x = selected_x;
    for index in selected..=last {
        entries.push((index, x));
        x += widths[index] + 1;
    }
    StackListRowLayout {
        entries: entries
            .into_iter()
            .map(|(index, x)| StackListEntryLayout {
                member: members[index].0,
                x,
                label_width: members[index].1,
                width: widths[index],
            })
            .collect(),
        hidden_before: first,
        hidden_after: count - 1 - last,
    }
}

impl StackList {
    pub fn rank_of(&self, pane_id: &PaneId) -> Option<usize> {
        self.members.iter().position(|p| p == pane_id)
    }
}

enum StackListRemoval {
    NotRemoved,
    DissolvedInPlace,
    Removed(Option<Box<dyn Pane>>),
}

enum BufferedTabInstruction {
    SetPaneSelectable(PaneId, bool),
    HandlePtyBytes(u32, Option<u64>, VteBytes),
    NoteOutputTruncated(u32),
    HoldPane(PaneId, Option<i32>, bool, RunCommand), // Option<i32> is the exit status, bool is is_first_run
}

pub(crate) struct Tab {
    pub id: usize,
    pub position: usize,
    pub name: String,
    pub prev_name: String,
    default_name: String,
    pub size: Size,
    tiled_panes: TiledPanes,
    floating_panes: FloatingPanes,
    suppressed_panes: SuppressedPanes,
    stacked_pane_list: Rc<RefCell<bool>>,
    reserved_top_rows: Rc<RefCell<HashMap<PaneId, usize>>>,
    stack_lists: HashMap<StackListId, StackList>,
    stack_list_of_member: HashMap<PaneId, StackListId>,
    stack_list_parked_pairs: HashMap<PaneId, PaneId>,
    // Classic mutations temporarily dissolve lists, so retain orientation by in-grid stack id.
    stack_list_orientation_memory: HashMap<usize, StackListOrientation>,
    stacked_pane_list_orientation: StackListOrientation,
    next_stack_list_id: StackListId,
    stack_list_session_is_mirrored: bool,
    max_panes: Option<usize>,
    viewport: Rc<RefCell<Viewport>>, // includes all non-UI panes
    display_area: Rc<RefCell<Size>>, // includes all panes (including eg. the status bar and tab bar in the default layout)
    character_cell_size: Rc<RefCell<Option<SizeInPixels>>>,
    sixel_image_store: Rc<RefCell<SixelImageStore>>,
    kitty_image_store: Rc<RefCell<KittyImageStore>>,
    os_api: Box<dyn ServerOsApi>,
    pub senders: ThreadSenders,
    synchronize_is_active: bool,
    should_clear_display_before_rendering: bool,
    mode_info: Rc<RefCell<HashMap<ClientId, ModeInfo>>>,
    default_mode_info: ModeInfo,
    pub style: Style,
    connected_clients: Rc<RefCell<HashSet<ClientId>>>,
    pane_frame_style: PaneFrameStyle,
    hidden_bars: HiddenBars,
    auto_layout: bool,
    pending_vte: HashMap<u32, PendingPtyBacklog>,
    /// Oldest scrolled-output bytes dropped because `MAX_PENDING_VTE_BYTES`
    /// was hit. Not the steady state: quanta are supposed to drain the backlog.
    #[cfg(test)]
    pending_vte_bytes_dropped: HashMap<u32, u64>,
    pub selecting_with_mouse_in_pane: HashMap<ClientId, PaneId>, // this is only pub for the tests
    pane_being_resized_with_mouse: Option<PaneResizeState>,
    // Resolves link ids on chunks that carry no handler of their own (live
    // views, popups). Panes own their handlers, so a pane's cells never
    // resolve through this one.
    link_handler: Rc<RefCell<LinkHandler>>,
    clipboard_provider: ClipboardProvider,
    // TODO: used only to focus the pane when the layout is loaded
    // it seems that optimization is possible using `active_panes`
    focus_pane_id: Option<PaneId>,
    panes_not_created: HashMap<PaneId, PaneNotCreatedReason>,
    copy_on_select: bool,
    terminal_emulator_colors: Rc<RefCell<Palette>>,
    terminal_emulator_color_codes: Rc<RefCell<HashMap<usize, String>>>,
    pids_waiting_resize: HashSet<u32>, // u32 is the terminal_id
    cursor_positions_and_shape: HashMap<ClientId, (usize, usize, String)>, // (x_position,
    // y_position,
    // cursor_shape_csi)
    is_pending: bool, // a pending tab is one that is still being loaded or otherwise waiting
    pending_instructions: Vec<BufferedTabInstruction>, // instructions that came while the tab was
    pending_pty_bytes: HashMap<u32, usize>,
    // pending and need to be re-applied
    swap_layouts: SwapLayouts,
    default_shell: PathBuf,
    default_editor: Option<PathBuf>,
    debug: bool,
    arrow_fonts: bool,
    kitty_host_support: Option<KittyHostSupport>,
    sixel_host_support: Option<bool>,
    styled_underlines: bool,
    osc8_hyperlinks: bool,
    explicitly_disable_kitty_keyboard_protocol: bool,
    web_clients_allowed: bool,
    web_sharing: WebSharing,
    mouse_hover_pane_id: HashMap<ClientId, PaneId>,
    mouse_press_owner: HashMap<ClientId, mouse_handler::MousePressOwner>,
    pane_drawings: HashMap<ClientId, mouse_handler::PaneDrawing>,
    mouse_click_tracker: HashMap<ClientId, mouse_handler::MouseClickRecord>,
    dimmed_clients: HashSet<ClientId>,
    plugin_hover_pane_id: HashMap<ClientId, PaneId>,
    popup_hover_plugin_id: HashMap<ClientId, u32>,
    mouse_last_pane_id: HashMap<ClientId, PaneId>,
    mouse_help_text_visible: HashMap<ClientId, bool>,
    last_mouse_activity_time: HashMap<ClientId, Instant>,
    typed_input: TypedInput,
    local_input: HashSet<PaneId>,
    typed_into: HashSet<PaneId>,
    last_hint_text: HashMap<ClientId, BTreeMap<usize, StyledText>>,
    last_active_pane_scroll: HashMap<ClientId, Option<(usize, usize)>>,
    current_pane_group: Rc<RefCell<PaneGroups>>,
    advanced_mouse_actions: bool,
    mouse_scroll_resize: bool,
    mouse_hover_effects: bool,
    mouse_hover_tips: bool,
    focus_follows_mouse: bool,
    mouse_click_through: bool,
    context_menu_enabled: bool,
    grapheme_clusters: bool,
    osc133_command_selection: bool,
    word_separators: String,
    currently_marking_pane_group: Rc<RefCell<HashMap<ClientId, bool>>>,
    connected_clients_in_app: Rc<RefCell<HashMap<ClientId, bool>>>, // bool -> is_web_client
    client_display_slots: Rc<RefCell<HashMap<ClientId, usize>>>,
    // the below are the configured values - the ones that will be set if and when the web server
    // is brought online
    web_server_ip: IpAddr,
    web_server_port: u16,
    pub panes_with_pending_bell: HashSet<PaneId>,
    pub pending_pane_signals: Vec<(PaneId, Vec<crate::attention::PaneSignal>)>,
    initial_attention_muted: Option<bool>,
    pub tab_has_pending_bell: bool,
    pub tab_bell_flash: bool, // currently in mid-notification-flash
    pub tab_bell_ring: bool,  // need to send ANSI BEL to the controlling terminal
    tab_visible: bool,
    popups: HashMap<ClientId, Vec<popup::Popup>>,
    live_views: crate::pane_mirror::SharedLiveViews,
}

// FIXME: Use a struct that has a pane_type enum, to reduce all of the duplication
/// Where a viewport shift should finish. Applied one row quantum per turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportGoal {
    Bottom,
    Top,
}

fn terminal_page_scroll_rows(content_rows: usize) -> usize {
    content_rows.max(1)
}

fn terminal_half_page_scroll_rows(content_rows: usize) -> usize {
    (content_rows / 2).max(1)
}

pub trait Pane {
    fn x(&self) -> usize;
    fn y(&self) -> usize;
    fn rows(&self) -> usize;
    fn cols(&self) -> usize;
    fn get_content_x(&self) -> usize;
    fn get_content_y(&self) -> usize;
    fn get_content_columns(&self) -> usize;
    fn get_content_rows(&self) -> usize;
    fn reset_size_and_position_override(&mut self);
    fn set_geom(&mut self, position_and_size: PaneGeom);
    fn set_geom_override(&mut self, pane_geom: PaneGeom);
    fn handle_pty_bytes(&mut self, _bytes: VteBytes) {}
    fn handle_plugin_bytes(&mut self, _client_id: ClientId, _bytes: VteBytes) {}
    fn show_cursor(&mut self, _client_id: ClientId, _cursor_position: Option<(usize, usize)>) {}
    /// Returns the cursor position and whether it is visible.
    /// The position is returned unconditionally (as long as the cursor is within
    /// bounds) so that the host terminal can position the cursor for IME even
    /// when the app has hidden it. The bool is true when the cursor is visible.
    fn cursor_coordinates(&self, _client_id: Option<ClientId>) -> Option<(usize, usize, bool)>;
    fn is_mid_frame(&self) -> bool {
        false
    }
    fn adjust_input_to_terminal(
        &mut self,
        _key_with_modifier: &Option<KeyWithModifier>,
        _raw_input_bytes: Vec<u8>,
        _raw_input_bytes_are_kitty: bool,
        _client_id: Option<ClientId>,
    ) -> Option<AdjustedInput> {
        None
    }
    fn position_and_size(&self) -> PaneGeom;
    fn current_geom(&self) -> PaneGeom;
    fn geom_override(&self) -> Option<PaneGeom>;
    fn should_render(&self) -> bool;
    fn set_should_render(&mut self, should_render: bool);
    fn set_should_render_boundaries(&mut self, _should_render: bool) {}
    fn selectable(&self) -> bool;
    fn set_selectable(&mut self, selectable: bool);
    fn request_permissions_from_user(&mut self, _permissions: Option<PluginPermission>) {}
    fn is_requesting_permissions(&self) -> bool {
        false
    }
    fn render_lock_deadline(&self) -> Option<std::time::Instant> {
        None
    }
    fn render(
        &mut self,
        client_id: Option<ClientId>,
    ) -> Result<
        Option<(
            Vec<CharacterChunk>,
            Option<String>,
            Vec<SixelImageChunk>,
            Vec<KittyImageChunk>,
        )>,
    >; // TODO: better
    fn render_frame(
        &mut self,
        client_id: ClientId,
        frame_params: FrameParams,
        input_mode: InputMode,
    ) -> Result<Option<(Vec<CharacterChunk>, Option<String>)>>; // TODO: better
    fn render_fake_cursor(
        &mut self,
        cursor_color: PaletteColor,
        text_color: PaletteColor,
    ) -> Option<crate::output::CharacterChunk>;
    fn render_terminal_title(&mut self, _input_mode: InputMode) -> String;
    fn update_name(&mut self, name: &str);
    fn pid(&self) -> PaneId;
    fn reduce_height(&mut self, percent: f64);
    fn increase_height(&mut self, percent: f64);
    fn reduce_width(&mut self, percent: f64);
    fn increase_width(&mut self, percent: f64);
    fn push_down(&mut self, count: usize);
    fn push_right(&mut self, count: usize);
    fn pull_left(&mut self, count: usize);
    fn pull_up(&mut self, count: usize);
    fn clear_screen(&mut self);
    fn dump_screen(&self, _full: bool, _client_id: Option<ClientId>) -> String {
        "".to_owned()
    }
    fn dump_screen_with_ansi(&self, _full: bool, _client_id: Option<ClientId>) -> String {
        "".to_owned()
    }
    fn preview_with_anchor(
        &self,
        _anchor: zellij_utils::data::PreviewAnchor,
        _max_scrollback: usize,
    ) -> (String, Option<usize>) {
        (self.dump_screen_with_ansi(false, None), None)
    }
    fn mark_unseen_output_start(&mut self) {}
    fn program_resized_at(&self) -> Option<Instant> {
        None
    }
    fn scroll_up(&mut self, count: usize, client_id: ClientId);
    fn scroll_down(&mut self, count: usize, client_id: ClientId);
    fn scroll_left(&mut self, count: usize, client_id: ClientId);
    fn scroll_right(&mut self, count: usize, client_id: ClientId);
    fn scroll_to_previous_prompt(&mut self, _client_id: ClientId) {}
    fn scroll_to_next_prompt(&mut self, _client_id: ClientId) {}
    fn select_command_at_scroll_position(&mut self, _client_id: ClientId) {}
    fn copy_last_command_output(&mut self) -> Option<String> {
        None
    }
    fn clear_command_output_flash(&mut self) {}
    fn clear_scroll(&mut self);
    fn is_scrolled(&self) -> bool;
    /// Start moving this pane's viewport toward `goal`, one row quantum
    /// per `advance_viewport_goal` call.
    fn begin_viewport_goal(&mut self, _goal: ViewportGoal) {}
    /// Move one quantum toward the viewport goal. Returns true when the
    /// goal is still unfinished.
    fn advance_viewport_goal(&mut self) -> bool {
        false
    }
    fn viewport_goal_pending(&self) -> bool {
        false
    }
    /// True when this pane still has a viewport shift, a search scan, or
    /// a scrollback recount that must run on a later screen turn.
    fn has_deferred_pane_work(&self) -> bool {
        false
    }
    /// Perform one quantum of deferred pane work that is not PTY bytes.
    fn advance_deferred_pane_work(&mut self) {}
    /// `true` when queued PTY bytes may be parsed now. `false` means the
    /// viewport is still moving toward the live bottom and the bytes must
    /// stay queued.
    fn prepare_scrolled_output(&mut self, _has_queued_bytes: bool) -> bool {
        true
    }
    /// The scrolled backlog for this pane is empty. Restore the user's
    /// viewport one quantum at a time.
    fn scrolled_backlog_idle(&mut self) {}
    /// Put a short scrolled view back after one parsed quantum. A distance
    /// longer than one row quantum stays parked at the bottom with renders
    /// locked until the backlog is idle, so the trip does not reverse
    /// direction every turn.
    fn restore_short_output_catchup(&mut self) {}
    fn active_at(&self) -> Instant;
    fn set_active_at(&mut self, instant: Instant);
    fn set_frame(&mut self, frame: bool);
    fn set_content_offset(&mut self, offset: Offset);
    fn get_content_offset(&self) -> Offset {
        Offset::default()
    }
    fn cursor_shape_csi(&self) -> String {
        "\u{1b}[0 q".to_string() // default to non blinking block
    }
    fn contains(&self, position: &Position) -> bool {
        match self.geom_override() {
            Some(position_and_size) => position_and_size.contains(position),
            None => self.position_and_size().contains(position),
        }
    }
    fn start_selection(&mut self, _start: &Position, _client_id: ClientId) {}
    fn mouse_double_click(&mut self, _position: &Position, _client_id: ClientId) {}
    fn set_mouse_modifiers(&mut self, _modifiers: std::collections::BTreeSet<KeyModifier>) {}
    fn update_selection(&mut self, _position: &Position, _client_id: ClientId) {}
    fn end_selection(&mut self, _end: &Position, _client_id: ClientId) {}
    fn reset_selection(&mut self, _client_id: Option<ClientId>) {}
    fn supports_mouse_selection(&self) -> bool {
        true
    }
    fn get_selected_text(&self, _client_id: ClientId) -> Option<String> {
        None
    }
    fn set_pane_default_colors(&mut self, _fg: Option<String>, _bg: Option<String>) {}
    fn get_pane_default_colors(&self) -> (Option<String>, Option<String>) {
        (None, None)
    }

    fn right_boundary_x_coords(&self) -> usize {
        self.x() + self.cols()
    }
    fn right_boundary_x_content_coords(&self) -> usize {
        self.get_content_x() + self.get_content_columns()
    }
    fn bottom_boundary_y_coords(&self) -> usize {
        self.y() + self.rows()
    }
    fn bottom_boundary_y_content_coords(&self) -> usize {
        self.get_content_y() + self.get_content_rows()
    }
    fn is_right_of(&self, other: &dyn Pane) -> bool {
        self.x() > other.x()
    }
    fn is_directly_right_of(&self, other: &dyn Pane) -> bool {
        self.x() == other.x() + other.cols()
    }
    fn is_left_of(&self, other: &dyn Pane) -> bool {
        self.x() < other.x()
    }
    fn is_directly_left_of(&self, other: &dyn Pane) -> bool {
        self.x() + self.cols() == other.x()
    }
    fn is_below(&self, other: &dyn Pane) -> bool {
        self.y() > other.y()
    }
    fn is_directly_below(&self, other: &dyn Pane) -> bool {
        self.y() == other.y() + other.rows()
    }
    fn is_above(&self, other: &dyn Pane) -> bool {
        self.y() < other.y()
    }
    fn is_directly_above(&self, other: &dyn Pane) -> bool {
        self.y() + self.rows() == other.y()
    }
    fn horizontally_overlaps_with(&self, other: &dyn Pane) -> bool {
        (self.y() >= other.y() && self.y() < (other.y() + other.rows()))
            || ((self.y() + self.rows()) <= (other.y() + other.rows())
                && (self.y() + self.rows()) > other.y())
            || (self.y() <= other.y() && (self.y() + self.rows() >= (other.y() + other.rows())))
            || (other.y() <= self.y() && (other.y() + other.rows() >= (self.y() + self.rows())))
    }
    fn get_horizontal_overlap_with(&self, other: &dyn Pane) -> usize {
        std::cmp::min(self.y() + self.rows(), other.y() + other.rows())
            - std::cmp::max(self.y(), other.y())
    }
    fn vertically_overlaps_with(&self, other: &dyn Pane) -> bool {
        (self.x() >= other.x() && self.x() < (other.x() + other.cols()))
            || ((self.x() + self.cols()) <= (other.x() + other.cols())
                && (self.x() + self.cols()) > other.x())
            || (self.x() <= other.x() && (self.x() + self.cols() >= (other.x() + other.cols())))
            || (other.x() <= self.x() && (other.x() + other.cols() >= (self.x() + self.cols())))
    }
    fn get_vertical_overlap_with(&self, other: &dyn Pane) -> usize {
        std::cmp::min(self.x() + self.cols(), other.x() + other.cols())
            - std::cmp::max(self.x(), other.x())
    }
    fn can_reduce_height_by(&self, reduce_by: usize) -> bool {
        self.rows() > reduce_by && self.rows() - reduce_by >= self.min_height()
    }
    fn can_reduce_width_by(&self, reduce_by: usize) -> bool {
        self.cols() > reduce_by && self.cols() - reduce_by >= self.min_width()
    }
    fn min_width(&self) -> usize {
        MIN_TERMINAL_WIDTH
    }
    fn min_height(&self) -> usize {
        MIN_TERMINAL_HEIGHT
    }
    fn drain_messages_to_pty(&mut self) -> Vec<Vec<u8>> {
        // TODO: this is only relevant to terminal panes
        // we should probably refactor away from this trait at some point
        vec![]
    }
    fn drain_forwarded_queries(&mut self) -> Vec<crate::host_query::HostQuery> {
        // Only terminal panes forward whitelisted queries to the host;
        // plugin panes have no such concept.
        vec![]
    }
    fn drain_nested_session_messages(&mut self) -> Vec<NestedSessionMessage> {
        vec![]
    }
    fn is_nested_guest(&self) -> bool {
        false
    }
    fn set_is_nested_guest(&mut self, _is_nested_guest: bool) {}
    fn set_guest_modal(&mut self, _client_ids: &[ClientId]) {}
    fn clear_guest_modal(&mut self, _client_id: ClientId) {}
    fn clear_all_guest_modals(&mut self) {}
    fn guest_modal_selection(&self, _client_id: ClientId) -> Option<usize> {
        None
    }
    fn guest_modal_hover(&self, _client_id: ClientId) -> Option<usize> {
        None
    }
    fn set_guest_modal_hover(&mut self, _client_id: ClientId, _option: Option<usize>) -> bool {
        false
    }
    fn has_guest_modal_for_any_client(&self) -> bool {
        false
    }
    fn set_guest_choice_indicator(
        &mut self,
        _client_id: ClientId,
        _indicator: Option<GuestChoiceIndicator>,
    ) {
    }
    fn guest_choice_indicator(&self, _client_id: ClientId) -> Option<GuestChoiceIndicator> {
        None
    }
    fn clear_all_guest_choice_indicators(&mut self) {}
    fn set_guest_session_name(&mut self, _session_name: Option<String>) {}
    fn guest_session_name(&self) -> Option<String> {
        None
    }
    fn set_guest_modal_shortcuts(&mut self, _shortcuts: GuestModalShortcuts) {}
    fn guest_modal_shortcuts(&self) -> GuestModalShortcuts {
        GuestModalShortcuts::default()
    }
    /// Mark this pane as awaiting a host-terminal reply for a forward
    /// it just dispatched. While paused, vte byte feeding is buffered
    /// so that the eventual host reply lands on the pane's stdin in
    /// the same stream position the original query occupied. Default
    /// no-op for non-terminal panes (plugins do not forward queries).
    fn arm_forward_pause(&mut self) {}
    /// Clear the forward-pause flag set by `arm_forward_pause`, returning
    /// `true` if the pane was previously paused. Default no-op.
    fn clear_forward_pause(&mut self) -> bool {
        false
    }
    /// Drain and return any PTY bytes that have been buffered but not
    /// yet processed. Default empty for non-terminal panes.
    fn drain_pending_pty_input(&mut self) -> Vec<u8> {
        vec![]
    }
    /// Whether PTY bytes are buffered waiting to be processed. After
    /// clearing the forward pause, Tab resumes the pane by calling
    /// `handle_pty_bytes` with no new bytes.
    fn has_pending_pty_input(&self) -> bool {
        false
    }
    /// Whether the pane still has output to apply. This includes semantic
    /// work that is not visible as raw bytes, such as an unfinished repeat.
    fn has_pending_output(&self) -> bool {
        false
    }
    /// Whether new PTY bytes can make progress now. False while a semantic
    /// operation or an already-buffered suffix must run first.
    fn can_accept_pty_bytes(&self) -> bool {
        true
    }
    /// Whether the pane is forward-paused with more buffered output than
    /// it is allowed to hold while waiting for the host.
    fn pending_pty_input_exceeds_forward_limit(&self) -> bool {
        false
    }
    /// Whether this pane is currently waiting for a host-forward reply.
    fn is_forward_paused(&self) -> bool {
        false
    }
    /// Push a CSI ?997 DSR notification (host color-palette theme mode)
    /// onto this pane's pending pty-write queue, but only if the pane's
    /// underlying app opted in via `CSI ? 2031 h`.
    /// Only relevant to terminal panes, plugin panes receive this through
    /// `Event::HostTerminalThemeChanged`
    fn push_color_palette_dsr(&mut self, _mode: zellij_utils::data::HostTerminalThemeMode) {}
    fn drain_clipboard_update(&mut self) -> Option<String> {
        None
    }
    fn drain_desktop_notifications(&mut self) -> Vec<PendingNotification> {
        vec![]
    }
    fn drain_osc7_cwd(&mut self) -> Option<std::path::PathBuf> {
        None
    }
    fn drain_prompt_return(&mut self) -> bool {
        false
    }
    fn reset_input_modes_left_by_lost_guest(&mut self) {}
    fn reset_input_modes(&mut self) -> bool {
        false
    }
    fn render_full_viewport(&mut self) {}
    fn relative_position(&self, position_on_screen: &Position) -> Position {
        position_on_screen.relative_to(self.get_content_y(), self.get_content_x())
    }
    fn position_is_on_frame(&self, position: &Position) -> bool {
        if !self.contains(position) {
            return false;
        }
        if (self.x()..self.get_content_x()).contains(&position.column()) {
            // position is on left border
            return true;
        }
        if (self.get_content_x() + self.get_content_columns()..(self.x() + self.cols()))
            .contains(&position.column())
        {
            // position is on right border
            return true;
        }
        if (self.y() as isize..self.get_content_y() as isize).contains(&position.line()) {
            // position is on top border
            return true;
        }
        if ((self.get_content_y() + self.get_content_rows()) as isize
            ..(self.y() + self.rows()) as isize)
            .contains(&position.line())
        {
            // position is on bottom border
            return true;
        }
        false
    }
    fn get_edge_at_position(&self, position: &Position) -> Option<PaneEdge> {
        if !self.contains(position) {
            return None;
        }

        let pos_col = position.column();
        let pos_line = position.line();
        let pane_x = self.x();
        let pane_y = self.y();
        let pane_cols = self.cols();
        let pane_rows = self.rows();

        let mid_col = pane_x + pane_cols / 2;
        let mid_line = pane_y + pane_rows / 2;

        let is_left = pos_col < mid_col;
        let is_top = (pos_line as usize) < mid_line;

        return Some(match (is_top, is_left) {
            (true, true) => PaneEdge::TopLeft,
            (true, false) => PaneEdge::TopRight,
            (false, true) => PaneEdge::BottomLeft,
            (false, false) => PaneEdge::BottomRight,
        });
    }
    // TODO: get rid of this in favor of intercept_mouse_event_on_frame
    fn intercept_left_mouse_click(&mut self, _position: &Position, _client_id: ClientId) -> bool {
        let intercepted = false;
        intercepted
    }
    fn intercept_mouse_event_on_frame(
        &mut self,
        _event: &MouseEvent,
        _client_id: ClientId,
    ) -> bool {
        let intercepted = false;
        intercepted
    }
    fn position_is_on_pin_button(&self, _position: &Position, _client_id: ClientId) -> bool {
        false
    }
    fn store_pane_name(&mut self);
    fn load_pane_name(&mut self);
    fn set_borderless(&mut self, borderless: bool);
    fn borderless(&self) -> bool;
    fn set_border_style_override(&mut self, _border_style: BorderStyleOverride) {}
    fn border_style_override(&self) -> BorderStyleOverride {
        BorderStyleOverride::default()
    }
    fn set_exclude_from_sync(&mut self, exclude_from_sync: bool);
    fn exclude_from_sync(&self) -> bool;

    // TODO: this should probably be merged with the mouse_right_click
    fn handle_right_click(&mut self, _to: &Position, _client_id: ClientId) {}
    fn mouse_event(&self, _event: &MouseEvent, _client_id: ClientId) -> Option<String> {
        None
    }
    fn mouse_left_click(&self, _position: &Position, _is_held: bool) -> Option<String> {
        None
    }
    fn mouse_left_click_release(&self, _position: &Position) -> Option<String> {
        None
    }
    fn mouse_right_click(&self, _position: &Position, _is_held: bool) -> Option<String> {
        None
    }
    fn mouse_right_click_release(&self, _position: &Position) -> Option<String> {
        None
    }
    fn mouse_middle_click(&self, _position: &Position, _is_held: bool) -> Option<String> {
        None
    }
    fn mouse_middle_click_release(&self, _position: &Position) -> Option<String> {
        None
    }
    fn mouse_scroll_up(&self, _position: &Position) -> Option<String> {
        None
    }
    fn mouse_scroll_down(&self, _position: &Position) -> Option<String> {
        None
    }
    fn mouse_scroll_left(&self, _position: &Position) -> Option<String> {
        None
    }
    fn mouse_scroll_right(&self, _position: &Position) -> Option<String> {
        None
    }
    fn focus_event(&self) -> Option<String> {
        None
    }
    fn unfocus_event(&self) -> Option<String> {
        None
    }
    fn get_line_number(&self) -> Option<usize> {
        None
    }
    fn update_search_term(&mut self, _needle: &str) {
        // No-op by default (only terminal-panes currently have search capability)
    }
    fn search_down(&mut self) {
        // No-op by default (only terminal-panes currently have search capability)
    }
    fn search_up(&mut self) {
        // No-op by default (only terminal-panes currently have search capability)
    }
    fn toggle_search_case_sensitivity(&mut self) {
        // No-op by default (only terminal-panes currently have search capability)
    }
    fn toggle_search_whole_words(&mut self) {
        // No-op by default (only terminal-panes currently have search capability)
    }
    fn toggle_search_wrap(&mut self) {
        // No-op by default (only terminal-panes currently have search capability)
    }
    fn clear_search(&mut self) {
        // No-op by default (only terminal-panes currently have search capability)
    }
    fn is_alternate_mode_active(&self) -> bool {
        // False by default (only terminal-panes support alternate mode)
        false
    }
    fn hold(&mut self, _exit_status: Option<i32>, _is_first_run: bool, _run_command: RunCommand) {
        // No-op by default, only terminal panes support holding
    }
    fn has_bell(&self) -> bool {
        false
    }
    fn consume_bell(&mut self) {}
    fn osc7_payload(&self) -> Option<&str> {
        None
    }
    fn set_bell_notification(&mut self, _val: bool) {}
    fn get_bell_notification(&self) -> bool {
        false
    }
    fn set_attention_marker(
        &mut self,
        _marker: Option<crate::attention::FrameMarker>,
        _enabled: bool,
    ) {
    }
    fn drain_pane_signals(&mut self) -> Vec<crate::attention::PaneSignal> {
        vec![]
    }
    fn set_initial_attention_flags(&mut self, _muted: bool, _ignore_output: bool) {}
    fn take_initial_attention_flags(&mut self) -> Option<(bool, bool)> {
        None
    }
    fn add_red_pane_frame_color_override(&mut self, _error_text: Option<String>) -> bool;
    fn add_highlight_pane_frame_color_override(
        &mut self,
        _text: Option<String>,
        _client_id: Option<ClientId>,
    ) -> bool {
        false
    }
    fn clear_pane_frame_color_override(&mut self, _client_id: Option<ClientId>) -> bool;
    fn frame_color_override(&self) -> Option<PaletteColor>;
    fn invoked_with(&self) -> &Option<Run>;
    fn set_title(&mut self, title: String);
    fn update_loading_indication(&mut self, _loading_indication: LoadingIndication) {} // only relevant for plugins
    fn start_loading_indication(&mut self, _loading_indication: LoadingIndication) {} // only relevant for plugins
    fn start_loading_indication_for_client(
        &mut self,
        _client_id: ClientId,
        _loading_indication: LoadingIndication,
    ) {
    }
    fn progress_animation_offset(&mut self) {} // only relevant for plugins
    fn current_title(&self) -> String;
    /// Output for this pane was cut. The notice is pane state, not bytes in
    /// the terminal stream.
    fn note_output_truncated(&mut self) {}
    /// Drop every unparsed byte for this pane and reset the decoder, so the
    /// bytes after an admission gap cannot complete a sequence from before it.
    fn reject_unparsed_input(&mut self) {}
    /// Drop a control sequence the parser had not finished, without
    /// dispatching it. Used at a pre-open output gap.
    fn discard_unfinished_input(&mut self) {}
    fn stack_list_entry_label(&self) -> String {
        self.current_title()
    }
    fn custom_title(&self) -> Option<String>;
    fn has_explicit_title(&self) -> bool {
        false
    }
    fn scroll_position(&self) -> (usize, usize) {
        (0, 0)
    }
    fn viewport_scroll_state(&self) -> Option<(usize, u64)> {
        None
    }
    fn is_held(&self) -> bool {
        false
    }
    /// Whether the program in this pane enabled bracketed paste, so a paste
    /// to it carries the markers.
    fn bracketed_paste_mode(&self) -> bool {
        false
    }
    fn exited(&self) -> bool {
        false
    }
    fn exit_status(&self) -> Option<i32> {
        None
    }
    fn rename(&mut self, _buf: Vec<u8>) {}
    fn serialize(&self, _scrollback_lines_to_serialize: Option<usize>) -> Option<String> {
        None
    }
    /// `true` while a pane snapshot still has older rows inside the request
    /// and the absolute cell ceiling. The next `serialize` call emits them.
    fn serialize_snapshot_has_more(&self) -> bool {
        false
    }
    fn rerun(&mut self) -> Option<RunCommand> {
        None
    } // only relevant to terminal panes
    fn update_theme(&mut self, _theme: Styling) {}
    fn set_selection_options(&mut self, _osc133_command_selection: bool, _word_separators: &str) {}
    fn update_arrow_fonts(&mut self, _should_support_arrow_fonts: bool) {}
    fn update_kitty_host_support(&mut self, _supported: KittyHostSupport) {}
    fn update_sixel_host_support(&mut self, _supported: bool) {}
    fn take_notification_end(&mut self) -> Option<NotificationEnd> {
        None
    }
    fn has_client_instance(&self, _client_id: ClientId) -> bool {
        true
    }
    fn attach_exit_waiter(&mut self, waiter: NotificationEnd) -> Option<NotificationEnd> {
        Some(waiter)
    }
    fn update_rounded_corners(&mut self, _rounded_corners: bool) {}
    fn invalidate_frame_cache(&mut self) {}
    fn set_should_be_suppressed(&mut self, _should_be_suppressed: bool) {}
    fn query_should_be_suppressed(&self) -> bool {
        false
    }
    fn drain_fake_cursors(&mut self) -> Option<HashSet<(usize, usize)>> {
        None
    }
    fn toggle_pinned(&mut self) {}
    fn set_pinned(&mut self, _should_be_pinned: bool) {}
    fn reset_logical_position(&mut self) {}
    fn set_mouse_selection_support(&mut self, _selection_support: bool) {}
    fn pane_contents(
        &self,
        client_id: Option<ClientId>,
        _get_full_scrollback: bool,
        _max_scrollback_lines: Option<usize>,
    ) -> PaneContents;
    fn pane_contents_with_ansi(
        &self,
        _client_id: Option<ClientId>,
        _get_full_scrollback: bool,
        _max_scrollback_lines: Option<usize>,
    ) -> PaneContents {
        Default::default()
    }
    fn update_exit_status(&mut self, _exit_status: i32) {}
    fn set_plugin_regex_highlights(
        &mut self,
        _plugin_id: u32,
        _highlights: Vec<RegexHighlight>,
        _style: &Style,
    ) {
    }
    fn clear_plugin_highlights(&mut self, _plugin_id: u32) {}
    fn set_hover_position(&mut self, _position: Option<Position>) -> bool {
        false
    }
    fn cached_hover_tooltip(&self) -> Option<String> {
        None
    }
    fn plugin_highlight_at(
        &self,
        _position: &Position,
    ) -> Option<(u32, String, String, BTreeMap<String, String>)> {
        None
    }
    fn terminal_emulator_wants_mouse(&self) -> bool {
        false
    }
    fn mirror_screen(&mut self) -> Option<zellij_utils::pane_mirror::MirrorScreen> {
        None
    }
    fn mouse_event_for_program(&self, _event: &MouseEvent) -> Option<String> {
        None
    }
    fn program_columns(&self) -> usize {
        self.get_content_columns()
    }
    fn program_rows(&self) -> usize {
        self.get_content_rows()
    }
    fn mirror_pinned_size(&self) -> Option<Size> {
        None
    }
    fn set_mirror_pinned_size(&mut self, _size: Option<Size>) -> bool {
        false
    }
    /// Size a collapsed stack member's PTY as if it were the expanded member.
    fn set_collapsed_stack_program_size(&mut self, _size: Option<Size>) {}
    fn mirror_change_counter(&self) -> u64 {
        0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestChoiceIndicator {
    Descended,
    Dismissed,
}

#[derive(Clone, Debug)]
pub enum AdjustedInput {
    WriteBytesToTerminal(Vec<u8>),
    ReRunCommandInThisPane(RunCommand),
    PermissionRequestResult(Vec<PermissionType>, PermissionStatus, u64),
    CloseThisPane,
    DropToShellInThisPane { working_dir: Option<PathBuf> },
    WriteKeyToPlugin(KeyWithModifier),
    GuestModalSelectionChanged,
    GuestModalZoom,
    GuestModalDescend,
}
pub fn get_next_terminal_position(
    tiled_panes: &TiledPanes,
    floating_panes: &FloatingPanes,
) -> usize {
    let tiled_panes_count = tiled_panes
        .get_panes()
        .filter(|(k, _)| match k {
            PaneId::Plugin(_) => false,
            PaneId::Terminal(_) => true,
        })
        .count();
    let floating_panes_count = floating_panes
        .get_panes()
        .filter(|(k, _)| match k {
            PaneId::Plugin(_) => false,
            PaneId::Terminal(_) => true,
        })
        .count();
    tiled_panes_count + floating_panes_count + 1
}

fn fail_cli_write(completion: &mut Option<NotificationEnd>, message: &str) {
    // Publish here. A later raw drop is abandonment and would clear this error.
    if let Some(mut completion) = completion.take() {
        completion.set_exit_status(1);
        completion.set_error_message(message.to_owned());
        completion.complete_recorded();
    }
}

impl Tab {
    // FIXME: Still too many arguments for clippy to be happy...
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: usize,
        position: usize,
        name: String,
        display_area: Size,
        character_cell_size: Rc<RefCell<Option<SizeInPixels>>>,
        stacked_resize: Rc<RefCell<bool>>,
        stacked_pane_list: Rc<RefCell<bool>>,
        stacked_pane_list_orientation: StackListOrientation,
        sixel_image_store: Rc<RefCell<SixelImageStore>>,
        kitty_image_store: Rc<RefCell<KittyImageStore>>,
        os_api: Box<dyn ServerOsApi>,
        senders: ThreadSenders,
        max_panes: Option<usize>,
        style: Style,
        default_mode_info: ModeInfo,
        pane_frame_style: PaneFrameStyle,
        auto_layout: bool,
        connected_clients_in_app: Rc<RefCell<HashMap<ClientId, bool>>>, // bool -> is_web_client
        client_display_slots: Rc<RefCell<HashMap<ClientId, usize>>>,
        session_is_mirrored: bool,
        client_id: Option<ClientId>,
        copy_options: CopyOptions,
        terminal_emulator_colors: Rc<RefCell<Palette>>,
        terminal_emulator_color_codes: Rc<RefCell<HashMap<usize, String>>>,
        swap_layouts: (Vec<SwapTiledLayout>, Vec<SwapFloatingLayout>),
        default_shell: PathBuf,
        debug: bool,
        arrow_fonts: bool,
        styled_underlines: bool,
        osc8_hyperlinks: bool,
        explicitly_disable_kitty_keyboard_protocol: bool,
        default_editor: Option<PathBuf>,
        web_clients_allowed: bool,
        web_sharing: WebSharing,
        current_pane_group: Rc<RefCell<PaneGroups>>,
        currently_marking_pane_group: Rc<RefCell<HashMap<ClientId, bool>>>,
        advanced_mouse_actions: bool,
        mouse_scroll_resize: bool,
        mouse_hover_effects: bool,
        mouse_hover_tips: bool,
        focus_follows_mouse: bool,
        mouse_click_through: bool,
        web_server_ip: IpAddr,
        web_server_port: u16,
    ) -> Self {
        let default_name = if name.is_empty() {
            format!("Tab #{}", id + 1)
        } else {
            String::new()
        };
        let name = if name.is_empty() {
            default_name.clone()
        } else {
            name
        };

        let mut connected_clients = HashSet::new();
        if let Some(client_id) = client_id {
            connected_clients.insert(client_id);
        }
        let initial_size = display_area;
        let viewport: Viewport = display_area.into();
        let viewport = Rc::new(RefCell::new(viewport));
        let display_area = Rc::new(RefCell::new(display_area));
        let connected_clients = Rc::new(RefCell::new(connected_clients));
        let mode_info = Rc::new(RefCell::new(HashMap::new()));
        let reserved_top_rows: Rc<RefCell<HashMap<PaneId, usize>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let fullscreen_covers_ui = Rc::new(RefCell::new(false));

        let tiled_panes = TiledPanes::new(
            display_area.clone(),
            viewport.clone(),
            connected_clients.clone(),
            connected_clients_in_app.clone(),
            client_display_slots.clone(),
            mode_info.clone(),
            character_cell_size.clone(),
            stacked_resize.clone(),
            reserved_top_rows.clone(),
            fullscreen_covers_ui.clone(),
            session_is_mirrored,
            pane_frame_style,
            default_mode_info.mode,
            style,
            os_api.clone(),
            senders.clone(),
        );
        let floating_panes = FloatingPanes::new(
            display_area.clone(),
            viewport.clone(),
            connected_clients.clone(),
            connected_clients_in_app.clone(),
            client_display_slots.clone(),
            mode_info.clone(),
            character_cell_size.clone(),
            fullscreen_covers_ui.clone(),
            pane_frame_style,
            session_is_mirrored,
            default_mode_info.mode,
            style,
            os_api.clone(),
            senders.clone(),
        );

        let clipboard_provider = match copy_options.command {
            Some(command) => ClipboardProvider::command(CopyCommand::new(command)),
            None => ClipboardProvider::Osc52(copy_options.clipboard),
        };
        let swap_layouts = SwapLayouts::new(swap_layouts, display_area.clone());

        Tab {
            id,
            position,
            tiled_panes,
            floating_panes,
            suppressed_panes: HashMap::new(),
            stacked_pane_list,
            reserved_top_rows,
            stack_lists: HashMap::new(),
            stack_list_of_member: HashMap::new(),
            stack_list_parked_pairs: HashMap::new(),
            stack_list_orientation_memory: HashMap::new(),
            stacked_pane_list_orientation,
            next_stack_list_id: 0,
            stack_list_session_is_mirrored: session_is_mirrored,
            name: name.clone(),
            prev_name: name,
            default_name,
            size: initial_size,
            max_panes,
            viewport,
            display_area,
            character_cell_size,
            sixel_image_store,
            kitty_image_store,
            synchronize_is_active: false,
            os_api,
            senders,
            should_clear_display_before_rendering: false,
            style,
            mode_info,
            default_mode_info,
            pane_frame_style,
            hidden_bars: HiddenBars::default(),
            auto_layout,
            pending_vte: HashMap::new(),
            #[cfg(test)]
            pending_vte_bytes_dropped: HashMap::new(),
            connected_clients,
            selecting_with_mouse_in_pane: HashMap::new(),
            pane_being_resized_with_mouse: None,
            link_handler: Rc::new(RefCell::new(LinkHandler::new())),
            clipboard_provider,
            focus_pane_id: None,
            panes_not_created: HashMap::new(),
            copy_on_select: copy_options.copy_on_select,
            terminal_emulator_colors,
            terminal_emulator_color_codes,
            pids_waiting_resize: HashSet::new(),
            cursor_positions_and_shape: HashMap::new(),
            is_pending: true, // will be switched to false once the layout is applied
            pending_instructions: vec![],
            pending_pty_bytes: HashMap::new(),
            swap_layouts,
            default_shell,
            debug,
            arrow_fonts,
            kitty_host_support: None,
            sixel_host_support: None,
            styled_underlines,
            osc8_hyperlinks,
            explicitly_disable_kitty_keyboard_protocol,
            default_editor,
            web_clients_allowed,
            web_sharing,
            mouse_hover_pane_id: HashMap::new(),
            mouse_press_owner: HashMap::new(),
            pane_drawings: HashMap::new(),
            mouse_click_tracker: HashMap::new(),
            plugin_hover_pane_id: HashMap::new(),
            popup_hover_plugin_id: HashMap::new(),
            mouse_last_pane_id: HashMap::new(),
            mouse_help_text_visible: HashMap::new(),
            last_mouse_activity_time: HashMap::new(),
            typed_input: TypedInput::default(),
            local_input: HashSet::new(),
            typed_into: HashSet::new(),
            last_hint_text: HashMap::new(),
            last_active_pane_scroll: HashMap::new(),
            current_pane_group,
            currently_marking_pane_group,
            advanced_mouse_actions,
            mouse_scroll_resize,
            mouse_hover_effects,
            mouse_hover_tips,
            focus_follows_mouse,
            mouse_click_through,
            context_menu_enabled: true,
            grapheme_clusters: false,
            osc133_command_selection: true,
            word_separators: DEFAULT_WORD_SEPARATORS.to_owned(),
            connected_clients_in_app,
            client_display_slots,
            web_server_ip,
            web_server_port,
            panes_with_pending_bell: HashSet::new(),
            pending_pane_signals: Vec::new(),
            initial_attention_muted: None,
            tab_has_pending_bell: false,
            tab_bell_flash: false,
            tab_bell_ring: false,
            dimmed_clients: HashSet::new(),
            tab_visible: true,
            popups: HashMap::new(),
            live_views: Default::default(),
        }
    }

    pub fn set_client_dimmed(&mut self, client_id: ClientId, dimmed: bool) {
        if dimmed {
            self.dimmed_clients.insert(client_id);
        } else {
            self.dimmed_clients.remove(&client_id);
        }
        self.tiled_panes.set_client_dimmed(client_id, dimmed);
        self.floating_panes.set_client_dimmed(client_id, dimmed);
    }

    pub fn stacked_pane_list_is_active(&self) -> bool {
        *self.stacked_pane_list.borrow()
    }
    pub fn pane_is_stack_list_member(&self, pane_id: &PaneId) -> bool {
        self.stack_list_of_member.contains_key(pane_id)
    }
    pub fn has_stack_lists(&self) -> bool {
        !self.stack_lists.is_empty()
    }
    fn stack_list_id_of_member(&self, pane_id: &PaneId) -> Option<StackListId> {
        self.stack_list_of_member.get(pane_id).copied()
    }
    pub fn pane_is_hidden_stack_list_member(&self, pane_id: &PaneId) -> bool {
        self.stack_list_id_of_member(pane_id)
            .and_then(|stack_list_id| self.stack_lists.get(&stack_list_id))
            .map(|list| list.visible != *pane_id)
            .unwrap_or(false)
    }
    pub fn focus_hidden_stack_list_member(&mut self, pane_id: PaneId, client_id: ClientId) -> bool {
        self.swap_in_hidden_stack_list_member(pane_id, Some(client_id))
    }
    fn swap_in_hidden_stack_list_member(
        &mut self,
        pane_id: PaneId,
        client_id: Option<ClientId>,
    ) -> bool {
        if !self.pane_is_hidden_stack_list_member(&pane_id) {
            return false;
        }
        match self.stack_list_id_of_member(&pane_id) {
            Some(stack_list_id) => self.select_stack_list_member(stack_list_id, pane_id, client_id),
            None => false,
        }
    }
    pub fn stack_list_orientation_of_member(
        &self,
        pane_id: &PaneId,
    ) -> Option<StackListOrientation> {
        self.stack_list_id_of_member(pane_id)
            .and_then(|stack_list_id| self.stack_lists.get(&stack_list_id))
            .map(|list| list.orientation)
    }
    pub fn position_is_on_stack_list_titles(&self, pane_id: PaneId, point: &Position) -> bool {
        if self.tiled_panes.fullscreen_is_active() {
            return false;
        }
        let Some(list) = self
            .stack_list_id_of_member(&pane_id)
            .and_then(|stack_list_id| self.stack_lists.get(&stack_list_id))
        else {
            return false;
        };
        let Some(pane) = self.tiled_panes.get_pane(list.visible) else {
            return false;
        };
        let geom = pane.current_geom();
        let title_rows = match list.orientation {
            StackListOrientation::Vertical => list.members.len(),
            StackListOrientation::Horizontal => 1,
        };
        let line = point.line();
        let column = point.column();
        line >= geom.y as isize
            && line < (geom.y + title_rows) as isize
            && column >= geom.x
            && column < geom.x + geom.cols.as_usize()
    }
    fn stack_list_member_at_point(&self, pane_id: PaneId, point: &Position) -> PaneId {
        let Some(stack_list_id) = self.stack_list_id_of_member(&pane_id) else {
            return pane_id;
        };
        let Some(list) = self.stack_lists.get(&stack_list_id) else {
            return pane_id;
        };
        let Some(pane) = self.tiled_panes.get_pane(pane_id) else {
            return pane_id;
        };
        let geom = pane.current_geom();
        match list.orientation {
            StackListOrientation::Vertical => {
                if point.line() < geom.y as isize {
                    return pane_id;
                }
                let rank = (point.line() - geom.y as isize) as usize;
                list.members.get(rank).copied().unwrap_or(pane_id)
            },
            StackListOrientation::Horizontal => {
                if point.line() != geom.y as isize {
                    return pane_id;
                }
                let offset = pane.get_content_offset();
                let entry_x = geom.x + offset.left;
                let entry_cols = geom
                    .cols
                    .as_usize()
                    .saturating_sub(offset.left + offset.right);
                let column = point.column();
                if column < entry_x {
                    return pane_id;
                }
                for entry in self.stack_list_row_layout(list, entry_cols).entries {
                    if (entry_x + entry.x..entry_x + entry.x + entry.width).contains(&column) {
                        return entry.member;
                    }
                }
                pane_id
            },
        }
    }
    fn stack_list_member_label_width(&self, list: &StackList, member: &PaneId) -> usize {
        let pane = if *member == list.visible {
            self.tiled_panes.get_pane(*member).map(|p| &**p)
        } else {
            self.suppressed_panes.get(member).map(|(_, p)| &**p)
        };
        pane.map(|p| zellij_utils::graphemes::display_width(&p.stack_list_entry_label()))
            .unwrap_or(0)
    }
    fn stack_list_row_layout(&self, list: &StackList, entry_cols: usize) -> StackListRowLayout {
        let members: Vec<(PaneId, usize)> = list
            .members
            .iter()
            .map(|member| (*member, self.stack_list_member_label_width(list, member)))
            .collect();
        let selected = list.rank_of(&list.visible).unwrap_or(0);
        layout_stack_list_row(&members, selected, entry_cols)
    }
    pub fn suppressed_stack_list_members(&self) -> impl Iterator<Item = (&PaneId, &Box<dyn Pane>)> {
        self.suppressed_panes
            .iter()
            .filter(|(pane_id, _)| self.stack_list_of_member.contains_key(pane_id))
            .map(|(pane_id, (_, pane))| (pane_id, pane))
    }
    pub(crate) fn stack_list_orientation_for_serialization(
        &self,
        pane_id: &PaneId,
    ) -> Option<StackListOrientation> {
        self.stack_list_id_of_member(pane_id)
            .and_then(|id| self.stack_lists.get(&id))
            .map(|list| list.orientation)
            .or_else(|| {
                self.tiled_panes
                    .get_pane(*pane_id)
                    .and_then(|pane| pane.position_and_size().stacked)
                    .and_then(|id| self.stack_list_orientation_memory.get(&id).copied())
            })
    }
    pub fn tiled_pane_serialization_geoms(&self) -> HashMap<PaneId, PaneGeom> {
        let expanded_geoms = self
            .tiled_panes
            .serialization_geoms_with_collapsed_panes_expanded();
        let mut synthetic_geoms = HashMap::new();
        if self.stack_lists.is_empty() {
            return expanded_geoms;
        }
        let mut next_synthetic_stack_id = self
            .tiled_panes
            .get_panes()
            .filter_map(|(_, pane)| pane.position_and_size().stacked)
            .max()
            .map(|highest_stack_id| highest_stack_id + 1)
            .unwrap_or(0);
        for list in self.stack_lists.values() {
            let Some(visible_pane) = self.tiled_panes.get_pane(list.visible) else {
                continue;
            };
            let full_rect = expanded_geoms
                .get(&list.visible)
                .copied()
                .unwrap_or_else(|| visible_pane.position_and_size());
            let collapsed_member_count = list.members.len().saturating_sub(1);
            let mut running_y = full_rect.y;
            for member in &list.members {
                let mut member_geom = full_rect;
                member_geom.stacked = Some(next_synthetic_stack_id);
                member_geom.y = running_y;
                if *member == list.visible {
                    member_geom.rows.set_inner(
                        full_rect
                            .rows
                            .as_usize()
                            .saturating_sub(collapsed_member_count),
                    );
                } else {
                    member_geom.rows = Dimension::fixed(1);
                    member_geom.logical_position = self
                        .suppressed_panes
                        .get(member)
                        .and_then(|(_, pane)| pane.position_and_size().logical_position);
                }
                running_y += member_geom.rows.as_usize();
                synthetic_geoms.insert(*member, member_geom);
            }
            next_synthetic_stack_id += 1;
        }
        for (pane_id, geom) in expanded_geoms {
            synthetic_geoms.entry(pane_id).or_insert(geom);
        }
        synthetic_geoms
    }
    pub fn hidden_stack_list_members_for_serialization(
        &self,
    ) -> Vec<(
        PaneId,
        &Box<dyn Pane>,
        PaneGeom,
        Option<StackListOrientation>,
    )> {
        let synthetic_geoms = self.tiled_pane_serialization_geoms();
        let mut hidden_members = vec![];
        for list in self.stack_lists.values() {
            for member in &list.members {
                if *member == list.visible {
                    continue;
                }
                let Some(member_geom) = synthetic_geoms.get(member) else {
                    continue;
                };
                let resolved_pane = self
                    .stack_list_parked_pairs
                    .get(member)
                    .and_then(|parked_pid| self.suppressed_panes.get(parked_pid))
                    .filter(|(is_scrollback_editor, _)| *is_scrollback_editor)
                    .or_else(|| self.suppressed_panes.get(member));
                if let Some((_, pane)) = resolved_pane {
                    hidden_members.push((pane.pid(), pane, *member_geom, Some(list.orientation)));
                }
            }
        }
        hidden_members
    }
    fn pane_parked_by(&self, id: &PaneId) -> Option<PaneId> {
        self.suppressed_panes
            .get(id)
            .map(|(_, parked)| parked.pid())
            .filter(|parked_pid| parked_pid != id)
    }
    fn adopt_parked_pair(&mut self, member: PaneId) {
        if let Some(parked_pid) = self.stack_list_parked_pairs.remove(&member) {
            if let Some(parked_entry) = self.suppressed_panes.remove(&parked_pid) {
                self.suppressed_panes.insert(member, parked_entry);
            }
        }
    }
    fn refresh_or_dissolve_stack_list(&mut self, stack_list_id: StackListId) {
        let (member_count, visible, orientation) = match self.stack_lists.get(&stack_list_id) {
            Some(list) => (list.members.len(), list.visible, list.orientation),
            None => return,
        };
        if member_count <= 1 {
            self.dissolve_stack_list(stack_list_id);
        } else {
            let reserved_rows = match orientation {
                StackListOrientation::Vertical => member_count + 1,
                StackListOrientation::Horizontal => 1,
            };
            self.reserved_top_rows
                .borrow_mut()
                .insert(visible, reserved_rows);
            self.tiled_panes.reapply_pane_frames();
            self.resize_stack_list_hidden_members(stack_list_id);
        }
    }
    fn select_stack_list_member(
        &mut self,
        stack_list_id: StackListId,
        target_member: PaneId,
        client_id: Option<ClientId>,
    ) -> bool {
        let current_visible = match self.stack_lists.get(&stack_list_id) {
            Some(list) => list.visible,
            None => return false,
        };
        if current_visible == target_member {
            return true;
        }
        let pane_parked_by_current_visible = self.pane_parked_by(&current_visible);
        let target_box = match self.suppressed_panes.remove(&target_member) {
            Some((_is_scrollback_editor, pane)) => pane,
            None => {
                log::error!(
                    "stack-list member {:?} not found in suppressed panes",
                    target_member
                );
                return false;
            },
        };
        match self.tiled_panes.replace_pane(current_visible, target_box) {
            Ok(removed_visible) => {
                self.insert_suppressed_pane(current_visible, (false, removed_visible));
                if let Some(parked_pid) = pane_parked_by_current_visible {
                    self.stack_list_parked_pairs
                        .insert(current_visible, parked_pid);
                }
            },
            Err(target_box) => {
                self.suppressed_panes
                    .insert(target_member, (false, target_box));
                self.recover_broken_stack_list(stack_list_id);
                return false;
            },
        }
        self.adopt_parked_pair(target_member);
        if let Some(list) = self.stack_lists.get_mut(&stack_list_id) {
            list.visible = target_member;
        }
        self.reserved_top_rows.borrow_mut().remove(&current_visible);
        if let Some(client_id) = client_id {
            self.tiled_panes.focus_pane(target_member, client_id);
        }
        self.refresh_or_dissolve_stack_list(stack_list_id);
        self.set_force_render();
        self.set_should_clear_display_before_rendering();
        true
    }
    fn recover_broken_stack_list(&mut self, stack_list_id: StackListId) {
        let Some(members) = self
            .stack_lists
            .get(&stack_list_id)
            .map(|l| l.members.clone())
        else {
            return;
        };
        log::error!("Stack list {} is broken, dissolving it", stack_list_id);
        let mut members_to_tile = vec![];
        for member in &members {
            if self.tiled_panes.panes_contain(member) || self.floating_panes.panes_contain(member) {
                continue;
            }
            let member_is_stored_under_its_own_id = self
                .suppressed_panes
                .get(member)
                .map(|(_, pane)| pane.pid() == *member)
                .unwrap_or(false);
            if member_is_stored_under_its_own_id {
                if let Some((_is_scrollback_editor, pane)) = self.suppressed_panes.remove(member) {
                    members_to_tile.push(pane);
                }
            }
        }
        for member in &members {
            if !self.suppressed_panes.contains_key(member) {
                self.adopt_parked_pair(*member);
            }
        }
        self.drop_stack_list_ledger(stack_list_id, &members);
        for pane in members_to_tile {
            let pane_id = pane.pid();
            self.add_tiled_pane(pane, pane_id, false, None).non_fatal();
        }
        self.tiled_panes.move_client_focus_to_existing_panes();
        self.set_force_render();
    }
    fn move_focus_within_stack_list(
        &mut self,
        client_id: ClientId,
        down: bool,
        axis: StackListOrientation,
    ) -> bool {
        let active_pane_id = match self.tiled_panes.get_active_pane_id(client_id) {
            Some(id) => id,
            None => return false,
        };
        let stack_list_id = match self.stack_list_id_of_member(&active_pane_id) {
            Some(id) => id,
            None => return false,
        };
        let target_member = {
            let list = match self.stack_lists.get(&stack_list_id) {
                Some(l) => l,
                None => return false,
            };
            if list.orientation != axis {
                return false;
            }
            if list.visible != active_pane_id {
                return false;
            }
            let rank = match list.rank_of(&active_pane_id) {
                Some(r) => r,
                None => return false,
            };
            let target_rank = if down {
                rank + 1
            } else if rank == 0 {
                return false;
            } else {
                rank - 1
            };
            match list.members.get(target_rank) {
                Some(member) => *member,
                None => return false,
            }
        };
        self.select_stack_list_member(stack_list_id, target_member, Some(client_id))
    }
    pub fn toggle_stack_list_orientation(&mut self, client_id: ClientId) -> bool {
        match self.tiled_panes.get_active_pane_id(client_id) {
            Some(active_pane_id) => self.toggle_stack_list_orientation_of_pane(active_pane_id),
            None => false,
        }
    }
    pub fn toggle_stack_list_orientation_of_pane(&mut self, pane_id: PaneId) -> bool {
        let stack_list_id = match self.stack_list_id_of_member(&pane_id) {
            Some(id) => id,
            None => return false,
        };
        match self.stack_lists.get_mut(&stack_list_id) {
            Some(list) => {
                list.orientation = match list.orientation {
                    StackListOrientation::Vertical => StackListOrientation::Horizontal,
                    StackListOrientation::Horizontal => StackListOrientation::Vertical,
                };
            },
            None => return false,
        }
        self.refresh_or_dissolve_stack_list(stack_list_id);
        self.set_force_render();
        self.set_should_clear_display_before_rendering();
        true
    }
    fn close_stack_list_member(&mut self, id: PaneId, exit_status: Option<i32>) -> bool {
        match self.remove_stack_list_member(id) {
            StackListRemoval::Removed(removed) => {
                if let (Some(exit_status), Some(mut removed)) = (exit_status, removed) {
                    removed.update_exit_status(exit_status);
                }
                true
            },
            StackListRemoval::DissolvedInPlace | StackListRemoval::NotRemoved => false,
        }
    }
    fn remove_stack_list_member(&mut self, id: PaneId) -> StackListRemoval {
        let stack_list_id = match self.stack_list_id_of_member(&id) {
            Some(sid) => sid,
            None => return StackListRemoval::NotRemoved,
        };
        let is_visible = self
            .stack_lists
            .get(&stack_list_id)
            .map(|l| l.visible == id)
            .unwrap_or(false);
        let removed = if is_visible {
            let (members, rank) = {
                let list = match self.stack_lists.get(&stack_list_id) {
                    Some(l) => l,
                    None => return StackListRemoval::NotRemoved,
                };
                (list.members.clone(), list.rank_of(&id).unwrap_or(0))
            };
            let promote_target = members
                .iter()
                .skip(rank + 1)
                .next()
                .copied()
                .or_else(|| members[..rank].iter().last().copied());
            let promote_target = match promote_target {
                Some(target) => target,
                None => {
                    self.dissolve_stack_list(stack_list_id);
                    self.reserved_top_rows.borrow_mut().remove(&id);
                    return StackListRemoval::DissolvedInPlace;
                },
            };
            let target_box = match self.suppressed_panes.remove(&promote_target) {
                Some((_is_scrollback_editor, pane)) => pane,
                None => {
                    log::error!("stack-list promote target not found in suppressed panes");
                    return StackListRemoval::NotRemoved;
                },
            };
            let removed_visible = match self.tiled_panes.replace_pane(id, target_box) {
                Ok(removed_visible) => Some(removed_visible),
                Err(target_box) => {
                    self.suppressed_panes
                        .insert(promote_target, (false, target_box));
                    self.recover_broken_stack_list(stack_list_id);
                    return StackListRemoval::NotRemoved;
                },
            };
            self.adopt_parked_pair(promote_target);
            self.stack_list_of_member.remove(&id);
            self.reserved_top_rows.borrow_mut().remove(&id);
            if let Some(list) = self.stack_lists.get_mut(&stack_list_id) {
                list.members.retain(|m| *m != id);
                list.visible = promote_target;
            }
            self.refresh_or_dissolve_stack_list(stack_list_id);
            removed_visible
        } else {
            let removed = self.suppressed_panes.remove(&id).map(|(_, p)| p);
            let substitute_member = self
                .stack_list_parked_pairs
                .remove(&id)
                .filter(|parked_pid| self.suppressed_panes.contains_key(parked_pid));
            self.stack_list_of_member.remove(&id);
            self.reserved_top_rows.borrow_mut().remove(&id);
            if let Some(substitute_member) = substitute_member {
                self.stack_list_of_member
                    .insert(substitute_member, stack_list_id);
                if let Some(list) = self.stack_lists.get_mut(&stack_list_id) {
                    for member in list.members.iter_mut() {
                        if *member == id {
                            *member = substitute_member;
                        }
                    }
                }
            } else if let Some(list) = self.stack_lists.get_mut(&stack_list_id) {
                list.members.retain(|m| *m != id);
            }
            self.refresh_or_dissolve_stack_list(stack_list_id);
            removed
        };
        self.set_force_render();
        self.set_should_clear_display_before_rendering();
        StackListRemoval::Removed(removed)
    }
    fn track_stack_list_member_id_swap(&mut self, old_id: PaneId, new_id: PaneId) {
        let stack_list_id = match self.stack_list_id_of_member(&old_id) {
            Some(sid) => sid,
            None => return,
        };
        self.stack_list_of_member.remove(&old_id);
        self.stack_list_of_member.insert(new_id, stack_list_id);
        let mut swapped_visible_member = false;
        if let Some(list) = self.stack_lists.get_mut(&stack_list_id) {
            for member in list.members.iter_mut() {
                if *member == old_id {
                    *member = new_id;
                }
            }
            if list.visible == old_id {
                list.visible = new_id;
                swapped_visible_member = true;
            }
        }
        {
            let mut reserved = self.reserved_top_rows.borrow_mut();
            if let Some(reserved_rows) = reserved.remove(&old_id) {
                reserved.insert(new_id, reserved_rows);
            }
        }
        if swapped_visible_member {
            self.refresh_or_dissolve_stack_list(stack_list_id);
            self.set_force_render();
            self.set_should_clear_display_before_rendering();
        }
    }
    fn dissolve_stack_list(&mut self, stack_list_id: StackListId) {
        if let Some(list) = self.stack_lists.get(&stack_list_id) {
            let members = list.members.clone();
            self.drop_stack_list_ledger(stack_list_id, &members);
            self.tiled_panes.reapply_pane_frames();
        }
    }
    fn drop_stack_list_ledger(&mut self, stack_list_id: StackListId, members: &[PaneId]) {
        self.stack_lists.remove(&stack_list_id);
        let mut reserved = self.reserved_top_rows.borrow_mut();
        for member in members {
            self.stack_list_of_member.remove(member);
            self.stack_list_parked_pairs.remove(member);
            reserved.remove(member);
        }
    }
    fn degroupify(&mut self, stack_list_id: StackListId) {
        let (members, visible, orientation) = match self.stack_lists.get(&stack_list_id) {
            Some(list) => (list.members.clone(), list.visible, list.orientation),
            None => return,
        };
        let n = members.len();
        if n == 0 || !self.tiled_panes.panes_contain(&visible) {
            self.drop_stack_list_ledger(stack_list_id, &members);
            return;
        }
        let geoms = self.tiled_panes.stack_panes(visible, n);
        if geoms.len() != n {
            log::error!("degroupify: could not compute classic stack geoms");
            return;
        }
        if let Some(classic_stack_id) = geoms.first().and_then(|g| g.stacked) {
            self.stack_list_orientation_memory
                .insert(classic_stack_id, orientation);
        }
        for (i, member) in members.iter().enumerate() {
            let mut geom = geoms[i];
            if *member == visible {
                geom.logical_position = self
                    .tiled_panes
                    .get_pane(*member)
                    .and_then(|p| p.position_and_size().logical_position);
                self.tiled_panes.set_geom_for_pane_with_id(member, geom);
            } else if let Some((_is_scrollback_editor, mut pane)) =
                self.suppressed_panes.remove(member)
            {
                geom.logical_position = pane.position_and_size().logical_position;
                pane.set_geom(geom);
                self.tiled_panes.add_pane_with_existing_geom(*member, pane);
                self.adopt_parked_pair(*member);
            }
        }
        self.drop_stack_list_ledger(stack_list_id, &members);
        self.tiled_panes.expand_pane_in_stack(visible);
        self.tiled_panes.reapply_pane_frames();
        self.set_force_render();
        self.set_should_clear_display_before_rendering();
    }
    // the classic layout solver cannot see suppressed stack-list members; dissolve
    // lists into in-grid stacks first, groupify_all re-forms them on mode entry
    fn degroupify_all(&mut self) {
        let ids: Vec<StackListId> = self.stack_lists.keys().copied().collect();
        for id in ids {
            self.degroupify(id);
        }
    }
    fn dissolve_stack_lists_for_classic_mutation(&mut self) {
        if self.stacked_pane_list_is_active() {
            self.degroupify_all();
        }
    }
    pub fn sync_stacked_pane_list_mode(&mut self) {
        if self.stacked_pane_list_is_active() {
            self.groupify_all();
        } else if self.has_stack_lists() {
            self.degroupify_all();
        }
    }
    // the inverse of degroupify_all: adopts classic in-grid stacks into stack
    // lists, suppressing all but the visible member of each
    fn groupify_all(&mut self) {
        if self.tiled_panes.fullscreen_is_active() {
            return;
        }
        let mut stacks: HashMap<usize, Vec<(usize, PaneId, bool)>> = HashMap::new();
        for (id, pane) in self.tiled_panes.get_panes() {
            let geom = pane.position_and_size();
            if let Some(stack_id) = geom.stacked {
                let is_expanded = !geom.rows.is_fixed();
                stacks
                    .entry(stack_id)
                    .or_default()
                    .push((geom.y, *id, is_expanded));
            }
        }
        let single_member_stacks: HashSet<_> = stacks
            .iter()
            .filter_map(|(id, members)| (members.len() == 1).then_some(*id))
            .collect();
        let mut converted_any = false;
        for (stack_id, mut members) in stacks {
            if members.len() < 2 {
                continue;
            }
            let orientation = self
                .stack_list_orientation_memory
                .remove(&stack_id)
                .unwrap_or(self.stacked_pane_list_orientation);
            members.sort_by_key(|(y, _, _)| *y);
            let representative = members[0].1;
            let rect = match self.tiled_panes.position_and_size_of_stack(&representative) {
                Some(r) => r,
                None => continue,
            };
            let Some(visible) = members
                .iter()
                .find(|(_, _, expanded)| *expanded)
                .or_else(|| members.last())
                .map(|(_, id, _)| *id)
            else {
                continue;
            };
            let ordered_ids: Vec<PaneId> = members.iter().map(|(_, id, _)| *id).collect();
            let logical_position = self
                .tiled_panes
                .get_pane(visible)
                .and_then(|p| p.position_and_size().logical_position);
            for (_, id, _) in &members {
                if *id == visible {
                    continue;
                }
                if let Some(pane) = self.tiled_panes.extract_pane(*id) {
                    self.tiled_panes.move_clients_between_panes(*id, visible);
                    let pane_parked_by_member = self.pane_parked_by(id);
                    self.insert_suppressed_pane(*id, (false, pane));
                    if let Some(parked_pid) = pane_parked_by_member {
                        self.stack_list_parked_pairs.insert(*id, parked_pid);
                    }
                }
            }
            if let Some(vpane) = self.tiled_panes.get_pane_mut(visible) {
                let mut g = rect;
                g.stacked = None;
                g.logical_position = logical_position;
                vpane.set_geom(g);
            }
            let stack_list_id = self.next_stack_list_id;
            self.next_stack_list_id += 1;
            for id in &ordered_ids {
                self.stack_list_of_member.insert(*id, stack_list_id);
            }
            self.stack_lists.insert(
                stack_list_id,
                StackList {
                    members: ordered_ids,
                    visible,
                    orientation,
                },
            );
            self.refresh_or_dissolve_stack_list(stack_list_id);
            converted_any = true;
        }
        self.stack_list_orientation_memory
            .retain(|id, _| single_member_stacks.contains(id));
        if converted_any {
            self.set_force_render();
            self.set_should_clear_display_before_rendering();
        }
    }
    fn resize_all_stack_list_hidden_members(&mut self) {
        let ids: Vec<StackListId> = self.stack_lists.keys().copied().collect();
        for id in ids {
            self.resize_stack_list_hidden_members(id);
        }
    }
    fn resize_stack_list_hidden_members(&mut self, stack_list_id: StackListId) {
        let (visible_geom, visible_offset, hidden_members) = {
            let list = match self.stack_lists.get(&stack_list_id) {
                Some(l) => l,
                None => return,
            };
            let (geom, offset) = match self.tiled_panes.get_pane(list.visible) {
                Some(p) => (p.position_and_size(), p.get_content_offset()),
                None => return,
            };
            let hidden: Vec<PaneId> = list
                .members
                .iter()
                .copied()
                .filter(|m| *m != list.visible)
                .collect();
            (geom, offset, hidden)
        };
        for member in hidden_members {
            if let Some((_is_scrollback_editor, pane)) = self.suppressed_panes.get_mut(&member) {
                pane.set_geom(visible_geom);
                pane.set_content_offset(visible_offset);
                // This pane was a collapsed one-liner in the classic in-grid
                // stack before it was hidden. Its PTY should now follow the
                // expanded visible member, not the old one-line geometry.
                pane.set_collapsed_stack_program_size(None);
                let _ = resize_pty!(pane, self.os_api, self.senders, self.character_cell_size);
            }
        }
    }
    fn stack_list_row_filler(
        &self,
        row_layout: &StackListRowLayout,
        entry_cols: usize,
        stack_is_focused: bool,
    ) -> Vec<TerminalCharacter> {
        let mut row = vec![EMPTY_TERMINAL_CHARACTER; entry_cols];
        let mut place = |text: &str, x: usize| {
            for (offset, character) in stack_list_row_filler(text, &self.style, stack_is_focused)
                .into_iter()
                .enumerate()
            {
                if let Some(cell) = row.get_mut(x + offset) {
                    *cell = character;
                }
            }
        };
        for entry in row_layout.entries.iter().skip(1) {
            place(boundary_type::VERTICAL, entry.x - 1);
        }
        let before = stack_list_row_overflow_marker(row_layout.hidden_before, true);
        let after = stack_list_row_overflow_marker(row_layout.hidden_after, false);
        let after_width = after.chars().count();
        if before.chars().count() + after_width <= entry_cols {
            place(&before, 0);
            place(&after, entry_cols - after_width);
        }
        row
    }
    fn render_stack_list_headers(
        &mut self,
        output: &mut Output,
        client_id_override: Option<ClientId>,
    ) -> Result<()> {
        if self.stack_lists.is_empty() || self.tiled_panes.fullscreen_is_active() {
            return Ok(());
        }
        let mut connected_clients: HashSet<ClientId> =
            { self.connected_clients.borrow().iter().copied().collect() };
        if let Some(override_id) = client_id_override {
            connected_clients.insert(override_id);
        }
        if connected_clients.is_empty() {
            return Ok(());
        }
        let multiple_users_exist_in_session = { self.connected_clients_in_app.borrow().len() > 1 };
        let should_draw_pane_frames = self.pane_frame_style.draws_full_frames();
        let session_is_mirrored = self.stack_list_session_is_mirrored;
        let current_pane_group: HashMap<ClientId, Vec<PaneId>> =
            { self.current_pane_group.borrow().clone_inner() };
        let active_panes: HashMap<ClientId, PaneId> = connected_clients
            .iter()
            .filter_map(|c| self.tiled_panes.get_active_pane_id(*c).map(|p| (*c, p)))
            .collect();
        let client_modes: Vec<(ClientId, InputMode)> = {
            let mode_info = self.mode_info.borrow();
            connected_clients
                .iter()
                .map(|c| {
                    let mode = mode_info.get(c).unwrap_or(&self.default_mode_info).mode;
                    (*c, mode)
                })
                .collect()
        };
        let lists: Vec<StackList> = self.stack_lists.values().cloned().collect();
        for list in lists {
            let (rect, visible_content_offset) = match self.tiled_panes.get_pane(list.visible) {
                Some(p) => (p.position_and_size(), p.get_content_offset()),
                None => continue,
            };
            let entry_x = rect.x + visible_content_offset.left;
            let entry_cols = rect
                .cols
                .as_usize()
                .saturating_sub(visible_content_offset.left + visible_content_offset.right);
            let widest_member_title = list
                .members
                .iter()
                .map(|member| self.stack_list_member_label_width(&list, member))
                .max()
                .unwrap_or(0);
            let stack_is_focused = active_panes.values().any(|p_id| *p_id == list.visible);
            let entries = match list.orientation {
                StackListOrientation::Vertical => list
                    .members
                    .iter()
                    .map(|member| StackListEntryLayout {
                        member: *member,
                        x: 0,
                        label_width: widest_member_title,
                        width: entry_cols,
                    })
                    .collect(),
                StackListOrientation::Horizontal => {
                    let row_layout = self.stack_list_row_layout(&list, entry_cols);
                    let filler =
                        self.stack_list_row_filler(&row_layout, entry_cols, stack_is_focused);
                    let mut covered = vec![false; entry_cols];
                    for entry in &row_layout.entries {
                        for column in entry.x..(entry.x + entry.width).min(entry_cols) {
                            covered[column] = true;
                        }
                    }
                    let mut column = 0;
                    while column < entry_cols {
                        if covered[column] {
                            column += 1;
                            continue;
                        }
                        let gap_start = column;
                        while column < entry_cols && !covered[column] {
                            column += 1;
                        }
                        output.add_character_chunks_to_multiple_clients(
                            vec![CharacterChunk::new(
                                filler[gap_start..column].to_vec(),
                                entry_x + gap_start,
                                rect.y,
                            )],
                            connected_clients.iter().copied(),
                            None,
                        )?;
                    }
                    row_layout.entries
                },
            };
            for (rank, entry) in entries.iter().enumerate() {
                let mut header_geom = rect;
                header_geom.x = entry_x + entry.x;
                header_geom.cols.set_inner(entry.width);
                header_geom.y = rect.y
                    + if list.orientation == StackListOrientation::Vertical {
                        rank
                    } else {
                        0
                    };
                header_geom.rows = Dimension::fixed(1);
                header_geom.stacked = None;
                let pane_box = if entry.member == list.visible {
                    self.tiled_panes.get_pane_mut(entry.member)
                } else {
                    self.suppressed_panes.get_mut(&entry.member).map(|(_, p)| p)
                };
                let pane_box = match pane_box {
                    Some(p) => p,
                    None => continue,
                };
                let mut pane_contents_and_ui = PaneContentsAndUi::new(
                    pane_box,
                    output,
                    self.style,
                    &active_panes,
                    multiple_users_exist_in_session,
                    None,
                    false,
                    false,
                    should_draw_pane_frames,
                    &self.mouse_hover_pane_id,
                    current_pane_group.clone(),
                    false,
                    false,
                    self.mouse_scroll_resize,
                    self.mouse_hover_tips,
                    self.dimmed_clients.clone(),
                    &self.client_display_slots.borrow(),
                );
                pane_contents_and_ui.set_frame_geom_override(Some(header_geom));
                pane_contents_and_ui.set_stack_list_entry(
                    Some(entry.label_width),
                    entry.member == list.visible,
                    stack_is_focused,
                    list.orientation == StackListOrientation::Horizontal,
                );
                for (client_id, client_mode) in &client_modes {
                    pane_contents_and_ui.render_pane_frame(
                        *client_id,
                        *client_mode,
                        session_is_mirrored,
                        false,
                        true,
                    )?;
                }
            }
            if list.orientation == StackListOrientation::Vertical {
                let mut padding_row = Vec::with_capacity(entry_cols);
                for _ in 0..entry_cols {
                    padding_row.push(EMPTY_TERMINAL_CHARACTER);
                }
                let padding_chunk =
                    CharacterChunk::new(padding_row, entry_x, rect.y + list.members.len());
                output.add_character_chunks_to_multiple_clients(
                    vec![padding_chunk],
                    connected_clients.iter().copied(),
                    None,
                )?;
            }
        }
        Ok(())
    }

    pub fn apply_layout(
        &mut self,
        layout: TiledPaneLayout,
        floating_panes_layout: Vec<FloatingPaneLayout>,
        new_terminal_ids: Vec<(u32, HoldForCommand)>,
        new_floating_terminal_ids: Vec<(u32, HoldForCommand)>,
        new_plugin_ids: HashMap<RunPluginOrAlias, Vec<u32>>,
        client_id: ClientId,
        blocking_terminal: Option<(u32, NotificationEnd)>,
    ) -> Result<()> {
        if layout.attention_muted.is_some() {
            self.initial_attention_muted = layout.attention_muted;
        }
        self.swap_layouts
            .set_base_layout((layout.clone(), floating_panes_layout.clone()));
        match LayoutApplier::new(
            &self.viewport,
            &self.senders,
            &self.sixel_image_store,
            &self.kitty_image_store,
            &self.terminal_emulator_colors,
            &self.terminal_emulator_color_codes,
            &self.character_cell_size,
            &self.connected_clients_in_app,
            &self.style,
            &self.display_area,
            &mut self.tiled_panes,
            &mut self.floating_panes,
            self.pane_frame_style,
            &mut self.focus_pane_id,
            &self.os_api,
            self.debug,
            self.arrow_fonts,
            self.styled_underlines,
            self.osc8_hyperlinks,
            self.explicitly_disable_kitty_keyboard_protocol,
            blocking_terminal,
        )
        .with_grapheme_clusters(self.grapheme_clusters)
        .apply_layout(
            layout,
            floating_panes_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
            client_id,
        ) {
            Ok((should_show_floating_panes, stack_orientations)) => {
                self.stack_list_orientation_memory
                    .extend(stack_orientations);
                if should_show_floating_panes
                    && !self.floating_panes.panes_are_visible()
                    && self.floating_panes.has_selectable_panes()
                {
                    self.toggle_floating_panes(Some(client_id), None, None)
                        .non_fatal();
                } else if !should_show_floating_panes && self.floating_panes.panes_are_visible() {
                    self.toggle_floating_panes(Some(client_id), None, None)
                        .non_fatal();
                }
                self.tiled_panes.reapply_pane_frames();
                self.is_pending = false;
                self.apply_buffered_instructions().non_fatal();
            },
            Err(e) => {
                // TODO: this should only happen due to an erroneous layout created by user
                // configuration that was somehow not caught in our KDL layout parser
                // we should still be able to properly recover from this with a useful error
                // message though
                log::error!("Failed to apply layout: {}", e);
                self.tiled_panes.reapply_pane_frames();
                self.is_pending = false;
                self.apply_buffered_instructions().non_fatal();
            },
        }
        if let Some(supported) = self.kitty_host_support {
            self.tiled_panes.update_pane_kitty_host_support(supported);
            self.floating_panes
                .update_pane_kitty_host_support(supported);
        }
        if let Some(supported) = self.sixel_host_support {
            self.tiled_panes.update_pane_sixel_host_support(supported);
            self.floating_panes
                .update_pane_sixel_host_support(supported);
        }
        Ok(())
    }
    pub fn override_layout(
        &mut self,
        layout: TiledPaneLayout,
        floating_panes_layout: Vec<FloatingPaneLayout>,
        mut new_swap_tiled_layouts: Option<Vec<SwapTiledLayout>>,
        mut new_swap_floating_layouts: Option<Vec<SwapFloatingLayout>>,
        new_terminal_ids: Vec<(u32, HoldForCommand)>,
        new_floating_terminal_ids: Vec<(u32, HoldForCommand)>,
        new_plugin_ids: HashMap<RunPluginOrAlias, Vec<u32>>,
        retain_existing_terminal_panes: bool,
        retain_existing_plugin_panes: bool,
        client_id: ClientId,
        blocking_terminal: Option<(u32, NotificationEnd)>,
    ) -> Result<()> {
        let new_swap_tiled_layouts = new_swap_tiled_layouts.take().unwrap_or_else(|| vec![]);
        let new_swap_floating_layouts = new_swap_floating_layouts.take().unwrap_or_else(|| vec![]);
        self.swap_layouts
            .set_swap_tiled_layouts(new_swap_tiled_layouts);
        self.swap_layouts
            .set_swap_floating_layouts(new_swap_floating_layouts);
        self.swap_layouts
            .set_base_layout((layout.clone(), floating_panes_layout.clone()));
        match LayoutApplier::new(
            &self.viewport,
            &self.senders,
            &self.sixel_image_store,
            &self.kitty_image_store,
            &self.terminal_emulator_colors,
            &self.terminal_emulator_color_codes,
            &self.character_cell_size,
            &self.connected_clients_in_app,
            &self.style,
            &self.display_area,
            &mut self.tiled_panes,
            &mut self.floating_panes,
            self.pane_frame_style,
            &mut self.focus_pane_id,
            &self.os_api,
            self.debug,
            self.arrow_fonts,
            self.styled_underlines,
            self.osc8_hyperlinks,
            self.explicitly_disable_kitty_keyboard_protocol,
            blocking_terminal,
        )
        .with_grapheme_clusters(self.grapheme_clusters)
        .override_layout(
            layout,
            floating_panes_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
            retain_existing_terminal_panes,
            retain_existing_plugin_panes,
            client_id,
        ) {
            Ok((should_show_floating_panes, stack_orientations)) => {
                self.stack_list_orientation_memory
                    .extend(stack_orientations);
                if should_show_floating_panes
                    && !self.floating_panes.panes_are_visible()
                    && self.floating_panes.has_selectable_panes()
                {
                    self.toggle_floating_panes(Some(client_id), None, None)
                        .non_fatal();
                } else if !should_show_floating_panes && self.floating_panes.panes_are_visible() {
                    self.toggle_floating_panes(Some(client_id), None, None)
                        .non_fatal();
                }

                // this is essentially another pass of the layout applier
                // we do this because the layout applier does not know about swap layouts, and in
                // this case we might have had to re-add existing panes that were not in the
                // overridden layout (eg. if we had more panes than were in the layout). In such a
                // case, we would like to make sure these extra panes fit the current swap layout
                self.swap_layouts.set_is_tiled_damaged();
                self.swap_layouts.set_is_floating_damaged();
                let _ = self.relayout_tiled_panes(false);
                let _ = self.relayout_floating_panes(false);

                self.tiled_panes.reapply_pane_frames();
                self.is_pending = false;

                LayoutApplier::offset_viewport(
                    self.viewport.clone(),
                    self.display_area.clone(),
                    &mut self.tiled_panes,
                    self.pane_frame_style,
                );

                self.apply_buffered_instructions().non_fatal();
            },
            Err(e) => {
                // TODO: this should only happen due to an erroneous layout created by user
                // configuration that was somehow not caught in our KDL layout parser
                // we should still be able to properly recover from this with a useful error
                // message though
                log::error!("Failed to apply layout: {}", e);
                self.tiled_panes.reapply_pane_frames();
                self.is_pending = false;
                self.apply_buffered_instructions().non_fatal();
            },
        }
        Ok(())
    }
    pub fn swap_layout_info(&self) -> (Option<String>, bool) {
        if self.floating_panes.panes_are_visible() {
            self.swap_layouts.floating_layout_info()
        } else {
            let selectable_tiled_panes =
                self.tiled_panes.get_panes().filter(|(_, p)| p.selectable());
            if selectable_tiled_panes.count() + self.suppressed_stack_list_members().count() > 1 {
                self.swap_layouts.tiled_layout_info()
            } else {
                // no layout for single pane
                (None, false)
            }
        }
    }
    fn relayout_floating_panes(&mut self, search_backwards: bool) -> Result<()> {
        let layout_candidate = self
            .swap_layouts
            .swap_floating_panes(&self.floating_panes, search_backwards);
        self.apply_floating_layout_candidate(layout_candidate)
    }
    fn apply_floating_layout_candidate(
        &mut self,
        layout_candidate: Option<Vec<FloatingPaneLayout>>,
    ) -> Result<()> {
        if let Some(layout_candidate) = layout_candidate {
            LayoutApplier::new(
                &self.viewport,
                &self.senders,
                &self.sixel_image_store,
                &self.kitty_image_store,
                &self.terminal_emulator_colors,
                &self.terminal_emulator_color_codes,
                &self.character_cell_size,
                &self.connected_clients_in_app,
                &self.style,
                &self.display_area,
                &mut self.tiled_panes,
                &mut self.floating_panes,
                self.pane_frame_style,
                &mut self.focus_pane_id,
                &self.os_api,
                self.debug,
                self.arrow_fonts,
                self.styled_underlines,
                self.osc8_hyperlinks,
                self.explicitly_disable_kitty_keyboard_protocol,
                None,
            )
            .with_grapheme_clusters(self.grapheme_clusters)
            .apply_floating_panes_layout_to_existing_panes(&layout_candidate)
            .non_fatal();
        }
        self.set_force_render();
        Ok(())
    }
    fn relayout_tiled_panes(&mut self, search_backwards: bool) -> Result<()> {
        if self.tiled_panes.fullscreen_is_active() {
            self.tiled_panes.unset_fullscreen();
        }
        // a new layout places every pane, so the collapsed ones take part and are collapsed
        // again over the result. See TiledPanes::take_collapsed_panes.
        let collapsed_panes_to_restore = self.tiled_panes.take_collapsed_panes();
        self.dissolve_stack_lists_for_classic_mutation();
        let layout_candidate = self
            .swap_layouts
            .swap_tiled_panes(&self.tiled_panes, search_backwards);
        let result = self.apply_tiled_layout_candidate(layout_candidate);
        self.restore_collapsed_panes_after_relayout(collapsed_panes_to_restore);
        result
    }
    /// The second half of `TiledPanes::take_collapsed_panes`: collapse the panes again over
    /// the layout that was just applied, and let the rest of the layout take their rows.
    ///
    /// The layout offsets the viewport while the collapsed panes are still taking part, so a
    /// collapsed bar would go on holding its row out of the viewport. Offset it again once
    /// they are gone, the same as `resize_whole_tab` does.
    fn restore_collapsed_panes_after_relayout(&mut self, collapsed_panes: CoveredPanes) {
        if self.tiled_panes.restore_collapsed_panes(collapsed_panes) {
            let display_area = *self.display_area.borrow();
            self.tiled_panes.resize(display_area);
            LayoutApplier::offset_viewport(
                self.viewport.clone(),
                self.display_area.clone(),
                &mut self.tiled_panes,
                self.pane_frame_style,
            );
        }
    }
    fn apply_tiled_layout_candidate(
        &mut self,
        layout_candidate: Option<TiledPaneLayout>,
    ) -> Result<()> {
        if let Some(layout_candidate) = layout_candidate {
            let application_res = LayoutApplier::new(
                &self.viewport,
                &self.senders,
                &self.sixel_image_store,
                &self.kitty_image_store,
                &self.terminal_emulator_colors,
                &self.terminal_emulator_color_codes,
                &self.character_cell_size,
                &self.connected_clients_in_app,
                &self.style,
                &self.display_area,
                &mut self.tiled_panes,
                &mut self.floating_panes,
                self.pane_frame_style,
                &mut self.focus_pane_id,
                &self.os_api,
                self.debug,
                self.arrow_fonts,
                self.styled_underlines,
                self.osc8_hyperlinks,
                self.explicitly_disable_kitty_keyboard_protocol,
                None,
            )
            .with_grapheme_clusters(self.grapheme_clusters)
            .apply_tiled_panes_layout_to_existing_panes(&layout_candidate);
            match application_res {
                Ok((panes_were_floated, stack_orientations)) => {
                    self.stack_list_orientation_memory
                        .extend(stack_orientations);
                    if panes_were_floated {
                        self.swap_layouts.set_is_floating_damaged();
                        self.floating_panes.set_force_render();
                    }
                },
                Err(e) => {
                    self.swap_layouts.set_is_tiled_damaged();
                    Err::<(), _>(e).non_fatal();
                },
            }
        } else {
            self.swap_layouts.set_is_tiled_damaged();
        }
        self.tiled_panes.reapply_pane_frames();
        let display_area = *self.display_area.borrow();
        // we do this so that the new swap layout has a chance to pass through the constraint system
        self.tiled_panes.resize(display_area);
        self.set_should_clear_display_before_rendering();
        Ok(())
    }
    fn settled_tiled_pane_count(&self) -> usize {
        let mut pane_count = self.tiled_panes.visible_panes_count();
        if self.tiled_panes.fullscreen_is_active() {
            pane_count += self.tiled_panes.panes_to_hide_count();
        }
        if self.stacked_pane_list_is_active() {
            pane_count += self.suppressed_stack_list_members().count();
        }
        pane_count
    }
    pub fn apply_tiled_swap_layout(&mut self, layout_name: &str) -> Result<bool> {
        // taken before the candidate is chosen, so the layout is sized for the collapsed
        // panes too, the same as relayout_tiled_panes
        let collapsed_panes_to_restore = self.tiled_panes.take_collapsed_panes();
        let Some((position, layout_candidate)) = self
            .swap_layouts
            .tiled_layout_candidate_by_name(layout_name, self.settled_tiled_pane_count())
        else {
            self.restore_collapsed_panes_after_relayout(collapsed_panes_to_restore);
            return Ok(false);
        };
        if self.tiled_panes.fullscreen_is_active() {
            self.tiled_panes.unset_fullscreen();
        }
        self.dissolve_stack_lists_for_classic_mutation();
        self.swap_layouts
            .set_current_tiled_layout_position(position);
        let result = self.apply_tiled_layout_candidate(Some(layout_candidate));
        self.restore_collapsed_panes_after_relayout(collapsed_panes_to_restore);
        result?;
        Ok(true)
    }
    pub fn apply_floating_swap_layout(&mut self, layout_name: &str) -> Result<bool> {
        let Some((position, layout_candidate)) =
            self.swap_layouts.floating_layout_candidate_by_name(
                layout_name,
                self.floating_panes.visible_panes_count(),
            )
        else {
            return Ok(false);
        };
        self.swap_layouts
            .set_current_floating_layout_position(position);
        self.apply_floating_layout_candidate(Some(layout_candidate))?;
        Ok(true)
    }
    pub fn previous_swap_layout(&mut self) -> Result<()> {
        let search_backwards = true;
        if self.floating_panes.panes_are_visible() {
            self.relayout_floating_panes(search_backwards)?;
        } else {
            self.relayout_tiled_panes(search_backwards)?;
        }
        Ok(())
    }
    pub fn next_swap_layout(&mut self) -> Result<()> {
        let search_backwards = false;
        if self.floating_panes.panes_are_visible() {
            self.relayout_floating_panes(search_backwards)?;
        } else {
            self.relayout_tiled_panes(search_backwards)?;
        }
        Ok(())
    }
    /// Keep the earliest output that arrived before the layout existed.
    /// Bytes past [`MAX_PENDING_VTE_BYTES`] for one pane are dropped, so a
    /// program that floods a tab that is still loading cannot grow this
    /// vector without a limit.
    fn buffer_pending_pty_bytes(&mut self, pid: u32, bytes: VteBytes, run_generation: Option<u64>) {
        if bytes.is_empty() {
            return;
        }
        let used = self.pending_pty_bytes.get(&pid).copied().unwrap_or(0);
        if used.saturating_add(bytes.len()) > MAX_PENDING_VTE_BYTES {
            // The pane does not exist yet, so there is no decoder to resume.
            // Drop the buffered prefix instead of replaying a suffix that
            // may start inside a control sequence, and note the gap.
            let mut dropped = 0usize;
            self.pending_instructions
                .retain(|instruction| match instruction {
                    BufferedTabInstruction::HandlePtyBytes(buffered_pid, _, buffered)
                        if *buffered_pid == pid =>
                    {
                        dropped = dropped.saturating_add(buffered.len());
                        false
                    },
                    BufferedTabInstruction::NoteOutputTruncated(buffered_pid)
                        if *buffered_pid == pid =>
                    {
                        false
                    },
                    _ => true,
                });
            self.pending_pty_bytes.remove(&pid);
            log::warn!(
                "pane {pid} rejected {dropped} bytes of output buffered before its tab was \
                 applied at the {MAX_PENDING_VTE_BYTES} byte ceiling"
            );
            self.pending_instructions
                .push(BufferedTabInstruction::NoteOutputTruncated(pid));
        }
        *self.pending_pty_bytes.entry(pid).or_default() += bytes.len();
        if let Some(BufferedTabInstruction::HandlePtyBytes(last_pid, last_generation, buffered)) =
            self.pending_instructions.last_mut()
        {
            if *last_pid == pid && *last_generation == run_generation {
                buffered.extend_from_slice(&bytes);
                return;
            }
        }
        self.pending_instructions
            .push(BufferedTabInstruction::HandlePtyBytes(
                pid,
                run_generation,
                bytes,
            ));
    }
    pub fn apply_buffered_instructions(&mut self) -> Result<()> {
        let buffered_instructions: Vec<BufferedTabInstruction> =
            self.pending_instructions.drain(..).collect();
        self.pending_pty_bytes.clear();
        for buffered_instruction in buffered_instructions {
            match buffered_instruction {
                BufferedTabInstruction::SetPaneSelectable(pane_id, selectable) => {
                    self.set_pane_selectable(pane_id, selectable);
                },
                BufferedTabInstruction::HandlePtyBytes(terminal_id, run_generation, bytes) => {
                    self.handle_pty_bytes_with_generation(terminal_id, bytes, run_generation)?;
                },
                BufferedTabInstruction::NoteOutputTruncated(terminal_id) => {
                    if let Some(pane) = self.get_pane_by_pid_mut(PaneId::Terminal(terminal_id)) {
                        pane.note_output_truncated();
                    }
                },
                BufferedTabInstruction::HoldPane(
                    terminal_id,
                    exit_status,
                    is_first_run,
                    run_command,
                ) => {
                    self.hold_pane(terminal_id, exit_status, is_first_run, run_command);
                },
            }
        }
        Ok(())
    }
    pub fn rename_session(&mut self, new_session_name: String) -> Result<()> {
        {
            let mode_infos = &mut self.mode_info.borrow_mut();
            for (_client_id, mode_info) in mode_infos.iter_mut() {
                mode_info.session_name = Some(new_session_name.clone());
            }
            self.default_mode_info.session_name = Some(new_session_name);
        }
        self.update_input_modes()
    }
    pub fn update_input_modes(&mut self) -> Result<()> {
        // this updates only this tab's plugins with the client's input mode
        let mode_infos = self.mode_info.borrow();
        let mut plugin_updates = vec![];
        let currently_marking_pane_group = self.currently_marking_pane_group.borrow();
        let tab_plugin_ids = self.get_plugin_ids_including_suppressed();
        for client_id in self.connected_clients.borrow().iter() {
            let mut mode_info = mode_infos
                .get(client_id)
                .unwrap_or(&self.default_mode_info)
                .clone();
            mode_info.shell = Some(self.default_shell.clone());
            mode_info.editor = self.default_editor.clone();
            mode_info.web_clients_allowed = Some(self.web_clients_allowed);
            mode_info.web_sharing = Some(self.web_sharing);
            mode_info.currently_marking_pane_group =
                currently_marking_pane_group.get(client_id).copied();
            mode_info.web_server_ip = Some(self.web_server_ip);
            mode_info.web_server_port = Some(self.web_server_port);
            mode_info.is_web_client = self
                .connected_clients_in_app
                .borrow()
                .get(&client_id)
                .copied();
            if cfg!(feature = "web_server_capability") {
                mode_info.web_server_capability = Some(true);
            } else {
                mode_info.web_server_capability = Some(false);
            }
            mode_info.pane_frame_style = Some(self.pane_frame_style);
            mode_info.hidden_bars = self.hidden_bars.clone();
            for plugin_id in self.popup_plugin_ids_for_client(*client_id) {
                plugin_updates.push((
                    Some(plugin_id),
                    Some(*client_id),
                    Event::ModeUpdate(mode_info.clone()),
                ));
            }
            for plugin_id in &tab_plugin_ids {
                plugin_updates.push((
                    Some(*plugin_id),
                    Some(*client_id),
                    Event::ModeUpdate(mode_info.clone()),
                ));
            }
        }
        if !plugin_updates.is_empty() {
            self.senders
                .send_to_plugin(PluginInstruction::Update(plugin_updates))
                .with_context(|| format!("failed to update plugins with mode info"))?;
        }
        Ok(())
    }
    fn resolve_hint_text(&self, client_id: ClientId) -> BTreeMap<usize, StyledText> {
        if let Some(focused_pane) = self.get_active_pane(client_id) {
            if focused_pane.is_held() {
                let exited = focused_pane.exited();
                let is_first_run = !exited;
                let exit_status = if exited {
                    Some(match focused_pane.exit_status() {
                        Some(exit_code) => HintExitStatus::Code(exit_code),
                        None => HintExitStatus::Exited,
                    })
                } else {
                    None
                };
                return held_hint_variants(is_first_run, exit_status);
            }
        }
        BTreeMap::new()
    }
    pub fn emit_hint_text_if_changed(&mut self) -> Result<()> {
        let connected_clients: Vec<ClientId> =
            self.connected_clients.borrow().iter().copied().collect();
        let mut plugin_updates = vec![];
        for client_id in connected_clients {
            let hint_text = self.resolve_hint_text(client_id);
            if self.last_hint_text.get(&client_id) != Some(&hint_text) {
                self.last_hint_text.insert(client_id, hint_text.clone());
                plugin_updates.push((None, Some(client_id), Event::HintText(hint_text)));
            }
        }
        if !plugin_updates.is_empty() {
            self.senders
                .send_to_plugin(PluginInstruction::Update(plugin_updates))
                .with_context(|| format!("failed to update plugins with hint text"))?;
        }
        Ok(())
    }
    pub fn clear_hint_text_cache(&mut self) {
        self.last_hint_text.clear();
    }
    fn get_selectable_tiled_content_panes(
        &self,
    ) -> impl Iterator<Item = (&PaneId, &Box<dyn Pane>)> {
        self.get_selectable_tiled_panes()
            .filter(|(_, p)| !p.borderless())
    }
    pub fn single_pane_titles(&self) -> bool {
        self.pane_frame_style.draws_titles()
            && self.get_selectable_tiled_content_panes().count() == 1
    }
    fn tab_name_is_default(&self) -> bool {
        !self.name.is_empty() && self.name == self.default_name
    }
    pub fn single_pane_tab_name(&self) -> Option<String> {
        if !self.single_pane_titles() {
            return None;
        }
        let (_, pane) = self.get_selectable_tiled_content_panes().next()?;
        let mut base = if self.tab_name_is_default() && pane.has_explicit_title() {
            pane.current_title()
        } else {
            self.name.clone()
        };
        if pane.is_held() && pane.exited() {
            match pane.exit_status() {
                Some(exit_code) => base.push_str(&format!(" [ EXIT CODE: {} ] ", exit_code)),
                None => base.push_str(" [ EXITED ] "),
            }
        }
        Some(base)
    }
    fn resolve_active_pane_scroll(&self, _client_id: ClientId) -> Option<(usize, usize)> {
        if !self.single_pane_titles() {
            return None;
        }
        let (pane_id, pane) = self.get_selectable_tiled_content_panes().next()?;
        if self.pane_is_stack_list_member(pane_id) {
            return None;
        }
        let (position, length) = pane.scroll_position();
        if position > 0 || length > 0 {
            Some((position, length))
        } else {
            None
        }
    }
    pub fn emit_active_pane_scroll_if_changed(&mut self) -> Result<()> {
        let connected_clients: Vec<ClientId> =
            self.connected_clients.borrow().iter().copied().collect();
        let mut plugin_updates = vec![];
        for client_id in connected_clients {
            let active_pane_scroll = self.resolve_active_pane_scroll(client_id);
            if self.last_active_pane_scroll.get(&client_id) != Some(&active_pane_scroll) {
                self.last_active_pane_scroll
                    .insert(client_id, active_pane_scroll);
                plugin_updates.push((
                    None,
                    Some(client_id),
                    Event::ActivePaneScroll(active_pane_scroll),
                ));
            }
        }
        if !plugin_updates.is_empty() {
            self.senders
                .send_to_plugin(PluginInstruction::Update(plugin_updates))
                .with_context(|| format!("failed to update plugins with active pane scroll"))?;
        }
        Ok(())
    }
    pub fn add_client(&mut self, client_id: ClientId, mode_info: Option<ModeInfo>) -> Result<()> {
        self.tiled_panes.move_client_focus_to_existing_panes();
        self.floating_panes.move_client_focus_to_existing_panes();
        let other_clients_exist_in_tab = { !self.connected_clients.borrow().is_empty() };
        if other_clients_exist_in_tab {
            self.floating_panes.focus_pane_for_joining_client(client_id);
            if let Some(first_active_tiled_pane_id) = self.tiled_panes.first_active_pane_id() {
                self.tiled_panes
                    .focus_pane_if_client_not_focused(first_active_tiled_pane_id, client_id);
            }
            self.connected_clients.borrow_mut().insert(client_id);
            self.mode_info.borrow_mut().insert(
                client_id,
                mode_info.unwrap_or_else(|| self.default_mode_info.clone()),
            );
        } else {
            let mut pane_ids: Vec<PaneId> = self.tiled_panes.pane_ids().copied().collect();
            if pane_ids.is_empty() {
                // no panes here, bye bye
                return Ok(());
            }
            let remembered_focus_pane_id = self
                .focus_pane_id
                .filter(|id| self.tiled_panes.panes_contain(id));
            let focus_pane_id = if let Some(id) = remembered_focus_pane_id {
                id
            } else {
                pane_ids.sort(); // TODO: make this predictable
                pane_ids.retain(|p| !self.tiled_panes.panes_to_hide_contains(*p));
                *(pane_ids.get(0).with_context(|| {
                    format!("failed to acquire id of focused pane while adding client {client_id}",)
                })?)
            };
            self.tiled_panes
                .focus_pane_if_client_not_focused(focus_pane_id, client_id);
            self.floating_panes.focus_pane_for_joining_client(client_id);
            self.connected_clients.borrow_mut().insert(client_id);
            self.mode_info.borrow_mut().insert(
                client_id,
                mode_info.unwrap_or_else(|| self.default_mode_info.clone()),
            );
        }
        self.set_force_render();
        Ok(())
    }

    pub fn change_mode_info(&mut self, mode_info: ModeInfo, client_id: ClientId) {
        self.mode_info.borrow_mut().insert(client_id, mode_info);
    }

    pub fn add_multiple_clients(
        &mut self,
        client_ids_to_mode_infos: Vec<(ClientId, ModeInfo)>,
    ) -> Result<()> {
        for (client_id, client_mode_info) in client_ids_to_mode_infos {
            self.add_client(client_id, None)
                .context("failed to add clients")?;
            self.mode_info
                .borrow_mut()
                .insert(client_id, client_mode_info);
        }
        Ok(())
    }
    pub fn remove_client(&mut self, client_id: ClientId) {
        let is_connected_to_this_tab = self.connected_clients.borrow().contains(&client_id);
        if is_connected_to_this_tab {
            let is_last_connected_client = self.connected_clients.borrow().len() == 1;
            self.focus_pane_id = if is_last_connected_client {
                self.tiled_panes.focused_pane_id(client_id)
            } else {
                None
            };
            if is_last_connected_client {
                self.forget_held_mouse_gestures();
            }
        }
        let was_dimmed = self.dimmed_clients.contains(&client_id);
        self.mode_info.borrow_mut().remove(&client_id);
        self.connected_clients.borrow_mut().remove(&client_id);
        self.tiled_panes.remove_client(client_id);
        self.current_pane_group
            .borrow_mut()
            .remove_client(&client_id);
        self.cursor_positions_and_shape.remove(&client_id);
        self.mouse_hover_pane_id.remove(&client_id);
        self.plugin_hover_pane_id.remove(&client_id);
        self.popup_hover_plugin_id.remove(&client_id);
        self.last_hint_text.remove(&client_id);
        self.last_active_pane_scroll.remove(&client_id);
        if let Some(pane_id) = self.selecting_with_mouse_in_pane.remove(&client_id) {
            if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
                pane.reset_selection(Some(client_id));
            }
        }
        if self
            .pane_being_resized_with_mouse
            .as_ref()
            .map(|state| state.client_id)
            == Some(client_id)
        {
            self.pane_being_resized_with_mouse = None;
        }
        let had_mouse_press = self.mouse_press_owner.remove(&client_id).is_some();
        if had_mouse_press && self.mouse_press_owner.is_empty() {
            self.pane_being_resized_with_mouse = None;
            self.floating_panes.forget_pane_being_moved_with_mouse();
        }
        self.mouse_help_text_visible.remove(&client_id);
        self.mouse_last_pane_id.remove(&client_id);
        self.last_mouse_activity_time.remove(&client_id);
        self.pane_drawings.remove(&client_id);
        self.mouse_click_tracker.remove(&client_id);
        if is_connected_to_this_tab || was_dimmed {
            self.set_client_dimmed(client_id, false);
            self.set_force_render();
        }
    }
    fn forget_held_mouse_gestures(&mut self) {
        let selections: Vec<(ClientId, PaneId)> =
            self.selecting_with_mouse_in_pane.drain().collect();
        for (client_id, pane_id) in selections {
            if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
                pane.reset_selection(Some(client_id));
            }
        }
        self.pane_being_resized_with_mouse = None;
        self.floating_panes.forget_pane_being_moved_with_mouse();
    }
    pub fn drain_connected_clients(
        &mut self,
        clients_to_drain: Option<Vec<ClientId>>,
    ) -> Vec<(ClientId, ModeInfo)> {
        // None => all clients
        let mut client_ids_to_mode_infos = vec![];
        let clients_to_drain = clients_to_drain
            .unwrap_or_else(|| self.connected_clients.borrow_mut().drain().collect());
        for client_id in clients_to_drain {
            client_ids_to_mode_infos.push(self.drain_single_client(client_id));
        }
        client_ids_to_mode_infos
    }
    pub fn drain_single_client(&mut self, client_id: ClientId) -> (ClientId, ModeInfo) {
        let client_mode_info = self
            .mode_info
            .borrow_mut()
            .remove(&client_id)
            .unwrap_or_else(|| self.default_mode_info.clone());
        self.connected_clients.borrow_mut().remove(&client_id);
        self.pane_drawings.remove(&client_id);
        self.mouse_click_tracker.remove(&client_id);
        (client_id, client_mode_info)
    }
    pub fn has_no_connected_clients(&self) -> bool {
        self.connected_clients.borrow().is_empty()
    }
    pub fn pane_id_is_floating(&self, pane_id: &PaneId) -> bool {
        self.floating_panes.panes_contain(pane_id)
    }
    pub fn toggle_pane_embed_or_floating(&mut self, client_id: ClientId) -> Result<()> {
        let err_context =
            || format!("failed to toggle embedded/floating pane for client {client_id}");
        if self.tiled_panes.fullscreen_is_active() {
            self.tiled_panes.unset_fullscreen();
        }
        if self.floating_panes.panes_are_visible() {
            if let Some(focused_floating_pane_id) = self.floating_panes.active_pane_id(client_id) {
                if self.tiled_panes.has_room_for_new_pane() {
                    let floating_pane_to_embed = self
                        .extract_pane(focused_floating_pane_id, true)
                        .with_context(|| format!(
                        "failed to find floating pane (ID: {focused_floating_pane_id:?}) to embed for client {client_id}",
                    ))
                        .with_context(err_context)?;
                    self.hide_floating_panes();
                    self.add_tiled_pane(
                        floating_pane_to_embed,
                        focused_floating_pane_id,
                        false,
                        Some(client_id),
                    )?;
                }
            }
        } else if let Some(focused_pane_id) = self.tiled_panes.focused_pane_id(client_id) {
            if self.get_selectable_tiled_panes().count() <= 1
                && !self.pane_is_stack_list_member(&focused_pane_id)
            {
                // don't close the only pane on screen...
                return Ok(());
            }
            if let Some(embedded_pane_to_float) = self.extract_pane(focused_pane_id, true) {
                self.show_floating_panes();
                self.add_floating_pane(
                    embedded_pane_to_float,
                    focused_pane_id,
                    None,
                    true,
                    Some(client_id),
                )?;
            }
        }
        Ok(())
    }
    pub fn toggle_pane_embed_or_floating_for_pane_id(
        &mut self,
        pane_id: PaneId,
        client_id: Option<ClientId>,
    ) -> Result<()> {
        let err_context = || {
            format!(
                "failed to toggle embedded/floating pane for pane_id {:?}",
                pane_id
            )
        };
        if self.tiled_panes.fullscreen_is_active() {
            self.tiled_panes.unset_fullscreen();
        }
        if self.floating_panes.panes_contain(&pane_id) {
            if self.tiled_panes.has_room_for_new_pane() {
                let floating_pane_to_embed = self
                    .extract_pane(pane_id, true)
                    .with_context(|| {
                        format!("failed to find floating pane (ID: {pane_id:?}) to embed",)
                    })
                    .with_context(err_context)?;
                self.add_tiled_pane(floating_pane_to_embed, pane_id, false, client_id)?;
            }
        } else if self.tiled_panes.panes_contain(&pane_id) {
            if self.get_selectable_tiled_panes().count() <= 1
                && !self.pane_is_stack_list_member(&pane_id)
            {
                log::error!("Cannot float the last tiled pane...");
                // don't close the only pane on screen...
                return Ok(());
            }
            if let Some(embedded_pane_to_float) = self.extract_pane(pane_id, true) {
                self.add_floating_pane(embedded_pane_to_float, pane_id, None, true, client_id)?;
            }
        } else if self.pane_is_hidden_stack_list_member(&pane_id) {
            if let Some(hidden_member_to_float) = self.extract_pane(pane_id, true) {
                self.add_floating_pane(hidden_member_to_float, pane_id, None, true, client_id)?;
            }
        }
        Ok(())
    }
    pub fn move_pane_between_layers(
        &mut self,
        pane_id: PaneId,
        client_id: Option<ClientId>,
    ) -> Result<()> {
        let client_id =
            client_id.filter(|client_id| self.connected_clients.borrow().contains(client_id));
        let was_floating = self.floating_panes.panes_contain(&pane_id);
        self.toggle_pane_embed_or_floating_for_pane_id(pane_id, client_id)?;
        let is_floating = self.floating_panes.panes_contain(&pane_id);
        if was_floating && !is_floating && self.tiled_panes.panes_contain(&pane_id) {
            self.hide_floating_panes();
            match client_id {
                Some(client_id) => self.tiled_panes.focus_pane(pane_id, client_id),
                None => self.tiled_panes.focus_pane_for_all_clients(pane_id),
            }
        } else if !was_floating && is_floating {
            self.show_floating_panes();
            match client_id {
                Some(client_id) => self.floating_panes.focus_pane(pane_id, client_id),
                None => self.floating_panes.focus_pane_for_all_clients(pane_id),
            }
        }
        Ok(())
    }
    pub fn toggle_floating_panes(
        &mut self,
        client_id: Option<ClientId>,
        default_shell: Option<TerminalAction>,
        completion_tx: Option<NotificationEnd>,
    ) -> Result<()> {
        if self.floating_panes.panes_are_visible() {
            self.hide_floating_panes();
            self.set_force_render();
        } else {
            self.show_floating_panes();
            match self.floating_panes.last_selectable_floating_pane_id() {
                Some(last_selectable_floating_pane_id) => match client_id {
                    Some(client_id) => {
                        if !self.floating_panes.active_panes_contain(&client_id) {
                            self.floating_panes
                                .focus_pane(last_selectable_floating_pane_id, client_id);
                        }
                    },
                    None => {
                        self.floating_panes
                            .focus_pane_for_all_clients(last_selectable_floating_pane_id);
                    },
                },
                None => {
                    let name = None;
                    let client_id_or_tab_index = match client_id {
                        Some(client_id) => ClientTabIndexOrPaneId::ClientId(client_id),
                        None => ClientTabIndexOrPaneId::TabIndex(self.id),
                    };
                    let should_start_suppressed = false;
                    let instruction = PtyInstruction::SpawnTerminal(
                        default_shell,
                        name,
                        NewPanePlacement::Floating(None),
                        should_start_suppressed,
                        client_id_or_tab_index,
                        completion_tx,
                        false, // set_blocking
                        None,
                    );
                    self.senders
                        .send_to_pty(instruction)
                        .with_context(|| format!("failed to open a floating pane for client"))?;
                },
            }
            self.floating_panes.set_force_render();
        }
        self.set_force_render();
        Ok(())
    }
    fn normalize_invoked_with_for_default_shell(&self, invoked_with: Option<Run>) -> Option<Run> {
        let default_shell_run_command = Run::Command(RunCommand {
            command: self.default_shell.clone(),
            use_terminal_title: true,
            ..Default::default()
        });
        if invoked_with == Some(default_shell_run_command) {
            None
        } else {
            invoked_with
        }
    }
    pub fn new_pane(
        &mut self,
        pid: PaneId,
        initial_pane_title: Option<String>,
        invoked_with: Option<Run>,
        start_suppressed: bool,
        should_focus_pane: bool,
        new_pane_placement: NewPanePlacement,
        client_id: Option<ClientId>,
        blocking_notification: Option<NotificationEnd>,
    ) -> Result<()> {
        let invoked_with = self.normalize_invoked_with_for_default_shell(invoked_with);
        let border_style = new_pane_placement.get_border_style();
        let result = match new_pane_placement {
            NewPanePlacement::NoPreference { borderless, .. } => self.new_no_preference_pane(
                pid,
                initial_pane_title,
                invoked_with,
                start_suppressed,
                should_focus_pane,
                client_id,
                blocking_notification,
                borderless,
            ),
            NewPanePlacement::Tiled {
                direction: None,
                borderless,
                ..
            } => self.new_tiled_pane(
                pid,
                initial_pane_title,
                invoked_with,
                start_suppressed,
                should_focus_pane,
                client_id,
                blocking_notification,
                borderless,
            ),
            NewPanePlacement::Tiled {
                direction: Some(direction),
                borderless,
                ..
            } => {
                let is_vertical = direction == Direction::Left || direction == Direction::Right;
                let focused_client_id = client_id.filter(|_| should_focus_pane);
                match focused_client_id {
                    Some(client_id) => {
                        if is_vertical {
                            self.vertical_split(
                                pid,
                                initial_pane_title,
                                client_id,
                                blocking_notification,
                                borderless,
                            )?;
                        } else {
                            self.horizontal_split(
                                pid,
                                initial_pane_title,
                                client_id,
                                blocking_notification,
                                borderless,
                            )?;
                        }
                    },
                    None => {
                        let target_pane_id = client_id
                            .and_then(|client_id| self.tiled_panes.get_active_pane_id(client_id))
                            .or_else(|| self.tiled_panes.first_selectable_pane_id());
                        match target_pane_id {
                            Some(target_pane_id) if is_vertical => {
                                self.vertical_split_of_pane_id(
                                    pid,
                                    initial_pane_title,
                                    invoked_with,
                                    target_pane_id,
                                    blocking_notification,
                                    borderless,
                                )?;
                            },
                            Some(target_pane_id) => {
                                self.horizontal_split_of_pane_id(
                                    pid,
                                    initial_pane_title,
                                    invoked_with,
                                    target_pane_id,
                                    blocking_notification,
                                    borderless,
                                )?;
                            },
                            None => {
                                self.new_tiled_pane(
                                    pid,
                                    initial_pane_title,
                                    invoked_with,
                                    start_suppressed,
                                    should_focus_pane,
                                    client_id,
                                    blocking_notification,
                                    borderless,
                                )?;
                            },
                        }
                    },
                }
                Ok(())
            },
            NewPanePlacement::Floating(floating_pane_coordinates) => self.new_floating_pane(
                pid,
                initial_pane_title,
                invoked_with,
                start_suppressed,
                should_focus_pane,
                floating_pane_coordinates,
                blocking_notification,
            ),
            NewPanePlacement::InPlace {
                pane_id_to_replace,
                close_replaced_pane,
                borderless,
                ..
            } => self.new_in_place_pane(
                pid,
                initial_pane_title,
                invoked_with,
                pane_id_to_replace.map(|id| id.into()),
                close_replaced_pane,
                client_id,
                blocking_notification,
                borderless,
            ),
            NewPanePlacement::Stacked {
                pane_id_to_stack_under,
                borderless,
                ..
            } => self.new_stacked_pane(
                pid,
                initial_pane_title,
                invoked_with,
                start_suppressed,
                should_focus_pane,
                pane_id_to_stack_under.map(|id| id.into()),
                client_id,
                blocking_notification,
                borderless,
            ),
        };
        if let Some(border_style) = border_style {
            self.set_pane_border_style(pid, border_style);
        }
        result
    }
    pub fn new_no_preference_pane(
        &mut self,
        pid: PaneId,
        initial_pane_title: Option<String>,
        invoked_with: Option<Run>,
        start_suppressed: bool,
        should_focus_pane: bool,
        client_id: Option<ClientId>,
        blocking_notification: Option<NotificationEnd>,
        borderless: Option<bool>,
    ) -> Result<()> {
        let err_context = || format!("failed to create new pane with id {pid:?}");
        self.close_down_to_max_terminals()
            .with_context(err_context)
            .non_fatal();
        if matches!(pid, PaneId::Plugin(_)) && self.senders.to_plugin.is_none() {
            self.close_unplaced_pane_id(
                pid,
                blocking_notification,
                None,
                PaneNotCreatedReason::PluginThreadUnavailable,
            );
            return Ok(());
        }
        let mut new_pane = match pid {
            PaneId::Terminal(term_pid) => {
                let next_terminal_position = self.get_next_terminal_position();
                Box::new(
                    TerminalPane::new(
                        term_pid,
                        PaneGeom::default(), // this will be filled out later
                        self.style,
                        next_terminal_position,
                        initial_pane_title.clone().unwrap_or_default(),
                        self.character_cell_size.clone(),
                        self.sixel_image_store.clone(),
                        self.kitty_image_store.clone(),
                        self.terminal_emulator_colors.clone(),
                        self.terminal_emulator_color_codes.clone(),
                        initial_pane_title,
                        invoked_with,
                        self.debug,
                        self.arrow_fonts,
                        self.styled_underlines,
                        self.osc8_hyperlinks,
                        self.explicitly_disable_kitty_keyboard_protocol,
                        blocking_notification,
                    )
                    .with_grapheme_clusters(self.grapheme_clusters),
                ) as Box<dyn Pane>
            },
            PaneId::Plugin(plugin_pid) => {
                Box::new(PluginPane::new(
                    plugin_pid,
                    PaneGeom::default(), // this will be filled out later
                    self.senders
                        .to_plugin
                        .as_ref()
                        .with_context(err_context)?
                        .clone(),
                    initial_pane_title.unwrap_or("".to_owned()),
                    String::new(),
                    self.sixel_image_store.clone(),
                    self.kitty_image_store.clone(),
                    self.terminal_emulator_colors.clone(),
                    self.terminal_emulator_color_codes.clone(),
                    self.character_cell_size.clone(),
                    self.connected_clients_in_app
                        .borrow()
                        .keys()
                        .copied()
                        .collect(),
                    self.style,
                    invoked_with,
                    self.debug,
                    self.arrow_fonts,
                    self.styled_underlines,
                )) as Box<dyn Pane>
            },
        };

        if let Some(borderless) = borderless {
            new_pane.set_borderless(borderless);
        }

        if start_suppressed {
            // this pane needs to start in the background (suppressed), only accessible if a plugin takes it out
            // of there in one way or another
            // we need to do some bookkeeping for this pane, namely setting its geom and
            // content_offset so that things will appear properly in the terminal - we set it to
            // the default geom of the first floating pane - this is just in order to give it some
            // reasonable size, when it is shown - if needed - it will be given the proper geom as if it were
            // resized
            let viewport = { self.viewport.borrow().clone() };
            let new_pane_geom = half_size_middle_geom(&viewport, 0);
            new_pane.set_active_at(Instant::now());
            new_pane.set_geom(new_pane_geom);
            new_pane.set_content_offset(Offset::frame(1));
            resize_pty!(
                new_pane,
                self.os_api,
                self.senders,
                self.character_cell_size
            )
            .with_context(err_context)
            .non_fatal();
            let is_scrollback_editor = false;
            self.insert_suppressed_pane(pid, (is_scrollback_editor, new_pane));
            Ok(())
        } else if should_focus_pane {
            if self.floating_panes.panes_are_visible() {
                self.add_new_floating_pane(new_pane, pid, None, true, client_id)
            } else {
                self.add_new_tiled_pane(new_pane, pid, false, client_id)
            }
        } else {
            if self.floating_panes.panes_are_visible() {
                self.add_new_floating_pane(new_pane, pid, None, false, client_id)
            } else {
                self.add_new_tiled_pane(new_pane, pid, false, None)
            }
        }
    }
    pub fn new_tiled_pane(
        &mut self,
        pid: PaneId,
        initial_pane_title: Option<String>,
        invoked_with: Option<Run>,
        start_suppressed: bool,
        should_focus_pane: bool,
        client_id: Option<ClientId>,
        blocking_notification: Option<NotificationEnd>,
        borderless: Option<bool>,
    ) -> Result<()> {
        let err_context = || format!("failed to create new pane with id {pid:?}");
        if should_focus_pane {
            self.hide_floating_panes();
        }
        self.close_down_to_max_terminals()
            .with_context(err_context)
            .non_fatal();
        if matches!(pid, PaneId::Plugin(_)) && self.senders.to_plugin.is_none() {
            self.close_unplaced_pane_id(
                pid,
                blocking_notification,
                None,
                PaneNotCreatedReason::PluginThreadUnavailable,
            );
            return Ok(());
        }
        let mut new_pane = match pid {
            PaneId::Terminal(term_pid) => {
                let next_terminal_position = self.get_next_terminal_position();
                Box::new(
                    TerminalPane::new(
                        term_pid,
                        PaneGeom::default(), // this will be filled out later
                        self.style,
                        next_terminal_position,
                        initial_pane_title.clone().unwrap_or_default(),
                        self.character_cell_size.clone(),
                        self.sixel_image_store.clone(),
                        self.kitty_image_store.clone(),
                        self.terminal_emulator_colors.clone(),
                        self.terminal_emulator_color_codes.clone(),
                        initial_pane_title,
                        invoked_with,
                        self.debug,
                        self.arrow_fonts,
                        self.styled_underlines,
                        self.osc8_hyperlinks,
                        self.explicitly_disable_kitty_keyboard_protocol,
                        blocking_notification,
                    )
                    .with_grapheme_clusters(self.grapheme_clusters),
                ) as Box<dyn Pane>
            },
            PaneId::Plugin(plugin_pid) => {
                Box::new(PluginPane::new(
                    plugin_pid,
                    PaneGeom::default(), // this will be filled out later
                    self.senders
                        .to_plugin
                        .as_ref()
                        .with_context(err_context)?
                        .clone(),
                    initial_pane_title.unwrap_or("".to_owned()),
                    String::new(),
                    self.sixel_image_store.clone(),
                    self.kitty_image_store.clone(),
                    self.terminal_emulator_colors.clone(),
                    self.terminal_emulator_color_codes.clone(),
                    self.character_cell_size.clone(),
                    self.connected_clients_in_app
                        .borrow()
                        .keys()
                        .copied()
                        .collect(),
                    self.style,
                    invoked_with,
                    self.debug,
                    self.arrow_fonts,
                    self.styled_underlines,
                )) as Box<dyn Pane>
            },
        };

        if let Some(borderless) = borderless {
            new_pane.set_borderless(borderless);
        }

        if start_suppressed {
            // this pane needs to start in the background (suppressed), only accessible if a plugin takes it out
            // of there in one way or another
            // we need to do some bookkeeping for this pane, namely setting its geom and
            // content_offset so that things will appear properly in the terminal - we set it to
            // the default geom of the first floating pane - this is just in order to give it some
            // reasonable size, when it is shown - if needed - it will be given the proper geom as if it were
            // resized
            let viewport = { self.viewport.borrow().clone() };
            let new_pane_geom = half_size_middle_geom(&viewport, 0);
            new_pane.set_active_at(Instant::now());
            new_pane.set_geom(new_pane_geom);
            new_pane.set_content_offset(Offset::frame(1));
            resize_pty!(
                new_pane,
                self.os_api,
                self.senders,
                self.character_cell_size
            )
            .with_context(err_context)
            .non_fatal();
            let is_scrollback_editor = false;
            self.insert_suppressed_pane(pid, (is_scrollback_editor, new_pane));
            Ok(())
        } else {
            let focus_client_id = if should_focus_pane { client_id } else { None };
            self.add_new_tiled_pane(new_pane, pid, false, focus_client_id)
        }
    }
    pub fn new_floating_pane(
        &mut self,
        pid: PaneId,
        initial_pane_title: Option<String>,
        invoked_with: Option<Run>,
        start_suppressed: bool,
        should_focus_pane: bool,
        floating_pane_coordinates: Option<FloatingPaneCoordinates>,
        blocking_notification: Option<NotificationEnd>,
    ) -> Result<()> {
        let err_context = || format!("failed to create new pane with id {pid:?}");
        if should_focus_pane {
            self.show_floating_panes();
        }
        self.close_down_to_max_terminals()
            .with_context(err_context)
            .non_fatal();
        if matches!(pid, PaneId::Plugin(_)) && self.senders.to_plugin.is_none() {
            self.close_unplaced_pane_id(
                pid,
                blocking_notification,
                None,
                PaneNotCreatedReason::PluginThreadUnavailable,
            );
            return Ok(());
        }
        let mut new_pane = match pid {
            PaneId::Terminal(term_pid) => {
                let next_terminal_position = self.get_next_terminal_position();
                Box::new(
                    TerminalPane::new(
                        term_pid,
                        PaneGeom::default(), // this will be filled out later
                        self.style,
                        next_terminal_position,
                        initial_pane_title.clone().unwrap_or_default(),
                        self.character_cell_size.clone(),
                        self.sixel_image_store.clone(),
                        self.kitty_image_store.clone(),
                        self.terminal_emulator_colors.clone(),
                        self.terminal_emulator_color_codes.clone(),
                        initial_pane_title,
                        invoked_with,
                        self.debug,
                        self.arrow_fonts,
                        self.styled_underlines,
                        self.osc8_hyperlinks,
                        self.explicitly_disable_kitty_keyboard_protocol,
                        blocking_notification,
                    )
                    .with_grapheme_clusters(self.grapheme_clusters),
                ) as Box<dyn Pane>
            },
            PaneId::Plugin(plugin_pid) => {
                Box::new(PluginPane::new(
                    plugin_pid,
                    PaneGeom::default(), // this will be filled out later
                    self.senders
                        .to_plugin
                        .as_ref()
                        .with_context(err_context)?
                        .clone(),
                    initial_pane_title.unwrap_or("".to_owned()),
                    String::new(),
                    self.sixel_image_store.clone(),
                    self.kitty_image_store.clone(),
                    self.terminal_emulator_colors.clone(),
                    self.terminal_emulator_color_codes.clone(),
                    self.character_cell_size.clone(),
                    self.connected_clients_in_app
                        .borrow()
                        .keys()
                        .copied()
                        .collect(),
                    self.style,
                    invoked_with,
                    self.debug,
                    self.arrow_fonts,
                    self.styled_underlines,
                )) as Box<dyn Pane>
            },
        };

        if start_suppressed {
            // this pane needs to start in the background (suppressed), only accessible if a plugin takes it out
            // of there in one way or another
            // we need to do some bookkeeping for this pane, namely setting its geom and
            // content_offset so that things will appear properly in the terminal - we set it to
            // the default geom of the first floating pane - this is just in order to give it some
            // reasonable size, when it is shown - if needed - it will be given the proper geom as if it were
            // resized
            let viewport = { self.viewport.borrow().clone() };
            let new_pane_geom = half_size_middle_geom(&viewport, 0);
            new_pane.set_active_at(Instant::now());
            new_pane.set_geom(new_pane_geom);
            new_pane.set_content_offset(Offset::frame(1));
            resize_pty!(
                new_pane,
                self.os_api,
                self.senders,
                self.character_cell_size
            )
            .with_context(err_context)
            .non_fatal();
            let is_scrollback_editor = false;
            self.insert_suppressed_pane(pid, (is_scrollback_editor, new_pane));
            Ok(())
        } else {
            self.add_new_floating_pane(
                new_pane,
                pid,
                floating_pane_coordinates,
                should_focus_pane,
                None,
            )
        }
    }
    pub fn new_in_place_pane(
        &mut self,
        pid: PaneId,
        initial_pane_title: Option<String>,
        invoked_with: Option<Run>,
        pane_id_to_replace: Option<PaneId>,
        close_replaced_pane: bool,
        client_id: Option<ClientId>,
        blocking_notification: Option<NotificationEnd>,
        borderless: Option<bool>,
    ) -> Result<()> {
        match (pane_id_to_replace, client_id) {
            (Some(pane_id_to_replace), _) => {
                self.suppress_pane_and_replace_with_pid(
                    pane_id_to_replace,
                    pid,
                    close_replaced_pane,
                    invoked_with,
                    blocking_notification,
                    borderless,
                )?;
            },
            (None, Some(client_id)) => match self.get_active_pane_id(client_id) {
                Some(active_pane_id) => {
                    self.suppress_pane_and_replace_with_pid(
                        active_pane_id,
                        pid,
                        close_replaced_pane,
                        invoked_with,
                        blocking_notification,
                        borderless,
                    )?;
                },
                None => {
                    log::error!("Cannot find active pane");
                    self.close_unplaced_pane_id(
                        pid,
                        blocking_notification,
                        Some(client_id),
                        PaneNotCreatedReason::PaneToReplaceNotFound,
                    );
                    return Ok(());
                },
            },
            _ => {
                log::error!("Must have pane id to replace or client id to start pane in place>");
                self.close_unplaced_pane_id(
                    pid,
                    blocking_notification,
                    None,
                    PaneNotCreatedReason::NoClientOrTargetPane,
                );
                return Ok(());
            },
        }
        if let Some(initial_pane_title) = initial_pane_title {
            let _ = self.rename_pane(initial_pane_title.as_bytes().to_vec(), pid);
        }
        Ok(())
    }
    pub fn new_stacked_pane(
        &mut self,
        pid: PaneId,
        initial_pane_title: Option<String>,
        invoked_with: Option<Run>,
        start_suppressed: bool,
        should_focus_pane: bool,
        pane_id_to_stack_under: Option<PaneId>,
        client_id: Option<ClientId>,
        blocking_notification: Option<NotificationEnd>,
        borderless: Option<bool>,
    ) -> Result<()> {
        let err_context = || format!("failed to create new pane with id {pid:?}");
        if should_focus_pane {
            self.hide_floating_panes();
        }
        self.close_down_to_max_terminals()
            .with_context(err_context)
            .non_fatal();
        if matches!(pid, PaneId::Plugin(_)) && self.senders.to_plugin.is_none() {
            self.close_unplaced_pane_id(
                pid,
                blocking_notification,
                None,
                PaneNotCreatedReason::PluginThreadUnavailable,
            );
            return Ok(());
        }
        let mut new_pane = match pid {
            PaneId::Terminal(term_pid) => {
                let next_terminal_position = self.get_next_terminal_position();
                Box::new(
                    TerminalPane::new(
                        term_pid,
                        PaneGeom::default(), // this will be filled out later
                        self.style,
                        next_terminal_position,
                        initial_pane_title.clone().unwrap_or_default(),
                        self.character_cell_size.clone(),
                        self.sixel_image_store.clone(),
                        self.kitty_image_store.clone(),
                        self.terminal_emulator_colors.clone(),
                        self.terminal_emulator_color_codes.clone(),
                        initial_pane_title,
                        invoked_with,
                        self.debug,
                        self.arrow_fonts,
                        self.styled_underlines,
                        self.osc8_hyperlinks,
                        self.explicitly_disable_kitty_keyboard_protocol,
                        blocking_notification,
                    )
                    .with_grapheme_clusters(self.grapheme_clusters),
                ) as Box<dyn Pane>
            },
            PaneId::Plugin(plugin_pid) => {
                Box::new(PluginPane::new(
                    plugin_pid,
                    PaneGeom::default(), // this will be filled out later
                    self.senders
                        .to_plugin
                        .as_ref()
                        .with_context(err_context)?
                        .clone(),
                    initial_pane_title.unwrap_or("".to_owned()),
                    String::new(),
                    self.sixel_image_store.clone(),
                    self.kitty_image_store.clone(),
                    self.terminal_emulator_colors.clone(),
                    self.terminal_emulator_color_codes.clone(),
                    self.character_cell_size.clone(),
                    self.connected_clients_in_app
                        .borrow()
                        .keys()
                        .copied()
                        .collect(),
                    self.style,
                    invoked_with,
                    self.debug,
                    self.arrow_fonts,
                    self.styled_underlines,
                )) as Box<dyn Pane>
            },
        };

        if let Some(borderless) = borderless {
            new_pane.set_borderless(borderless);
        }

        if start_suppressed {
            // this pane needs to start in the background (suppressed), only accessible if a plugin takes it out
            // of there in one way or another
            // we need to do some bookkeeping for this pane, namely setting its geom and
            // content_offset so that things will appear properly in the terminal - we set it to
            // the default geom of the first floating pane - this is just in order to give it some
            // reasonable size, when it is shown - if needed - it will be given the proper geom as if it were
            // resized
            let viewport = { self.viewport.borrow().clone() };
            let new_pane_geom = half_size_middle_geom(&viewport, 0);
            new_pane.set_active_at(Instant::now());
            new_pane.set_geom(new_pane_geom);
            new_pane.set_content_offset(Offset::frame(1));
            resize_pty!(
                new_pane,
                self.os_api,
                self.senders,
                self.character_cell_size
            )
            .with_context(err_context)
            .non_fatal();
            let is_scrollback_editor = false;
            self.insert_suppressed_pane(pid, (is_scrollback_editor, new_pane));
            Ok(())
        } else {
            if let Some(pane_id_to_stack_under) = pane_id_to_stack_under {
                self.add_stacked_pane_to_pane_id(
                    new_pane,
                    pid,
                    pane_id_to_stack_under,
                    should_focus_pane,
                )
            } else if let Some(client_id) = client_id {
                self.add_stacked_pane_to_active_pane(new_pane, pid, client_id, should_focus_pane)
            } else {
                log::error!("Must have client id or pane id to stack pane");
                self.close_unplaced_pane(
                    new_pane,
                    None,
                    PaneNotCreatedReason::NoClientOrTargetPane,
                );
                Ok(())
            }
        }
    }
    pub fn replace_active_pane_with_editor_pane(
        &mut self,
        pid: PaneId,
        client_id: ClientId,
    ) -> Result<()> {
        // this method creates a new pane from pid and replaces it with the active pane
        // the active pane is then suppressed (hidden and not rendered) until the current
        // created pane is closed, in which case it will be replaced back by it
        let err_context = || format!("failed to suppress active pane for client {client_id}");

        match pid {
            PaneId::Terminal(pid) => {
                let new_pane = self.new_scrollback_editor_pane(pid);
                let replaced_pane = if self.floating_panes.panes_are_visible() {
                    self.floating_panes
                        .replace_active_pane(Box::new(new_pane), client_id)
                } else {
                    self.tiled_panes
                        .replace_active_pane(Box::new(new_pane), client_id)
                };
                match replaced_pane {
                    Ok(replaced_pane) => {
                        self.track_stack_list_member_id_swap(
                            replaced_pane.pid(),
                            PaneId::Terminal(pid),
                        );
                        self.insert_scrollback_editor_replaced_pane(replaced_pane, pid);
                        self.get_active_pane(client_id)
                            .with_context(|| format!("no active pane found for client {client_id}"))
                            .and_then(|current_active_pane| {
                                resize_pty!(
                                    current_active_pane,
                                    self.os_api,
                                    self.senders,
                                    self.character_cell_size
                                )
                            })
                            .with_context(err_context)?;
                    },
                    Err(new_pane) => {
                        Err::<(), _>(anyhow!(
                            "Could not find editor pane to replace - is no pane focused?"
                        ))
                        .with_context(err_context)
                        .non_fatal();
                        self.close_unplaced_pane(
                            new_pane,
                            Some(client_id),
                            PaneNotCreatedReason::PaneToReplaceNotFound,
                        );
                    },
                }
            },
            PaneId::Plugin(_) => {
                log::error!("Editing in a plugin pane is not supported");
                self.close_unplaced_pane_id(
                    pid,
                    None,
                    Some(client_id),
                    PaneNotCreatedReason::EditingNotSupportedInPluginPanes,
                );
            },
        }
        Ok(())
    }
    pub fn replace_pane_with_editor_pane(
        &mut self,
        pid: PaneId,
        pane_id_to_replace: PaneId,
    ) -> Result<()> {
        // this method creates a new pane from pid and replaces it with the pane with the given pane_id_to_replace
        // the pane with the given pane_id_to_replace is then suppressed (hidden and not rendered) until the current
        // created pane is closed, in which case it will be replaced back by it
        let err_context = || format!("failed to suppress pane");

        match pid {
            PaneId::Terminal(pid) => {
                let new_pane: Box<dyn Pane> = Box::new(self.new_scrollback_editor_pane(pid));
                if let Some(root) = self.visible_restoration_root_for_pane(pane_id_to_replace) {
                    let mut current = root;
                    while current != pane_id_to_replace {
                        let Some(next) = self
                            .suppressed_panes
                            .get(&current)
                            .map(|(_, pane)| pane.pid())
                        else {
                            let error = anyhow!(
                                "Could not find the restoration chain for pane {:?}",
                                pane_id_to_replace
                            );
                            Err::<(), _>(error).with_context(err_context).non_fatal();
                            self.close_unplaced_pane(
                                new_pane,
                                None,
                                PaneNotCreatedReason::PaneToReplaceNotFound,
                            );
                            return Ok(());
                        };
                        match self.replace_pane_with_suppressed_pane(current) {
                            Ok(Some(old_visible)) => {
                                let old_visible_id = old_visible.pid();
                                drop(old_visible);
                                self.close_pane(old_visible_id, true, None);
                                let _ = self
                                    .senders
                                    .send_to_pty(PtyInstruction::ClosePane(old_visible_id, None));
                            },
                            Ok(None) => {},
                            Err(error) => {
                                Err::<(), _>(error).with_context(err_context).non_fatal();
                                self.close_unplaced_pane(
                                    new_pane,
                                    None,
                                    PaneNotCreatedReason::PaneToReplaceNotFound,
                                );
                                return Ok(());
                            },
                        }
                        current = next;
                    }
                }
                let replaced_pane = if self.floating_panes.panes_contain(&pane_id_to_replace) {
                    self.floating_panes
                        .replace_pane(pane_id_to_replace, new_pane)
                } else if self.tiled_panes.panes_contain(&pane_id_to_replace) {
                    self.tiled_panes.replace_pane(pane_id_to_replace, new_pane)
                } else {
                    log::error!(
                        "Cannot replace pane {:?} with an editor",
                        pane_id_to_replace
                    );
                    Err(new_pane)
                };
                match replaced_pane {
                    Ok(replaced_pane) => {
                        resize_pty!(
                            replaced_pane,
                            self.os_api,
                            self.senders,
                            self.character_cell_size
                        )
                        .non_fatal();
                        self.track_stack_list_member_id_swap(
                            pane_id_to_replace,
                            PaneId::Terminal(pid),
                        );
                        self.insert_scrollback_editor_replaced_pane(replaced_pane, pid);
                    },
                    Err(new_pane) => {
                        Err::<(), _>(anyhow!("Could not find editor pane to replace"))
                            .with_context(err_context)
                            .non_fatal();
                        self.close_unplaced_pane(
                            new_pane,
                            None,
                            PaneNotCreatedReason::PaneToReplaceNotFound,
                        );
                    },
                }
            },
            PaneId::Plugin(_) => {
                log::error!("Editing in a plugin pane is not supported");
                self.close_unplaced_pane_id(
                    pid,
                    None,
                    None,
                    PaneNotCreatedReason::EditingNotSupportedInPluginPanes,
                );
            },
        }
        Ok(())
    }
    pub fn suppress_pane_and_replace_with_pid(
        &mut self,
        old_pane_id: PaneId,
        new_pane_id: PaneId,
        close_replaced_pane: bool,
        run: Option<Run>,
        completion_tx: Option<NotificationEnd>,
        borderless: Option<bool>,
    ) -> Result<()> {
        // this method creates a new pane from pid and replaces it with the active pane
        // the active pane is then suppressed (hidden and not rendered) until the current
        // created pane is closed, in which case it will be replaced back by it
        let err_context = || format!("failed to suppress active pane");

        match new_pane_id {
            PaneId::Terminal(new_pane_id) => {
                let next_terminal_position = self.get_next_terminal_position(); // TODO: this is not accurate in this case
                let mut new_pane = TerminalPane::new(
                    new_pane_id,
                    PaneGeom::default(), // the initial size will be set later
                    self.style,
                    next_terminal_position,
                    String::new(),
                    self.character_cell_size.clone(),
                    self.sixel_image_store.clone(),
                    self.kitty_image_store.clone(),
                    self.terminal_emulator_colors.clone(),
                    self.terminal_emulator_color_codes.clone(),
                    None,
                    run,
                    self.debug,
                    self.arrow_fonts,
                    self.styled_underlines,
                    self.osc8_hyperlinks,
                    self.explicitly_disable_kitty_keyboard_protocol,
                    completion_tx,
                )
                .with_grapheme_clusters(self.grapheme_clusters);
                if let Some(supported) = self.kitty_host_support {
                    new_pane.update_kitty_host_support(supported);
                }
                if let Some(supported) = self.sixel_host_support {
                    new_pane.update_sixel_host_support(supported);
                }
                if let Some(borderless) = borderless {
                    new_pane.set_borderless(borderless);
                }
                let replaced_pane = if self.floating_panes.panes_contain(&old_pane_id) {
                    self.floating_panes
                        .replace_pane(old_pane_id, Box::new(new_pane))
                } else {
                    self.tiled_panes
                        .replace_pane(old_pane_id, Box::new(new_pane))
                };
                let replaced_pane = match replaced_pane {
                    Ok(replaced_pane) => replaced_pane,
                    Err(new_pane) => {
                        self.close_unplaced_pane(
                            new_pane,
                            None,
                            PaneNotCreatedReason::PaneToReplaceNotFound,
                        );
                        return Ok(());
                    },
                };
                self.track_stack_list_member_id_swap(old_pane_id, PaneId::Terminal(new_pane_id));
                if close_replaced_pane {
                    self.senders
                        .send_to_pty(PtyInstruction::ClosePane(replaced_pane.pid(), None))
                        .with_context(err_context)?;
                    drop(replaced_pane);
                } else {
                    let _ = resize_pty!(
                        replaced_pane,
                        self.os_api,
                        self.senders,
                        self.character_cell_size
                    );
                    let is_scrollback_editor = false;
                    self.insert_suppressed_pane(
                        PaneId::Terminal(new_pane_id),
                        (is_scrollback_editor, replaced_pane),
                    );
                }
            },
            PaneId::Plugin(plugin_pid) => {
                if self.senders.to_plugin.is_none() {
                    self.close_unplaced_pane_id(
                        new_pane_id,
                        completion_tx,
                        None,
                        PaneNotCreatedReason::PluginThreadUnavailable,
                    );
                    return Ok(());
                }
                let mut new_pane = PluginPane::new(
                    plugin_pid,
                    PaneGeom::default(), // this will be filled out later
                    self.senders
                        .to_plugin
                        .as_ref()
                        .with_context(err_context)?
                        .clone(),
                    String::new(),
                    String::new(),
                    self.sixel_image_store.clone(),
                    self.kitty_image_store.clone(),
                    self.terminal_emulator_colors.clone(),
                    self.terminal_emulator_color_codes.clone(),
                    self.character_cell_size.clone(),
                    self.connected_clients_in_app
                        .borrow()
                        .keys()
                        .copied()
                        .collect(),
                    self.style,
                    run,
                    self.debug,
                    self.arrow_fonts,
                    self.styled_underlines,
                );
                if let Some(borderless) = borderless {
                    new_pane.set_borderless(borderless);
                }
                let replaced_pane = if self.floating_panes.panes_contain(&old_pane_id) {
                    self.floating_panes
                        .replace_pane(old_pane_id, Box::new(new_pane))
                } else {
                    self.tiled_panes
                        .replace_pane(old_pane_id, Box::new(new_pane))
                };
                let replaced_pane = match replaced_pane {
                    Ok(replaced_pane) => replaced_pane,
                    Err(new_pane) => {
                        self.close_unplaced_pane(
                            new_pane,
                            None,
                            PaneNotCreatedReason::PaneToReplaceNotFound,
                        );
                        return Ok(());
                    },
                };
                self.track_stack_list_member_id_swap(old_pane_id, PaneId::Plugin(plugin_pid));
                if close_replaced_pane {
                    self.senders
                        .send_to_pty(PtyInstruction::ClosePane(replaced_pane.pid(), None))
                        .with_context(err_context)?;
                    drop(replaced_pane);
                } else {
                    let _ = resize_pty!(
                        replaced_pane,
                        self.os_api,
                        self.senders,
                        self.character_cell_size
                    );
                    let is_scrollback_editor = false;
                    self.insert_suppressed_pane(
                        PaneId::Plugin(plugin_pid),
                        (is_scrollback_editor, replaced_pane),
                    );
                }
            },
        }
        Ok(())
    }
    pub fn close_pane_and_replace_with_other_pane(
        &mut self,
        pane_id_to_replace: PaneId,
        pane_to_replace_with: Box<dyn Pane>,
        completion_tx: Option<NotificationEnd>,
    ) -> Option<Box<dyn Pane>> {
        let replacement_pane_id = pane_to_replace_with.pid();
        let replaced_pane = if self.floating_panes.panes_contain(&pane_id_to_replace) {
            self.floating_panes
                .replace_pane(pane_id_to_replace, pane_to_replace_with)
        } else {
            self.tiled_panes
                .replace_pane(pane_id_to_replace, pane_to_replace_with)
        };
        match replaced_pane {
            Ok(replaced_pane) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                self.track_stack_list_member_id_swap(pane_id_to_replace, replacement_pane_id);
                let pane_id = replaced_pane.pid();
                self.forget_typed_input(pane_id);
                let _ = self
                    .senders
                    .send_to_pty(PtyInstruction::ClosePane(pane_id, completion_tx.take()));
                let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
                    None,
                    None,
                    Event::PaneClosed(pane_id.into()),
                )]));
                let _ =
                    self.senders
                        .send_to_screen(ScreenInstruction::NotifyPaneClosedToSubscribers {
                            pane_id: pane_id.into(),
                        });
                drop(replaced_pane);
                None
            },
            Err(pane_to_replace_with) => Some(pane_to_replace_with),
        }
    }
    pub fn suppress_pane_and_replace_with_other_pane(
        &mut self,
        pane_id_to_replace: PaneId,
        pane_to_replace_with: Box<dyn Pane>,
        _completion_tx: Option<NotificationEnd>,
    ) -> Option<Box<dyn Pane>> {
        let replaced_pane = if self.floating_panes.panes_contain(&pane_id_to_replace) {
            self.floating_panes
                .replace_pane(pane_id_to_replace, pane_to_replace_with)
        } else {
            self.tiled_panes
                .replace_pane(pane_id_to_replace, pane_to_replace_with)
        };
        match replaced_pane {
            Ok(replaced_pane) => {
                let is_scrollback_editor = false;
                self.insert_suppressed_pane(
                    replaced_pane.pid(),
                    (is_scrollback_editor, replaced_pane),
                );
                None
            },
            Err(pane_to_replace_with) => Some(pane_to_replace_with),
        }
    }
    pub fn horizontal_split(
        &mut self,
        pid: PaneId,
        initial_pane_title: Option<String>,
        client_id: ClientId,
        completion_tx: Option<NotificationEnd>,
        borderless: Option<bool>,
    ) -> Result<()> {
        let err_context =
            || format!("failed to split pane {pid:?} horizontally for client {client_id}");
        if self.floating_panes.panes_are_visible() {
            self.close_unplaced_pane_id(
                pid,
                completion_tx,
                Some(client_id),
                PaneNotCreatedReason::FloatingPanesVisible,
            );
            return Ok(());
        }
        self.close_down_to_max_terminals()
            .with_context(err_context)
            .non_fatal();
        if self.tiled_panes.fullscreen_is_active() {
            self.unset_fullscreen();
        }
        self.dissolve_stack_lists_for_classic_mutation();
        if self.tiled_panes.can_split_pane_horizontally(client_id) {
            if let PaneId::Terminal(term_pid) = pid {
                let next_terminal_position = self.get_next_terminal_position();
                let mut new_terminal = TerminalPane::new(
                    term_pid,
                    PaneGeom::default(), // the initial size will be set later
                    self.style,
                    next_terminal_position,
                    String::new(),
                    self.character_cell_size.clone(),
                    self.sixel_image_store.clone(),
                    self.kitty_image_store.clone(),
                    self.terminal_emulator_colors.clone(),
                    self.terminal_emulator_color_codes.clone(),
                    initial_pane_title,
                    None,
                    self.debug,
                    self.arrow_fonts,
                    self.styled_underlines,
                    self.osc8_hyperlinks,
                    self.explicitly_disable_kitty_keyboard_protocol,
                    completion_tx,
                )
                .with_grapheme_clusters(self.grapheme_clusters);
                if let Some(supported) = self.kitty_host_support {
                    new_terminal.update_kitty_host_support(supported);
                }
                if let Some(supported) = self.sixel_host_support {
                    new_terminal.update_sixel_host_support(supported);
                }
                if let Some(borderless) = borderless {
                    new_terminal.set_borderless(borderless);
                }
                if let Some(new_terminal) =
                    self.tiled_panes
                        .split_pane_horizontally(pid, Box::new(new_terminal), client_id)
                {
                    self.close_unplaced_pane(
                        new_terminal,
                        Some(client_id),
                        PaneNotCreatedReason::NoRoom,
                    );
                    return Ok(());
                }
                self.set_should_clear_display_before_rendering();
                self.tiled_panes.focus_pane(pid, client_id);
                self.swap_layouts.set_is_tiled_damaged();
            } else {
                self.close_unplaced_pane_id(
                    pid,
                    completion_tx,
                    Some(client_id),
                    PaneNotCreatedReason::SplitNotSupportedForPluginPanes,
                );
            }
        } else {
            log::error!("No room to split pane horizontally");
            self.close_unplaced_pane_id(
                pid,
                completion_tx,
                Some(client_id),
                PaneNotCreatedReason::NoRoom,
            );
        }
        Ok(())
    }
    pub fn vertical_split(
        &mut self,
        pid: PaneId,
        initial_pane_title: Option<String>,
        client_id: ClientId,
        completion_tx: Option<NotificationEnd>,
        borderless: Option<bool>,
    ) -> Result<()> {
        let err_context =
            || format!("failed to split pane {pid:?} vertically for client {client_id}");
        if self.floating_panes.panes_are_visible() {
            self.close_unplaced_pane_id(
                pid,
                completion_tx,
                Some(client_id),
                PaneNotCreatedReason::FloatingPanesVisible,
            );
            return Ok(());
        }
        self.close_down_to_max_terminals()
            .with_context(err_context)
            .non_fatal();
        if self.tiled_panes.fullscreen_is_active() {
            self.unset_fullscreen();
        }
        self.dissolve_stack_lists_for_classic_mutation();
        if self.tiled_panes.can_split_pane_vertically(client_id) {
            if let PaneId::Terminal(term_pid) = pid {
                let next_terminal_position = self.get_next_terminal_position();
                let mut new_terminal = TerminalPane::new(
                    term_pid,
                    PaneGeom::default(), // the initial size will be set later
                    self.style,
                    next_terminal_position,
                    String::new(),
                    self.character_cell_size.clone(),
                    self.sixel_image_store.clone(),
                    self.kitty_image_store.clone(),
                    self.terminal_emulator_colors.clone(),
                    self.terminal_emulator_color_codes.clone(),
                    initial_pane_title,
                    None,
                    self.debug,
                    self.arrow_fonts,
                    self.styled_underlines,
                    self.osc8_hyperlinks,
                    self.explicitly_disable_kitty_keyboard_protocol,
                    completion_tx,
                )
                .with_grapheme_clusters(self.grapheme_clusters);
                if let Some(supported) = self.kitty_host_support {
                    new_terminal.update_kitty_host_support(supported);
                }
                if let Some(supported) = self.sixel_host_support {
                    new_terminal.update_sixel_host_support(supported);
                }
                if let Some(borderless) = borderless {
                    new_terminal.set_borderless(borderless);
                }
                if let Some(new_terminal) =
                    self.tiled_panes
                        .split_pane_vertically(pid, Box::new(new_terminal), client_id)
                {
                    self.close_unplaced_pane(
                        new_terminal,
                        Some(client_id),
                        PaneNotCreatedReason::NoRoom,
                    );
                    return Ok(());
                }
                self.set_should_clear_display_before_rendering();
                self.tiled_panes.focus_pane(pid, client_id);
                self.swap_layouts.set_is_tiled_damaged();
            } else {
                self.close_unplaced_pane_id(
                    pid,
                    completion_tx,
                    Some(client_id),
                    PaneNotCreatedReason::SplitNotSupportedForPluginPanes,
                );
            }
        } else {
            log::error!("No room to split pane vertically");
            self.close_unplaced_pane_id(
                pid,
                completion_tx,
                Some(client_id),
                PaneNotCreatedReason::NoRoom,
            );
        }
        Ok(())
    }

    pub fn horizontal_split_of_pane_id(
        &mut self,
        pid: PaneId,
        initial_pane_title: Option<String>,
        invoked_with: Option<Run>,
        target_pane_id: PaneId,
        completion_tx: Option<NotificationEnd>,
        borderless: Option<bool>,
    ) -> Result<()> {
        self.split_of_pane_id(
            pid,
            initial_pane_title,
            invoked_with,
            target_pane_id,
            SplitDirection::Horizontal,
            completion_tx,
            borderless,
        )
    }
    pub fn vertical_split_of_pane_id(
        &mut self,
        pid: PaneId,
        initial_pane_title: Option<String>,
        invoked_with: Option<Run>,
        target_pane_id: PaneId,
        completion_tx: Option<NotificationEnd>,
        borderless: Option<bool>,
    ) -> Result<()> {
        self.split_of_pane_id(
            pid,
            initial_pane_title,
            invoked_with,
            target_pane_id,
            SplitDirection::Vertical,
            completion_tx,
            borderless,
        )
    }
    fn split_of_pane_id(
        &mut self,
        pid: PaneId,
        initial_pane_title: Option<String>,
        invoked_with: Option<Run>,
        target_pane_id: PaneId,
        split_direction: SplitDirection,
        completion_tx: Option<NotificationEnd>,
        borderless: Option<bool>,
    ) -> Result<()> {
        let err_context =
            || format!("failed to split pane {target_pane_id:?} without changing focus");
        if self.floating_panes.panes_are_visible() {
            self.close_unplaced_pane_id(
                pid,
                completion_tx,
                None,
                PaneNotCreatedReason::FloatingPanesVisible,
            );
            return Ok(());
        }
        if !self.tiled_panes.panes_contain(&target_pane_id) {
            self.close_unplaced_pane_id(
                pid,
                completion_tx,
                None,
                PaneNotCreatedReason::TargetPaneNotFound,
            );
            return Ok(());
        }
        self.close_down_to_max_terminals()
            .with_context(err_context)
            .non_fatal();
        if self.tiled_panes.fullscreen_is_active() {
            self.tiled_panes.unset_fullscreen();
        }
        self.dissolve_stack_lists_for_classic_mutation();
        let can_split = match split_direction {
            SplitDirection::Horizontal => self
                .tiled_panes
                .can_split_pane_id_horizontally(target_pane_id),
            SplitDirection::Vertical => self
                .tiled_panes
                .can_split_pane_id_vertically(target_pane_id),
        };
        if !can_split {
            self.close_unplaced_pane_id(pid, completion_tx, None, PaneNotCreatedReason::NoRoom);
            return Ok(());
        }
        if let PaneId::Terminal(term_pid) = pid {
            let next_terminal_position = self.get_next_terminal_position();
            let mut new_terminal = TerminalPane::new(
                term_pid,
                PaneGeom::default(),
                self.style,
                next_terminal_position,
                String::new(),
                self.character_cell_size.clone(),
                self.sixel_image_store.clone(),
                self.kitty_image_store.clone(),
                self.terminal_emulator_colors.clone(),
                self.terminal_emulator_color_codes.clone(),
                initial_pane_title,
                invoked_with,
                self.debug,
                self.arrow_fonts,
                self.styled_underlines,
                self.osc8_hyperlinks,
                self.explicitly_disable_kitty_keyboard_protocol,
                completion_tx,
            )
            .with_grapheme_clusters(self.grapheme_clusters);
            if let Some(supported) = self.kitty_host_support {
                new_terminal.update_kitty_host_support(supported);
            }
            if let Some(supported) = self.sixel_host_support {
                new_terminal.update_sixel_host_support(supported);
            }
            if let Some(borderless) = borderless {
                new_terminal.set_borderless(borderless);
            }
            let unplaced_pane = match split_direction {
                SplitDirection::Horizontal => self.tiled_panes.split_pane_id_horizontally(
                    pid,
                    Box::new(new_terminal),
                    target_pane_id,
                ),
                SplitDirection::Vertical => self.tiled_panes.split_pane_id_vertically(
                    pid,
                    Box::new(new_terminal),
                    target_pane_id,
                ),
            };
            if let Some(unplaced_pane) = unplaced_pane {
                self.close_unplaced_pane(unplaced_pane, None, PaneNotCreatedReason::NoRoom);
                return Ok(());
            }
            self.set_should_clear_display_before_rendering();
            self.swap_layouts.set_is_tiled_damaged();
        } else {
            self.close_unplaced_pane_id(
                pid,
                completion_tx,
                None,
                PaneNotCreatedReason::SplitNotSupportedForPluginPanes,
            );
        }
        Ok(())
    }

    pub fn get_active_pane(&self, client_id: ClientId) -> Option<&dyn Pane> {
        self.get_active_pane_id(client_id).and_then(|ap| {
            if self.floating_panes.panes_are_visible() {
                self.floating_panes.get_pane(ap).map(Box::as_ref)
            } else {
                self.tiled_panes.get_pane(ap).map(Box::as_ref)
            }
        })
    }
    pub fn active_pane_is_scrolled(&self, client_id: ClientId) -> bool {
        self.get_active_pane(client_id)
            .map(|pane| pane.is_scrolled())
            .unwrap_or(false)
    }
    /// Explicit identity lookup: the returned pane, if any, has `pid() == pane_id`.
    /// Suppressed panes are stored under the ID of their replacement, so this
    /// must search by the pane's own ID rather than by the map key.
    fn suppressed_key_for_pane_identity(&self, pane_id: PaneId) -> Option<PaneId> {
        self.suppressed_panes
            .iter()
            .find(|(_, (_, pane))| pane.pid() == pane_id)
            .map(|(key, _)| *key)
    }
    /// Return the visible pane whose replacement chain contains `target`.
    /// Unwinding that chain restores `target` into a visible slot.
    fn visible_restoration_root_for_pane(&self, target: PaneId) -> Option<PaneId> {
        let visible_ids = self
            .tiled_panes
            .pane_ids()
            .copied()
            .chain(self.floating_panes.pane_ids().copied());
        for visible_id in visible_ids {
            if visible_id == target {
                return Some(visible_id);
            }
            let mut current = visible_id;
            let mut seen = HashSet::new();
            while let Some((_, pane)) = self.suppressed_panes.get(&current) {
                let next = pane.pid();
                if next == target {
                    return Some(visible_id);
                }
                if !seen.insert(next) {
                    break;
                }
                current = next;
            }
        }
        None
    }
    pub fn get_pane_with_id(&self, pane_id: PaneId) -> Option<&dyn Pane> {
        if let Some(pane) = self.floating_panes.get_pane(pane_id) {
            return Some(pane.as_ref());
        }
        if let Some(pane) = self.tiled_panes.get_pane(pane_id) {
            return Some(pane.as_ref());
        }
        self.suppressed_panes
            .values()
            .find(|(_, pane)| pane.pid() == pane_id)
            .map(|(_, pane)| pane.as_ref())
    }
    pub fn get_pane_with_id_mut(&mut self, pane_id: PaneId) -> Option<&mut Box<dyn Pane>> {
        self.floating_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.tiled_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|(_, pane)| pane.pid() == pane_id)
                    .map(|(_, pane)| pane)
            })
    }
    /// Resolve a pane by its terminal identity rather than by the key it is
    /// stored under. A suppressed pane keeps its original pid while it is
    /// stored under the id of the pane that replaced it, and suppression can
    /// nest. PTY traffic, deferred work and run settlement all address that
    /// original pid.
    pub fn get_pane_by_pid(&self, pane_id: PaneId) -> Option<&dyn Pane> {
        if let Some((_, pane)) = self
            .suppressed_panes
            .values()
            .find(|(_, pane)| pane.pid() == pane_id)
        {
            return Some(pane.as_ref());
        }
        self.floating_panes
            .get_pane(pane_id)
            .map(Box::as_ref)
            .or_else(|| self.tiled_panes.get_pane(pane_id).map(Box::as_ref))
    }
    pub fn get_pane_by_pid_mut(&mut self, pane_id: PaneId) -> Option<&mut Box<dyn Pane>> {
        pane_by_pid_mut(
            &mut self.floating_panes,
            &mut self.tiled_panes,
            &mut self.suppressed_panes,
            pane_id,
        )
    }
    pub fn get_active_pane_mut(&mut self, client_id: ClientId) -> Option<&mut Box<dyn Pane>> {
        self.get_active_pane_id(client_id).and_then(|ap| {
            if self.floating_panes.panes_are_visible() {
                self.floating_panes.get_pane_mut(ap)
            } else {
                self.tiled_panes.get_pane_mut(ap)
            }
        })
    }
    pub fn get_active_pane_or_floating_pane_mut(
        &mut self,
        client_id: ClientId,
    ) -> Option<&mut Box<dyn Pane>> {
        if self.floating_panes.panes_are_visible() {
            self.floating_panes.get_active_pane_mut(client_id)
        } else {
            self.get_active_pane_mut(client_id)
        }
    }
    pub fn get_active_pane_id(&self, client_id: ClientId) -> Option<PaneId> {
        if self.floating_panes.panes_are_visible() {
            self.floating_panes.get_active_pane_id(client_id)
        } else {
            self.tiled_panes.get_active_pane_id(client_id)
        }
    }
    pub fn get_active_pane_id_or_first_selectable(&self, client_id: ClientId) -> Option<PaneId> {
        self.get_active_pane_id(client_id)
            .or_else(|| self.tiled_panes.first_selectable_pane_id())
    }
    fn get_active_terminal_id(&self, client_id: ClientId) -> Option<u32> {
        if let Some(PaneId::Terminal(pid)) = self.get_active_pane_id(client_id) {
            Some(pid)
        } else {
            None
        }
    }
    pub fn send_host_focus_event_to_pane(&mut self, pane_id: PaneId, focused: bool) {
        let PaneId::Terminal(terminal_id) = pane_id else {
            return;
        };
        let focus_event = self.get_pane_with_id(pane_id).and_then(|pane| {
            if focused {
                pane.focus_event()
            } else {
                pane.unfocus_event()
            }
        });
        if let Some(focus_event) = focus_event {
            if self.senders.to_pty_writer.is_some() {
                let _ = self.senders.send_to_pty_writer(PtyWriteInstruction::Write(
                    AdmittedWrite::new(focus_event.into_bytes(), terminal_id, None, None),
                ));
            } else {
                // Test and embedded buses have no writer thread.
                let _ = self
                    .os_api
                    .write_to_tty_stdin(terminal_id, focus_event.as_bytes());
            }
        }
    }
    pub fn check_and_handle_bell_notifications(
        &mut self,
        is_active_tab: bool,
    ) -> (Vec<PaneId>, bool) {
        let mut newly_notified_panes = vec![];
        let mut tab_bell_newly_set = false;

        let focused_pane_ids: HashSet<PaneId> = self
            .connected_clients
            .borrow()
            .iter()
            .filter_map(|c_id| self.get_active_pane_id(*c_id))
            .collect();

        // Collect ringing pane IDs first (immutable borrow)
        let ringing_panes: Vec<PaneId> = self
            .tiled_panes
            .get_panes()
            .chain(self.floating_panes.get_panes())
            .chain(self.suppressed_stack_list_members())
            .filter(|(_, pane)| pane.has_bell())
            .map(|(pane_id, _)| *pane_id)
            .collect();

        for pane_id in ringing_panes {
            // Consume the bell from the pane
            if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
                pane.consume_bell();
            }
            let is_focused = focused_pane_ids.contains(&pane_id);
            if !is_focused && !self.panes_with_pending_bell.contains(&pane_id) {
                if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
                    pane.set_bell_notification(true);
                }
                self.panes_with_pending_bell.insert(pane_id);
                newly_notified_panes.push(pane_id);
            }
            if !self.tab_bell_ring {
                self.tab_bell_ring = true;
                tab_bell_newly_set = true;
            }
            if !is_active_tab {
                self.tab_has_pending_bell = true;
            }
        }
        (newly_notified_panes, tab_bell_newly_set)
    }
    pub fn clear_bell_notification_for_pane(&mut self, pane_id: PaneId) {
        self.panes_with_pending_bell.remove(&pane_id);
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.set_bell_notification(false);
            pane.clear_pane_frame_color_override(None);
        }
        self.tab_has_pending_bell = false;
    }
    pub fn clear_tab_bell_notification(&mut self) {
        self.tab_has_pending_bell = false;
    }
    pub fn clear_tab_bell_ring(&mut self) {
        self.tab_bell_ring = false;
    }
    /// Checks if any pane in the tab has a pending bell, consumes all such bells, and returns
    /// whether any were found. Does not update notification state (used when visual_bell is
    /// disabled but ANSI BEL forwarding is still desired).
    pub fn check_and_consume_bells_without_visual_notification(&mut self) -> bool {
        let ringing_panes: Vec<PaneId> = self
            .tiled_panes
            .get_panes()
            .chain(self.floating_panes.get_panes())
            .chain(self.suppressed_stack_list_members())
            .filter(|(_, pane)| pane.has_bell())
            .map(|(pane_id, _)| *pane_id)
            .collect();
        let had_bell = !ringing_panes.is_empty();
        for pane_id in ringing_panes {
            if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
                pane.consume_bell();
            }
        }
        had_bell
    }
    pub fn take_initial_attention_muted(&mut self) -> Option<bool> {
        self.initial_attention_muted.take()
    }
    pub fn has_terminal_pid(&self, pid: u32) -> bool {
        self.tiled_panes.panes_contain(&PaneId::Terminal(pid))
            || self.floating_panes.panes_contain(&PaneId::Terminal(pid))
            || self
                .suppressed_panes
                .values()
                .any(|s_p| s_p.1.pid() == PaneId::Terminal(pid))
    }
    pub fn has_plugin(&self, plugin_id: u32) -> bool {
        self.has_popup_plugin(plugin_id)
            || self.tiled_panes.panes_contain(&PaneId::Plugin(plugin_id))
            || self
                .floating_panes
                .panes_contain(&PaneId::Plugin(plugin_id))
            || self
                .suppressed_panes
                .values()
                .any(|s_p| s_p.1.pid() == PaneId::Plugin(plugin_id))
    }
    pub fn set_pane_color(
        &mut self,
        pane_id: PaneId,
        fg: Option<String>,
        bg: Option<String>,
    ) -> Result<()> {
        let pane = self
            .floating_panes
            .get_mut(&pane_id)
            .or_else(|| self.tiled_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|(_, pane)| pane.pid() == pane_id)
                    .map(|(_, pane)| pane)
            });
        if let Some(pane) = pane {
            pane.set_pane_default_colors(fg, bg);
        }
        Ok(())
    }
    pub fn pane_location(&self, pane_id: &PaneId) -> PaneLocation {
        if self.floating_panes.panes_contain(pane_id) {
            PaneLocation::Floating {
                visible: self.floating_panes.panes_are_shown(),
            }
        } else if !self.tiled_panes.panes_contain(pane_id)
            && !self.pane_is_hidden_stack_list_member(pane_id)
            && self
                .suppressed_panes
                .values()
                .any(|(_, pane)| pane.pid() == *pane_id)
        {
            PaneLocation::Suppressed
        } else {
            PaneLocation::Tiled
        }
    }
    pub fn return_pane(&mut self, pane: Box<dyn Pane>, location: PaneLocation) {
        let pane_id = pane.pid();
        match location {
            PaneLocation::Floating { visible } => {
                self.add_floating_pane(pane, pane_id, None, false, None)
                    .non_fatal();
                if visible
                    && self.floating_panes.panes_contain(&pane_id)
                    && !self.floating_panes.panes_are_shown()
                {
                    self.show_floating_panes();
                }
            },
            PaneLocation::Tiled => {
                self.add_tiled_pane(pane, pane_id, false, None).non_fatal();
            },
            PaneLocation::Suppressed => {
                self.insert_suppressed_pane(pane_id, (false, pane));
            },
        }
    }
    pub fn clear_pane_not_created_reasons(&mut self) {
        self.panes_not_created.clear();
    }
    #[cfg(test)]
    pub fn pane_not_created_reasons_count(&self) -> usize {
        self.panes_not_created.len()
    }
    pub fn take_pane_not_created_reason(&mut self, pid: &PaneId) -> Option<PaneNotCreatedReason> {
        self.panes_not_created.remove(pid)
    }
    pub fn has_pane_with_pid(&self, pid: &PaneId) -> bool {
        self.tiled_panes.panes_contain(pid)
            || self.floating_panes.panes_contain(pid)
            || self
                .suppressed_panes
                .values()
                .any(|s_p| s_p.1.pid() == *pid)
    }
    pub fn has_non_suppressed_pane_with_pid(&self, pid: &PaneId) -> bool {
        self.tiled_panes.panes_contain(pid) || self.floating_panes.panes_contain(pid)
    }
    pub fn set_pane_is_nested_guest(&mut self, pane_id: PaneId, is_nested_guest: bool) {
        if let Some(pane) = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &mut s_p.1)
            })
        {
            pane.set_is_nested_guest(is_nested_guest);
        }
    }
    pub fn is_pane_requesting_permissions(&self, pane_id: PaneId) -> bool {
        self.tiled_panes
            .get_pane(pane_id)
            .or_else(|| self.floating_panes.get_pane(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &s_p.1)
            })
            .map(|pane| pane.is_requesting_permissions())
            .unwrap_or(false)
    }
    pub fn is_pane_nested_guest(&self, pane_id: PaneId) -> bool {
        if let Some(pane) = self
            .tiled_panes
            .get_pane(pane_id)
            .or_else(|| self.floating_panes.get_pane(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &s_p.1)
            })
        {
            pane.is_nested_guest()
        } else {
            false
        }
    }
    pub fn nested_guest_pane_ids(&self) -> Vec<PaneId> {
        self.get_all_pane_ids()
            .into_iter()
            .filter(|pane_id| self.is_pane_nested_guest(*pane_id))
            .collect()
    }
    pub fn set_guest_modal_on_pane(&mut self, pane_id: PaneId, client_ids: &[ClientId]) {
        if let Some(pane) = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &mut s_p.1)
            })
        {
            pane.set_guest_modal(client_ids);
        }
    }
    pub fn clear_guest_modal_on_pane(&mut self, pane_id: PaneId, client_id: ClientId) {
        if let Some(pane) = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &mut s_p.1)
            })
        {
            pane.clear_guest_modal(client_id);
        }
    }
    pub fn clear_all_guest_modals_on_pane(&mut self, pane_id: PaneId) {
        if let Some(pane) = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &mut s_p.1)
            })
        {
            pane.clear_all_guest_modals();
        }
    }
    pub fn set_guest_choice_indicator_on_pane(
        &mut self,
        pane_id: PaneId,
        client_id: ClientId,
        indicator: Option<GuestChoiceIndicator>,
    ) {
        if let Some(pane) = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &mut s_p.1)
            })
        {
            pane.set_guest_choice_indicator(client_id, indicator);
        }
    }
    pub fn clear_all_guest_choice_indicators_on_pane(&mut self, pane_id: PaneId) {
        if let Some(pane) = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &mut s_p.1)
            })
        {
            pane.clear_all_guest_choice_indicators();
        }
    }
    pub fn pane_has_guest_modal_for_client(&self, pane_id: PaneId, client_id: ClientId) -> bool {
        if let Some(pane) = self
            .tiled_panes
            .get_pane(pane_id)
            .or_else(|| self.floating_panes.get_pane(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &s_p.1)
            })
        {
            pane.guest_modal_selection(client_id).is_some()
        } else {
            false
        }
    }
    pub fn set_guest_modal_hover_for_client(
        &mut self,
        client_id: ClientId,
        hovered: Option<(PaneId, usize)>,
    ) -> bool {
        let mut changed = false;
        for pane_id in self.get_all_pane_ids() {
            let option = hovered
                .filter(|(hovered_pane_id, _)| *hovered_pane_id == pane_id)
                .map(|(_, option)| option);
            if let Some(pane) = self
                .tiled_panes
                .get_pane_mut(pane_id)
                .or_else(|| self.floating_panes.get_pane_mut(pane_id))
                .or_else(|| {
                    self.suppressed_panes
                        .values_mut()
                        .find(|s_p| s_p.1.pid() == pane_id)
                        .map(|s_p| &mut s_p.1)
                })
            {
                if pane.set_guest_modal_hover(client_id, option) {
                    changed = true;
                }
            }
        }
        changed
    }
    pub fn clear_guest_modal_for_client_on_all_panes(&mut self, client_id: ClientId) {
        for pane_id in self.get_all_pane_ids() {
            self.clear_guest_modal_on_pane(pane_id, client_id);
        }
    }
    pub fn clear_guest_choice_indicator_for_client_on_all_panes(&mut self, client_id: ClientId) {
        for pane_id in self.get_all_pane_ids() {
            self.set_guest_choice_indicator_on_pane(pane_id, client_id, None);
        }
    }
    pub fn set_guest_session_name_on_pane(
        &mut self,
        pane_id: PaneId,
        session_name: Option<String>,
    ) {
        if let Some(pane) = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &mut s_p.1)
            })
        {
            pane.set_guest_session_name(session_name);
        }
    }
    pub fn set_guest_modal_shortcuts_on_pane(
        &mut self,
        pane_id: PaneId,
        shortcuts: GuestModalShortcuts,
    ) {
        if let Some(pane) = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &mut s_p.1)
            })
        {
            pane.set_guest_modal_shortcuts(shortcuts);
        }
    }
    #[cfg(test)]
    pub fn handle_pty_bytes(&mut self, pid: u32, bytes: VteBytes) -> Result<()> {
        self.handle_pty_bytes_with_generation(pid, bytes, None)
    }
    pub fn handle_pty_bytes_with_generation(
        &mut self,
        pid: u32,
        bytes: VteBytes,
        run_generation: Option<u64>,
    ) -> Result<()> {
        if self.is_pending {
            self.buffer_pending_pty_bytes(pid, bytes, run_generation);
            return Ok(());
        }
        let err_context = || format!("failed to handle pty bytes from fd {pid}");
        // A scrolled pane used to buffer every byte and then parse the whole
        // backlog in this call. Parse at most one quantum now; the screen
        // thread continues the rest on a later turn. Bytes that arrived while
        // a backlog already exists stay behind it so order does not change.
        if self.pending_vte_len(pid) > 0
            || self.terminal_pane_is_scrolled(pid)
            || !self.terminal_pane_can_accept_pty_bytes(pid)
        {
            self.enqueue_pending_vte(pid, bytes, run_generation);
            self.apply_one_pending_vte_quantum(pid)
                .with_context(err_context)?;
            return Ok(());
        }
        self.process_pty_bytes(pid, bytes, run_generation)
            .with_context(err_context)
    }
    fn terminal_pane_is_scrolled(&self, pid: u32) -> bool {
        self.get_pane_by_pid(PaneId::Terminal(pid))
            .is_some_and(|pane| pane.is_scrolled())
    }
    fn terminal_pane_can_accept_pty_bytes(&self, pid: u32) -> bool {
        self.get_pane_by_pid(PaneId::Terminal(pid))
            .map(|pane| pane.can_accept_pty_bytes())
            .unwrap_or(true)
    }
    fn enqueue_pending_vte(&mut self, pid: u32, bytes: Vec<u8>, run_generation: Option<u64>) {
        if bytes.is_empty() {
            return;
        }
        let overflowed = {
            let backlog = self.pending_vte.entry(pid).or_default();
            backlog.push(bytes, run_generation);
            backlog.len > MAX_PENDING_VTE_BYTES
        };
        if overflowed {
            // Reject the pane's whole unparsed queue rather than splicing a
            // suffix onto parser state from before an arbitrary byte gap.
            let dropped = self
                .pending_vte
                .remove(&pid)
                .map(|mut backlog| backlog.clear())
                .unwrap_or(0);
            if dropped > 0 {
                #[cfg(test)]
                {
                    *self.pending_vte_bytes_dropped.entry(pid).or_default() += dropped as u64;
                }
                log::warn!(
                    "pane {pid} rejected {dropped} bytes of scrolled output at the \
                     {MAX_PENDING_VTE_BYTES} byte pending ceiling and reset the parser"
                );
            }
            if let Some(pane) = self.get_pane_by_pid_mut(PaneId::Terminal(pid)) {
                pane.reject_unparsed_input();
            }
        }
        if self.pending_vte.get(&pid).map(|backlog| backlog.len) == Some(0) {
            self.pending_vte.remove(&pid);
        }
    }
    fn take_pending_vte_quantum(&mut self, pid: u32) -> Vec<(Option<u64>, Vec<u8>)> {
        let Some(backlog) = self.pending_vte.get_mut(&pid) else {
            return Vec::new();
        };
        let bytes = backlog.take(SCROLLED_PTY_QUANTUM_BYTES);
        if backlog.len == 0 {
            self.pending_vte.remove(&pid);
        }
        bytes
    }
    pub(crate) fn pending_vte_len(&self, pid: u32) -> usize {
        self.pending_vte
            .get(&pid)
            .map(|backlog| backlog.len)
            .unwrap_or(0)
    }
    /// Whether the pane still has output to apply, either in the scrolled
    /// backlog, buffered behind a forward-paused host query, or waiting for
    /// deferred semantic work such as an unfinished repeat.
    pub(crate) fn has_pending_output(&self, pid: u32) -> bool {
        self.pending_vte_len(pid) > 0
            || self
                .get_pane_by_pid(PaneId::Terminal(pid))
                .is_some_and(|pane| pane.has_pending_output())
    }
    #[cfg(test)]
    pub(crate) fn pending_vte_bytes_dropped(&self, pid: u32) -> u64 {
        self.pending_vte_bytes_dropped
            .get(&pid)
            .copied()
            .unwrap_or(0)
    }
    pub(crate) fn has_pending_vte_bytes(&self) -> bool {
        self.pending_vte.values().any(|backlog| backlog.len > 0)
    }
    /// Parse at most one quantum of queued PTY bytes for every pane that has
    /// some. Does not loop until the backlog is empty.
    pub(crate) fn apply_pending_vte_quanta(&mut self) -> Result<()> {
        let pids: Vec<u32> = self.pending_vte.keys().copied().collect();
        for pid in pids {
            self.apply_one_pending_vte_quantum(pid)
                .context("failed to apply a scrolled pty quantum")?;
        }
        Ok(())
    }
    fn apply_one_pending_vte_quantum(&mut self, pid: u32) -> Result<()> {
        if !self.has_terminal_pid(pid) {
            self.pending_vte.remove(&pid);
            return Ok(());
        }
        let has_bytes = self.pending_vte_len(pid) > 0;
        let (parse_now, can_accept) = self
            .get_pane_by_pid_mut(PaneId::Terminal(pid))
            .map(|pane| {
                let parse_now = pane.prepare_scrolled_output(has_bytes);
                let can_accept = pane.can_accept_pty_bytes();
                (parse_now, can_accept)
            })
            .unwrap_or((true, true));
        if !parse_now || !has_bytes || !can_accept {
            return Ok(());
        }
        let segments = self.take_pending_vte_quantum(pid);
        if segments.is_empty() {
            if let Some(pane) = self.get_pane_by_pid_mut(PaneId::Terminal(pid)) {
                pane.scrolled_backlog_idle();
            }
            return Ok(());
        }
        for (run_generation, bytes) in segments {
            self.process_pty_bytes(pid, bytes, run_generation)?;
        }
        if self.pending_vte_len(pid) == 0 {
            if let Some(pane) = self.get_pane_by_pid_mut(PaneId::Terminal(pid)) {
                pane.scrolled_backlog_idle();
            }
        } else if let Some(pane) = self.get_pane_by_pid_mut(PaneId::Terminal(pid)) {
            pane.restore_short_output_catchup();
        }
        Ok(())
    }
    pub(crate) fn has_deferred_screen_work(&self) -> bool {
        self.has_pending_vte_bytes() || self.panes_have_deferred_work()
    }
    fn panes_have_deferred_work(&self) -> bool {
        self.tiled_panes
            .get_panes()
            .chain(self.floating_panes.get_panes())
            .any(|(_, pane)| pane.has_deferred_pane_work())
            || self
                .suppressed_panes
                .values()
                .any(|(_, pane)| pane.has_deferred_pane_work())
    }
    pub(crate) fn advance_deferred_pane_work(&mut self) {
        let pane_ids = self.get_all_pane_ids();
        for pane_id in pane_ids {
            let did_work = if let Some(pane) = self.get_pane_by_pid_mut(pane_id) {
                if pane.has_deferred_pane_work() {
                    pane.advance_deferred_pane_work();
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if did_work {
                if let PaneId::Terminal(pid) = pane_id {
                    // Delivering a deferred REP step can release bytes that
                    // produce host queries, clipboard/OSC events or messages.
                    // Run them through the normal post-output drain so none
                    // stay stuck until an unrelated chunk arrives.
                    if let Err(error) = self.process_pty_bytes(pid, Vec::new(), None) {
                        log::error!("failed to settle deferred output for pane {pid}: {error}");
                    }
                }
            }
        }
    }
    pub fn handle_plugin_bytes(
        &mut self,
        pid: u32,
        client_id: ClientId,
        bytes: VteBytes,
    ) -> Result<()> {
        if let Some(popup_pane) = self.popup_pane_mut(pid) {
            let has_content = !bytes.is_empty();
            popup_pane.handle_plugin_bytes(client_id, bytes);
            if has_content {
                self.reveal_popup(pid);
            }
            return Ok(());
        }
        if let Some(plugin_pane) = self
            .tiled_panes
            .get_pane_mut(PaneId::Plugin(pid))
            .or_else(|| self.floating_panes.get_pane_mut(PaneId::Plugin(pid)))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == PaneId::Plugin(pid))
                    .map(|s_p| &mut s_p.1)
            })
        {
            plugin_pane.handle_plugin_bytes(client_id, bytes);
        }
        Ok(())
    }
    /// Deliver a forwarded host reply (or cache-fallback synthesis,
    /// or a locally-answered query payload) to a pane that is currently
    /// forward-paused. The reply bytes are written to the pane's PTY
    /// first (so the app reads them on its stdin in the same stream
    /// position the original query occupied), then the pause flag is
    /// cleared and any PTY bytes that arrived while the pane was
    /// paused are re-fed through vte. The re-feed itself may produce
    /// another forward and re-arm the pause; the cycle bounds at the
    /// buffered byte count.
    pub fn resume_pane_after_forward(
        &mut self,
        pid: u32,
        reply_bytes: Vec<u8>,
        run_generation: Option<u64>,
    ) -> Result<()> {
        let err_context = || format!("failed to resume pane {pid} after forward");
        // Write the reply first so the app sees it on stdin before
        // any subsequent (sync or async) reply that follows in the
        // buffered byte stream.
        if !reply_bytes.is_empty() {
            if let Err(error) = self.write_to_pane_id_without_preprocessing(
                reply_bytes,
                PaneId::Terminal(pid),
                run_generation,
            ) {
                if is_pty_write_admission_refusal(&error) {
                    log::debug!("forwarded reply for pane {pid} was refused by the write budget");
                } else {
                    return Err(error).with_context(err_context);
                }
            }
        }
        // Clear the pause; any bytes buffered while it waited for the
        // host reply are processed in place, in order.
        let has_buffered =
            if let Some(terminal_output) = self.get_pane_by_pid_mut(PaneId::Terminal(pid)) {
                terminal_output.clear_forward_pause();
                terminal_output.has_pending_pty_input()
            } else {
                // Pane closed between forward dispatch and reply arrival.
                return Ok(());
            };
        if has_buffered {
            self.process_pty_bytes(pid, Vec::new(), run_generation)
                .with_context(err_context)?;
        }
        Ok(())
    }
    /// Whether the terminal pane `pid` is waiting on a host reply with
    /// more output buffered than it may hold.
    pub fn pending_pty_input_exceeds_forward_limit(&self, pid: u32) -> bool {
        self.get_pane_by_pid(PaneId::Terminal(pid))
            .map(|pane| pane.pending_pty_input_exceeds_forward_limit())
            .unwrap_or(false)
    }
    fn process_pty_bytes(
        &mut self,
        pid: u32,
        mut bytes: VteBytes,
        run_generation: Option<u64>,
    ) -> Result<()> {
        let err_context = || format!("failed to process pty bytes from pid {pid}");

        if let Some(terminal_output) = pane_by_pid_mut(
            &mut self.floating_panes,
            &mut self.tiled_panes,
            &mut self.suppressed_panes,
            PaneId::Terminal(pid),
        ) {
            if self.pids_waiting_resize.remove(&pid) {
                resize_pty!(
                    terminal_output,
                    self.os_api,
                    self.senders,
                    self.character_cell_size
                )
                .with_context(err_context)?;
            }
            let mut messages_to_pty = vec![];
            let mut dropped_queries = 0;
            let forwarded_queries = loop {
                terminal_output.handle_pty_bytes(std::mem::take(&mut bytes));
                messages_to_pty.extend(terminal_output.drain_messages_to_pty());
                let forwarded_queries = terminal_output.drain_forwarded_queries();
                if forwarded_queries.is_empty() {
                    break forwarded_queries;
                }
                // If at least one forward was produced, the pane stopped
                // processing its `pending_pty_input` queue at the byte
                // that produced the forward. Arm the pause so subsequent
                // PTY bytes accumulate in the same queue rather than
                // being processed; they will be drained in stream order
                // when the host reply (or cache-fallback synthesis, or
                // 500 ms timeout) lands via `resume_pane_after_forward`.
                // Pause arming is independent of which forward bears the
                // reply: resume is keyed by pane_id, not by token, so a
                // single flag suffices for any number of queued forwards.
                terminal_output.arm_forward_pause();
                if !terminal_output.pending_pty_input_exceeds_forward_limit() {
                    break forwarded_queries;
                }
                // Too much output is queued behind this query to wait
                // for the host. Leave the query unanswered and keep
                // processing, so that a pane flooding queries cannot keep
                // the buffer above the limit one query at a time.
                terminal_output.clear_forward_pause();
                dropped_queries += forwarded_queries.len();
            };
            if dropped_queries > 0 {
                log::warn!(
                    "pane {} has more than {} bytes of output queued behind host terminal \
                     queries; not forwarding {} of them",
                    pid,
                    crate::panes::terminal_pane::MAX_PENDING_PTY_BYTES_WHILE_FORWARD_PAUSED,
                    dropped_queries
                );
            }
            let nested_session_messages = terminal_output.drain_nested_session_messages();
            let clipboard_update = terminal_output.drain_clipboard_update();
            let desktop_notifications = terminal_output.drain_desktop_notifications();
            let osc7_cwd = terminal_output.drain_osc7_cwd();
            let prompt_returned = terminal_output.drain_prompt_return();
            let pane_signals = terminal_output.drain_pane_signals();
            if !pane_signals.is_empty() {
                self.pending_pane_signals
                    .push((PaneId::Terminal(pid), pane_signals));
            }
            for message in messages_to_pty {
                if let Err(error) = self.write_to_pane_id_without_preprocessing(
                    message,
                    PaneId::Terminal(pid),
                    None,
                ) {
                    if is_pty_write_admission_refusal(&error) {
                        log::debug!(
                            "synchronous reply for pane {pid} was refused by the write budget"
                        );
                    } else {
                        return Err(error).with_context(err_context);
                    }
                }
            }
            let mut forward_dispatch_failed = false;
            for query in crate::host_query::pack_shared_round_trip(forwarded_queries) {
                if self
                    .senders
                    .send_to_screen(ScreenInstruction::ForwardHostQuery {
                        pane_id: PaneId::Terminal(pid),
                        query,
                        run_generation,
                    })
                    .is_err()
                {
                    forward_dispatch_failed = true;
                }
            }
            if forward_dispatch_failed {
                log::error!("failed to dispatch a forwarded host query for pane {pid}");
                if let Some(terminal_output) = self.get_pane_by_pid_mut(PaneId::Terminal(pid)) {
                    terminal_output.clear_forward_pause();
                }
            }
            for message in nested_session_messages {
                let _ =
                    self.senders
                        .send_to_screen(ScreenInstruction::NestedSessionMessageFromPane {
                            pane_id: PaneId::Terminal(pid),
                            message,
                        });
            }
            if let Some(string) = clipboard_update {
                self.write_selection_to_clipboard(&string)
                    .with_context(err_context)?;
            }
            if !desktop_notifications.is_empty() {
                let _ =
                    self.senders
                        .send_to_screen(ScreenInstruction::ForwardDesktopNotifications {
                            pane_id: pid,
                            notifications: desktop_notifications,
                        });
            }
            if let Some(path) = osc7_cwd {
                let _ = self
                    .senders
                    .send_to_pty(PtyInstruction::NotifyCwdFromOsc7(pid, path));
            }
            if prompt_returned {
                let _ = self
                    .senders
                    .send_to_pty(PtyInstruction::PromptReturned(pid));
                let _ = self
                    .senders
                    .send_to_screen(ScreenInstruction::PromptReturnedInPane {
                        pane_id: PaneId::Terminal(pid),
                    });
            }
        }
        Ok(())
    }

    pub fn write_to_terminals_on_current_tab(
        &mut self,
        key_with_modifier: &Option<KeyWithModifier>,
        raw_input_bytes: Vec<u8>,
        raw_input_bytes_are_kitty: bool,
        client_id: ClientId,
    ) -> Result<bool> {
        // returns true if a UI update should be triggered (eg. when closing a command pane with
        // ctrl-c). One recipient's failure must not skip the others. The
        // first error is returned so the screen owner can record it.
        let mut should_trigger_ui_change = false;
        let mut pane_ids = self.get_static_and_floating_pane_ids();
        pane_ids.extend(
            self.stack_list_of_member
                .keys()
                .filter(|member| self.pane_is_hidden_stack_list_member(member))
                .copied(),
        );
        let mut recipient_failure = None;
        let is_sync_panes_active = self.is_sync_panes_active();
        for pane_id in pane_ids {
            // Exclusion controls synchronized fanout, not explicitly addressed input.
            if is_sync_panes_active
                && self
                    .get_pane_with_id(pane_id)
                    .map(|pane| pane.exclude_from_sync())
                    .unwrap_or(false)
            {
                continue;
            }
            match self.write_to_pane_id(
                key_with_modifier,
                raw_input_bytes.clone(),
                raw_input_bytes_are_kitty,
                pane_id,
                Some(client_id),
                None,
            ) {
                Ok(ui_change_triggered) => {
                    if ui_change_triggered {
                        should_trigger_ui_change = true;
                    }
                },
                Err(error) => {
                    let error = error.context("failed to write to terminals on current tab");
                    if recipient_failure.is_none() {
                        recipient_failure = Some(error);
                    } else {
                        log::error!("{error:#}");
                    }
                },
            }
        }
        match recipient_failure {
            Some(error) => Err(error),
            None => Ok(should_trigger_ui_change),
        }
    }

    pub fn write_to_active_terminal(
        &mut self,
        key_with_modifier: &Option<KeyWithModifier>,
        raw_input_bytes: Vec<u8>,
        raw_input_bytes_are_kitty: bool,
        client_id: ClientId,
    ) -> Result<bool> {
        // returns true if a UI update should be triggered (eg. if a command pane
        // was closed with ctrl-c)
        let err_context = || {
            format!(
                "failed to write to active terminal for client {client_id} - msg: {raw_input_bytes:?}"
            )
        };

        self.clear_search(client_id);
        self.mouse_help_text_visible.clear();
        let pane_id = if self.floating_panes.panes_are_visible() {
            self.floating_panes
                .get_active_pane_id(client_id)
                .or_else(|| self.tiled_panes.get_active_pane_id(client_id))
                .ok_or_else(|| {
                    anyhow!(format!(
                        "failed to find active pane id for client {client_id}"
                    ))
                })
                .with_context(err_context)?
        } else {
            self.tiled_panes
                .get_active_pane_id(client_id)
                .with_context(err_context)?
        };
        // Can't use 'err_context' here since it borrows 'raw_input_bytes'
        self.write_to_pane_id(
            key_with_modifier,
            raw_input_bytes,
            raw_input_bytes_are_kitty,
            pane_id,
            Some(client_id),
            None,
        )
        .with_context(|| format!("failed to write to active terminal for client {client_id}"))
    }

    pub fn write_to_terminal_at(
        &mut self,
        input_bytes: Vec<u8>,
        position: &Position,
        client_id: ClientId,
    ) -> Result<()> {
        let err_context = || format!("failed to write to terminal at position {position:?}");

        if self.floating_panes.panes_are_visible() {
            let pane_id = self
                .floating_panes
                .get_pane_id_at(position, false)
                .with_context(err_context)?;
            if let Some(pane_id) = pane_id {
                self.write_to_pane_id(&None, input_bytes, false, pane_id, Some(client_id), None)
                    .with_context(err_context)?;
                return Ok(());
            }
        }

        let pane_id = self
            .get_pane_id_at(position, false)
            .with_context(err_context)?;
        if let Some(pane_id) = pane_id {
            self.write_to_pane_id(&None, input_bytes, false, pane_id, Some(client_id), None)
                .with_context(err_context)?;
            return Ok(());
        }
        Ok(())
    }

    pub fn paste_to_pane_id(
        &mut self,
        bytes: Vec<u8>,
        pane_id: PaneId,
        completion: Option<NotificationEnd>,
    ) -> Result<()> {
        self.paste_to_pane_id_for_client(bytes, pane_id, None, completion)
    }

    fn paste_to_pane_id_for_client(
        &mut self,
        bytes: Vec<u8>,
        pane_id: PaneId,
        client_id: Option<ClientId>,
        mut completion: Option<NotificationEnd>,
    ) -> Result<()> {
        if let Some(reason) = self.paste_refusal(pane_id, client_id) {
            let error = anyhow!("failed to paste into pane with id {pane_id:?}: {reason}");
            fail_cli_write(&mut completion, &format!("{error:#}"));
            return Err(error);
        }
        let bytes = without_paste_markers(bytes);
        // Plugin panes collect the paste across begin, body, and end, and
        // emit PastedText from the end marker. Those steps are not pty writes.
        // Preserve the client audience of the focused-paste entry point.
        if matches!(pane_id, PaneId::Plugin(_)) {
            // The normal key path consumes the first input to clear a selection.
            // Do that before BEGIN, or the paste body would become key events.
            if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
                pane.reset_selection(client_id);
            }
            return self.paste_in_marker_steps(bytes, pane_id, client_id, completion);
        }
        self.paste_terminal_in_one_write(
            zellij_utils::input::paste::without_control_bytes(bytes),
            pane_id,
            completion,
        )
    }

    /// Paste is data, not a decision. A pane waiting for one is refused
    /// before the marker protocol can read a one-byte body as a keypress: a
    /// permission prompt, or the nested-session overlay this client sees on
    /// the pane (without a client the paste never reaches the overlay).
    /// Also refuse a paste if the tty can treat a byte it writes as a signal: one the
    /// filter keeps or, for a pane in bracketed paste mode, one in the markers.
    pub(crate) fn paste_refusal(
        &self,
        pane_id: PaneId,
        client_id: Option<ClientId>,
    ) -> Option<&'static str> {
        if self.is_pane_requesting_permissions(pane_id) {
            return Some("the pane is requesting permissions");
        }
        let overlay_open = client_id.is_some_and(|client_id| {
            self.get_pane_with_id(pane_id)
                .and_then(|pane| pane.guest_modal_selection(client_id))
                .is_some()
        });
        if overlay_open {
            return Some("the pane is waiting for a nested-session choice");
        }
        if let PaneId::Terminal(terminal_id) = pane_id {
            let pane = self.get_pane_with_id(pane_id);
            let running = pane.is_some_and(|pane| !pane.is_held());
            let sends_markers = pane.is_some_and(|pane| pane.bracketed_paste_mode());
            if running
                && self
                    .os_api
                    .has_unfiltered_signal_char(terminal_id, sends_markers)
            {
                return Some(
                    "the terminal has a signal character remapped to a byte a paste would send to it",
                );
            }
        }
        None
    }

    /// Plugin paste protocol: begin arms the buffer, the body appends, and
    /// the end marker delivers `PastedText`. None of those is a pty admission.
    fn paste_in_marker_steps(
        &mut self,
        bytes: Vec<u8>,
        pane_id: PaneId,
        client_id: Option<ClientId>,
        mut completion: Option<NotificationEnd>,
    ) -> Result<()> {
        let bracketed_paste_begin = vec![27, 91, 50, 48, 48, 126];
        let bracketed_paste_end = vec![27, 91, 50, 48, 49, 126];
        if let Err(error) = self.write_to_pane_id(
            &None,
            bracketed_paste_begin,
            false,
            pane_id,
            client_id,
            None,
        ) {
            fail_cli_write(&mut completion, &format!("{error:#}"));
            return Err(error);
        }
        if let Err(error) = self.write_to_pane_id(&None, bytes, false, pane_id, client_id, None) {
            fail_cli_write(&mut completion, &format!("{error:#}"));
            return Err(error);
        }
        self.write_to_pane_id(
            &None,
            bracketed_paste_end,
            false,
            pane_id,
            client_id,
            completion,
        )?;
        Ok(())
    }

    /// Begin, body, and end are one byte string, so a rejected admission
    /// cannot deliver the begin marker without the end marker.
    fn paste_terminal_in_one_write(
        &mut self,
        bytes: Vec<u8>,
        pane_id: PaneId,
        mut completion: Option<NotificationEnd>,
    ) -> Result<()> {
        let bracketed_paste_begin = vec![27, 91, 50, 48, 48, 126];
        let bracketed_paste_end = vec![27, 91, 50, 48, 49, 126];
        let Some(held) = self.get_pane_with_id(pane_id).map(|pane| pane.is_held()) else {
            let error = anyhow!("failed to find pane with id {pane_id:?}")
                .context(format!("failed to write to pane with id {pane_id:?}"));
            fail_cli_write(&mut completion, &format!("{error:#}"));
            return Err(error);
        };
        // A held pane's command is not running (it exited, or waits for its
        // first run), so nothing would receive the paste, and a body of
        // Enter or Space would decide to run it.
        if held {
            let error = anyhow!(
                "failed to paste into pane with id {pane_id:?}: its command is not running"
            );
            fail_cli_write(&mut completion, &format!("{error:#}"));
            return Err(error);
        }
        // Adjusting the begin marker reports whether this pane keeps it.
        // The result is not admitted.
        let keeps_bracketed_paste = {
            let pane = self
                .get_pane_with_id_mut(pane_id)
                .expect("pane was present");
            match pane.adjust_input_to_terminal(&None, bracketed_paste_begin.clone(), false, None) {
                Some(AdjustedInput::WriteBytesToTerminal(adjusted)) => {
                    adjusted.as_slice() == bracketed_paste_begin.as_slice()
                },
                _ => false,
            }
        };
        let payload = if keeps_bracketed_paste {
            let mut payload = Vec::with_capacity(
                bracketed_paste_begin.len() + bytes.len() + bracketed_paste_end.len(),
            );
            payload.extend_from_slice(&bracketed_paste_begin);
            payload.extend_from_slice(&bytes);
            payload.extend_from_slice(&bracketed_paste_end);
            payload
        } else {
            bytes
        };
        if let Err(error) = self.write_to_pane_id(&None, payload, false, pane_id, None, completion)
        {
            // Admission failure already published the completion. A miss
            // before that publish is recorded above.
            return Err(error);
        }
        Ok(())
    }

    pub fn send_mouse_event_to_pane_id(
        &mut self,
        pane_id: PaneId,
        event: &MouseEvent,
    ) -> Result<()> {
        let Some(pane) = self.get_pane_with_id(pane_id) else {
            return Ok(());
        };
        let inside = event.position.line() >= 0
            && (event.position.line() as usize) < pane.get_content_rows()
            && event.position.column() < pane.get_content_columns();
        if !inside {
            return Ok(());
        }
        if let Some(report) = pane.mouse_event_for_program(event) {
            self.write_to_pane_id(&None, report.into_bytes(), false, pane_id, None, None)?;
        }
        Ok(())
    }

    pub fn set_mirror_pinned_size(&mut self, pane_id: PaneId, size: Option<Size>) -> bool {
        let pane = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|(_, pane)| pane.pid() == pane_id)
                    .map(|(_, pane)| pane)
            });
        let Some(pane) = pane else {
            return false;
        };
        if !pane.set_mirror_pinned_size(size) {
            return false;
        }
        resize_pty!(pane, self.os_api, self.senders, self.character_cell_size).non_fatal();
        true
    }

    pub fn take_local_input(&mut self) -> HashSet<PaneId> {
        std::mem::take(&mut self.local_input)
    }

    pub fn note_typed_input(&mut self, pane_id: PaneId) {
        if let PaneId::Terminal(terminal_id) = pane_id {
            self.typed_input.record(terminal_id, Instant::now());
            self.typed_into.insert(pane_id);
        }
    }

    pub fn take_typed_into(&mut self) -> HashSet<PaneId> {
        std::mem::take(&mut self.typed_into)
    }

    pub fn paste_to_active_terminal(
        &mut self,
        bytes: Vec<u8>,
        client_id: ClientId,
        completion: Option<NotificationEnd>,
    ) -> Result<()> {
        let err_context = || format!("failed to paste to active terminal for client {client_id}");
        let active_pane_id = self
            .get_active_pane_id(client_id)
            .ok_or_else(|| anyhow!("no active pane for client {client_id}"))
            .with_context(err_context)?;
        let result =
            self.paste_to_pane_id_for_client(bytes, active_pane_id, Some(client_id), completion);
        // A refused paste is not input: it must not, for one, make a mirror
        // give up its size pin.
        if result.is_ok() {
            self.local_input.insert(active_pane_id);
            self.typed_into.insert(active_pane_id);
        }
        result
    }

    pub fn paste_to_terminals_on_current_tab(
        &mut self,
        bytes: Vec<u8>,
        client_id: ClientId,
        mut completion: Option<NotificationEnd>,
    ) -> Result<()> {
        let mut pane_ids = self.get_static_and_floating_pane_ids();
        pane_ids.extend(
            self.stack_list_of_member
                .keys()
                .filter(|member| self.pane_is_hidden_stack_list_member(member))
                .copied(),
        );
        // A held pane has no program to receive the paste; refusing it would
        // fail a paste the other panes already received.
        pane_ids.retain(|pane_id| {
            !self
                .get_pane_with_id(*pane_id)
                .map(|pane| pane.exclude_from_sync() || pane.is_held())
                .unwrap_or(false)
        });
        if pane_ids.is_empty() {
            let error = anyhow!("failed to paste: no pane on this tab can receive it");
            fail_cli_write(&mut completion, &format!("{error:#}"));
            return Err(error);
        }
        if let Some((pane_id, reason)) = pane_ids.iter().find_map(|pane_id| {
            self.paste_refusal(*pane_id, Some(client_id))
                .map(|reason| (*pane_id, reason))
        }) {
            let error = anyhow!("failed to paste into pane with id {pane_id:?}: {reason}");
            fail_cli_write(&mut completion, &format!("{error:#}"));
            return Err(error);
        }
        let mut recipient_failure = None;
        let last_recipient = pane_ids.last().copied();
        for pane_id in pane_ids {
            self.local_input.insert(pane_id);
            self.typed_into.insert(pane_id);
            // Keep the completion with the final recipient so every synchronous
            // admission failure is observed before the owner can be moved into a
            // successful write.
            let pane_completion = if recipient_failure.is_none() && Some(pane_id) == last_recipient
            {
                completion.take()
            } else {
                None
            };
            if let Err(error) = self.paste_to_pane_id_for_client(
                bytes.clone(),
                pane_id,
                Some(client_id),
                pane_completion,
            ) {
                if recipient_failure.is_none() {
                    recipient_failure = Some(error);
                } else {
                    log::error!("failed to paste into a synchronized pane: {error:#}");
                }
            }
        }
        match recipient_failure {
            Some(error) => {
                fail_cli_write(&mut completion, &format!("{error:#}"));
                Err(error)
            },
            None => {
                drop(completion);
                Ok(())
            },
        }
    }

    /// Write input to an explicitly addressed pane.
    ///
    /// For plugin panes, `client_id` is the input audience. `None` is reserved
    /// for the explicitly clientless plugin API (for example
    /// [`Self::paste_to_pane_id`]) and deliberately addresses all client
    /// instances of that plugin. Adapters that know the acting client must
    /// pass `Some(client_id)` so a targeted write cannot become a broadcast.
    pub fn write_to_pane_id(
        &mut self,
        key_with_modifier: &Option<KeyWithModifier>,
        raw_input_bytes: Vec<u8>,
        raw_input_bytes_are_kitty: bool,
        pane_id: PaneId,
        client_id: Option<ClientId>,
        completion_tx: Option<NotificationEnd>,
    ) -> Result<bool> {
        // returns true if we need to update the UI (eg. when a command pane is closed with ctrl-c)
        let err_context = || format!("failed to write to pane with id {pane_id:?}");

        let mut should_update_ui = false;
        let live_view_focus = client_id.and_then(|client_id| self.live_view_focus(client_id));

        let active_pane = self
            .floating_panes
            .get_mut(&pane_id)
            .or_else(|| self.tiled_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|(_, pane)| pane.pid() == pane_id)
                    .map(|(_, pane)| pane)
            })
            .ok_or_else(|| anyhow!(format!("failed to find pane with id {pane_id:?}")))
            .with_context(err_context)?;

        if let (PaneId::Plugin(plugin_id), Some(client_id)) = (pane_id, client_id) {
            if self.live_views.borrow().is_captured(plugin_id, client_id)
                && live_view_focus == Some(pane_id)
            {
                self.live_views.borrow_mut().send_key(
                    client_id,
                    key_with_modifier,
                    &raw_input_bytes,
                    raw_input_bytes_are_kitty,
                );
                drop(completion_tx);
                return Ok(false);
            }
        }

        let more_than_enter = !key_with_modifier
            .as_ref()
            .map(|key| key.bare_key == BareKey::Enter && key.has_no_modifiers())
            .unwrap_or(false)
            && raw_input_bytes
                .iter()
                .any(|byte| *byte != b'\r' && *byte != b'\n');
        match pane_id {
            PaneId::Terminal(active_terminal_id) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                match active_pane.adjust_input_to_terminal(
                    key_with_modifier,
                    raw_input_bytes,
                    raw_input_bytes_are_kitty,
                    client_id,
                ) {
                    Some(AdjustedInput::WriteBytesToTerminal(adjusted_input)) => {
                        if client_id.is_some() {
                            self.typed_input.record(active_terminal_id, Instant::now());
                            self.local_input.insert(pane_id);
                            if more_than_enter {
                                self.typed_into.insert(pane_id);
                            }
                        }
                        self.senders
                            .send_to_pty_writer(PtyWriteInstruction::Write(AdmittedWrite::new(
                                adjusted_input,
                                active_terminal_id,
                                completion_tx.take(),
                                None,
                            )))
                            .with_context(err_context)?;
                    },
                    Some(AdjustedInput::ReRunCommandInThisPane(command)) => {
                        self.pids_waiting_resize.insert(active_terminal_id);
                        self.senders
                            .send_to_pty(PtyInstruction::ReRunCommandInPane(
                                PaneId::Terminal(active_terminal_id),
                                command,
                                completion_tx.take(),
                            ))
                            .with_context(err_context)?;
                        should_update_ui = true;
                    },
                    Some(AdjustedInput::CloseThisPane) => {
                        self.close_pane(PaneId::Terminal(active_terminal_id), false, None);
                        should_update_ui = true;
                    },
                    Some(AdjustedInput::DropToShellInThisPane { working_dir }) => {
                        self.pids_waiting_resize.insert(active_terminal_id);
                        self.senders
                            .send_to_pty(PtyInstruction::DropToShellInPane {
                                pane_id: PaneId::Terminal(active_terminal_id),
                                shell: Some(self.default_shell.clone()),
                                working_dir,
                                completion_tx: completion_tx.take(),
                            })
                            .with_context(err_context)?;
                        should_update_ui = true;
                    },
                    Some(AdjustedInput::GuestModalSelectionChanged) => {
                        should_update_ui = true;
                    },
                    Some(AdjustedInput::GuestModalZoom) => {
                        if let Some(client_id) = client_id {
                            let _ =
                                self.senders
                                    .send_to_screen(ScreenInstruction::GuestModalChoice {
                                        client_id,
                                        pane_id: PaneId::Terminal(active_terminal_id),
                                        outcome: GuestModalOutcome::Zoom,
                                    });
                        }
                    },
                    Some(AdjustedInput::GuestModalDescend) => {
                        if let Some(client_id) = client_id {
                            let _ =
                                self.senders
                                    .send_to_screen(ScreenInstruction::GuestModalChoice {
                                        client_id,
                                        pane_id: PaneId::Terminal(active_terminal_id),
                                        outcome: GuestModalOutcome::Descend,
                                    });
                        }
                    },
                    Some(_) => {},
                    None => {},
                }
            },
            PaneId::Plugin(pid) => match active_pane.adjust_input_to_terminal(
                key_with_modifier,
                raw_input_bytes,
                raw_input_bytes_are_kitty,
                client_id,
            ) {
                Some(AdjustedInput::WriteKeyToPlugin(key_with_modifier)) => {
                    // A control client may not have an instance of this plugin
                    // pane. The pane itself is then the audience; dropping the
                    // key would make targeted CLI input silently disappear.
                    let plugin_client_id =
                        client_id.filter(|client_id| active_pane.has_client_instance(*client_id));
                    self.senders
                        .send_to_plugin(PluginInstruction::Update(vec![(
                            Some(pid),
                            plugin_client_id,
                            Event::Key(key_with_modifier),
                        )]))
                        .with_context(err_context)?;
                },
                Some(AdjustedInput::WriteBytesToTerminal(adjusted_input)) => {
                    let plugin_client_id =
                        client_id.filter(|client_id| active_pane.has_client_instance(*client_id));
                    let mut plugin_updates = vec![];
                    for key in parse_keys(&adjusted_input) {
                        plugin_updates.push((Some(pid), plugin_client_id, Event::Key(key)));
                    }
                    self.senders
                        .send_to_plugin(PluginInstruction::Update(plugin_updates))
                        .with_context(err_context)?;
                },
                Some(AdjustedInput::PermissionRequestResult(permissions, status, prompt_id)) => {
                    if active_pane.query_should_be_suppressed() {
                        active_pane.set_should_be_suppressed(false);
                        self.suppress_pane(PaneId::Plugin(pid), client_id);
                    }
                    self.request_plugin_permissions(pid, None);
                    self.senders
                        .send_to_plugin(PluginInstruction::PermissionRequestResult(
                            pid,
                            client_id,
                            permissions,
                            status,
                            None,
                            prompt_id,
                        ))
                        .with_context(err_context)?;
                    should_update_ui = true;
                },
                Some(_) => {},
                None => {},
            },
        }
        Ok(should_update_ui)
    }
    pub fn output_answers_typed_input(&mut self, terminal_id: u32, now: Instant) -> bool {
        self.typed_input.output_answers_input(terminal_id, now)
    }
    fn forget_typed_input(&mut self, pane_id: PaneId) {
        if let PaneId::Terminal(terminal_id) = pane_id {
            self.typed_input.forget(terminal_id);
        }
    }
    pub fn write_to_pane_id_without_preprocessing(
        &mut self,
        raw_input_bytes: Vec<u8>,
        pane_id: PaneId,
        run_generation: Option<u64>,
    ) -> Result<bool> {
        // returns true if we need to update the UI (eg. when a command pane is closed with ctrl-c)
        let err_context = || format!("failed to write to pane with id {pane_id:?}");

        let mut should_update_ui = false;

        match pane_id {
            PaneId::Terminal(active_terminal_id) => {
                self.senders
                    .send_to_pty_writer(PtyWriteInstruction::Write(
                        AdmittedWrite::new(raw_input_bytes, active_terminal_id, None, None)
                            .with_run_generation(run_generation),
                    ))
                    .with_context(err_context)?;
                should_update_ui = true;
            },
            PaneId::Plugin(_pid) => {
                log::error!("Unsupported plugin action");
            },
        }
        Ok(should_update_ui)
    }
    pub fn active_terminal_is_mid_frame(&self, client_id: ClientId) -> Option<bool> {
        let active_pane_id = if self.floating_panes.panes_are_visible() {
            self.floating_panes
                .get_active_pane_id(client_id)
                .or_else(|| self.tiled_panes.get_active_pane_id(client_id))?
        } else {
            self.tiled_panes.get_active_pane_id(client_id)?
        };
        let active_terminal = &self
            .floating_panes
            .get(&active_pane_id)
            .or_else(|| self.tiled_panes.get_pane(active_pane_id))?;
        Some(active_terminal.is_mid_frame())
    }
    pub fn get_active_terminal_cursor_position(
        &self,
        client_id: ClientId,
    ) -> Option<(usize, usize, bool)> {
        // (x, y, is_cursor_visible)
        let active_pane_id = if self.floating_panes.panes_are_visible() {
            self.floating_panes
                .get_active_pane_id(client_id)
                .or_else(|| self.tiled_panes.get_active_pane_id(client_id))?
        } else {
            self.tiled_panes.get_active_pane_id(client_id)?
        };
        let active_terminal = &self
            .floating_panes
            .get(&active_pane_id)
            .or_else(|| self.tiled_panes.get_pane(active_pane_id))?;
        active_terminal.cursor_coordinates(Some(client_id)).map(
            |(x_in_terminal, y_in_terminal, is_visible)| {
                let x = active_terminal.x() + x_in_terminal;
                let y = active_terminal.y() + y_in_terminal;
                (x, y, is_visible)
            },
        )
    }
    pub fn toggle_active_pane_fullscreen(&mut self, client_id: ClientId) {
        if self.floating_panes.fullscreen_is_active() || self.floating_panes.panes_are_visible() {
            self.floating_panes.toggle_active_pane_fullscreen(client_id);
            self.set_force_render();
            self.set_should_clear_display_before_rendering();
            return;
        }
        if self.floating_panes.panes_are_visible() {
            return;
        }
        self.dissolve_stack_lists_for_classic_mutation();
        self.tiled_panes.toggle_active_pane_fullscreen(client_id);
    }
    pub fn toggle_pane_fullscreen(&mut self, pane_id: PaneId) {
        if self.floating_panes.panes_contain(&pane_id) {
            self.floating_panes.toggle_pane_fullscreen(pane_id);
            self.set_force_render();
            self.set_should_clear_display_before_rendering();
            return;
        }
        if self.pane_is_hidden_stack_list_member(&pane_id) {
            self.make_hidden_stack_list_member_visible(pane_id);
        }
        self.dissolve_stack_lists_for_classic_mutation();
        if self.tiled_panes.panes_contain(&pane_id) {
            self.tiled_panes.toggle_pane_fullscreen(pane_id);
        } else {
            log::error!("No tiled pane with id: {:?} found", pane_id);
        }
    }
    pub fn toggle_active_pane_no_ui_fullscreen(&mut self, client_id: ClientId) {
        if self.floating_panes.fullscreen_is_active() || self.floating_panes.panes_are_visible() {
            self.floating_panes
                .toggle_active_pane_no_ui_fullscreen(client_id);
            self.set_force_render();
            self.set_should_clear_display_before_rendering();
            return;
        }
        if self.floating_panes.panes_are_visible() {
            return;
        }
        self.dissolve_stack_lists_for_classic_mutation();
        self.tiled_panes
            .toggle_active_pane_no_ui_fullscreen(client_id);
    }
    pub fn toggle_pane_no_ui_fullscreen(&mut self, pane_id: PaneId) {
        if self.floating_panes.panes_contain(&pane_id) {
            self.floating_panes.toggle_pane_no_ui_fullscreen(pane_id);
            self.set_force_render();
            self.set_should_clear_display_before_rendering();
            return;
        }
        if self.pane_is_hidden_stack_list_member(&pane_id) {
            self.make_hidden_stack_list_member_visible(pane_id);
        }
        self.dissolve_stack_lists_for_classic_mutation();
        if self.tiled_panes.panes_contain(&pane_id) {
            self.tiled_panes.toggle_pane_no_ui_fullscreen(pane_id);
        } else {
            log::error!("No tiled pane with id: {:?} found", pane_id);
        }
    }
    pub fn unset_fullscreen(&mut self) {
        if self.floating_panes.fullscreen_is_active() {
            self.floating_panes.unset_fullscreen();
            self.set_force_render();
            self.set_should_clear_display_before_rendering();
            return;
        }
        if self.floating_panes.panes_are_visible() {
            return;
        }
        self.dissolve_stack_lists_for_classic_mutation();
        self.tiled_panes.unset_fullscreen();
    }
    pub fn is_fullscreen_active(&self) -> bool {
        self.tiled_panes.fullscreen_is_active() || self.floating_panes.fullscreen_is_active()
    }
    pub fn fullscreen_covers_ui(&self) -> bool {
        self.tiled_panes.fullscreen_covers_ui() || self.floating_panes.fullscreen_covers_ui()
    }
    pub fn fullscreen_pane_id(&self) -> Option<PaneId> {
        self.tiled_panes
            .fullscreen_pane_id()
            .or_else(|| self.floating_panes.fullscreen_pane_id())
    }
    pub fn are_floating_panes_visible(&self) -> bool {
        self.floating_panes.panes_are_visible()
    }
    pub fn focus_pane_left_fullscreen(&mut self, client_id: ClientId) -> bool {
        if !self.is_fullscreen_active() {
            return false;
        }

        return self.tiled_panes.focus_pane_left_fullscreen(client_id);
    }
    pub fn focus_pane_right_fullscreen(&mut self, client_id: ClientId) -> bool {
        if !self.is_fullscreen_active() {
            return false;
        }

        return self.tiled_panes.focus_pane_right_fullscreen(client_id);
    }
    pub fn focus_pane_up_fullscreen(&mut self, client_id: ClientId) -> bool {
        if !self.is_fullscreen_active() {
            return false;
        }

        return self.tiled_panes.focus_pane_up_fullscreen(client_id);
    }
    pub fn focus_pane_down_fullscreen(&mut self, client_id: ClientId) -> bool {
        if !self.is_fullscreen_active() {
            return false;
        }

        return self.tiled_panes.focus_pane_down_fullscreen(client_id);
    }
    pub fn switch_next_pane_fullscreen(&mut self, client_id: ClientId) {
        if !self.is_fullscreen_active() {
            return;
        }
        self.tiled_panes.switch_next_pane_fullscreen(client_id);
    }
    pub fn switch_prev_pane_fullscreen(&mut self, client_id: ClientId) {
        if !self.is_fullscreen_active() {
            return;
        }
        self.tiled_panes.switch_prev_pane_fullscreen(client_id);
    }
    pub fn switch_last_pane_fullscreen(&mut self, client_id: ClientId) {
        if !self.is_fullscreen_active() {
            return;
        }
        self.tiled_panes.switch_last_pane_fullscreen(client_id);
    }
    pub fn set_force_render(&mut self) {
        self.tiled_panes.set_force_render();
        self.floating_panes.set_force_render();
        self.mark_popups_for_full_render();
        for member in self.stack_list_of_member.keys() {
            if let Some((_is_scrollback_editor, pane)) = self.suppressed_panes.get_mut(member) {
                pane.set_should_render(true);
                pane.render_full_viewport();
            }
        }
    }
    pub fn set_should_clear_display_before_rendering(&mut self) {
        self.should_clear_display_before_rendering = true;
        self.floating_panes.set_force_render(); // we do this to make sure pinned panes are
                                                // rendered even if their surface is not visible
        self.mark_popups_for_full_render();
    }
    pub fn is_sync_panes_active(&self) -> bool {
        self.synchronize_is_active
    }
    pub fn toggle_sync_panes_is_active(&mut self) {
        self.synchronize_is_active = !self.synchronize_is_active;
    }
    pub fn mark_active_pane_for_rerender(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_mut(client_id) {
            active_pane.set_should_render(true);
        }
    }
    fn update_active_panes_in_pty_thread(&self) -> Result<()> {
        // this is a bit hacky and we should ideally not keep this state in two different places at
        // some point
        let connected_clients: Vec<ClientId> =
            { self.connected_clients.borrow().iter().copied().collect() };
        for client_id in connected_clients {
            self.senders
                .send_to_pty(PtyInstruction::UpdateActivePane(
                    self.get_active_pane_id(client_id),
                    client_id,
                ))
                .with_context(|| format!("failed to update active pane for client {client_id}"))?;
        }
        Ok(())
    }

    pub fn render(
        &mut self,
        output: &mut Output,
        client_id_override: Option<ClientId>,
    ) -> Result<()> {
        let err_context = || "failed to render tab".to_string();

        let mut connected_clients: HashSet<ClientId> =
            { self.connected_clients.borrow().iter().copied().collect() };

        // If we have a client_id_override (for watcher rendering), add it temporarily
        if let Some(override_id) = client_id_override {
            connected_clients.insert(override_id);
        }

        if connected_clients.is_empty() || !self.tiled_panes.has_active_panes() {
            return Ok(());
        }
        if self.stacked_pane_list_is_active() {
            self.groupify_all();
        }
        self.update_active_panes_in_pty_thread()
            .with_context(err_context)?;

        let floating_panes_stack = self.floating_panes.stack();
        output.add_clients(
            &connected_clients,
            self.link_handler.clone(),
            floating_panes_stack,
        );
        self.set_popup_covers(output);
        let display_will_be_cleared = self.should_clear_display_before_rendering;

        let current_pane_group: HashMap<ClientId, Vec<PaneId>> =
            { self.current_pane_group.borrow().clone_inner() };
        self.tiled_panes
            .render(
                output,
                self.floating_panes.panes_are_visible(),
                &self.mouse_hover_pane_id,
                current_pane_group.clone(),
                client_id_override,
                &self.mouse_help_text_visible,
                self.mouse_scroll_resize,
                self.mouse_hover_tips,
            )
            .with_context(err_context)
            .non_fatal();
        self.render_stack_list_headers(output, client_id_override)
            .with_context(err_context)
            .non_fatal();
        let no_ui_fullscreen_active = self.tiled_panes.fullscreen_covers_ui();
        if !no_ui_fullscreen_active
            && ((self.floating_panes.panes_are_visible()
                && self.floating_panes.has_active_panes_for(client_id_override))
                || self.floating_panes.has_pinned_panes())
        {
            self.floating_panes
                .render(
                    output,
                    &self.mouse_hover_pane_id,
                    current_pane_group,
                    client_id_override,
                    &self.mouse_help_text_visible,
                    self.mouse_scroll_resize,
                    self.mouse_hover_tips,
                )
                .with_context(err_context)
                .non_fatal();
        }
        self.render_popups(
            output,
            display_will_be_cleared,
            client_id_override.is_none(),
        )
        .with_context(err_context)?;
        if client_id_override.is_none() {
            self.render_pane_drawings(output)
                .with_context(err_context)?;
        }

        self.render_cursor(output, client_id_override.is_none());
        if output.has_rendered_assets() {
            self.hide_cursor_and_clear_display_as_needed(output);
        }

        self.emit_hint_text_if_changed().with_context(err_context)?;
        self.emit_active_pane_scroll_if_changed()
            .with_context(err_context)?;

        Ok(())
    }

    fn render_pane_drawings(&self, output: &mut Output) -> Result<()> {
        let viewport = *self.viewport.borrow();
        let color = self.style.colors.frame_selected.base;
        let connected_clients = self.connected_clients.borrow();
        for (client_id, drawing) in &self.pane_drawings {
            if !connected_clients.contains(client_id) {
                continue;
            }
            let Some(area) = drawing.area(&viewport) else {
                continue;
            };
            output.add_character_chunks_to_client(
                *client_id,
                mouse_handler::pane_drawing_outline(&area, color),
                Some(mouse_handler::PANE_DRAWING_Z_INDEX),
            )?;
        }
        Ok(())
    }

    fn hide_cursor_and_clear_display_as_needed(&mut self, output: &mut Output) {
        let hide_cursor = "\u{1b}[?25l";
        let connected_clients: Vec<ClientId> =
            { self.connected_clients.borrow().iter().copied().collect() };
        output.add_pre_vte_instruction_to_multiple_clients(
            connected_clients.iter().copied(),
            hide_cursor,
        );
        if self.should_clear_display_before_rendering {
            let clear_display = "\u{1b}[m\u{1b}[2J";
            output.add_pre_vte_instruction_to_multiple_clients(
                connected_clients.iter().copied(),
                clear_display,
            );
            output.mark_host_display_cleared_for_clients(connected_clients.iter().copied());
            self.should_clear_display_before_rendering = false;
        }
    }
    fn render_cursor(&mut self, output: &mut Output, use_live_view_cursor: bool) {
        let connected_clients: Vec<ClientId> =
            { self.connected_clients.borrow().iter().copied().collect() };
        for client_id in connected_clients {
            let live_view_cursor = if use_live_view_cursor {
                self.live_view_cursor(client_id)
            } else {
                None
            };
            if self.has_focused_popup_for_client(client_id) && live_view_cursor.is_none() {
                output.set_client_cursor(client_id, 0, 0, false, "");
                output.add_post_vte_instruction_to_client(client_id, "\u{1b}[?25l");
                continue;
            }
            let cursor_position = match live_view_cursor.as_ref() {
                Some((x, y, visible, _)) => Some((*x, *y, *visible)),
                None => self.get_active_terminal_cursor_position(client_id),
            };
            match cursor_position {
                Some((cursor_position_x, cursor_position_y, is_cursor_visible)) => {
                    let active_pane_z_index = self
                        .get_active_pane_id(client_id)
                        .and_then(|pane_id| self.floating_panes.get_pane_z_index(pane_id));
                    let not_covered_by_floating_panes = output.cursor_is_visible(
                        cursor_position_x,
                        cursor_position_y,
                        active_pane_z_index,
                    );
                    let not_occluded = match live_view_cursor.as_ref() {
                        Some(_) => match self.live_view_popup_z_index(client_id) {
                            Some(popup_z_index) => !output.cursor_is_covered_by_popups(
                                client_id,
                                cursor_position_x,
                                cursor_position_y,
                                Some(popup_z_index),
                            ),
                            None => {
                                not_covered_by_floating_panes
                                    && !output.cursor_is_covered_by_popups(
                                        client_id,
                                        cursor_position_x,
                                        cursor_position_y,
                                        None,
                                    )
                            },
                        },
                        None => not_covered_by_floating_panes,
                    };
                    let active_terminal_is_mid_frame = self
                        .active_terminal_is_mid_frame(client_id)
                        .unwrap_or(false);

                    if active_terminal_is_mid_frame {
                        // no-op, this means the active terminal is currently rendering a frame,
                        // which means the cursor can be jumping around and we definitely do not
                        // want to render it
                    } else if not_occluded && is_cursor_visible {
                        let desired_cursor_shape = match live_view_cursor.as_ref() {
                            Some((_, _, _, shape)) => shape.clone(),
                            None => self
                                .get_active_pane(client_id)
                                .map(|ap| ap.cursor_shape_csi())
                                .unwrap_or_default(),
                        };
                        let cursor_changed_position_or_shape = self
                            .cursor_positions_and_shape
                            .get(&client_id)
                            .map(|(previous_x, previous_y, previous_shape)| {
                                previous_x != &cursor_position_x
                                    || previous_y != &cursor_position_y
                                    || previous_shape != &desired_cursor_shape
                            })
                            .unwrap_or(true);
                        output.set_client_cursor(
                            client_id,
                            cursor_position_x,
                            cursor_position_y,
                            true,
                            &desired_cursor_shape,
                        );
                        if output.is_dirty() || cursor_changed_position_or_shape {
                            let show_cursor = "\u{1b}[?25h";
                            let goto_cursor_position = &format!(
                                "\u{1b}[{};{}H\u{1b}[m{}",
                                cursor_position_y + 1,
                                cursor_position_x + 1,
                                desired_cursor_shape
                            ); // goto row/col
                            output.add_post_vte_instruction_to_client(client_id, show_cursor);
                            output.add_post_vte_instruction_to_client(
                                client_id,
                                goto_cursor_position,
                            );
                            self.cursor_positions_and_shape.insert(
                                client_id,
                                (cursor_position_x, cursor_position_y, desired_cursor_shape),
                            );
                        }
                    } else if not_occluded {
                        // Cursor is hidden by the app but not occluded by a floating
                        // pane. Position the host terminal cursor at the correct
                        // location (for IME) then hide it. The IME subsystem reads
                        // the cursor position regardless of visibility.
                        let hide_cursor = "\u{1b}[?25l";
                        let goto_cursor_position = &format!(
                            "\u{1b}[{};{}H",
                            cursor_position_y + 1,
                            cursor_position_x + 1,
                        );
                        output.set_client_cursor(
                            client_id,
                            cursor_position_x,
                            cursor_position_y,
                            false,
                            "",
                        );
                        output.add_post_vte_instruction_to_client(client_id, hide_cursor);
                        output.add_post_vte_instruction_to_client(client_id, goto_cursor_position);
                    } else {
                        let hide_cursor = "\u{1b}[?25l";
                        output.set_client_cursor(
                            client_id,
                            cursor_position_x,
                            cursor_position_y,
                            false,
                            "",
                        );
                        output.add_post_vte_instruction_to_client(client_id, hide_cursor);
                    }
                },
                None => {
                    let hide_cursor = "\u{1b}[?25l";
                    output.set_client_cursor(client_id, 0, 0, false, "");
                    output.add_post_vte_instruction_to_client(client_id, hide_cursor);
                },
            }
        }
    }
    pub(crate) fn get_tiled_panes(&self) -> impl Iterator<Item = (&PaneId, &Box<dyn Pane>)> {
        self.tiled_panes.get_panes()
    }
    pub(crate) fn get_floating_panes(&self) -> impl Iterator<Item = (&PaneId, &Box<dyn Pane>)> {
        self.floating_panes.get_panes()
    }
    pub(crate) fn get_suppressed_panes(
        &self,
    ) -> impl Iterator<Item = (&PaneId, &(bool, Box<dyn Pane>))> {
        // bool => is_scrollback_editor
        self.suppressed_panes.iter()
    }
    pub(crate) fn next_render_lock_deadline(&self) -> Option<std::time::Instant> {
        self.get_tiled_panes()
            .chain(self.get_floating_panes())
            .filter_map(|(_, pane)| pane.render_lock_deadline())
            .min()
    }
    fn get_selectable_tiled_panes(&self) -> impl Iterator<Item = (&PaneId, &Box<dyn Pane>)> {
        self.get_tiled_panes().filter(|(_, p)| p.selectable())
    }
    fn get_selectable_floating_panes(&self) -> impl Iterator<Item = (&PaneId, &Box<dyn Pane>)> {
        self.get_floating_panes().filter(|(_, p)| p.selectable())
    }
    pub fn preview_panes(&self) -> Vec<(PaneId, String)> {
        let mut tiled: Vec<(PaneId, String, usize, usize)> = self
            .get_selectable_tiled_panes()
            .map(|(id, pane)| (*id, pane.current_title(), pane.y(), pane.x()))
            .collect();
        tiled.sort_by_key(|(_, _, y, x)| (*y, *x));
        let mut floating: Vec<(PaneId, String, usize, usize)> = self
            .get_selectable_floating_panes()
            .map(|(id, pane)| (*id, pane.current_title(), pane.y(), pane.x()))
            .collect();
        floating.sort_by_key(|(_, _, y, x)| (*y, *x));
        tiled
            .into_iter()
            .chain(floating)
            .map(|(id, title, _, _)| (id, title))
            .collect()
    }
    pub fn get_selectable_tiled_panes_count(&self) -> usize {
        self.get_selectable_tiled_panes().count()
    }
    pub fn get_selectable_floating_panes_count(&self) -> usize {
        self.get_selectable_floating_panes().count()
    }
    pub fn get_visible_selectable_floating_panes_count(&self) -> usize {
        if self.are_floating_panes_visible() {
            self.get_selectable_floating_panes().count()
        } else {
            0
        }
    }
    fn get_next_terminal_position(&self) -> usize {
        let tiled_panes_count = self
            .tiled_panes
            .get_panes()
            .filter(|(k, _)| match k {
                PaneId::Plugin(_) => false,
                PaneId::Terminal(_) => true,
            })
            .count();
        let floating_panes_count = self
            .floating_panes
            .get_panes()
            .filter(|(k, _)| match k {
                PaneId::Plugin(_) => false,
                PaneId::Terminal(_) => true,
            })
            .count();
        let hidden_stack_list_members_count = self
            .suppressed_stack_list_members()
            .filter(|(pane_id, _)| matches!(pane_id, PaneId::Terminal(_)))
            .count();
        tiled_panes_count + floating_panes_count + hidden_stack_list_members_count + 1
    }
    pub fn has_selectable_panes(&self) -> bool {
        let selectable_tiled_panes = self.tiled_panes.get_panes().filter(|(_, p)| p.selectable());
        let selectable_floating_panes = self
            .floating_panes
            .get_panes()
            .filter(|(_, p)| p.selectable());
        selectable_tiled_panes.count() > 0 || selectable_floating_panes.count() > 0
    }
    pub fn has_selectable_tiled_panes(&self) -> bool {
        let selectable_tiled_panes = self.tiled_panes.get_panes().filter(|(_, p)| p.selectable());
        selectable_tiled_panes.count() > 0
    }
    pub fn resize_pty_all_panes(&mut self) -> Result<()> {
        let err_context = || format!("failed to resize PTYs of all panes in tab {}", self.id);
        self.tiled_panes
            .resize_pty_all_panes()
            .with_context(err_context)?;
        self.floating_panes
            .resize_pty_all_panes(&mut self.os_api)
            .with_context(err_context)?;
        for (_is_scrollback_editor, pane) in self.suppressed_panes.values_mut() {
            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size)
                .with_context(err_context)?;
        }
        Ok(())
    }
    pub fn resize_whole_tab(&mut self, new_screen_size: Size) -> Result<()> {
        let err_context = || format!("failed to resize whole tab (id {})", self.id);
        self.size = new_screen_size;
        // If a tiled pane is fullscreen, exit fullscreen first so that *all*
        // tiled panes (including the currently hidden ones) participate in the
        // resize/relayout. We re-enter fullscreen on the same pane after the
        // resize so the user-visible state is preserved. Without this, hidden
        // panes retain stale geometry from before the resize and the layout
        // solver fails when fullscreen is later toggled off.
        // Collapsed panes come along for the same reason, and are collapsed again below once
        // the new geometry is theirs. See TiledPanes::take_collapsed_panes.
        let collapsed_panes_to_restore = self.tiled_panes.take_collapsed_panes();
        let fullscreen_pane_to_restore = self.tiled_panes.fullscreen_pane_id();
        let fullscreen_covered_ui = self.tiled_panes.fullscreen_covers_ui();
        if fullscreen_pane_to_restore.is_some() {
            self.tiled_panes.unset_fullscreen();
        }
        let floating_fullscreen_pane_to_restore = self.floating_panes.fullscreen_pane_id();
        let floating_fullscreen_covered_ui = self.floating_panes.fullscreen_covers_ui();
        if floating_fullscreen_pane_to_restore.is_some() {
            self.floating_panes.unset_fullscreen();
        }
        self.floating_panes.resize(new_screen_size);
        // we need to do this explicitly because floating_panes.resize does not do this
        self.floating_panes
            .resize_pty_all_panes(&mut self.os_api)
            .with_context(err_context)?;
        self.tiled_panes.resize(new_screen_size);
        if self.auto_layout && !self.swap_layouts.is_floating_damaged() {
            // we do this only for floating panes, because the constraint system takes care of the
            // tiled panes
            self.swap_layouts.set_is_floating_damaged();
            let _ = self.relayout_floating_panes(false);
        }
        if self.auto_layout
            && !self.swap_layouts.is_tiled_damaged()
            && fullscreen_pane_to_restore.is_none()
        {
            self.swap_layouts.set_is_tiled_damaged();
            let _ = self.relayout_tiled_panes(false);
        }
        if self
            .tiled_panes
            .restore_collapsed_panes(collapsed_panes_to_restore)
        {
            // solve once more, now without them, so their neighbors take the space back
            self.tiled_panes.resize(new_screen_size);
        }
        self.set_should_clear_display_before_rendering();
        LayoutApplier::offset_viewport(
            self.viewport.clone(),
            self.display_area.clone(),
            &mut self.tiled_panes,
            self.pane_frame_style,
        );
        if let Some(pane_id) = fullscreen_pane_to_restore {
            if self.tiled_panes.panes_contain(&pane_id) {
                if fullscreen_covered_ui {
                    self.tiled_panes.toggle_pane_no_ui_fullscreen(pane_id);
                } else {
                    self.tiled_panes.toggle_pane_fullscreen(pane_id);
                }
            }
        }
        if let Some(pane_id) = floating_fullscreen_pane_to_restore {
            if self.floating_panes.panes_contain(&pane_id) {
                if floating_fullscreen_covered_ui {
                    self.floating_panes.toggle_pane_no_ui_fullscreen(pane_id);
                } else {
                    self.floating_panes.toggle_pane_fullscreen(pane_id);
                }
            }
        }
        self.resize_all_stack_list_hidden_members();
        self.relayout_popups();
        Ok(())
    }
    pub fn resize(&mut self, client_id: ClientId, strategy: ResizeStrategy) -> Result<()> {
        let err_context = || format!("unable to resize pane");
        if self.floating_panes.fullscreen_is_active() {
            return Ok(());
        }
        if self.floating_panes.panes_are_visible() {
            let successfully_resized = self
                .floating_panes
                .resize_active_pane(client_id, &mut self.os_api, &strategy)
                .with_context(err_context)?;
            if successfully_resized {
                self.swap_layouts.set_is_floating_damaged();
                self.set_force_render(); // we force render here to make sure the panes under the floating pane render and don't leave "garbage" in case of a decrease
            }
        } else {
            self.dissolve_stack_lists_for_classic_mutation();
            match self.tiled_panes.resize_active_pane(client_id, &strategy) {
                Ok(_) => {
                    self.swap_layouts.set_is_tiled_damaged();
                },
                Err(err) => match err.downcast_ref::<ZellijError>() {
                    Some(ZellijError::CantResizeFixedPanes { pane_ids }) => {
                        let mut pane_ids_to_error = vec![];
                        for (id, is_terminal) in pane_ids {
                            if *is_terminal {
                                pane_ids_to_error.push(PaneId::Terminal(*id));
                            } else {
                                pane_ids_to_error.push(PaneId::Plugin(*id));
                            };
                        }
                        self.senders
                            .send_to_background_jobs(BackgroundJob::DisplayPaneError(
                                pane_ids_to_error,
                                "FIXED!".into(),
                            ))
                            .with_context(err_context)?;
                    },
                    _ => Err::<(), _>(err).non_fatal(),
                },
            }
        }
        Ok(())
    }
    fn set_pane_active_at(&mut self, pane_id: PaneId) {
        if let Some(pane) = self.tiled_panes.get_pane_mut(pane_id) {
            pane.set_active_at(Instant::now());
        } else if let Some(pane) = self.floating_panes.get_pane_mut(pane_id) {
            pane.set_active_at(Instant::now());
        }
    }
    pub fn focus_next_pane(&mut self, client_id: ClientId) {
        if !self.has_selectable_panes() {
            return;
        }
        if self.tiled_panes.fullscreen_is_active() {
            self.switch_next_pane_fullscreen(client_id);
            return;
        }
        self.tiled_panes.focus_next_pane(client_id);
    }
    pub fn focus_previous_pane(&mut self, client_id: ClientId) {
        if !self.has_selectable_panes() {
            return;
        }
        if self.tiled_panes.fullscreen_is_active() {
            self.switch_prev_pane_fullscreen(client_id);
            return;
        }
        self.tiled_panes.focus_previous_pane(client_id);
    }
    pub fn focus_last_pane(&mut self, client_id: ClientId) {
        if !self.has_selectable_panes() {
            return;
        }
        if self.floating_panes.panes_are_visible() {
            self.floating_panes.focus_last_pane(client_id);
            return;
        } else if self.tiled_panes.fullscreen_is_active() {
            self.switch_last_pane_fullscreen(client_id);
            return;
        }
        self.tiled_panes.focus_last_pane(client_id);
    }
    pub fn focus_pane_on_edge(&mut self, direction: Direction, client_id: ClientId) {
        if self.floating_panes.panes_are_visible() {
            self.floating_panes.focus_pane_on_edge(direction, client_id);
        } else if self.has_selectable_tiled_panes() && !self.tiled_panes.fullscreen_is_active() {
            self.tiled_panes.focus_pane_on_edge(direction, client_id);
        }
    }
    pub fn focus_pane_adjacent_to(
        &mut self,
        pane_id: PaneId,
        direction: Direction,
        client_id: ClientId,
    ) -> Option<PaneId> {
        if self.floating_panes.panes_are_visible() {
            return self
                .floating_panes
                .focus_pane_adjacent_to(pane_id, direction, client_id);
        }
        if self.tiled_panes.fullscreen_is_active() {
            return None;
        }
        self.tiled_panes
            .focus_pane_adjacent_to(pane_id, direction, client_id)
    }
    // returns a boolean that indicates whether the focus moved
    pub fn move_focus_left(&mut self, client_id: ClientId) -> Result<bool> {
        let err_context = || format!("failed to move focus left for client {}", client_id);

        if self.floating_panes.panes_are_visible() {
            self.floating_panes
                .move_focus(
                    client_id,
                    &self.connected_clients.borrow().iter().copied().collect(),
                    &Direction::Left,
                )
                .with_context(err_context)
        } else {
            if !self.has_selectable_panes() {
                return Ok(false);
            }
            if self.tiled_panes.fullscreen_is_active() {
                return Ok(self.focus_pane_left_fullscreen(client_id));
            }
            if self.stacked_pane_list_is_active()
                && self.move_focus_within_stack_list(
                    client_id,
                    false,
                    StackListOrientation::Horizontal,
                )
            {
                return Ok(true);
            }
            Ok(self.tiled_panes.move_focus_left(client_id))
        }
    }
    pub fn move_focus_down(&mut self, client_id: ClientId) -> Result<bool> {
        let err_context = || format!("failed to move focus down for client {}", client_id);

        if self.floating_panes.panes_are_visible() {
            self.floating_panes
                .move_focus(
                    client_id,
                    &self.connected_clients.borrow().iter().copied().collect(),
                    &Direction::Down,
                )
                .with_context(err_context)
        } else {
            if !self.has_selectable_panes() {
                return Ok(false);
            }
            if self.tiled_panes.fullscreen_is_active() {
                return Ok(self.focus_pane_down_fullscreen(client_id));
            }
            if self.stacked_pane_list_is_active()
                && self.move_focus_within_stack_list(
                    client_id,
                    true,
                    StackListOrientation::Vertical,
                )
            {
                return Ok(true);
            }
            Ok(self.tiled_panes.move_focus_down(client_id))
        }
    }
    pub fn move_focus_up(&mut self, client_id: ClientId) -> Result<bool> {
        let err_context = || format!("failed to move focus up for client {}", client_id);

        if self.floating_panes.panes_are_visible() {
            self.floating_panes
                .move_focus(
                    client_id,
                    &self.connected_clients.borrow().iter().copied().collect(),
                    &Direction::Up,
                )
                .with_context(err_context)
        } else {
            if !self.has_selectable_panes() {
                return Ok(false);
            }
            if self.tiled_panes.fullscreen_is_active() {
                return Ok(self.focus_pane_up_fullscreen(client_id));
            }
            if self.stacked_pane_list_is_active()
                && self.move_focus_within_stack_list(
                    client_id,
                    false,
                    StackListOrientation::Vertical,
                )
            {
                return Ok(true);
            }
            Ok(self.tiled_panes.move_focus_up(client_id))
        }
    }
    // returns a boolean that indicates whether the focus moved
    pub fn move_focus_right(&mut self, client_id: ClientId) -> Result<bool> {
        let err_context = || format!("failed to move focus right for client {}", client_id);

        if self.floating_panes.panes_are_visible() {
            self.floating_panes
                .move_focus(
                    client_id,
                    &self.connected_clients.borrow().iter().copied().collect(),
                    &Direction::Right,
                )
                .with_context(err_context)
        } else {
            if !self.has_selectable_panes() {
                return Ok(false);
            }
            if self.tiled_panes.fullscreen_is_active() {
                return Ok(self.focus_pane_right_fullscreen(client_id));
            }
            if self.stacked_pane_list_is_active()
                && self.move_focus_within_stack_list(
                    client_id,
                    true,
                    StackListOrientation::Horizontal,
                )
            {
                return Ok(true);
            }
            Ok(self.tiled_panes.move_focus_right(client_id))
        }
    }
    pub fn move_active_pane(&mut self, client_id: ClientId) {
        if !self.has_selectable_panes() {
            return;
        }
        if self.tiled_panes.fullscreen_is_active() {
            return;
        }
        let search_backwards = false;
        if self.floating_panes.panes_are_visible() {
            self.floating_panes
                .move_active_pane(search_backwards, &mut self.os_api, client_id);
        } else {
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes
                .move_active_pane(search_backwards, client_id);
        }
    }
    pub fn move_pane(&mut self, pane_id: PaneId) {
        if !self.has_selectable_panes() {
            return;
        }
        if self.tiled_panes.fullscreen_is_active() {
            return;
        }
        let search_backwards = false;
        if self.floating_panes.panes_are_visible() {
            self.floating_panes.move_pane(search_backwards, pane_id);
        } else {
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes.move_pane(search_backwards, pane_id);
        }
    }
    pub fn move_active_pane_backwards(&mut self, client_id: ClientId) {
        if !self.has_selectable_panes() {
            return;
        }
        if self.tiled_panes.fullscreen_is_active() {
            return;
        }
        let search_backwards = true;
        if self.floating_panes.panes_are_visible() {
            self.floating_panes
                .move_active_pane(search_backwards, &mut self.os_api, client_id);
        } else {
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes
                .move_active_pane(search_backwards, client_id);
        }
    }
    pub fn move_active_pane_down(&mut self, client_id: ClientId) {
        if self.floating_panes.panes_are_visible() {
            if self.floating_panes.move_active_pane_down(client_id) {
                self.swap_layouts.set_is_floating_damaged();
                self.set_force_render();
            }
        } else {
            if !self.has_selectable_panes() {
                return;
            }
            if self.tiled_panes.fullscreen_is_active() {
                return;
            }
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes.move_active_pane_down(client_id);
        }
    }
    pub fn move_pane_down(&mut self, pane_id: PaneId) {
        if self.floating_panes.panes_are_visible() {
            if self.floating_panes.move_pane_down(pane_id) {
                self.swap_layouts.set_is_floating_damaged();
                self.set_force_render();
            }
        } else {
            if !self.has_selectable_panes() {
                return;
            }
            if self.tiled_panes.fullscreen_is_active() {
                return;
            }
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes.move_pane_down(pane_id);
        }
    }
    pub fn move_active_pane_up(&mut self, client_id: ClientId) {
        if self.floating_panes.panes_are_visible() {
            if self.floating_panes.move_active_pane_up(client_id) {
                self.swap_layouts.set_is_floating_damaged();
                self.set_force_render();
            }
        } else {
            if !self.has_selectable_panes() {
                return;
            }
            if self.tiled_panes.fullscreen_is_active() {
                return;
            }
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes.move_active_pane_up(client_id);
        }
    }
    pub fn move_pane_up(&mut self, pane_id: PaneId) {
        if self.floating_panes.panes_are_visible() {
            if self.floating_panes.move_pane_up(pane_id) {
                self.swap_layouts.set_is_floating_damaged();
                self.set_force_render();
            }
        } else {
            if !self.has_selectable_panes() {
                return;
            }
            if self.tiled_panes.fullscreen_is_active() {
                return;
            }
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes.move_pane_up(pane_id);
        }
    }
    pub fn move_active_pane_right(&mut self, client_id: ClientId) {
        if self.floating_panes.panes_are_visible() {
            if self.floating_panes.move_active_pane_right(client_id) {
                self.swap_layouts.set_is_floating_damaged();
                self.set_force_render();
            }
        } else {
            if !self.has_selectable_panes() {
                return;
            }
            if self.tiled_panes.fullscreen_is_active() {
                return;
            }
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes.move_active_pane_right(client_id);
        }
    }
    pub fn move_pane_right(&mut self, pane_id: PaneId) {
        if self.floating_panes.panes_are_visible() {
            if self.floating_panes.move_pane_right(pane_id) {
                self.swap_layouts.set_is_floating_damaged();
                self.set_force_render();
            }
        } else {
            if !self.has_selectable_panes() {
                return;
            }
            if self.tiled_panes.fullscreen_is_active() {
                return;
            }
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes.move_pane_right(pane_id);
        }
    }
    pub fn move_active_pane_left(&mut self, client_id: ClientId) {
        if self.floating_panes.panes_are_visible() {
            if self.floating_panes.move_active_pane_left(client_id) {
                self.swap_layouts.set_is_floating_damaged();
                self.set_force_render();
            }
        } else {
            if !self.has_selectable_panes() {
                return;
            }
            if self.tiled_panes.fullscreen_is_active() {
                return;
            }
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes.move_active_pane_left(client_id);
        }
    }
    pub fn move_pane_left(&mut self, pane_id: PaneId) {
        if self.floating_panes.panes_are_visible() {
            if self.floating_panes.move_pane_left(pane_id) {
                self.swap_layouts.set_is_floating_damaged();
                self.set_force_render();
            }
        } else {
            if !self.has_selectable_panes() {
                return;
            }
            if self.tiled_panes.fullscreen_is_active() {
                return;
            }
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes.move_pane_left(pane_id);
        }
    }
    fn close_down_to_max_terminals(&mut self) -> Result<()> {
        if let Some(max_panes) = self.max_panes {
            self.dissolve_stack_lists_for_classic_mutation();
            let terminals = self.get_tiled_pane_ids();
            for &pid in terminals.iter().skip(max_panes.saturating_sub(1)) {
                self.senders
                    .send_to_pty(PtyInstruction::ClosePane(pid, None))
                    .context("failed to close down to max terminals")?;
                self.close_pane(pid, false, None);
            }
        }
        Ok(())
    }
    pub fn get_tiled_pane_ids(&self) -> Vec<PaneId> {
        self.get_tiled_panes().map(|(&pid, _)| pid).collect()
    }
    pub fn kitty_visible_pane_ids(&self) -> HashSet<PaneId> {
        let mut pane_ids: HashSet<PaneId> =
            self.tiled_panes.rendered_pane_ids().into_iter().collect();
        pane_ids.extend(self.floating_panes.rendered_pane_ids());
        pane_ids
    }
    pub fn get_all_pane_ids(&self) -> Vec<PaneId> {
        let mut static_and_floating_pane_ids = self.get_static_and_floating_pane_ids();
        let mut suppressed_pane_ids = self
            .suppressed_panes
            .values()
            .map(|(_key, pane)| pane.pid())
            .collect();
        static_and_floating_pane_ids.append(&mut suppressed_pane_ids);
        static_and_floating_pane_ids
    }
    pub fn get_static_and_floating_pane_ids(&self) -> Vec<PaneId> {
        self.tiled_panes
            .pane_ids()
            .chain(self.floating_panes.pane_ids())
            .copied()
            .collect()
    }
    pub fn get_plugin_ids(&self) -> Vec<PluginId> {
        self.get_static_and_floating_pane_ids()
            .into_iter()
            .filter_map(|pane_id| match pane_id {
                PaneId::Plugin(pid) => Some(pid),
                _ => None,
            })
            .collect()
    }
    /// Like `get_plugin_ids`, but also includes plugin panes that are suppressed (eg. hidden
    /// with `hide_self`). These are still running and should keep receiving events, otherwise
    /// a hidden plugin cannot know when to show itself again.
    pub fn get_plugin_ids_including_suppressed(&self) -> Vec<PluginId> {
        let mut plugin_ids = self.get_plugin_ids();
        for pane in self.suppressed_panes.values() {
            if let PaneId::Plugin(plugin_id) = pane.1.pid() {
                if !plugin_ids.contains(&plugin_id) {
                    plugin_ids.push(plugin_id);
                }
            }
        }
        plugin_ids
    }
    pub fn get_pane_info(&self, pane_id: PaneId) -> Option<PaneInfo> {
        let current_pane_group: HashMap<ClientId, Vec<PaneId>> =
            { self.current_pane_group.borrow().clone_inner() };

        // Check tiled panes
        if let Some(pane) = self.tiled_panes.get_pane(pane_id) {
            let mut info = pane_info_for_pane(&pane_id, pane, &current_pane_group);
            // Note: is_focused will be false since we don't have a specific client_id context
            // Plugins calling this API would need to compare the pane_id with their own focused pane
            info.is_focused = false;
            info.is_fullscreen = self.tiled_panes.fullscreen_is_active();
            info.is_floating = false;
            info.is_suppressed = false;
            return Some(info);
        }

        // Check floating panes
        if let Some(pane) = self.floating_panes.get_pane(pane_id) {
            let mut info = pane_info_for_pane(&pane_id, pane, &current_pane_group);
            info.is_focused = false;
            info.is_fullscreen = self.floating_panes.fullscreen_pane_id() == Some(pane_id);
            info.is_floating = true;
            info.is_suppressed = false;
            return Some(info);
        }

        // Check suppressed panes
        if let Some((_previous_id, pane)) = self
            .suppressed_panes
            .values()
            .find(|(_, pane)| pane.pid() == pane_id)
        {
            let mut info = pane_info_for_pane(&pane_id, pane, &current_pane_group);
            info.is_focused = false;
            info.is_fullscreen = false;
            info.is_floating = false;
            info.is_suppressed = true;
            return Some(info);
        }

        None
    }
    pub fn set_pane_selectable(&mut self, id: PaneId, selectable: bool) {
        if self.is_pending {
            self.pending_instructions
                .push(BufferedTabInstruction::SetPaneSelectable(id, selectable));
            return;
        }
        if let Some(pane) = self.tiled_panes.get_pane_mut(id) {
            pane.set_selectable(selectable);
            if !selectable {
                self.tiled_panes.move_clients_out_of_pane(id);
            }
        } else if let Some(pane) = self.floating_panes.get_pane_mut(id) {
            pane.set_selectable(selectable);
            if !selectable {
                self.floating_panes.move_clients_out_of_pane(id);
                if !self.floating_panes.has_selectable_panes() {
                    self.hide_floating_panes();
                }
            }
        }
        // we do this here because if there is a non-selectable pane on the edge, we consider it
        // outside the viewport (a ui-pane, eg. the status-bar and tab-bar) and need to adjust for it
        LayoutApplier::offset_viewport(
            self.viewport.clone(),
            self.display_area.clone(),
            &mut self.tiled_panes,
            self.pane_frame_style,
        );
    }
    pub fn set_mouse_selection_support(&mut self, pane_id: PaneId, selection_support: bool) {
        MouseHandler::set_mouse_selection_support(self, pane_id, selection_support);
    }
    /// Hand a tiled pane's space to its neighbors, or take it back.
    ///
    /// A pane that has nothing to show, such as a status bar whose content is empty, would
    /// otherwise keep the row a layout reserved for it and draw it blank. Collapsing takes it
    /// out of the layout's arithmetic without taking it out of the layout, so expanding puts it
    /// back at the size the layout asked for.
    ///
    /// Floating panes take no space from their neighbors, so there is nothing to give back.
    pub fn bar_pane_ids(&self) -> Vec<PaneId> {
        let display_area = *self.display_area.borrow();
        self.tiled_panes
            .get_panes()
            .filter(|(pane_id, pane)| {
                if !matches!(pane_id, PaneId::Plugin(_)) {
                    return false;
                }
                if pane.selectable() && !pane.borderless() {
                    return false;
                }
                let geom = pane.position_and_size();
                let spans_full_width = geom.x == 0 && geom.cols.as_usize() == display_area.cols;
                let is_at_top = geom.y == 0;
                let is_at_bottom = geom.y + geom.rows.as_usize() == display_area.rows;
                let is_strip = geom.rows.as_usize() < display_area.rows;
                spans_full_width && is_strip && (is_at_top || is_at_bottom)
            })
            .map(|(pane_id, _)| *pane_id)
            .collect()
    }
    pub fn bar_names_of_pane(&self, pane_id: PaneId) -> Option<Vec<String>> {
        if !self.bar_pane_ids().contains(&pane_id) {
            return None;
        }
        let names = self
            .tiled_panes
            .get_pane(pane_id)
            .and_then(|pane| pane.invoked_with().as_ref().map(|run| run.bar_names()))
            .unwrap_or_default();
        Some(names)
    }
    pub fn bar_label_of_pane(&self, pane_id: PaneId) -> Option<String> {
        let names = self.bar_names_of_pane(pane_id)?;
        if let Some(label) = names.iter().find_map(|name| bar_role_label(name)) {
            return Some(label.to_owned());
        }
        let title = self
            .tiled_panes
            .get_pane(pane_id)
            .map(|pane| pane.current_title())
            .filter(|title| !title.trim().is_empty() && title.len() <= 30);
        Some(title.unwrap_or_else(|| "bar".to_owned()))
    }
    pub fn apply_hidden_bars(&mut self, hidden_bars: &HiddenBars) -> bool {
        let hidden_bars_changed = &self.hidden_bars != hidden_bars;
        self.hidden_bars = hidden_bars.clone();
        let bar_pane_ids = self.bar_pane_ids();
        let mut changed = false;
        for pane_id in self.tiled_panes.hidden_bar_ids() {
            if !bar_pane_ids.contains(&pane_id) {
                changed |= self.tiled_panes.set_bar_hidden(pane_id, false);
            }
        }
        for pane_id in bar_pane_ids {
            let names = self.bar_names_of_pane(pane_id).unwrap_or_default();
            let should_hide = hidden_bars.hides_any(&names);
            changed |= self.tiled_panes.set_bar_hidden(pane_id, should_hide);
        }
        if changed {
            let size = self.size;
            self.resize_whole_tab(size).non_fatal();
            self.set_force_render();
        }
        if changed || hidden_bars_changed {
            let _ = self.update_input_modes();
        }
        changed
    }
    pub fn bar_count(&self) -> usize {
        self.bar_pane_ids().len()
    }
    pub fn visible_bar_count(&self) -> usize {
        self.bar_pane_ids()
            .into_iter()
            .filter(|pane_id| {
                !self.tiled_panes.pane_is_hidden_bar(pane_id)
                    && !self.tiled_panes.pane_is_collapsed(pane_id)
            })
            .count()
    }
    pub fn has_hidden_bar(&self) -> bool {
        !self.tiled_panes.hidden_bar_ids().is_empty()
    }
    pub fn mode_is_shown_by_a_visible_bar(&self) -> bool {
        self.bar_pane_ids().into_iter().any(|pane_id| {
            !self.tiled_panes.pane_is_hidden_bar(&pane_id)
                && !self.tiled_panes.pane_is_collapsed(&pane_id)
                && self
                    .bar_names_of_pane(pane_id)
                    .map(|names| names.iter().any(|name| bar_shows_mode(name)))
                    .unwrap_or(false)
        })
    }
    pub fn set_pane_collapsed(&mut self, pane_id: PaneId, collapsed: bool) {
        if !self.tiled_panes.panes_contain(&pane_id) {
            return;
        }
        if !self.tiled_panes.set_pane_collapsed(pane_id, collapsed) {
            return;
        }
        let size = self.size;
        self.resize_whole_tab(size).non_fatal();
    }
    pub fn close_pane(
        &mut self,
        id: PaneId,
        ignore_suppressed_panes: bool,
        exit_status: Option<i32>,
    ) {
        self.selecting_with_mouse_in_pane
            .retain(|_, pane_id| *pane_id != id);
        self.forget_typed_input(id);
        let id_parks_a_different_pane = self.pane_parked_by(&id).is_some();
        if !ignore_suppressed_panes
            && !id_parks_a_different_pane
            && self.pane_is_stack_list_member(&id)
        {
            if self.close_stack_list_member(id, exit_status) {
                let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
                    None,
                    None,
                    Event::PaneClosed(id.into()),
                )]));
                let _ =
                    self.senders
                        .send_to_screen(ScreenInstruction::NotifyPaneClosedToSubscribers {
                            pane_id: id.into(),
                        });
                return;
            }
        }
        // we need to ignore suppressed panes when we toggle a pane to be floating/embedded(tiled)
        // this is because in that case, while we do use this logic, we're not actually closing the
        // pane, we're moving it
        if !ignore_suppressed_panes {
            if let Some(restoration_key) = self.suppressed_key_for_pane_identity(id) {
                if restoration_key != id {
                    if let Some((_, mut closed_pane)) =
                        self.suppressed_panes.remove(&restoration_key)
                    {
                        if let Some(exit_status) = exit_status {
                            closed_pane.update_exit_status(exit_status);
                        }
                        drop(closed_pane);
                        let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
                            None,
                            None,
                            Event::PaneClosed(id.into()),
                        )]));
                        let _ = self.senders.send_to_screen(
                            ScreenInstruction::NotifyPaneClosedToSubscribers { pane_id: id.into() },
                        );
                        return;
                    }
                }
            }
        }
        if !ignore_suppressed_panes && self.suppressed_panes.contains_key(&id) {
            let pane_is_suppressed_by_itself = self
                .suppressed_panes
                .get(&id)
                .map(|(_, pane)| pane.pid() == id)
                .unwrap_or(false);
            return match self.replace_pane_with_suppressed_pane(id) {
                Ok(Some(mut closed_pane)) if pane_is_suppressed_by_itself => {
                    if let Some(exit_status) = exit_status {
                        closed_pane.update_exit_status(exit_status);
                    }
                    drop(closed_pane);
                    let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
                        None,
                        None,
                        Event::PaneClosed(id.into()),
                    )]));
                    let _ = self.senders.send_to_screen(
                        ScreenInstruction::NotifyPaneClosedToSubscribers { pane_id: id.into() },
                    );
                },
                Ok(_pane) => {},
                Err(e) => {
                    Err::<(), _>(e)
                        .with_context(|| format!("failed to close pane {:?}", id))
                        .non_fatal();
                },
            };
        }
        let closed_pane = if self.floating_panes.panes_contain(&id) {
            let closed_pane = self.floating_panes.remove_pane(id);
            if !self.floating_panes.has_selectable_panes() {
                self.swap_layouts.reset_floating_damage();
                self.hide_floating_panes();
            }
            self.set_force_render();
            self.floating_panes.set_force_render();
            if self.auto_layout
                && !self.swap_layouts.is_floating_damaged()
                && self.floating_panes.visible_panes_count() > 0
            {
                self.swap_layouts.set_is_floating_damaged();
                // only relayout if the user is already "in" a layout, otherwise this might be
                // confusing
                let _ = self.relayout_floating_panes(false);
            }
            closed_pane
        } else {
            if self.tiled_panes.fullscreen_is_active() {
                self.tiled_panes.unset_fullscreen();
            }
            let closed_pane = self.tiled_panes.remove_pane(id);
            self.set_force_render();
            self.tiled_panes.set_force_render();
            if self.auto_layout && !self.swap_layouts.is_tiled_damaged() {
                self.swap_layouts.set_is_tiled_damaged();
                // only relayout if the user is already "in" a layout, otherwise this might be
                // confusing
                let _ = self.relayout_tiled_panes(false);
            }
            self.resize_all_stack_list_hidden_members();
            closed_pane
        };
        if let Some(exit_status) = exit_status {
            if let Some(mut closed_pane) = closed_pane {
                // in case we need to update on Drop
                closed_pane.update_exit_status(exit_status);
            }
        }
        let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
            None,
            None,
            Event::PaneClosed(id.into()),
        )]));
        let _ = self
            .senders
            .send_to_screen(ScreenInstruction::NotifyPaneClosedToSubscribers {
                pane_id: id.into(),
            });
    }
    pub fn extract_pane(
        &mut self,
        id: PaneId,
        dont_swap_if_suppressed: bool,
    ) -> Option<Box<dyn Pane>> {
        self.forget_typed_input(id);
        let id_parks_a_different_pane = self.pane_parked_by(&id).is_some();
        if self.pane_is_stack_list_member(&id)
            && (dont_swap_if_suppressed || !id_parks_a_different_pane)
        {
            if let StackListRemoval::Removed(removed) = self.remove_stack_list_member(id) {
                return removed.map(|mut pane| {
                    pane.reset_logical_position();
                    pane
                });
            }
        }
        if let Some(restoration_key) = self.suppressed_key_for_pane_identity(id) {
            if restoration_key != id {
                return self
                    .suppressed_panes
                    .remove(&restoration_key)
                    .map(|(_, mut pane)| {
                        pane.reset_logical_position();
                        pane
                    });
            }
        }
        if !dont_swap_if_suppressed && self.suppressed_panes.contains_key(&id) {
            // this is done for the scrollback editor
            return match self.replace_pane_with_suppressed_pane(id) {
                Ok(mut pane) => {
                    // we do this so that the logical index will not affect ordering in the target tab
                    if let Some(pane) = pane.as_mut() {
                        pane.reset_logical_position();
                    }
                    pane
                },
                Err(e) => {
                    Err::<(), _>(e)
                        .with_context(|| format!("failed to close pane {:?}", id))
                        .non_fatal();
                    None
                },
            };
        }
        if self.floating_panes.panes_contain(&id) {
            let mut closed_pane = self.floating_panes.remove_pane(id);
            if !self.floating_panes.has_panes() {
                self.swap_layouts.reset_floating_damage();
                self.hide_floating_panes();
            }
            self.set_force_render();
            self.floating_panes.set_force_render();
            if self.auto_layout
                && !self.swap_layouts.is_floating_damaged()
                && self.floating_panes.visible_panes_count() > 0
            {
                self.swap_layouts.set_is_floating_damaged();
                // only relayout if the user is already "in" a layout, otherwise this might be
                // confusing
                let _ = self.relayout_floating_panes(false);
            }
            // we do this so that the logical index will not affect ordering in the target tab
            if let Some(closed_pane) = closed_pane.as_mut() {
                closed_pane.reset_logical_position();
            }
            closed_pane
        } else if self.tiled_panes.panes_contain(&id) {
            if self.tiled_panes.fullscreen_is_active() {
                self.tiled_panes.unset_fullscreen();
            }
            let mut closed_pane = self.tiled_panes.remove_pane(id);
            self.set_force_render();
            self.tiled_panes.set_force_render();
            if self.auto_layout && !self.swap_layouts.is_tiled_damaged() {
                self.swap_layouts.set_is_tiled_damaged();
                // only relayout if the user is already "in" a layout, otherwise this might be
                // confusing
                let _ = self.relayout_tiled_panes(false);
            }
            self.resize_all_stack_list_hidden_members();
            // we do this so that the logical index will not affect ordering in the target tab
            if let Some(closed_pane) = closed_pane.as_mut() {
                closed_pane.reset_logical_position();
            }
            closed_pane
        } else if let Some(suppressed_key_of_pane) = self
            .suppressed_panes
            .iter()
            .find_map(|(key, (_, pane))| if &pane.pid() == &id { Some(*key) } else { None })
        {
            // TODO: test this (from the path in screen.rs focus_plugin_pane ~line 2519
            self.suppressed_panes
                .remove(&suppressed_key_of_pane)
                .map(|s_p| s_p.1)
        } else {
            None
        }
    }
    pub fn hold_pane(
        &mut self,
        id: PaneId,
        exit_status: Option<i32>,
        is_first_run: bool,
        run_command: RunCommand,
    ) {
        if self.is_pending {
            self.pending_instructions
                .push(BufferedTabInstruction::HoldPane(
                    id,
                    exit_status,
                    is_first_run,
                    run_command,
                ));
            return;
        }
        if self.floating_panes.panes_contain(&id) {
            self.floating_panes
                .hold_pane(id, exit_status, is_first_run, run_command);
        } else if self.tiled_panes.panes_contain(&id) {
            self.tiled_panes
                .hold_pane(id, exit_status, is_first_run, run_command);
        } else if let Some(pane) = self.suppressed_panes.values_mut().find(|p| p.1.pid() == id) {
            pane.1.hold(exit_status, is_first_run, run_command);
        }
    }
    pub fn replace_pane_with_suppressed_pane(
        &mut self,
        pane_id: PaneId,
    ) -> Result<Option<Box<dyn Pane>>> {
        self.suppressed_panes
            .remove(&pane_id)
            .with_context(|| {
                format!(
                    "couldn't find pane with id {:?} in suppressed panes",
                    pane_id
                )
            })
            .and_then(|(_is_scrollback_editor, suppressed_pane)| {
                let suppressed_pane_id = suppressed_pane.pid();
                let replaced_pane = if self.floating_panes.panes_contain(&pane_id) {
                    self.floating_panes.replace_pane(pane_id, suppressed_pane)
                } else {
                    self.tiled_panes.replace_pane(pane_id, suppressed_pane)
                };
                let replaced_pane = match replaced_pane {
                    Ok(replaced_pane) => {
                        self.track_stack_list_member_id_swap(pane_id, suppressed_pane_id);
                        Some(replaced_pane)
                    },
                    Err(suppressed_pane) if suppressed_pane_id == pane_id => {
                        return Ok(Some(suppressed_pane));
                    },
                    Err(suppressed_pane) => {
                        self.add_tiled_pane(suppressed_pane, suppressed_pane_id, false, None)?;
                        None
                    },
                };
                if let Some(suppressed_pane) = self
                    .floating_panes
                    .get_pane(suppressed_pane_id)
                    .or_else(|| self.tiled_panes.get_pane(suppressed_pane_id))
                {
                    // You may be thinking: why aren't we using the original "suppressed_pane" here,
                    // isn't it the same one?
                    //
                    // Yes, you are right! However, we moved it into its correct environment above
                    // (either floating_panes or tiled_panes) where it received a new geometry based on
                    // the pane there we replaced. Now, we need to update its pty about its new size.
                    // We couldn't do that before, and we can't use the original moved item now - so we
                    // need to refetch it
                    resize_pty!(
                        suppressed_pane,
                        self.os_api,
                        self.senders,
                        self.character_cell_size
                    )?;
                }
                Ok(replaced_pane)
            })
            .with_context(|| {
                format!(
                    "failed to replace active pane with suppressed pane {:?}",
                    pane_id
                )
            })
    }
    pub fn close_focused_pane(
        &mut self,
        client_id: ClientId,
        completion_tx: Option<NotificationEnd>,
    ) -> Result<()> {
        let err_context = |pane_id| {
            format!("failed to close focused pane (ID {pane_id:?}) for client {client_id}")
        };

        if self.floating_panes.panes_are_visible() {
            if let Some(active_floating_pane_id) = self.floating_panes.active_pane_id(client_id) {
                self.close_pane(active_floating_pane_id, false, None);
                self.senders
                    .send_to_pty(PtyInstruction::ClosePane(
                        active_floating_pane_id,
                        completion_tx,
                    ))
                    .with_context(|| err_context(active_floating_pane_id))?;
                return Ok(());
            }
        }
        if let Some(active_pane_id) = self.tiled_panes.get_active_pane_id(client_id) {
            self.close_pane(active_pane_id, false, None);
            self.senders
                .send_to_pty(PtyInstruction::ClosePane(active_pane_id, completion_tx))
                .with_context(|| err_context(active_pane_id))?;
        }
        Ok(())
    }
    pub fn clear_active_terminal_screen(&mut self, client_id: ClientId) -> Result<()> {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.clear_screen();
        }
        Ok(())
    }
    pub fn clear_screen_for_pane_id(&mut self, pane_id: PaneId) {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.clear_screen();
        }
    }
    pub fn reset_input_modes_by_pane_id(&mut self, pane_id: PaneId) -> Result<()> {
        let pane = self
            .get_pane_with_id_mut(pane_id)
            .ok_or_else(|| anyhow!("Pane with id {:?} not found", pane_id))?;
        if pane.reset_input_modes() {
            Ok(())
        } else {
            Err(anyhow!(
                "Pane with id {:?} does not support input mode resets",
                pane_id
            ))
        }
    }
    pub fn reset_input_modes_for_active_terminal(&mut self, client_id: ClientId) -> Result<()> {
        let pane_id = self
            .get_active_pane_id(client_id)
            .ok_or_else(|| anyhow!("No active pane for client {}", client_id))?;
        self.reset_input_modes_by_pane_id(pane_id)
    }
    pub fn dump_active_terminal_screen(
        &mut self,
        file: Option<String>,
        client_id: ClientId,
        full: bool,
    ) -> Result<()> {
        let err_context =
            || format!("failed to dump active terminal screen for client {client_id}");

        let active_pane = self
            .get_active_pane_or_floating_pane_mut(client_id)
            .ok_or_else(|| anyhow!("No active pane for client {client_id}"))?;
        let dump = active_pane.dump_screen(full, Some(client_id));
        self.os_api
            .write_to_file(dump, file)
            .with_context(err_context)
    }
    pub fn dump_with_ansi_active_terminal_screen(
        &mut self,
        file: Option<String>,
        client_id: ClientId,
        full: bool,
    ) -> Result<()> {
        let err_context =
            || format!("failed to dump active terminal screen for client {client_id}");

        let active_pane = self
            .get_active_pane_or_floating_pane_mut(client_id)
            .ok_or_else(|| anyhow!("No active pane for client {client_id}"))?;
        let dump = active_pane.dump_screen_with_ansi(full, Some(client_id));
        self.os_api
            .write_to_file(dump, file)
            .with_context(err_context)
    }
    pub fn dump_terminal_screen(
        &mut self,
        file: Option<String>,
        pane_id: PaneId,
        full: bool,
    ) -> Result<()> {
        self.try_dump_terminal_screen(file, pane_id, full)
    }
    fn try_dump_terminal_screen(
        &mut self,
        file: Option<String>,
        pane_id: PaneId,
        full: bool,
    ) -> Result<()> {
        let pane = self
            .get_pane_with_id(pane_id)
            .ok_or_else(|| anyhow!("Pane with id {:?} not found", pane_id))?;
        let dump = pane.dump_screen(full, None);
        self.os_api
            .write_to_file(dump, file)
            .with_context(|| "failed to dump terminal screen")
    }
    pub fn dump_with_ansi_terminal_screen(
        &mut self,
        file: Option<String>,
        pane_id: PaneId,
        full: bool,
    ) -> Result<()> {
        self.try_dump_with_ansi_terminal_screen(file, pane_id, full)
    }
    fn try_dump_with_ansi_terminal_screen(
        &mut self,
        file: Option<String>,
        pane_id: PaneId,
        full: bool,
    ) -> Result<()> {
        let pane = self
            .get_pane_with_id(pane_id)
            .ok_or_else(|| anyhow!("Pane with id {:?} not found", pane_id))?;
        let dump = pane.dump_screen_with_ansi(full, None);
        self.os_api
            .write_to_file(dump, file)
            .with_context(|| "failed to dump terminal screen")
    }
    pub fn get_dump_active_terminal_screen(&mut self, client_id: ClientId, full: bool) -> String {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.dump_screen(full, Some(client_id))
        } else {
            String::new()
        }
    }
    pub fn get_dump_with_ansi_active_terminal_screen(
        &mut self,
        client_id: ClientId,
        full: bool,
    ) -> String {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.dump_screen_with_ansi(full, Some(client_id))
        } else {
            String::new()
        }
    }
    pub fn get_dump_terminal_screen(&mut self, pane_id: PaneId, full: bool) -> Option<String> {
        if let Some(pane) = self.get_pane_with_id(pane_id) {
            Some(pane.dump_screen(full, None))
        } else {
            None
        }
    }
    pub fn get_dump_with_ansi_terminal_screen(
        &mut self,
        pane_id: PaneId,
        full: bool,
    ) -> Option<String> {
        if let Some(pane) = self.get_pane_with_id(pane_id) {
            Some(pane.dump_screen_with_ansi(full, None))
        } else {
            None
        }
    }
    pub fn edit_scrollback(
        &mut self,
        client_id: ClientId,
        completion_tx: Option<NotificationEnd>,
    ) -> Result<()> {
        let err_context = || format!("failed to edit scrollback for client {client_id}");

        let file = private_scrollback_dump_path();
        self.dump_active_terminal_screen(
            Some(String::from(file.to_string_lossy())),
            client_id,
            true,
        )
        .with_context(err_context)?;
        let line_number = self
            .get_active_pane(client_id)
            .and_then(|a_t| a_t.get_line_number());
        self.senders
            .send_to_pty(PtyInstruction::OpenInPlaceEditor(
                file,
                line_number,
                ClientTabIndexOrPaneId::ClientId(client_id),
                completion_tx,
            ))
            .with_context(err_context)
    }
    pub fn edit_scrollback_raw(
        &mut self,
        client_id: ClientId,
        completion_tx: Option<NotificationEnd>,
    ) -> Result<()> {
        let err_context = || format!("failed to edit scrollback for client {client_id}");

        let file = private_scrollback_dump_path();
        self.dump_with_ansi_active_terminal_screen(
            Some(String::from(file.to_string_lossy())),
            client_id,
            true,
        )
        .with_context(err_context)?;
        let line_number = self
            .get_active_pane(client_id)
            .and_then(|a_t| a_t.get_line_number());
        self.senders
            .send_to_pty(PtyInstruction::OpenInPlaceEditor(
                file,
                line_number,
                ClientTabIndexOrPaneId::ClientId(client_id),
                completion_tx,
            ))
            .with_context(err_context)
    }
    pub fn edit_scrollback_for_pane_with_id(
        &mut self,
        pane_id: PaneId,
        mut completion_tx: Option<NotificationEnd>,
    ) -> Result<()> {
        if let PaneId::Terminal(_terminal_pane_id) = pane_id {
            if self.get_pane_with_id(pane_id).is_none() {
                let error = anyhow!("Pane with id {:?} not found", pane_id);
                fail_cli_write(&mut completion_tx, &format!("{error:#}"));
                return Err(error);
            }
            self.make_hidden_stack_list_member_visible(pane_id);
            let file = private_scrollback_dump_path();
            if let Err(error) = self.try_dump_terminal_screen(
                Some(String::from(file.to_string_lossy())),
                pane_id,
                true,
            ) {
                fail_cli_write(&mut completion_tx, &format!("{error:#}"));
                return Err(error);
            }
            let line_number = self
                .get_pane_with_id(pane_id)
                .and_then(|a_t| a_t.get_line_number());
            self.senders.send_to_pty(PtyInstruction::OpenInPlaceEditor(
                file,
                line_number,
                ClientTabIndexOrPaneId::PaneId(pane_id),
                completion_tx,
            ))
        } else {
            let error = anyhow!("Editing plugin pane scrollback is currently unsupported.");
            fail_cli_write(&mut completion_tx, &format!("{error:#}"));
            Err(error)
        }
    }
    pub fn edit_scrollback_raw_for_pane_with_id(
        &mut self,
        pane_id: PaneId,
        mut completion_tx: Option<NotificationEnd>,
    ) -> Result<()> {
        if let PaneId::Terminal(_terminal_pane_id) = pane_id {
            if self.get_pane_with_id(pane_id).is_none() {
                let error = anyhow!("Pane with id {:?} not found", pane_id);
                fail_cli_write(&mut completion_tx, &format!("{error:#}"));
                return Err(error);
            }
            self.make_hidden_stack_list_member_visible(pane_id);
            let file = private_scrollback_dump_path();
            if let Err(error) = self.try_dump_with_ansi_terminal_screen(
                Some(String::from(file.to_string_lossy())),
                pane_id,
                true,
            ) {
                fail_cli_write(&mut completion_tx, &format!("{error:#}"));
                return Err(error);
            }
            let line_number = self
                .get_pane_with_id(pane_id)
                .and_then(|a_t| a_t.get_line_number());
            self.senders.send_to_pty(PtyInstruction::OpenInPlaceEditor(
                file,
                line_number,
                ClientTabIndexOrPaneId::PaneId(pane_id),
                completion_tx,
            ))
        } else {
            let error = anyhow!("Editing plugin pane scrollback is currently unsupported.");
            fail_cli_write(&mut completion_tx, &format!("{error:#}"));
            Err(error)
        }
    }
    pub fn scroll_active_terminal_up(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.scroll_up(1, client_id);
        }
    }

    pub fn scroll_active_terminal_to_previous_prompt(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.scroll_to_previous_prompt(client_id);
        }
    }

    pub fn scroll_active_terminal_to_next_prompt(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.scroll_to_next_prompt(client_id);
        }
    }

    pub fn select_command_at_scroll_position(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.select_command_at_scroll_position(client_id);
        }
    }

    pub fn copy_last_command_output(&mut self, client_id: ClientId) -> Result<()> {
        let err_context = || format!("failed to copy last command output for client {client_id}");
        let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) else {
            return Ok(());
        };
        let pane_id = active_pane.pid();
        let Some(output) = active_pane.copy_last_command_output() else {
            return Ok(());
        };
        self.copy_text_to_clipboard(&output)
            .with_context(err_context)?;
        self.senders
            .send_to_background_jobs(BackgroundJob::ClearCommandOutputFlash { pane_id })
            .with_context(err_context)?;
        Ok(())
    }

    pub fn clear_command_output_flash(&mut self, pane_id: PaneId) {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.clear_command_output_flash();
        }
    }

    pub fn scroll_terminal_up(&mut self, terminal_pane_id: u32) -> Result<()> {
        let pane_id = PaneId::Terminal(terminal_pane_id);
        let err_context = || format!("failed to scroll up pane {pane_id:?}");
        let fictitious_client_id = 1;
        let synthetic_position = Position::new(0, 0);
        let (mouse_sgr, is_alt) = match self.get_pane_with_id(pane_id) {
            Some(pane) => (
                pane.mouse_scroll_up(&synthetic_position),
                pane.is_alternate_mode_active(),
            ),
            None => return Ok(()),
        };
        if let Some(sgr) = mouse_sgr {
            self.write_to_pane_id(&None, sgr.into_bytes(), false, pane_id, None, None)
                .with_context(err_context)?;
        } else if is_alt {
            self.write_to_pane_id(&None, b"\x1b[A".to_vec(), false, pane_id, None, None)
                .with_context(err_context)?;
        } else if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.scroll_up(1, fictitious_client_id);
        }
        Ok(())
    }

    pub fn scroll_active_terminal_down(&mut self, client_id: ClientId) -> Result<()> {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.scroll_down(1, client_id);
        }
        Ok(())
    }

    pub fn scroll_terminal_down(&mut self, terminal_pane_id: u32) -> Result<()> {
        let pane_id = PaneId::Terminal(terminal_pane_id);
        let err_context = || format!("failed to scroll down pane {pane_id:?}");
        let fictitious_client_id = 1;
        let synthetic_position = Position::new(0, 0);
        let (mouse_sgr, is_alt) = match self.get_pane_with_id(pane_id) {
            Some(pane) => (
                pane.mouse_scroll_down(&synthetic_position),
                pane.is_alternate_mode_active(),
            ),
            None => return Ok(()),
        };
        if let Some(sgr) = mouse_sgr {
            self.write_to_pane_id(&None, sgr.into_bytes(), false, pane_id, None, None)
                .with_context(err_context)?;
        } else if is_alt {
            self.write_to_pane_id(&None, b"\x1b[B".to_vec(), false, pane_id, None, None)
                .with_context(err_context)?;
        } else {
            if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
                pane.scroll_down(1, fictitious_client_id);
            }
        }
        Ok(())
    }

    pub fn scroll_active_terminal_up_page(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            let scroll_rows = terminal_page_scroll_rows(active_pane.get_content_rows());
            active_pane.scroll_up(scroll_rows, client_id);
        }
    }

    pub fn scroll_terminal_page_up(&mut self, terminal_pane_id: u32) {
        if let Some(terminal_pane) = self.get_pane_with_id_mut(PaneId::Terminal(terminal_pane_id)) {
            let fictitious_client_id = 1; // this is not checked for terminal panes and we
                                          // don't have an actual client id here
                                          // TODO: traits were a mistake
            let scroll_rows = terminal_page_scroll_rows(terminal_pane.get_content_rows());
            terminal_pane.scroll_up(scroll_rows, fictitious_client_id);
        }
    }

    pub fn scroll_active_terminal_down_page(&mut self, client_id: ClientId) -> Result<()> {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            let scroll_rows = terminal_page_scroll_rows(active_pane.get_content_rows());
            active_pane.scroll_down(scroll_rows, client_id);
        }
        Ok(())
    }

    pub fn scroll_terminal_page_down(&mut self, terminal_pane_id: u32) {
        if let Some(terminal_pane) = self.get_pane_with_id_mut(PaneId::Terminal(terminal_pane_id)) {
            let fictitious_client_id = 1; // this is not checked for terminal panes and we
                                          // don't have an actual client id here
                                          // TODO: traits were a mistake
            let scroll_rows = terminal_page_scroll_rows(terminal_pane.get_content_rows());
            terminal_pane.scroll_down(scroll_rows, fictitious_client_id);
        }
    }

    pub fn scroll_active_terminal_up_half_page(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            let scroll_rows = terminal_half_page_scroll_rows(active_pane.get_content_rows());
            active_pane.scroll_up(scroll_rows, client_id);
        }
    }

    pub fn scroll_active_terminal_down_half_page(&mut self, client_id: ClientId) -> Result<()> {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            let scroll_rows = terminal_half_page_scroll_rows(active_pane.get_content_rows());
            active_pane.scroll_down(scroll_rows, client_id);
        }
        Ok(())
    }

    pub fn scroll_active_terminal_to_bottom(&mut self, client_id: ClientId) -> Result<()> {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.begin_viewport_goal(ViewportGoal::Bottom);
        }
        Ok(())
    }

    pub fn scroll_terminal_to_bottom(&mut self, terminal_pane_id: u32) {
        if let Some(terminal_pane) = self.get_pane_with_id_mut(PaneId::Terminal(terminal_pane_id)) {
            terminal_pane.begin_viewport_goal(ViewportGoal::Bottom);
        }
    }

    pub fn scroll_active_terminal_to_top(&mut self, client_id: ClientId) -> Result<()> {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.begin_viewport_goal(ViewportGoal::Top);
        }
        Ok(())
    }

    pub fn scroll_terminal_to_top(&mut self, terminal_pane_id: u32) {
        if let Some(terminal_pane) = self.get_pane_with_id_mut(PaneId::Terminal(terminal_pane_id)) {
            terminal_pane.begin_viewport_goal(ViewportGoal::Top);
        }
    }

    pub fn clear_active_terminal_scroll(&mut self, client_id: ClientId) -> Result<()> {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.begin_viewport_goal(ViewportGoal::Bottom);
        }
        Ok(())
    }

    pub fn handle_scrollwheel_up(
        &mut self,
        point: &Position,
        lines: usize,
        client_id: ClientId,
    ) -> Result<MouseEffect> {
        MouseHandler::handle_scrollwheel_up(self, point, lines, true, client_id)
    }

    pub fn handle_scrollwheel_down(
        &mut self,
        point: &Position,
        lines: usize,
        client_id: ClientId,
    ) -> Result<MouseEffect> {
        MouseHandler::handle_scrollwheel_down(self, point, lines, true, client_id)
    }

    fn get_pane_id_at(
        &mut self,
        point: &Position,
        search_selectable: bool,
    ) -> Result<Option<PaneId>> {
        let err_context = || format!("failed to get id of pane at position {point:?}");

        if self.tiled_panes.fullscreen_is_active()
            && (self.tiled_panes.fullscreen_covers_ui()
                || self
                    .is_position_inside_viewport(point)
                    .with_context(err_context)?)
        {
            return Ok(self.tiled_panes.fullscreen_pane_id());
        }

        let (stacked_pane_ids_under_flexible_pane, _stacked_pane_ids_over_flexible_pane) = {
            self.tiled_panes
                .stacked_pane_ids_under_and_over_flexible_panes()
                .with_context(err_context)?
        };
        let pane_contains_point = |p: &Box<dyn Pane>,
                                   point: &Position,
                                   stacked_pane_ids_under_flexible_pane: &HashSet<PaneId>|
         -> bool {
            let is_flexible_in_stack =
                p.current_geom().is_stacked() && !p.current_geom().rows.is_fixed();
            let is_stacked_under = stacked_pane_ids_under_flexible_pane.contains(&p.pid());
            let geom_to_compare_against =
                if is_stacked_under && !self.pane_frame_style.draws_full_frames() {
                    // these sort of panes are one-liner panes under a flexible pane in a stack when we
                    // don't draw pane frames - because the whole stack's content is offset to allow
                    // room for the boundary between panes, they are actually drawn 1 line above where
                    // they are
                    let mut geom = p.current_geom();
                    geom.y = geom.y.saturating_sub(p.get_content_offset().bottom);
                    geom
                } else if is_flexible_in_stack && !self.pane_frame_style.draws_full_frames() {
                    // these sorts of panes are flexible panes inside a stack when we don't draw pane
                    // frames - because the whole stack's content is offset to give room for the
                    // boundary between panes, we need to take this offset into account when figuring
                    // out whether the position is inside them
                    let mut geom = p.current_geom();
                    geom.rows.decrease_inner(p.get_content_offset().bottom);
                    geom
                } else {
                    p.current_geom()
                };
            geom_to_compare_against.contains(point)
        };

        let found_pane_id = if search_selectable {
            self.get_selectable_tiled_panes()
                .filter(|(id, _)| !self.tiled_panes.pane_is_collapsed(id))
                .find(|(_, p)| pane_contains_point(p, point, &stacked_pane_ids_under_flexible_pane))
                .map(|(&id, _)| id)
        } else {
            self.get_tiled_panes()
                .filter(|(id, _)| !self.tiled_panes.pane_is_collapsed(id))
                .find(|(_, p)| pane_contains_point(p, point, &stacked_pane_ids_under_flexible_pane))
                .map(|(&id, _)| id)
        };
        let resolved_pane_id = found_pane_id.map(|id| self.stack_list_member_at_point(id, point));
        if search_selectable {
            Ok(resolved_pane_id.filter(|id| {
                self.get_pane_with_id(*id)
                    .map(|p| p.selectable())
                    .unwrap_or(false)
            }))
        } else {
            Ok(resolved_pane_id)
        }
    }

    #[cfg(test)]
    pub fn handle_mouse_event(
        &mut self,
        event: &MouseEvent,
        client_id: ClientId,
    ) -> Result<MouseEffect> {
        let mousebinds = zellij_utils::input::config_settings::default_config()
            .mousebinds
            .clone();
        MouseHandler::handle_mouse_event(self, event, client_id, None, mousebinds)
    }

    pub fn handle_mouse_event_with_passthrough(
        &mut self,
        event: &MouseEvent,
        client_id: ClientId,
        passthrough_pane_id: Option<PaneId>,
        mousebinds: Arc<Mousebinds>,
    ) -> Result<MouseEffect> {
        self.note_local_click(event);
        MouseHandler::handle_mouse_event(self, event, client_id, passthrough_pane_id, mousebinds)
    }

    fn note_local_click(&mut self, event: &MouseEvent) {
        let is_click = event.event_type == zellij_utils::input::mouse::MouseEventType::Press
            && (event.left || event.right || event.middle);
        if !is_click {
            return;
        }
        if let Ok(Some(pane)) = MouseHandler::get_pane_at(self, &event.position, false) {
            let pane_id = pane.pid();
            if let PaneId::Terminal(_) = pane_id {
                self.local_input.insert(pane_id);
            }
        }
    }

    pub fn copy_selection(&self, client_id: ClientId) -> Result<()> {
        let selected_text = self
            .get_active_pane(client_id)
            .and_then(|p| p.get_selected_text(client_id));
        if let Some(selected_text) = selected_text {
            self.write_selection_to_clipboard(&selected_text)
                .with_context(|| {
                    format!("failed to write selection to clipboard for client {client_id}")
                })?;
            self.senders
                .send_to_plugin(PluginInstruction::Update(vec![(
                    None,
                    None,
                    Event::CopyToClipboard(self.clipboard_provider.as_copy_destination()),
                )]))
                .with_context(|| {
                    format!("failed to inform plugins about copy selection for client {client_id}")
                })
                .non_fatal();
        }
        Ok(())
    }
    pub fn copy_text_to_clipboard(&self, text: &str) -> Result<()> {
        self.write_selection_to_clipboard(text)
            .with_context(|| format!("failed to write text to clipboard"))?;
        self.senders
            .send_to_plugin(PluginInstruction::Update(vec![(
                None,
                None,
                Event::CopyToClipboard(self.clipboard_provider.as_copy_destination()),
            )]))
            .with_context(|| "failed to inform plugins about clipboard copy")
            .non_fatal();
        Ok(())
    }

    fn write_selection_to_clipboard(&self, selection: &str) -> Result<()> {
        let err_context = || format!("failed to write selection to clipboard: '{}'", selection);

        let connected_clients: Vec<ClientId> =
            { self.connected_clients.borrow().iter().copied().collect() };
        let clipboard_event = match self.clipboard_provider.set_content(selection) {
            Ok(None) => Event::CopyToClipboard(self.clipboard_provider.as_copy_destination()),
            Ok(Some(vte_instruction)) => self
                .senders
                .send_to_screen(ScreenInstruction::SendVteInstructionToClients(
                    connected_clients,
                    vte_instruction,
                ))
                .and_then(|_| {
                    Ok(Event::CopyToClipboard(
                        self.clipboard_provider.as_copy_destination(),
                    ))
                })
                .with_context(err_context)?,
            Err(err) => {
                Err::<(), _>(err).with_context(err_context).non_fatal();
                Event::SystemClipboardFailure
            },
        };
        self.senders
            .send_to_plugin(PluginInstruction::Update(vec![(
                None,
                None,
                clipboard_event,
            )]))
            .context("failed to notify plugins about new clipboard event")
            .non_fatal();

        Ok(())
    }
    pub fn visible(&mut self, visible: bool) -> Result<()> {
        self.tab_visible = visible;
        if !visible {
            self.mouse_hover_pane_id.clear();
            self.plugin_hover_pane_id.clear();
        }
        Ok(())
    }

    pub fn clear_mouse_help_text(&mut self, client_id: ClientId) {
        self.mouse_help_text_visible.insert(client_id, false);
    }

    pub fn update_active_pane_name(&mut self, buf: Vec<u8>, client_id: ClientId) -> Result<()> {
        let err_context =
            || format!("failed to update name of active pane to '{buf:?}' for client {client_id}");
        let s = str::from_utf8(&buf).with_context(err_context)?;
        self.get_active_pane_mut(client_id)
            .with_context(|| format!("no active pane found for client {client_id}"))
            .map(|active_pane| {
                let to_update = match s {
                    "\0" => s, // pane name terminator
                    "\u{007F}" | "\u{0008}" => {
                        // delete and backspace keys
                        s
                    },
                    _ => &clean_string_from_control_and_linebreak(s),
                };
                active_pane.update_name(&to_update);
            })?;
        Ok(())
    }

    pub fn rename_pane(&mut self, buf: Vec<u8>, pane_id: PaneId) -> Result<()> {
        let err_context = || {
            format!(
                "failed to update name of active pane to '{buf:?}' for pane_id {:?}",
                pane_id
            )
        };
        let pane = self
            .floating_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.tiled_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|(_, pane)| pane.pid() == pane_id)
                    .map(|(_, pane)| pane)
            })
            .with_context(err_context)?;
        pane.rename(buf);
        Ok(())
    }

    pub fn rename_active_pane(&mut self, buf: Vec<u8>, client_id: ClientId) -> Result<()> {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.rename(buf);
        }
        Ok(())
    }

    pub fn undo_active_rename_pane(&mut self, client_id: ClientId) -> Result<()> {
        if let Some(active_terminal_id) = self.get_active_terminal_id(client_id) {
            let active_terminal = if self.are_floating_panes_visible() {
                self.floating_panes
                    .get_pane_mut(PaneId::Terminal(active_terminal_id))
            } else {
                self.tiled_panes
                    .get_pane_mut(PaneId::Terminal(active_terminal_id))
            }
            .with_context(|| {
                format!("failed to undo rename of active pane for client {client_id}")
            })?;

            active_terminal.load_pane_name();
        }
        Ok(())
    }

    pub fn is_position_inside_viewport(&self, point: &Position) -> Result<bool> {
        let Position {
            line: Line(line),
            column: Column(column),
        } = *point;
        let line: usize = line.try_into().with_context(|| {
            format!("failed to determine if position {point:?} is inside viewport")
        })?;

        let viewport = self.viewport.borrow();
        Ok(line >= viewport.y
            && column >= viewport.x
            && line < viewport.y + viewport.rows
            && column < viewport.x + viewport.cols)
    }

    pub fn set_pane_frames(&mut self, pane_frame_style: PaneFrameStyle) {
        self.tiled_panes.set_pane_frames(pane_frame_style);
        self.floating_panes.set_pane_frame_style(pane_frame_style);
        self.pane_frame_style = pane_frame_style;
        self.set_should_clear_display_before_rendering();
        self.set_force_render();
    }
    pub fn panes_to_hide_count(&self) -> usize {
        self.tiled_panes.panes_to_hide_count()
    }

    pub fn update_search_term(&mut self, buf: Vec<u8>, client_id: ClientId) -> Result<()> {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            if let Ok(s) = str::from_utf8(&buf) {
                let is_updatable =
                    matches!(s, "\0" | "\u{8}" | "\u{7f}") || !s.chars().any(|c| c.is_control());
                if is_updatable {
                    active_pane.update_search_term(s);
                }
            }
        }
        Ok(())
    }

    pub fn search_down(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.search_down();
        }
    }

    pub fn search_up(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.search_up();
        }
    }

    pub fn toggle_search_case_sensitivity(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.toggle_search_case_sensitivity();
        }
    }

    pub fn toggle_search_wrap(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.toggle_search_wrap();
        }
    }

    pub fn toggle_search_whole_words(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.toggle_search_whole_words();
        }
    }

    pub fn clear_search(&mut self, client_id: ClientId) {
        if let Some(active_pane) = self.get_active_pane_or_floating_pane_mut(client_id) {
            active_pane.clear_search();
        }
    }

    pub fn is_pending(&self) -> bool {
        self.is_pending
    }

    pub fn add_red_pane_frame_color_override(
        &mut self,
        pane_id: PaneId,
        error_text: Option<String>,
    ) -> bool {
        if let Some(pane) = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &mut s_p.1)
            })
        {
            return pane.add_red_pane_frame_color_override(error_text);
        }
        false
    }
    pub fn add_highlight_pane_frame_color_override(
        &mut self,
        pane_id: PaneId,
        error_text: Option<String>,
        client_id: Option<ClientId>,
    ) -> bool {
        if let Some(pane) = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &mut s_p.1)
            })
        {
            return pane.add_highlight_pane_frame_color_override(error_text, client_id);
        }
        false
    }
    pub fn clear_pane_frame_color_override(
        &mut self,
        pane_id: PaneId,
        client_id: Option<ClientId>,
    ) -> bool {
        if let Some(pane) = self
            .tiled_panes
            .get_pane_mut(pane_id)
            .or_else(|| self.floating_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == pane_id)
                    .map(|s_p| &mut s_p.1)
            })
        {
            return pane.clear_pane_frame_color_override(client_id);
        }
        false
    }
    pub fn set_plugin_regex_highlights_for_pane(
        &mut self,
        pane_id: PaneId,
        plugin_id: u32,
        highlights: Vec<RegexHighlight>,
        style: &Style,
    ) {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.set_plugin_regex_highlights(plugin_id, highlights, style);
        }
    }

    pub fn clear_all_plugin_highlights(&mut self, plugin_id: u32) {
        for pane_id in self.get_all_pane_ids() {
            if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
                pane.clear_plugin_highlights(plugin_id);
            }
        }
    }

    pub fn clear_plugin_highlights_for_pane(&mut self, pane_id: PaneId, plugin_id: u32) {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.clear_plugin_highlights(plugin_id);
        }
    }

    pub fn update_plugin_loading_stage(&mut self, pid: u32, loading_indication: LoadingIndication) {
        if let Some(plugin_pane) = self
            .tiled_panes
            .get_pane_mut(PaneId::Plugin(pid))
            .or_else(|| self.floating_panes.get_pane_mut(PaneId::Plugin(pid)))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == PaneId::Plugin(pid))
                    .map(|s_p| &mut s_p.1)
            })
        {
            plugin_pane.update_loading_indication(loading_indication);
        }
    }
    pub fn show_plugin_cursor(
        &mut self,
        pid: u32,
        client_id: ClientId,
        cursor_position: Option<(usize, usize)>,
    ) {
        if let Some(plugin_pane) = self
            .tiled_panes
            .get_pane_mut(PaneId::Plugin(pid))
            .or_else(|| self.floating_panes.get_pane_mut(PaneId::Plugin(pid)))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == PaneId::Plugin(pid))
                    .map(|s_p| &mut s_p.1)
            })
        {
            plugin_pane.show_cursor(client_id, cursor_position);
        }
    }
    pub fn start_plugin_loading_indication(
        &mut self,
        pid: u32,
        loading_indication: LoadingIndication,
        client_id: Option<ClientId>,
    ) {
        if let Some(plugin_pane) = self
            .tiled_panes
            .get_pane_mut(PaneId::Plugin(pid))
            .or_else(|| self.floating_panes.get_pane_mut(PaneId::Plugin(pid)))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == PaneId::Plugin(pid))
                    .map(|s_p| &mut s_p.1)
            })
        {
            match client_id {
                Some(client_id) => {
                    plugin_pane.start_loading_indication_for_client(client_id, loading_indication)
                },
                None => plugin_pane.start_loading_indication(loading_indication),
            }
        }
    }
    pub fn progress_plugin_loading_offset(&mut self, pid: u32) {
        if let Some(plugin_pane) = self
            .tiled_panes
            .get_pane_mut(PaneId::Plugin(pid))
            .or_else(|| self.floating_panes.get_pane_mut(PaneId::Plugin(pid)))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == PaneId::Plugin(pid))
                    .map(|s_p| &mut s_p.1)
            })
        {
            plugin_pane.progress_animation_offset();
        }
    }
    pub fn show_floating_panes(&mut self) {
        // this function is to be preferred to directly invoking floating_panes.toggle_show_panes(true)
        self.floating_panes.toggle_show_panes(true);
        self.tiled_panes.unfocus_all_panes();
        self.set_force_render();
    }

    pub fn hide_floating_panes(&mut self) {
        // this function is to be preferred to directly invoking
        // floating_panes.toggle_show_panes(false)
        if self.floating_panes.fullscreen_is_active() {
            self.floating_panes.unset_fullscreen();
        }
        self.floating_panes.toggle_show_panes(false);
        self.tiled_panes.focus_all_panes();
        self.set_force_render();
    }

    pub fn all_plugin_ids(&self) -> Vec<PluginId> {
        let mut plugin_ids = self.get_plugin_ids_including_suppressed();
        for plugin_id in self.all_popup_plugin_ids() {
            if !plugin_ids.contains(&plugin_id) {
                plugin_ids.push(plugin_id);
            }
        }
        plugin_ids
    }

    pub fn shown_plugin_ids(&self) -> HashSet<PluginId> {
        let connected_clients: Vec<ClientId> =
            { self.connected_clients.borrow().iter().copied().collect() };
        if !self.tab_visible || connected_clients.is_empty() {
            return HashSet::new();
        }
        let mut pane_ids: Vec<PaneId> = self.floating_panes.rendered_pane_ids();
        if !self.floating_panes.fullscreen_is_active() {
            pane_ids.extend(self.tiled_panes.rendered_pane_ids());
        }
        let mut plugin_ids: HashSet<PluginId> = pane_ids
            .into_iter()
            .filter_map(|pane_id| match pane_id {
                PaneId::Plugin(plugin_id) => Some(plugin_id),
                PaneId::Terminal(_) => None,
            })
            .collect();
        for client_id in connected_clients {
            plugin_ids.extend(self.popup_plugin_ids_for_client(client_id));
        }
        plugin_ids
    }

    pub fn show_floating_panes_atomic(&mut self, mut completion: Option<NotificationEnd>) {
        if self.floating_panes.panes_are_visible() {
            if let Some(c) = completion.as_mut() {
                c.set_exit_status(2);
            }
        } else {
            match self.floating_panes.last_selectable_floating_pane_id() {
                Some(last_selectable_floating_pane_id) => {
                    self.show_floating_panes();
                    self.floating_panes
                        .focus_pane_for_all_clients(last_selectable_floating_pane_id);
                    if let Some(c) = completion.as_mut() {
                        c.set_exit_status(0);
                    }
                },
                None => {
                    // No selectable floating panes exist — surface must not be shown
                    if let Some(c) = completion.as_mut() {
                        c.set_exit_status(1);
                    }
                },
            }
        }
        drop(completion);
    }

    pub fn hide_floating_panes_atomic(&mut self, mut completion: Option<NotificationEnd>) {
        if !self.floating_panes.panes_are_visible() {
            if let Some(c) = completion.as_mut() {
                c.set_exit_status(2);
            }
        } else {
            self.hide_floating_panes();
            if let Some(c) = completion.as_mut() {
                c.set_exit_status(0);
            }
        }
        drop(completion);
    }

    pub fn floating_plugin_for_location(&self, location: &str) -> Option<u32> {
        self.floating_panes.get_panes().find_map(|(pane_id, pane)| {
            match (pane_id, pane.invoked_with()) {
                (PaneId::Plugin(plugin_id), Some(Run::Plugin(run_plugin_or_alias)))
                    if run_plugin_or_alias.location_string().contains(location) =>
                {
                    Some(*plugin_id)
                },
                _ => None,
            }
        })
    }

    pub fn find_plugin(&self, run_plugin_or_alias: &RunPluginOrAlias) -> Option<PaneId> {
        self.tiled_panes
            .get_plugin_pane_id(run_plugin_or_alias)
            .or_else(|| self.floating_panes.get_plugin_pane_id(run_plugin_or_alias))
            .or_else(|| {
                self.suppressed_panes
                    .iter()
                    .find(|(_id, (_, pane))| {
                        run_plugin_or_alias.is_equivalent_to_run(pane.invoked_with())
                    })
                    .map(|(_, (_, pane))| pane.pid()) // TODO: does this break things????
            })
            .or_else(|| {
                self.find_popup_plugin(run_plugin_or_alias)
                    .map(|(_, plugin_id)| PaneId::Plugin(plugin_id))
            })
    }

    pub fn focus_pane_with_id(
        &mut self,
        pane_id: PaneId,
        should_float: bool,
        should_be_in_place: bool,
        client_id: ClientId,
    ) -> Result<()> {
        // TODO: should error if pane is not selectable
        if self.focus_hidden_stack_list_member(pane_id, client_id) {
            return Ok(());
        }
        self.tiled_panes
            .focus_pane_if_exists(pane_id, client_id)
            .map(|_| self.hide_floating_panes())
            .or_else(|_| {
                let focused_floating_pane =
                    self.floating_panes.focus_pane_if_exists(pane_id, client_id);
                if focused_floating_pane.is_ok() {
                    self.show_floating_panes()
                };
                focused_floating_pane
            })
            // TODO: change suppressed_panes to be a proper struct with methods that make sense rather
            // than doing this dance every time
            .or_else(|_| {
                match self
                    .suppressed_panes
                    .extract_if(|_key, (_, pane)| pane.pid() == pane_id)
                    .next()
                    .map(|(_key, (_, pane))| pane)
                {
                    Some(mut pane) => {
                        pane.set_selectable(true);
                        if should_float {
                            self.show_floating_panes();
                            self.add_floating_pane(pane, pane_id, None, true, Some(client_id))
                        } else if should_be_in_place {
                            let replaced_pane = if self.are_floating_panes_visible() {
                                self.floating_panes.replace_active_pane(pane, client_id)
                            } else {
                                self.tiled_panes.replace_active_pane(pane, client_id)
                            };
                            match replaced_pane {
                                Ok(replaced_pane) => {
                                    let is_scrollback_editor = false;
                                    self.track_stack_list_member_id_swap(
                                        replaced_pane.pid(),
                                        pane_id,
                                    );
                                    self.insert_suppressed_pane(
                                        pane_id,
                                        (is_scrollback_editor, replaced_pane),
                                    );
                                    Ok(())
                                },
                                Err(pane) => {
                                    log::error!(
                                        "Could not find pane to replace, showing it instead"
                                    );
                                    self.add_tiled_pane(pane, pane_id, false, Some(client_id))
                                },
                            }
                        } else {
                            self.hide_floating_panes();
                            self.add_tiled_pane(pane, pane_id, false, Some(client_id))
                        }
                    },
                    None => Ok(()),
                }
            })
    }
    pub fn focus_suppressed_pane_for_all_clients(&mut self, pane_id: PaneId) {
        if self.make_hidden_stack_list_member_visible(pane_id) {
            self.tiled_panes.focus_pane_for_all_clients(pane_id);
            return;
        }
        match self.take_suppressed_pane_by_pid(pane_id) {
            Some(pane) => {
                self.show_floating_panes();
                self.add_floating_pane(pane, pane_id, None, true, None)
                    .non_fatal();
                if self.floating_panes.panes_contain(&pane_id) {
                    self.floating_panes.focus_pane_for_all_clients(pane_id);
                } else {
                    if !self.floating_panes.has_panes() {
                        self.hide_floating_panes();
                    }
                    if self.tiled_panes.panes_contain(&pane_id) {
                        self.tiled_panes.focus_pane_for_all_clients(pane_id);
                    }
                }
            },
            None => {
                log::error!("Could not find suppressed pane with id: {:?}", pane_id);
            },
        }
    }
    pub fn suppress_pane(&mut self, pane_id: PaneId, _client_id: Option<ClientId>) {
        // this method places a pane in the suppressed pane with its own ID - this means we'll
        // not take it out of there when another pane is closed (eg. like happens with the
        // scrollback editor), but it has to take itself out on its own (eg. a plugin using the
        // show_self() method)
        if let Some(pane) = self.extract_pane(pane_id, true) {
            self.insert_suppressed_pane(pane_id, (false, pane));
        }
    }
    fn take_suppressed_pane_by_pid(&mut self, pane_id: PaneId) -> Option<Box<dyn Pane>> {
        let stored_under_own_id = self
            .suppressed_panes
            .get(&pane_id)
            .map(|(_, pane)| pane.pid() == pane_id)
            .unwrap_or(false);
        if stored_under_own_id {
            return self.suppressed_panes.remove(&pane_id).map(|(_, pane)| pane);
        }
        self.suppressed_panes
            .extract_if(|_key, (_, pane)| pane.pid() == pane_id)
            .next()
            .map(|(_key, (_, pane))| pane)
    }
    fn make_hidden_stack_list_member_visible(&mut self, pane_id: PaneId) -> bool {
        self.swap_in_hidden_stack_list_member(pane_id, None)
    }
    pub fn unsuppress_pane(&mut self, pane_id: PaneId, should_float_if_hidden: bool) {
        // removes a pane from being suppressed (hidden) but does not focus it
        if self.make_hidden_stack_list_member_visible(pane_id) {
            return;
        }
        match self
            .suppressed_panes
            .extract_if(|_key, (_, pane)| pane.pid() == pane_id)
            .next()
            .map(|(_key, (_, pane))| pane)
        {
            Some(pane) => {
                if should_float_if_hidden {
                    self.add_floating_pane(pane, pane_id, None, true, None)
                        .non_fatal();
                } else {
                    self.add_tiled_pane(pane, pane_id, false, None).non_fatal();
                }
            },
            None => {
                log::error!("Could not find suppressed pane with id: {:?}", pane_id);
            },
        }
    }
    pub fn unsuppress_or_expand_pane(&mut self, pane_id: PaneId, should_float_if_hidden: bool) {
        // removes a pane from being suppressed (hidden) but does not focus it
        if self.make_hidden_stack_list_member_visible(pane_id) {
            return;
        }
        match self
            .suppressed_panes
            .extract_if(|_key, (_, pane)| pane.pid() == pane_id)
            .next()
            .map(|(_key, (_, pane))| pane)
        {
            Some(pane) => {
                if should_float_if_hidden {
                    self.add_floating_pane(pane, pane_id, None, true, None)
                        .non_fatal();
                } else {
                    self.add_tiled_pane(pane, pane_id, false, None).non_fatal();
                }
            },
            None => {
                let expand_panes_success = self.tiled_panes.expand_pane_in_stack(pane_id).len() > 0;
                if !expand_panes_success {
                    log::error!(
                        "Could not find suppressed or stacked pane with id: {:?}",
                        pane_id
                    );
                }
            },
        }
    }
    fn insert_suppressed_pane(
        &mut self,
        suppressing_pane_id: PaneId,
        pane_to_suppress: (bool, Box<dyn Pane>),
    ) {
        // bool -> is_scrollback_editor
        // this method is intended to insert an existing provided pane into suppressed_panes, while
        // making sure any existing panes already in suppressed_panes still remain there
        // if there's a key collision (eg. the suppressing_pane_id already suppresses another
        // pane), we fix the colliding pane so that it now becomes suppressed by its own id (i.e.
        // needs to explicitly be removed from suppressed_panes by eg. a plugin action rather than
        // being conditionally removed when its suppressing pane is closed or itself suppressed)
        //
        // - suppressing_pane_id: the id of the pane suppressing this pane - the pane that if
        // closed, should trigger this pane being unsuppressed
        // - pane_to_suppress: the pane itself that we want to suppress

        // this closure removes and returns an existing pane from the map if it exists under this key
        // and inserts the given pane into the map under this key
        let mut insert_and_return_existing_value =
            |key: PaneId, value: (bool, Box<dyn Pane>)| -> Option<(bool, Box<dyn Pane>)> {
                let existing = self.suppressed_panes.remove(&key);
                self.suppressed_panes.insert(key, value);
                existing
            };

        // here we try to insert a pane into the suppressed panes map while making sure not to drop
        // (close) any existing panes in the map. We repeat the action of remapping existing panes
        // under their own keys until all keys either reference the suppressing_pane_id (only one
        // can do this) or themselves
        let mut key_to_insert = suppressing_pane_id;
        let mut pane_to_insert = Some(pane_to_suppress);
        loop {
            pane_to_insert = pane_to_insert
                .take()
                .and_then(|p| insert_and_return_existing_value(key_to_insert, p));
            if let Some(pane_to_insert) = pane_to_insert.as_ref() {
                key_to_insert = pane_to_insert.1.pid();
            } else {
                break;
            }
        }
    }

    pub fn pane_last_activity(&self) -> HashMap<PaneId, u64> {
        let now = Instant::now();
        let mut activity = HashMap::new();
        for pane_id in self.get_all_pane_ids() {
            if let Some(pane) = self.get_pane_with_id(pane_id) {
                let secs_ago = now.saturating_duration_since(pane.active_at()).as_secs();
                activity.insert(pane_id, secs_ago);
            }
        }
        activity
    }
    pub fn pane_infos(&self) -> Vec<PaneInfo> {
        let mut pane_info = vec![];
        let current_pane_group = { self.current_pane_group.borrow().clone_inner() };
        let mut tiled_pane_info = self.tiled_panes.pane_info(&current_pane_group);
        let mut floating_pane_info = self.floating_panes.pane_info(&current_pane_group);
        pane_info.append(&mut tiled_pane_info);
        pane_info.append(&mut floating_pane_info);
        for (_pane_id_of_suppressing_pane, (_is_scrollback_editor, pane)) in
            self.suppressed_panes.iter()
        {
            let mut pane_info_for_suppressed_pane =
                pane_info_for_pane(&pane.pid(), pane, &current_pane_group);
            pane_info_for_suppressed_pane.is_floating = false;
            pane_info_for_suppressed_pane.is_suppressed = true;
            pane_info_for_suppressed_pane.is_focused = false;
            pane_info_for_suppressed_pane.is_fullscreen = false;
            pane_info.push(pane_info_for_suppressed_pane);
        }
        pane_info
    }
    pub fn add_floating_pane(
        &mut self,
        pane: Box<dyn Pane>,
        pane_id: PaneId,
        floating_pane_coordinates: Option<FloatingPaneCoordinates>,
        should_focus_new_pane: bool,
        client_id: Option<ClientId>,
    ) -> Result<()> {
        if let Some(pane) = self.try_add_floating_pane(
            pane,
            pane_id,
            floating_pane_coordinates,
            should_focus_new_pane,
            client_id,
        )? {
            self.rehome_unplaced_pane(pane, PaneLayer::Floating, client_id)?;
        }
        Ok(())
    }
    fn add_new_floating_pane(
        &mut self,
        pane: Box<dyn Pane>,
        pane_id: PaneId,
        floating_pane_coordinates: Option<FloatingPaneCoordinates>,
        should_focus_new_pane: bool,
        client_id: Option<ClientId>,
    ) -> Result<()> {
        if let Some(pane) = self.try_add_floating_pane(
            pane,
            pane_id,
            floating_pane_coordinates,
            should_focus_new_pane,
            client_id,
        )? {
            self.close_unplaced_pane(pane, client_id, PaneNotCreatedReason::NoRoom);
        }
        Ok(())
    }
    fn try_add_floating_pane(
        &mut self,
        mut pane: Box<dyn Pane>,
        pane_id: PaneId,
        floating_pane_coordinates: Option<FloatingPaneCoordinates>,
        should_focus_new_pane: bool,
        client_id: Option<ClientId>,
    ) -> Result<Option<Box<dyn Pane>>> {
        let err_context = || format!("failed to add floating pane");
        if self.floating_panes.fullscreen_is_active() {
            self.floating_panes.unset_fullscreen();
        }
        if let Some(mut new_pane_geom) = self.floating_panes.find_room_for_new_pane() {
            if let Some(floating_pane_coordinates) = &floating_pane_coordinates {
                let viewport = self.viewport.borrow();
                if let Some(pinned) = floating_pane_coordinates.pinned.as_ref() {
                    pane.set_pinned(*pinned);
                }
                new_pane_geom
                    .adjust_coordinates(floating_pane_coordinates.clone(), *viewport)
                    .with_context(err_context)?;
                self.swap_layouts.set_is_floating_damaged();
            }
            pane.set_active_at(Instant::now());
            pane.set_geom(new_pane_geom);
            let is_borderless = floating_pane_coordinates
                .and_then(|c| c.borderless)
                .unwrap_or(false);
            if is_borderless {
                pane.set_content_offset(Offset::frame(0));
                pane.set_borderless(true);
            } else {
                pane.set_content_offset(Offset::frame(1)); // floating panes always have a frame
                pane.render_full_viewport(); // to make sure the frame is re-rendered
            }
            resize_pty!(pane, self.os_api, self.senders, self.character_cell_size)
                .with_context(err_context)
                .non_fatal();
            self.floating_panes.add_pane(pane_id, pane);
            if should_focus_new_pane {
                if let Some(client_id) = client_id {
                    self.floating_panes.focus_pane(pane_id, client_id);
                } else {
                    self.floating_panes.focus_pane_for_all_clients(pane_id);
                }
            }
        } else {
            return Ok(Some(pane));
        }
        if self.auto_layout && !self.swap_layouts.is_floating_damaged() {
            // only do this if we're already in this layout, otherwise it might be
            // confusing and not what the user intends
            self.swap_layouts.set_is_floating_damaged(); // we do this so that we won't skip to the
                                                         // next layout
            self.relayout_floating_panes(false)?;
        }
        Ok(None)
    }
    pub fn add_tiled_pane(
        &mut self,
        pane: Box<dyn Pane>,
        pane_id: PaneId,
        without_relayout: bool,
        client_id: Option<ClientId>,
    ) -> Result<()> {
        if let Some(pane) = self.try_add_tiled_pane(pane, pane_id, without_relayout, client_id)? {
            self.rehome_unplaced_pane(pane, PaneLayer::Tiled, client_id)?;
        }
        Ok(())
    }
    fn add_new_tiled_pane(
        &mut self,
        pane: Box<dyn Pane>,
        pane_id: PaneId,
        without_relayout: bool,
        client_id: Option<ClientId>,
    ) -> Result<()> {
        if let Some(pane) = self.try_add_tiled_pane(pane, pane_id, without_relayout, client_id)? {
            self.close_unplaced_pane(pane, client_id, PaneNotCreatedReason::NoRoom);
        }
        Ok(())
    }
    fn try_add_tiled_pane(
        &mut self,
        mut pane: Box<dyn Pane>,
        pane_id: PaneId,
        without_relayout: bool,
        client_id: Option<ClientId>,
    ) -> Result<Option<Box<dyn Pane>>> {
        let previous_fullscreen = self
            .tiled_panes
            .fullscreen_pane_id()
            .map(|pane_id| (pane_id, self.tiled_panes.fullscreen_covers_ui()));
        if self.tiled_panes.fullscreen_is_active() {
            self.tiled_panes.unset_fullscreen();
        }
        self.dissolve_stack_lists_for_classic_mutation();
        let should_auto_layout =
            self.auto_layout && !self.swap_layouts.is_tiled_damaged() && !without_relayout;
        if self.tiled_panes.has_room_for_new_pane() {
            pane.set_active_at(Instant::now());
            let unplaced_pane = if should_auto_layout {
                // no need to relayout here, we'll do it when reapplying the swap layout
                // below
                self.tiled_panes
                    .insert_pane_without_relayout(pane_id, pane, client_id)
            } else {
                self.tiled_panes.insert_pane(pane_id, pane, client_id)
            };
            if unplaced_pane.is_some() {
                self.restore_after_failed_tiled_add(previous_fullscreen);
                return Ok(unplaced_pane);
            }
            if !self.is_pending {
                // if this tab is pending, the geometry of the panes inside it (including the one we
                // just added) is provisional - the real one will be assigned when the layout is
                // applied to this tab, and so we do not want to reapply the frames here because
                // doing so would send this transient size to the pane's pty, causing it to receive
                // two resizes in quick succession (this one and the real one) - which some
                // terminal applications (eg. vim) coalesce and thus miss the real one
                self.tiled_panes.reapply_pane_frames();
            }
            self.set_should_clear_display_before_rendering();
            if let Some(client_id) = client_id {
                self.tiled_panes.focus_pane(pane_id, client_id);
            }
        } else {
            self.restore_after_failed_tiled_add(previous_fullscreen);
            return Ok(Some(pane));
        }
        if should_auto_layout {
            // only do this if we're already in this layout, otherwise it might be
            // confusing and not what the user intends
            self.swap_layouts.set_is_tiled_damaged(); // we do this so that we won't skip to the
                                                      // next layout
            self.relayout_tiled_panes(false)?;
        }
        Ok(None)
    }
    fn restore_after_failed_tiled_add(&mut self, previous_fullscreen: Option<(PaneId, bool)>) {
        self.sync_stacked_pane_list_mode();
        if let Some((pane_id, covers_ui)) = previous_fullscreen {
            if self.tiled_panes.panes_contain(&pane_id) && !self.tiled_panes.fullscreen_is_active()
            {
                if covers_ui {
                    self.tiled_panes.toggle_pane_no_ui_fullscreen(pane_id);
                } else {
                    self.tiled_panes.toggle_pane_fullscreen(pane_id);
                }
            }
        }
    }
    fn rehome_unplaced_pane(
        &mut self,
        pane: Box<dyn Pane>,
        failed_layer: PaneLayer,
        client_id: Option<ClientId>,
    ) -> Result<()> {
        let pane_id = pane.pid();
        let should_focus = client_id.is_some();
        let pane = match failed_layer {
            PaneLayer::Tiled => {
                log::error!(
                    "No room for pane {:?} as a tiled pane, floating it",
                    pane_id
                );
                let unplaced_pane =
                    self.try_add_floating_pane(pane, pane_id, None, should_focus, client_id)?;
                if unplaced_pane.is_none() && should_focus && !self.floating_panes.panes_are_shown()
                {
                    self.show_floating_panes();
                }
                unplaced_pane
            },
            PaneLayer::Floating => {
                log::error!(
                    "No room for pane {:?} as a floating pane, tiling it",
                    pane_id
                );
                let unplaced_pane = self.try_add_tiled_pane(pane, pane_id, false, client_id)?;
                if !self.floating_panes.has_panes() && self.floating_panes.panes_are_shown() {
                    self.hide_floating_panes();
                }
                unplaced_pane
            },
        };
        if let Some(pane) = pane {
            log::error!("No room for pane {:?} in this tab, suppressing it", pane_id);
            self.insert_suppressed_pane(pane_id, (false, pane));
            if !self.floating_panes.has_panes() && self.floating_panes.panes_are_shown() {
                self.hide_floating_panes();
            }
        }
        Ok(())
    }
    fn close_unplaced_pane(
        &mut self,
        mut pane: Box<dyn Pane>,
        client_id: Option<ClientId>,
        reason: PaneNotCreatedReason,
    ) {
        let pane_id = pane.pid();
        let notification_end = pane.take_notification_end();
        drop(pane);
        self.close_unplaced_pane_id(pane_id, notification_end, client_id, reason);
    }
    fn close_unplaced_pane_id(
        &mut self,
        pane_id: PaneId,
        mut notification_end: Option<NotificationEnd>,
        client_id: Option<ClientId>,
        reason: PaneNotCreatedReason,
    ) {
        log::error!(
            "Pane {:?} was not created ({}), closing it",
            pane_id,
            reason.message()
        );
        reason.mark_completion(&mut notification_end);
        // The failure is known here. The close instruction must not be the
        // thing that publishes it: dropping that owner is abandonment.
        crate::route::settle(notification_end.take());
        self.panes_not_created.insert(pane_id, reason);
        let pane_to_flag = client_id.and_then(|client_id| self.get_active_pane_id(client_id));
        if let (Some(pane_to_flag), Some(pane_error_text)) =
            (pane_to_flag, reason.pane_error_text())
        {
            let _ = self
                .senders
                .send_to_background_jobs(BackgroundJob::DisplayPaneError(
                    vec![pane_to_flag],
                    pane_error_text.into(),
                ));
        }
        let _ = self
            .senders
            .send_to_pty(PtyInstruction::ClosePaneThatWasNotCreated(pane_id, None));
        let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
            None,
            None,
            Event::PaneClosed(pane_id.into()),
        )]));
        let _ = self
            .senders
            .send_to_screen(ScreenInstruction::NotifyPaneClosedToSubscribers {
                pane_id: pane_id.into(),
            });
    }
    pub fn add_stacked_pane_to_pane_id(
        &mut self,
        pane: Box<dyn Pane>,
        pane_id: PaneId,
        root_pane_id: PaneId,
        should_focus: bool,
    ) -> Result<()> {
        if self.tiled_panes.fullscreen_is_active() {
            self.tiled_panes.unset_fullscreen();
        }
        self.dissolve_stack_lists_for_classic_mutation();
        if let Some(pane) =
            self.tiled_panes
                .add_pane_to_stack_of_pane_id(pane_id, pane, root_pane_id)
        {
            self.sync_stacked_pane_list_mode();
            self.close_unplaced_pane(pane, None, PaneNotCreatedReason::NoRoom);
            return Ok(());
        }
        self.set_should_clear_display_before_rendering();
        // Groupify BEFORE the focus/frame re-application so the just-collapsed
        // in-grid stack member is moved to `suppressed_panes` before
        // `reapply_pane_frames` sends a `resize_pty!` at the 1-row collapsed
        // size. Without this, the shell inside that pane sees two rapid
        // WINCH events (1 row → visible-size rows) and redraws its prompt
        // twice, blanking out the visible rows of previous output.
        self.sync_stacked_pane_list_mode();
        if should_focus {
            self.tiled_panes.expand_pane_in_stack(pane_id);
        }
        self.swap_layouts.set_is_tiled_damaged();
        Ok(())
    }
    pub fn add_stacked_pane_to_active_pane(
        &mut self,
        pane: Box<dyn Pane>,
        pane_id: PaneId,
        client_id: ClientId,
        should_focus: bool,
    ) -> Result<()> {
        if self.tiled_panes.fullscreen_is_active() {
            self.tiled_panes.unset_fullscreen();
        }
        self.dissolve_stack_lists_for_classic_mutation();
        if let Some(pane) = self
            .tiled_panes
            .add_pane_to_stack_of_active_pane(pane_id, pane, client_id)
        {
            self.sync_stacked_pane_list_mode();
            self.close_unplaced_pane(pane, Some(client_id), PaneNotCreatedReason::NoRoom);
            return Ok(());
        }
        // See comment in `add_stacked_pane_to_pane_id` — groupify before
        // focusing so the collapsed member is suppressed before
        // `reapply_pane_frames` fires its intermediate `resize_pty!`.
        self.sync_stacked_pane_list_mode();
        if should_focus {
            self.tiled_panes.focus_pane(pane_id, client_id);
        }
        self.swap_layouts.set_is_tiled_damaged();
        Ok(())
    }
    pub fn request_plugin_permissions(&mut self, pid: u32, permissions: Option<PluginPermission>) {
        if let Some(popup_pane) = self.popup_pane_mut(pid) {
            let asks_for_permissions = permissions.is_some();
            popup_pane.request_permissions_from_user(permissions);
            if asks_for_permissions {
                self.reveal_popup(pid);
            }
            self.set_popup_awaiting_permission(pid, asks_for_permissions);
            self.set_force_render();
            return;
        }
        let mut should_focus_pane = false;
        if let Some(plugin_pane) = self
            .tiled_panes
            .get_pane_mut(PaneId::Plugin(pid))
            .or_else(|| self.floating_panes.get_pane_mut(PaneId::Plugin(pid)))
            .or_else(|| {
                let mut suppressed_pane = self
                    .suppressed_panes
                    .values_mut()
                    .find(|s_p| s_p.1.pid() == PaneId::Plugin(pid))
                    .map(|s_p| &mut s_p.1);
                if let Some(suppressed_pane) = suppressed_pane.as_mut() {
                    if permissions.is_some() {
                        // here what happens is that we're requesting permissions for a pane that
                        // is suppressed, meaning the user cannot see the permission request
                        // so we temporarily focus this pane as a floating pane, marking it so that
                        // once the permissions are accepted/rejected by the user, it will be
                        // suppressed again
                        suppressed_pane.set_should_be_suppressed(true);
                        should_focus_pane = true;
                    }
                }
                suppressed_pane
            })
        {
            plugin_pane.request_permissions_from_user(permissions);
        }
        if should_focus_pane {
            self.focus_suppressed_pane_for_all_clients(PaneId::Plugin(pid));
        }
    }
    pub fn rerun_terminal_pane_with_id(
        &mut self,
        terminal_pane_id: u32,
        completion_tx: Option<NotificationEnd>,
    ) {
        let pane_id = PaneId::Terminal(terminal_pane_id);
        match self
            .floating_panes
            .get_mut(&pane_id)
            .or_else(|| self.tiled_panes.get_pane_mut(pane_id))
            .or_else(|| {
                self.suppressed_panes
                    .values_mut()
                    .find(|(_, pane)| pane.pid() == pane_id)
                    .map(|(_, pane)| pane)
            }) {
            Some(pane_to_rerun) => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                if let Some(command_to_rerun) = pane_to_rerun.rerun() {
                    self.pending_vte.remove(&terminal_pane_id);
                    self.pids_waiting_resize.insert(terminal_pane_id);
                    let _ = self.senders.send_to_pty(PtyInstruction::ReRunCommandInPane(
                        pane_id,
                        command_to_rerun,
                        completion_tx.take(),
                    ));
                } else {
                    log::error!("Pane is still running!");
                    fail_cli_write(&mut completion_tx, "Pane is still running");
                }
            },
            None => {
                let mut completion_tx = crate::route::RecordedCompletion::new(completion_tx);
                let message = format!(
                    "Failed to find terminal pane with id {} to rerun in tab",
                    terminal_pane_id
                );
                log::error!("{message}");
                fail_cli_write(&mut completion_tx, &message);
            },
        }
    }
    pub fn resize_pane_with_id(&mut self, strategy: ResizeStrategy, pane_id: PaneId) -> Result<()> {
        let err_context = || format!("unable to resize pane");
        if self.pane_is_stack_list_member(&pane_id) {
            self.dissolve_stack_lists_for_classic_mutation();
        }
        if self.floating_panes.panes_contain(&pane_id) {
            let successfully_resized = self
                .floating_panes
                .resize_pane_with_id(strategy, pane_id)
                .with_context(err_context)?;
            if successfully_resized {
                self.swap_layouts.set_is_floating_damaged();
                self.swap_layouts.set_is_tiled_damaged();
                self.set_force_render(); // we force render here to make sure the panes under the floating pane render and don't leave "garbage" in case of a decrease
            }
        } else if self.tiled_panes.panes_contain(&pane_id) {
            match self
                .tiled_panes
                .resize_pane_with_id(strategy, pane_id, None)
            {
                Ok(_) => {},
                Err(err) => match err.downcast_ref::<ZellijError>() {
                    Some(ZellijError::CantResizeFixedPanes { pane_ids }) => {
                        let mut pane_ids_to_error = vec![];
                        for (id, is_terminal) in pane_ids {
                            if *is_terminal {
                                pane_ids_to_error.push(PaneId::Terminal(*id));
                            } else {
                                pane_ids_to_error.push(PaneId::Plugin(*id));
                            };
                        }
                        self.senders
                            .send_to_background_jobs(BackgroundJob::DisplayPaneError(
                                pane_ids_to_error,
                                "FIXED!".into(),
                            ))
                            .with_context(err_context)?;
                    },
                    _ => Err::<(), _>(err).non_fatal(),
                },
            }
        } else if self
            .suppressed_panes
            .values()
            .any(|s_p| s_p.1.pid() == pane_id)
        {
            log::error!("Cannot resize suppressed panes");
        }
        Ok(())
    }
    pub fn update_theme(&mut self, theme: Styling) {
        self.style.colors = theme;
        // The tab's `default_mode_info` is what `update_input_modes`
        // falls back to when no per-client entry exists in
        // `self.mode_info`. Without this update, plugins on a
        // freshly-connected client (one that has never manually
        // changed mode) receive `Event::ModeUpdate` carrying the old
        // style and skip their re-render.
        self.default_mode_info.update_theme(theme);
        self.floating_panes.update_pane_themes(theme);
        self.tiled_panes.update_pane_themes(theme);
        for (_, pane) in self.suppressed_panes.values_mut() {
            pane.update_theme(theme);
        }
    }
    pub fn update_rounded_corners(&mut self, rounded_corners: bool) {
        self.style.rounded_corners = rounded_corners;
        self.floating_panes
            .update_pane_rounded_corners(rounded_corners);
        self.tiled_panes
            .update_pane_rounded_corners(rounded_corners);
        for (_, pane) in self.suppressed_panes.values_mut() {
            pane.update_rounded_corners(rounded_corners);
        }
    }
    pub fn update_border_styles(
        &mut self,
        border_style: BorderStyle,
        floating_border_style: BorderStyle,
    ) {
        self.style.border_style = border_style;
        self.style.floating_border_style = floating_border_style;
        self.floating_panes
            .update_border_styles(border_style, floating_border_style);
        self.tiled_panes
            .update_border_styles(border_style, floating_border_style);
        for (_, pane) in self.suppressed_panes.values_mut() {
            pane.invalidate_frame_cache();
        }
    }
    pub fn update_arrow_fonts(&mut self, should_support_arrow_fonts: bool) {
        self.arrow_fonts = should_support_arrow_fonts;
        self.floating_panes
            .update_pane_arrow_fonts(should_support_arrow_fonts);
        self.tiled_panes
            .update_pane_arrow_fonts(should_support_arrow_fonts);
        for (_, pane) in self.suppressed_panes.values_mut() {
            pane.update_arrow_fonts(should_support_arrow_fonts);
        }
    }
    pub fn update_kitty_host_support(&mut self, supported: KittyHostSupport) {
        self.kitty_host_support = Some(supported);
        self.floating_panes
            .update_pane_kitty_host_support(supported);
        self.tiled_panes.update_pane_kitty_host_support(supported);
        for (_, pane) in self.suppressed_panes.values_mut() {
            pane.update_kitty_host_support(supported);
        }
    }
    pub fn update_sixel_host_support(&mut self, supported: bool) {
        self.sixel_host_support = Some(supported);
        self.floating_panes
            .update_pane_sixel_host_support(supported);
        self.tiled_panes.update_pane_sixel_host_support(supported);
        for (_, pane) in self.suppressed_panes.values_mut() {
            pane.update_sixel_host_support(supported);
        }
    }
    pub fn update_default_shell(&mut self, mut default_shell: Option<PathBuf>) {
        if let Some(default_shell) = default_shell.take() {
            self.default_shell = default_shell;
        }
    }
    pub fn update_default_editor(&mut self, mut default_editor: Option<PathBuf>) {
        if let Some(default_editor) = default_editor.take() {
            self.default_editor = Some(default_editor);
        }
    }
    pub fn update_copy_options(&mut self, copy_options: &CopyOptions) {
        self.clipboard_provider = match &copy_options.command {
            Some(command) => ClipboardProvider::command(CopyCommand::new(command.clone())),
            None => ClipboardProvider::Osc52(copy_options.clipboard),
        };
        self.copy_on_select = copy_options.copy_on_select;
    }
    pub fn update_auto_layout(&mut self, auto_layout: bool) {
        self.auto_layout = auto_layout;
    }
    pub fn update_advanced_mouse_actions(&mut self, advanced_mouse_actions: bool) {
        self.advanced_mouse_actions = advanced_mouse_actions;
    }
    pub fn update_mouse_scroll_resize(&mut self, mouse_scroll_resize: bool) {
        self.mouse_scroll_resize = mouse_scroll_resize;
    }
    pub fn update_mouse_hover_effects(&mut self, mouse_hover_effects: bool) {
        self.mouse_hover_effects = mouse_hover_effects;
    }
    pub fn update_mouse_hover_tips(&mut self, mouse_hover_tips: bool) {
        self.mouse_hover_tips = mouse_hover_tips;
    }
    pub fn update_focus_follows_mouse(&mut self, focus_follows_mouse: bool) {
        self.focus_follows_mouse = focus_follows_mouse;
    }
    pub fn update_mouse_click_through(&mut self, mouse_click_through: bool) {
        self.mouse_click_through = mouse_click_through;
    }
    pub fn update_context_menu_enabled(&mut self, context_menu_enabled: bool) {
        self.context_menu_enabled = context_menu_enabled;
    }
    pub fn update_grapheme_clusters(&mut self, grapheme_clusters: bool) {
        self.grapheme_clusters = grapheme_clusters;
    }
    pub fn set_live_views(&mut self, live_views: crate::pane_mirror::SharedLiveViews) {
        self.tiled_panes.set_live_views(live_views.clone());
        self.floating_panes.set_live_views(live_views.clone());
        self.live_views = live_views;
    }
    pub fn live_view_focus(&self, client_id: ClientId) -> Option<PaneId> {
        if let Some(plugin_id) = self.popup_plugin_id(client_id) {
            return Some(PaneId::Plugin(plugin_id));
        }
        if self.floating_panes.panes_are_visible() {
            self.floating_panes
                .get_active_pane_id(client_id)
                .or_else(|| self.tiled_panes.get_active_pane_id(client_id))
        } else {
            self.tiled_panes.get_active_pane_id(client_id)
        }
    }
    pub fn live_view_content_area(
        &self,
        plugin_id: u32,
    ) -> Option<crate::pane_mirror::LiveViewRect> {
        let pane_id = PaneId::Plugin(plugin_id);
        let pane = self
            .get_pane_with_id(pane_id)
            .or_else(|| self.popup_pane(plugin_id))?;
        Some(crate::pane_mirror::LiveViewRect::new(
            pane.get_content_x(),
            pane.get_content_y(),
            pane.get_content_columns(),
            pane.get_content_rows(),
        ))
    }
    pub fn mark_plugin_pane_for_full_render(&mut self, plugin_id: u32) {
        let pane_id = PaneId::Plugin(plugin_id);
        let pane = match self.get_pane_with_id_mut(pane_id) {
            Some(pane) => Some(pane),
            None => self.popup_pane_mut(plugin_id),
        };
        if let Some(pane) = pane {
            pane.set_should_render(true);
            pane.render_full_viewport();
        }
    }
    pub fn live_view_point_is_covered(
        &self,
        client_id: ClientId,
        plugin_id: u32,
        position: &Position,
    ) -> bool {
        let popups = self.popup_geoms(client_id);
        if let Some(layer) = self.popup_layer_of(client_id, plugin_id) {
            return popups
                .iter()
                .skip(layer + 1)
                .any(|geom| geom.contains(position));
        }
        if popups.iter().any(|geom| geom.contains(position)) {
            return true;
        }
        let Some(stack) = self.floating_panes.stack() else {
            return false;
        };
        let pane_id = PaneId::Plugin(plugin_id);
        let first_layer_above = if self.floating_panes.panes_are_visible() {
            self.floating_panes
                .get_pane_z_index(pane_id)
                .map(|z_index| z_index + 1)
                .unwrap_or(0)
        } else {
            0
        };
        stack
            .layers
            .iter()
            .skip(first_layer_above)
            .any(|geom| geom.contains(position))
    }
    fn live_view_popup_z_index(&self, client_id: ClientId) -> Option<usize> {
        match self.live_view_focus(client_id)? {
            PaneId::Plugin(plugin_id) => self.popup_z_index_of(client_id, plugin_id),
            PaneId::Terminal(_) => None,
        }
    }
    fn live_view_cursor(&self, client_id: ClientId) -> Option<(usize, usize, bool, String)> {
        let PaneId::Plugin(plugin_id) = self.live_view_focus(client_id)? else {
            return None;
        };
        let content = self.live_view_content_area(plugin_id)?;
        self.live_views
            .borrow()
            .cursor(client_id, plugin_id, &content)
    }
    pub fn update_selection_options(
        &mut self,
        osc133_command_selection: bool,
        word_separators: String,
    ) {
        self.osc133_command_selection = osc133_command_selection;
        self.word_separators = word_separators;
    }
    pub fn clear_mouse_hover_state(&mut self) {
        self.mouse_hover_pane_id.clear();
        self.plugin_hover_pane_id.clear();
        self.mouse_last_pane_id.clear();
        self.mouse_help_text_visible.clear();
    }
    pub fn update_web_sharing(&mut self, web_sharing: WebSharing) {
        let old_value = self.web_sharing;
        self.web_sharing = web_sharing;
        if old_value != self.web_sharing {
            let _ = self.update_input_modes();
        }
    }
    pub fn extract_suppressed_panes(&mut self) -> SuppressedPanes {
        let stack_list_members = &self.stack_list_of_member;
        self.suppressed_panes
            .extract_if(|key, _| !stack_list_members.contains_key(key))
            .collect()
    }
    pub fn add_suppressed_panes(&mut self, mut suppressed_panes: SuppressedPanes) {
        for (pane_id, suppressed_pane_entry) in suppressed_panes.drain() {
            self.insert_suppressed_pane(pane_id, suppressed_pane_entry);
        }
    }
    pub fn toggle_pane_pinned(&mut self, client_id: ClientId) {
        if let Some(pane) = self.get_active_pane_mut(client_id) {
            pane.toggle_pinned();
            self.set_force_render();
        }
    }
    pub fn set_floating_pane_pinned(&mut self, pane_id: PaneId, should_be_pinned: bool) {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.set_pinned(should_be_pinned);
            self.set_force_render();
        }
    }
    pub fn has_room_for_stack(&mut self, root_pane_id: PaneId, stack_size: usize) -> bool {
        self.dissolve_stack_lists_for_classic_mutation();
        if self.floating_panes.panes_contain(&root_pane_id)
            || self.suppressed_panes.contains_key(&root_pane_id)
        {
            log::error!("Root pane of stack cannot be floating or suppressed");
            return false;
        }
        if self.pane_is_stacked(root_pane_id) {
            let room_left_in_stack = self
                .tiled_panes
                .room_left_in_stack_of_pane_id(&root_pane_id)
                .unwrap_or(0);
            stack_size <= room_left_in_stack
        } else {
            self.get_pane_with_id(root_pane_id)
                .map(|p| p.position_and_size().rows.as_usize() >= stack_size + MIN_TERMINAL_HEIGHT)
                .unwrap_or(false)
        }
    }
    pub fn set_tiled_panes_damaged(&mut self) {
        self.swap_layouts.set_is_tiled_damaged();
    }
    pub fn stack_panes(&mut self, root_pane_id: PaneId, mut panes_to_stack: Vec<Box<dyn Pane>>) {
        if panes_to_stack.is_empty() {
            // nothing to do
            return;
        }
        self.dissolve_stack_lists_for_classic_mutation();
        self.swap_layouts.set_is_tiled_damaged(); // TODO: verify we can do all the below first
        if self.pane_is_stacked(root_pane_id) {
            for pane in panes_to_stack.drain(..) {
                if let Some(pane) = self.tiled_panes.add_pane_to_stack(&root_pane_id, pane) {
                    self.rehome_unplaced_pane(pane, PaneLayer::Tiled, None)
                        .non_fatal();
                }
            }
        } else {
            // + 1 for the root pane
            let mut stack_geoms = self
                .tiled_panes
                .stack_panes(root_pane_id, panes_to_stack.len() + 1);
            if stack_geoms.len() < panes_to_stack.len() + 1 {
                log::error!("Failed to find room for stacked panes");
                for pane in panes_to_stack.drain(..) {
                    self.rehome_unplaced_pane(pane, PaneLayer::Tiled, None)
                        .non_fatal();
                }
                return;
            }
            self.tiled_panes
                .set_geom_for_pane_with_id(&root_pane_id, stack_geoms.remove(0));
            let mut focused_pane_id_in_stack = None;
            for (mut pane, stack_geom) in panes_to_stack.drain(..).zip(stack_geoms.drain(..)) {
                let pane_id = pane.pid();
                pane.set_geom(stack_geom);
                self.tiled_panes.add_pane_with_existing_geom(pane_id, pane);
                if self.tiled_panes.pane_id_is_focused(&pane_id) {
                    focused_pane_id_in_stack = Some(pane_id);
                }
            }
            // if we had a focused pane in the stack, we expand it
            if let Some(focused_pane_id_in_stack) = focused_pane_id_in_stack {
                self.tiled_panes
                    .expand_pane_in_stack(focused_pane_id_in_stack);
            } else if self.tiled_panes.pane_id_is_focused(&root_pane_id) {
                self.tiled_panes.expand_pane_in_stack(root_pane_id);
            }
        }
    }
    pub fn change_floating_pane_coordinates(
        &mut self,
        pane_id: &PaneId,
        floating_pane_coordinates: FloatingPaneCoordinates,
        float_tiled_panes: bool,
    ) -> Result<()> {
        if !self.floating_panes.panes_contain(pane_id) {
            // if these panes are not floating, we make them floating (assuming doing so wouldn't
            // be removing the last selectable tiled pane in the tab, which would close it)
            let should_float_tiled_pane = float_tiled_panes
                && self.tiled_panes.panes_contain(&pane_id)
                && self.get_selectable_tiled_panes().count() > 1;
            let pane_is_suppressed = self.pane_location(pane_id) == PaneLocation::Suppressed
                || self.pane_is_hidden_stack_list_member(pane_id);
            if should_float_tiled_pane || pane_is_suppressed {
                if let Some(pane) = self.extract_pane(*pane_id, true) {
                    self.add_floating_pane(pane, *pane_id, None, false, None)?;
                    if should_float_tiled_pane
                        && self.floating_panes.panes_contain(pane_id)
                        && !self.floating_panes.panes_are_shown()
                    {
                        self.show_floating_panes();
                    }
                }
            }
        }
        self.floating_panes
            .change_pane_coordinates(*pane_id, floating_pane_coordinates)?;
        self.set_force_render();
        self.swap_layouts.set_is_floating_damaged();
        Ok(())
    }
    pub fn toggle_pane_borderless(&mut self, pane_id: &PaneId) -> Result<()> {
        if let Some(pane) = self.floating_panes.get_pane_mut(*pane_id) {
            let is_borderless = pane.borderless();
            if is_borderless {
                pane.set_content_offset(Offset::frame(1));
            } else {
                pane.set_content_offset(Offset::default());
            }
            pane.set_borderless(!is_borderless);
            self.set_force_render();
            return Ok(());
        }

        if let Some(pane) = self.tiled_panes.get_pane_mut(*pane_id) {
            let is_borderless = pane.borderless();
            if is_borderless {
                pane.set_content_offset(Offset::frame(1));
            } else {
                pane.set_content_offset(Offset::default());
            }
            pane.set_borderless(!is_borderless);
            self.set_force_render();
            return Ok(());
        }

        if let Some(pane) = self
            .suppressed_panes
            .values_mut()
            .find(|(_, pane)| pane.pid() == *pane_id)
        {
            let is_borderless = pane.1.borderless();
            if is_borderless {
                pane.1.set_content_offset(Offset::frame(1));
            } else {
                pane.1.set_content_offset(Offset::default());
            }
            pane.1.set_borderless(!is_borderless);
            return Ok(());
        }

        log::error!("Pane with id {:?} not found", pane_id);
        Ok(())
    }
    pub fn set_pane_borderless(&mut self, pane_id: &PaneId, borderless: bool) -> Result<()> {
        // Try floating panes first
        if let Some(pane) = self.floating_panes.get_pane_mut(*pane_id) {
            if borderless {
                pane.set_content_offset(Offset::default()); // Borderless: no offset
            } else {
                pane.set_content_offset(Offset::frame(1)); // Bordered: 1-char offset
            }
            pane.set_borderless(borderless);
            self.set_force_render();
            return Ok(());
        }

        // Try tiled panes
        if let Some(pane) = self.tiled_panes.get_pane_mut(*pane_id) {
            if borderless {
                pane.set_content_offset(Offset::default());
            } else {
                pane.set_content_offset(Offset::frame(1));
            }
            pane.set_borderless(borderless);
            self.set_force_render();
            return Ok(());
        }

        // Try suppressed panes
        if let Some(pane) = self
            .suppressed_panes
            .values_mut()
            .find(|(_, pane)| pane.pid() == *pane_id)
        {
            if borderless {
                pane.1.set_content_offset(Offset::default());
            } else {
                pane.1.set_content_offset(Offset::frame(1));
            }
            pane.1.set_borderless(borderless);
            return Ok(());
        }

        log::error!("Pane with id {:?} not found", pane_id);
        Ok(())
    }
    pub fn set_pane_border_style(
        &mut self,
        pane_id: PaneId,
        border_style: BorderStyleOverride,
    ) -> bool {
        if let Some(pane) = self.floating_panes.get_pane_mut(pane_id) {
            pane.set_border_style_override(border_style);
            self.set_force_render();
            return true;
        }
        if let Some(pane) = self.tiled_panes.get_pane_mut(pane_id) {
            pane.set_border_style_override(border_style);
            self.set_force_render();
            return true;
        }
        if let Some(pane) = self
            .suppressed_panes
            .values_mut()
            .find(|(_, pane)| pane.pid() == pane_id)
        {
            pane.1.set_border_style_override(border_style);
            return true;
        }
        false
    }
    pub fn get_viewport(&self) -> Viewport {
        self.viewport.borrow().clone()
    }
    pub fn get_display_area(&self) -> Size {
        self.display_area.borrow().clone()
    }
    pub fn get_client_input_mode(&self, client_id: ClientId) -> Option<InputMode> {
        self.mode_info.borrow().get(&client_id).map(|m| m.mode)
    }
    #[allow(unused)] // this is used for tests
    pub fn query_mouse_hover_pane_id(&self) -> HashMap<ClientId, PaneId> {
        self.mouse_hover_pane_id.clone()
    }
    fn new_scrollback_editor_pane(&self, pid: u32) -> TerminalPane {
        let next_terminal_position = self.get_next_terminal_position();
        let mut new_pane = TerminalPane::new(
            pid,
            PaneGeom::default(), // the initial size will be set later
            self.style,
            next_terminal_position,
            String::new(),
            self.character_cell_size.clone(),
            self.sixel_image_store.clone(),
            self.kitty_image_store.clone(),
            self.terminal_emulator_colors.clone(),
            self.terminal_emulator_color_codes.clone(),
            None,
            None,
            self.debug,
            self.arrow_fonts,
            self.styled_underlines,
            self.osc8_hyperlinks,
            self.explicitly_disable_kitty_keyboard_protocol,
            None,
        )
        .with_grapheme_clusters(self.grapheme_clusters);
        if let Some(supported) = self.kitty_host_support {
            new_pane.update_kitty_host_support(supported);
        }
        if let Some(supported) = self.sixel_host_support {
            new_pane.update_sixel_host_support(supported);
        }
        new_pane.update_name("EDITING SCROLLBACK"); // we do this here and not in the
                                                    // constructor so it won't be overridden
                                                    // by the editor
        new_pane
    }
    fn insert_scrollback_editor_replaced_pane(
        &mut self,
        replaced_pane: Box<dyn Pane>,
        terminal_pane_id: u32,
    ) {
        let is_scrollback_editor = true;
        self.insert_suppressed_pane(
            PaneId::Terminal(terminal_pane_id),
            (is_scrollback_editor, replaced_pane),
        );
    }
    fn pane_is_stacked(&self, pane_id: PaneId) -> bool {
        self.get_pane_with_id(pane_id)
            .map(|p| p.position_and_size().stacked.is_some())
            .unwrap_or(false)
    }
    // --- Pane-targeting CLI methods ---
    pub fn scroll_up_by_pane_id(&mut self, pane_id: PaneId, client_id: ClientId) {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.scroll_up(1, client_id);
        }
    }
    pub fn scroll_down_by_pane_id(&mut self, pane_id: PaneId, client_id: ClientId) -> Result<()> {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.scroll_down(1, client_id);
        }
        Ok(())
    }
    pub fn scroll_to_top_by_pane_id(&mut self, pane_id: PaneId) -> Result<()> {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.begin_viewport_goal(ViewportGoal::Top);
        }
        Ok(())
    }
    pub fn scroll_to_bottom_by_pane_id(&mut self, pane_id: PaneId) -> Result<()> {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.begin_viewport_goal(ViewportGoal::Bottom);
        }
        Ok(())
    }
    pub fn page_scroll_up_by_pane_id(&mut self, pane_id: PaneId, client_id: ClientId) {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            let scroll_rows = terminal_page_scroll_rows(pane.get_content_rows());
            pane.scroll_up(scroll_rows, client_id);
        }
    }
    pub fn page_scroll_down_by_pane_id(
        &mut self,
        pane_id: PaneId,
        client_id: ClientId,
    ) -> Result<()> {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            let scroll_rows = pane.get_content_rows();
            pane.scroll_down(scroll_rows, client_id);
        }
        Ok(())
    }
    pub fn half_page_scroll_up_by_pane_id(&mut self, pane_id: PaneId, client_id: ClientId) {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            let scroll_rows = terminal_half_page_scroll_rows(pane.get_content_rows());
            pane.scroll_up(scroll_rows, client_id);
        }
    }
    pub fn half_page_scroll_down_by_pane_id(
        &mut self,
        pane_id: PaneId,
        client_id: ClientId,
    ) -> Result<()> {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            let scroll_rows = terminal_half_page_scroll_rows(pane.get_content_rows());
            pane.scroll_down(scroll_rows, client_id);
        }
        Ok(())
    }
    pub fn resize_by_pane_id(&mut self, pane_id: PaneId, strategy: ResizeStrategy) {
        self.resize_pane_with_id(strategy, pane_id).non_fatal();
    }
    pub fn move_pane_by_pane_id(&mut self, pane_id: PaneId, direction: Option<Direction>) {
        if !self.has_selectable_panes() {
            return;
        }
        if self.tiled_panes.fullscreen_is_active() {
            return;
        }
        if !self.floating_panes.panes_contain(&pane_id) {
            self.dissolve_stack_lists_for_classic_mutation();
        }
        match direction {
            Some(Direction::Left) => {
                if self.floating_panes.panes_contain(&pane_id) {
                    if self.floating_panes.move_pane_left(pane_id) {
                        self.swap_layouts.set_is_floating_damaged();
                        self.set_force_render();
                    }
                } else {
                    self.tiled_panes.move_pane_left(pane_id);
                }
            },
            Some(Direction::Right) => {
                if self.floating_panes.panes_contain(&pane_id) {
                    if self.floating_panes.move_pane_right(pane_id) {
                        self.swap_layouts.set_is_floating_damaged();
                        self.set_force_render();
                    }
                } else {
                    self.tiled_panes.move_pane_right(pane_id);
                }
            },
            Some(Direction::Up) => {
                if self.floating_panes.panes_contain(&pane_id) {
                    if self.floating_panes.move_pane_up(pane_id) {
                        self.swap_layouts.set_is_floating_damaged();
                        self.set_force_render();
                    }
                } else {
                    self.tiled_panes.move_pane_up(pane_id);
                }
            },
            Some(Direction::Down) => {
                if self.floating_panes.panes_contain(&pane_id) {
                    if self.floating_panes.move_pane_down(pane_id) {
                        self.swap_layouts.set_is_floating_damaged();
                        self.set_force_render();
                    }
                } else {
                    self.tiled_panes.move_pane_down(pane_id);
                }
            },
            None => {
                let search_backwards = false;
                if self.floating_panes.panes_contain(&pane_id) {
                    self.floating_panes.move_pane(search_backwards, pane_id);
                } else {
                    self.tiled_panes.move_pane(search_backwards, pane_id);
                }
            },
        }
    }
    pub fn move_pane_backwards_by_pane_id(&mut self, pane_id: PaneId) {
        if !self.has_selectable_panes() {
            return;
        }
        if self.tiled_panes.fullscreen_is_active() {
            return;
        }
        let search_backwards = true;
        if self.floating_panes.panes_contain(&pane_id) {
            self.floating_panes.move_pane(search_backwards, pane_id);
        } else {
            self.dissolve_stack_lists_for_classic_mutation();
            self.tiled_panes.move_pane(search_backwards, pane_id);
        }
    }
    pub fn clear_screen_by_pane_id(&mut self, pane_id: PaneId) -> Result<()> {
        self.clear_screen_for_pane_id(pane_id);
        Ok(())
    }
    pub fn toggle_fullscreen_by_pane_id(&mut self, pane_id: PaneId) {
        self.toggle_pane_fullscreen(pane_id);
    }
    pub fn toggle_no_ui_fullscreen_by_pane_id(&mut self, pane_id: PaneId) {
        self.toggle_pane_no_ui_fullscreen(pane_id);
    }
    pub fn close_pane_by_pane_id(
        &mut self,
        pane_id: PaneId,
        completion_tx: Option<NotificationEnd>,
    ) -> Result<()> {
        self.close_pane(pane_id, false, None);
        self.senders
            .send_to_pty(PtyInstruction::ClosePane(pane_id, completion_tx))?;
        Ok(())
    }
    pub fn rename_pane_by_pane_id(&mut self, pane_id: PaneId, name: Vec<u8>) -> Result<()> {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.rename(name);
        }
        Ok(())
    }
    pub fn undo_rename_pane_by_pane_id(&mut self, pane_id: PaneId) {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.load_pane_name();
        }
    }
    pub fn toggle_pane_pinned_by_pane_id(&mut self, pane_id: PaneId) {
        if let Some(pane) = self.get_pane_with_id_mut(pane_id) {
            pane.toggle_pinned();
            self.set_force_render();
        }
    }
}

fn private_scrollback_dump_path() -> PathBuf {
    let mut file = temp_dir();
    file.push(format!("{}.dump", Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if let Err(e) = options.open(&file) {
        log::warn!("failed to create scrollback dump file {:?}: {}", file, e);
    }
    file
}

/// Removing a marker can join its neighbours into another one, so check the
/// end of the output after each byte. One pass keeps a paste of many markers
/// linear; rescanning from the front after each removal was quadratic.
fn without_paste_markers(bytes: Vec<u8>) -> Vec<u8> {
    const MARKERS: [&[u8; 6]; 2] = [b"\x1b[200~", b"\x1b[201~"];
    let mut out = Vec::with_capacity(bytes.len());
    for byte in bytes {
        out.push(byte);
        if byte == b'~' && MARKERS.iter().any(|marker| out.ends_with(*marker)) {
            out.truncate(out.len() - 6);
        }
    }
    out
}

pub fn pane_rect_for_pane(
    pane: &Box<dyn Pane>,
    framed: bool,
    focused: bool,
    extra_flags: u8,
) -> PaneRect {
    let cell = |value: usize| value.min(u16::MAX as usize) as u16;
    let inset = |value: usize| value.min(u8::MAX as usize) as u8;
    let x = pane.x();
    let y = pane.y();
    let cols = pane.cols();
    let rows = pane.rows();
    let left = pane.get_content_x().saturating_sub(x);
    let top = pane.get_content_y().saturating_sub(y);
    let mut flags = extra_flags;
    if framed {
        flags |= PANE_FRAMED;
    }
    if matches!(pane.pid(), PaneId::Plugin(_)) && !pane.supports_mouse_selection() {
        flags |= PANE_PLUGIN_UI;
    }
    if focused {
        flags |= PANE_FOCUSED;
    }
    if pane.selectable() {
        flags |= PANE_SELECTABLE;
    }
    if pane.terminal_emulator_wants_mouse() {
        flags |= PANE_WANTS_MOUSE;
    }
    PaneRect {
        x: cell(x),
        y: cell(y),
        cols: cell(cols),
        rows: cell(rows),
        top: inset(top),
        bottom: inset(rows.saturating_sub(top + pane.get_content_rows())),
        left: inset(left),
        right: inset(cols.saturating_sub(left + pane.get_content_columns())),
        flags,
    }
}

pub fn pane_info_for_pane(
    pane_id: &PaneId,
    pane: &Box<dyn Pane>,
    current_pane_group: &HashMap<ClientId, Vec<PaneId>>,
) -> PaneInfo {
    let mut pane_info = PaneInfo::default();
    pane_info.pane_x = pane.x();
    pane_info.pane_content_x = pane.get_content_x();
    pane_info.pane_y = pane.y();
    pane_info.pane_content_y = pane.get_content_y();
    pane_info.pane_rows = pane.rows();
    pane_info.pane_content_rows = pane.get_content_rows();
    pane_info.pane_columns = pane.cols();
    pane_info.pane_content_columns = pane.get_content_columns();
    pane_info.cursor_coordinates_in_pane = pane
        .cursor_coordinates(None)
        .and_then(|(x, y, is_visible)| if is_visible { Some((x, y)) } else { None });
    pane_info.is_selectable = pane.selectable();
    pane_info.title = pane.current_title();
    pane_info.exited = pane.exited();
    pane_info.exit_status = pane.exit_status();
    pane_info.is_held = pane.is_held();
    let index_in_pane_group: BTreeMap<ClientId, usize> = current_pane_group
        .iter()
        .filter_map(|(client_id, pane_ids)| {
            if let Some(position) = pane_ids.iter().position(|p_id| p_id == &pane.pid()) {
                Some((*client_id, position))
            } else {
                None
            }
        })
        .collect();
    pane_info.index_in_pane_group = index_in_pane_group;

    let (default_fg, default_bg) = pane.get_pane_default_colors();
    pane_info.default_fg = default_fg;
    pane_info.default_bg = default_bg;
    if pane.is_nested_guest() {
        pane_info.nested_session_name = pane.guest_session_name();
    }

    match pane_id {
        PaneId::Terminal(terminal_id) => {
            pane_info.id = *terminal_id;
            pane_info.is_plugin = false;
            pane_info.terminal_command = pane.invoked_with().as_ref().and_then(|c| match c {
                Run::Command(run_command) => Some(run_command.to_string()),
                _ => None,
            });
        },
        PaneId::Plugin(plugin_id) => {
            pane_info.id = *plugin_id;
            pane_info.is_plugin = true;
            pane_info.plugin_url = pane.invoked_with().as_ref().and_then(|c| match c {
                Run::Plugin(run_plugin_or_alias) => Some(run_plugin_or_alias.location_string()),
                _ => None,
            });
        },
    }
    pane_info
}

#[cfg(test)]
#[path = "./unit/tab_tests.rs"]
mod tab_tests;

#[cfg(test)]
#[path = "./unit/test_panes.rs"]
pub mod test_panes;

#[cfg(test)]
#[path = "./unit/tab_integration_tests.rs"]
mod tab_integration_tests;

#[cfg(test)]
#[path = "./unit/layout_applier_tests.rs"]
mod layout_applier_tests;
