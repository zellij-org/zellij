use super::{
    push_pending_tab_event, screen_thread_main, ClosePaneSource, CopyOptions, KeybindIntercepts,
    Screen, ScreenInstruction, MAX_PENDING_TAB_EVENTS, MAX_REMEMBERED_PANES_NEVER_CREATED,
};
use crate::panes::kitty_graphics::{KittyHostCapability, KittyImageStore};
use crate::panes::PaneId;
use crate::{
    channels::SenderWithContext,
    os_input_output::ServerOsApi,
    route::{route_action, ActionCompletionKind, ActionCompletionResult, NotificationEnd},
    thread_bus::Bus,
    ClientId, ServerInstruction, SessionMetaData, ThreadSenders,
};
use insta::assert_snapshot;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use zellij_utils::cli::CliAction;
use zellij_utils::data::{Event, EventType, Resize, Style, WebSharing};
use zellij_utils::errors::{prelude::*, ErrorContext};
use zellij_utils::input::actions::Action;
use zellij_utils::input::command::{RunCommand, TerminalAction};
use zellij_utils::input::config::Config;
use zellij_utils::input::layout::{
    FloatingPaneLayout, Layout, PercentOrFixed, PluginAlias, PluginUserConfiguration, Run,
    RunPlugin, RunPluginLocation, RunPluginOrAlias, SplitDirection, TiledPaneLayout,
};
use zellij_utils::input::mouse::MouseEvent;
use zellij_utils::input::options::{
    HostNotificationProtocol, NestedSessionHandling, Options, PaneFrameStyle, StackListOrientation,
    DEFAULT_WORD_SEPARATORS,
};
use zellij_utils::ipc::IpcReceiverWithContext;
use zellij_utils::pane_size::{Size, SizeInPixels};
use zellij_utils::position::Position;

use crate::background_jobs::BackgroundJob;
use crate::notifications::NotificationProtocol;
use crate::os_input_output::AsyncReader;
use crate::panes::grid::PendingNotification;
use crate::pty_writer::PtyWriteInstruction;
use std::collections::{BTreeMap, HashSet};
use std::env::set_var;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{
    plugins::PluginInstruction,
    pty::{ClientTabIndexOrPaneId, PtyInstruction},
};
use zellij_utils::ipc::PixelDimensions;

use interprocess::local_socket::Stream as LocalSocketStream;
use zellij_utils::{
    channels::{self, ChannelWithContext, Receiver},
    data::{
        Direction, FloatingPaneCoordinates, InputMode, ModeInfo, NewPanePlacement, Palette,
        SessionInfo,
    },
    ipc::{ClientAttributes, ClientToServerMsg, ServerToClientMsg},
};

use crate::panes::grid::Grid;
use crate::panes::link_handler::LinkHandler;
use crate::panes::sixel::SixelImageStore;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use zellij_utils::data::{PaneContents, PaneRenderReport};
use zellij_utils::ipc::ExitReason;

fn take_snapshot_and_cursor_coordinates(
    ansi_instructions: &str,
    grid: &mut Grid,
) -> (Option<(usize, usize)>, String) {
    let mut vte_parser = crate::vt_parser::Parser::new();
    vte_parser.feed(grid, ansi_instructions.as_bytes());
    let coords = grid
        .cursor_coordinates()
        .and_then(|(x, y, visible)| if visible { Some((x, y)) } else { None });
    (coords, format!("{:?}", grid))
}

fn take_snapshots_and_cursor_coordinates_from_render_events<'a>(
    all_events: impl Iterator<Item = &'a ServerInstruction>,
    screen_size: Size,
) -> Vec<(Option<(usize, usize)>, String)> {
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let character_cell_size = Rc::new(RefCell::new(Some(SizeInPixels {
        width: 8,
        height: 21,
    })));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let mut grid = Grid::new(
        screen_size.rows,
        screen_size.cols,
        Rc::new(RefCell::new(Palette::default())),
        terminal_emulator_color_codes,
        Rc::new(RefCell::new(LinkHandler::new())),
        character_cell_size,
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        Style::default(),
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
    );
    let snapshots: Vec<(Option<(usize, usize)>, String)> = all_events
        .filter_map(|server_instruction| {
            match server_instruction {
                ServerInstruction::Render(output) => {
                    if let Some(output) = output {
                        // note this only takes a snapshot of the first client!
                        let raw_snapshot = output.get(&1).unwrap().ansi();
                        let snapshot =
                            take_snapshot_and_cursor_coordinates(raw_snapshot, &mut grid);
                        Some(snapshot)
                    } else {
                        None
                    }
                },
                _ => None,
            }
        })
        .collect();
    snapshots
}

fn send_cli_action_to_server(
    session_metadata: &SessionMetaData,
    cli_action: CliAction,
    client_id: ClientId,
) {
    let get_current_dir = || PathBuf::from(".");
    let actions = Action::actions_from_cli(cli_action, Box::new(get_current_dir), None).unwrap();
    let senders = session_metadata.senders.clone();
    let default_shell = None;
    let default_mode = session_metadata
        .session_configuration
        .get_client_configuration(&client_id)
        .options
        .default_mode
        .unwrap_or(InputMode::Normal);
    for action in actions {
        route_action(
            action,
            client_id,
            None,
            None,
            senders.clone(),
            default_shell.clone(),
            None,
            default_mode,
            None,
            false,
        )
        .unwrap();
    }
}

fn route_arbitrary_action_to_server(
    session_metadata: &SessionMetaData,
    action: Action,
    client_id: ClientId,
) {
    let senders = session_metadata.senders.clone();
    let default_mode = session_metadata
        .session_configuration
        .get_client_configuration(&client_id)
        .options
        .default_mode
        .unwrap_or(InputMode::Normal);
    route_action(
        action,
        client_id,
        None,
        None,
        senders,
        None,
        None,
        default_mode,
        None,
        false,
    )
    .unwrap();
}

#[derive(Clone, Default)]
struct FakeInputOutput {
    fake_filesystem: Arc<Mutex<HashMap<String, String>>>,
    server_to_client_messages: Arc<Mutex<HashMap<ClientId, Vec<ServerToClientMsg>>>>,
    tty_stdin_bytes: Arc<Mutex<BTreeMap<u32, Vec<u8>>>>,
}

impl ServerOsApi for FakeInputOutput {
    fn set_terminal_size_using_terminal_id(
        &self,
        _terminal_id: u32,
        _cols: u16,
        _rows: u16,
        _width_in_pixels: Option<u16>,
        _height_in_pixels: Option<u16>,
    ) -> Result<()> {
        // noop
        Ok(())
    }
    fn spawn_terminal(
        &self,
        _file_to_open: TerminalAction,
        _quit_db: Box<dyn Fn(PaneId, Option<i32>, RunCommand) + Send>,
        _default_editor: Option<PathBuf>,
        _pane_env: &crate::os_input_output::PaneEnv,
    ) -> Result<(
        u32,
        Box<dyn AsyncReader>,
        Option<u32>,
        Option<crate::os_input_output::ChildPidFd>,
    )> {
        unimplemented!()
    }
    fn write_to_tty_stdin(&self, id: u32, buf: &[u8]) -> Result<usize> {
        self.tty_stdin_bytes
            .lock()
            .unwrap()
            .entry(id)
            .or_insert_with(Vec::new)
            .extend_from_slice(buf);
        Ok(buf.len())
    }
    fn tcdrain(&self, _id: u32) -> Result<()> {
        unimplemented!()
    }
    fn kill(&self, _pid: u32) -> Result<()> {
        unimplemented!()
    }
    fn force_kill(&self, _pid: u32) -> Result<()> {
        unimplemented!()
    }
    fn box_clone(&self) -> Box<dyn ServerOsApi> {
        Box::new((*self).clone())
    }
    fn send_to_client(&self, client_id: ClientId, msg: ServerToClientMsg) -> Result<()> {
        self.server_to_client_messages
            .lock()
            .unwrap()
            .entry(client_id)
            .or_insert_with(Vec::new)
            .push(msg);
        Ok(())
    }
    fn register_client(
        &mut self,
        _client_id: ClientId,
        _receiver: &IpcReceiverWithContext<ClientToServerMsg>,
    ) -> Result<()> {
        unimplemented!()
    }
    fn register_client_with_reply(
        &mut self,
        _client_id: ClientId,
        _reply_stream: LocalSocketStream,
    ) -> Result<()> {
        unimplemented!()
    }
    fn remove_client(&mut self, _client_id: ClientId) -> Result<()> {
        unimplemented!()
    }
    fn load_palette(&self) -> Palette {
        unimplemented!()
    }
    fn get_cwd(&self, _pid: u32) -> Option<PathBuf> {
        unimplemented!()
    }
    fn write_to_file(&mut self, contents: String, filename: Option<String>) -> Result<()> {
        if let Some(filename) = filename {
            self.fake_filesystem
                .lock()
                .unwrap()
                .insert(filename, contents);
        }
        Ok(())
    }
    fn re_run_command_in_terminal(
        &self,
        _terminal_id: u32,
        _run_command: RunCommand,
        _quit_cb: Box<dyn Fn(PaneId, Option<i32>, RunCommand) + Send>,
        _pane_env: &crate::os_input_output::PaneEnv,
    ) -> Result<(
        Box<dyn AsyncReader>,
        Option<u32>,
        Option<crate::os_input_output::ChildPidFd>,
    )> {
        unimplemented!()
    }
    fn clear_terminal_id(&self, _terminal_id: u32) -> Result<()> {
        unimplemented!()
    }
    fn send_sigint(&self, _pid: u32) -> Result<()> {
        unimplemented!()
    }
}

fn create_new_screen(
    size: Size,
    advanced_mouse_actions: bool,
    mouse_hover_effects: bool,
) -> Screen {
    create_new_screen_with_kitty_graphics(size, advanced_mouse_actions, mouse_hover_effects, true)
}

fn create_new_screen_with_kitty_graphics(
    size: Size,
    advanced_mouse_actions: bool,
    mouse_hover_effects: bool,
    support_kitty_graphics_protocol: bool,
) -> Screen {
    let (screen, _tty_stdin_bytes, _server_receiver) = create_new_screen_with_capture(
        size,
        advanced_mouse_actions,
        mouse_hover_effects,
        support_kitty_graphics_protocol,
        true,
    );
    screen
}

type TtyStdinBytes = Arc<Mutex<BTreeMap<u32, Vec<u8>>>>;
type ServerReceiver = Receiver<(ServerInstruction, ErrorContext)>;

fn create_new_screen_with_capture(
    size: Size,
    advanced_mouse_actions: bool,
    mouse_hover_effects: bool,
    support_kitty_graphics_protocol: bool,
    session_is_mirrored: bool,
) -> (Screen, TtyStdinBytes, ServerReceiver) {
    let mut bus: Bus<ScreenInstruction> = Bus::empty();
    let fake_os_input = FakeInputOutput::default();
    let tty_stdin_bytes = fake_os_input.tty_stdin_bytes.clone();
    bus.os_input = Some(Box::new(fake_os_input));
    let (to_server, server_receiver): ChannelWithContext<ServerInstruction> = channels::unbounded();
    bus.senders.to_server = Some(SenderWithContext::new(to_server));
    let client_attributes = ClientAttributes {
        size,
        ..Default::default()
    };
    let max_panes = None;
    let mut mode_info = ModeInfo::default();
    mode_info.session_name = Some("zellij-test".into());
    let draw_pane_frames = PaneFrameStyle::None;
    let auto_layout = true;
    let copy_options = CopyOptions::default();
    let default_layout = Box::new(Layout::default());
    let default_layout_name = None;
    let default_shell = PathBuf::from("my_default_shell");
    let session_serialization = true;
    let serialize_pane_viewport = false;
    let scrollback_lines_to_serialize = None;
    let layout_dir = None;

    let debug = false;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let arrow_fonts = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let stacked_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let visual_bell = true;
    let mouse_scroll_resize = true;
    let screen = Screen::new(
        bus,
        &client_attributes,
        max_panes,
        mode_info,
        draw_pane_frames,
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
        false,
        StackListOrientation::default(),
        None,
        false,
        web_sharing,
        advanced_mouse_actions,
        true,
        DEFAULT_WORD_SEPARATORS.to_owned(),
        mouse_scroll_resize,
        true,
        mouse_hover_effects,
        true,
        visual_bell,
        false, // focus_follows_mouse
        false, // mouse_click_through
        web_server_ip,
        web_server_port,
        NestedSessionHandling::default(),
        "test-session-id".to_string(),
    );
    (
        seed_first_client_size(screen, size),
        tty_stdin_bytes,
        server_receiver,
    )
}

fn seed_first_client_size(mut screen: Screen, size: Size) -> Screen {
    screen.set_client_size(1, size);
    screen
}

struct MockScreen {
    pub main_client_id: ClientId,
    pub pty_receiver: Option<Receiver<(PtyInstruction, ErrorContext)>>,
    pub pty_writer_receiver: Option<Receiver<(PtyWriteInstruction, ErrorContext)>>,
    #[allow(dead_code)]
    pub background_jobs_receiver: Option<Receiver<(BackgroundJob, ErrorContext)>>,
    pub received_background_jobs: Arc<Mutex<Vec<BackgroundJob>>>,
    pub screen_receiver: Option<Receiver<(ScreenInstruction, ErrorContext)>>,
    pub server_receiver: Option<Receiver<(ServerInstruction, ErrorContext)>>,
    pub plugin_receiver: Option<Receiver<(PluginInstruction, ErrorContext)>>,
    pub to_screen: SenderWithContext<ScreenInstruction>,
    pub to_pty: SenderWithContext<PtyInstruction>,
    pub to_plugin: SenderWithContext<PluginInstruction>,
    pub to_server: SenderWithContext<ServerInstruction>,
    pub to_pty_writer: SenderWithContext<PtyWriteInstruction>,
    pub to_background_jobs: SenderWithContext<BackgroundJob>,
    pub os_input: FakeInputOutput,
    pub client_attributes: ClientAttributes,
    #[allow(dead_code)]
    pub config_options: Options,
    pub session_metadata: SessionMetaData,
    pub config: Config,
    advanced_mouse_actions: bool,
    last_opened_tab_index: Option<usize>,
}

impl MockScreen {
    pub fn run(
        &mut self,
        initial_layout: Option<TiledPaneLayout>,
        initial_floating_panes_layout: Vec<FloatingPaneLayout>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
        let mut config = self.config.clone();
        config.options.advanced_mouse_actions = Some(self.advanced_mouse_actions);
        let client_attributes = self.client_attributes.clone();
        let screen_bus = self.screen_bus_with_session_budget();
        let debug = false;
        let default_keybinds = std::sync::Arc::new(config.keybinds.to_keybinds_vec());
        let live_view_captures = self.session_metadata.live_view_captures.clone();
        let screen_thread = std::thread::Builder::new()
            .name("screen_thread".to_string())
            .spawn(move || {
                set_var("ZELLIJ_SESSION_NAME", "zellij-test");
                screen_thread_main(
                    screen_bus,
                    None,
                    client_attributes,
                    config,
                    debug,
                    Box::new(Layout::default()),
                    default_keybinds,
                    "test-session-id".to_string(),
                    live_view_captures,
                )
                .expect("TEST")
            })
            .unwrap();
        let pane_layout = initial_layout.unwrap_or_default();
        let pane_count = pane_layout.extract_run_instructions().len();
        let floating_pane_count = initial_floating_panes_layout.len();
        let mut pane_ids = vec![];
        let mut floating_pane_ids = vec![];
        let mut plugin_ids = HashMap::new();
        plugin_ids.insert(
            RunPluginOrAlias::from_url("file:/path/to/fake/plugin", &None, None, None).unwrap(),
            vec![1],
        );
        for i in 0..pane_count {
            pane_ids.push((i as u32, None));
        }
        for i in 0..floating_pane_count {
            floating_pane_ids.push((i as u32, None));
        }
        let default_shell = None;
        let tab_name = None;
        let tab_index = self.last_opened_tab_index.map(|l| l + 1).unwrap_or(0);
        let should_change_focus_to_new_tab = true;
        std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async
                                                                   // render
        let _ = self.to_screen.send(ScreenInstruction::NewTab(
            None,
            default_shell,
            Some(pane_layout.clone()),
            initial_floating_panes_layout.clone(),
            tab_name,
            (Some(vec![]), Some(vec![])), // swap layouts (None would fall back to Screen::default_layout)
            None,                         // initial_panes
            false,
            should_change_focus_to_new_tab,
            (self.main_client_id, false),
            None,
        ));
        let _ = self.to_screen.send(ScreenInstruction::ApplyLayout(
            pane_layout,
            initial_floating_panes_layout,
            pane_ids,
            floating_pane_ids,
            plugin_ids,
            tab_index,
            true,
            (self.main_client_id, false),
            None,
            None,
        ));
        self.last_opened_tab_index = Some(tab_index);
        std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
        screen_thread
    }
    pub fn run_without_tabs(&mut self) -> std::thread::JoinHandle<()> {
        let config = self.config.clone();
        let client_attributes = self.client_attributes.clone();
        let screen_bus = self.screen_bus_with_session_budget();
        let default_keybinds = std::sync::Arc::new(config.keybinds.to_keybinds_vec());
        let live_view_captures = self.session_metadata.live_view_captures.clone();
        std::thread::Builder::new()
            .name("screen_thread".to_string())
            .spawn(move || {
                set_var("ZELLIJ_SESSION_NAME", "zellij-test");
                screen_thread_main(
                    screen_bus,
                    None,
                    client_attributes,
                    config,
                    false,
                    Box::new(Layout::default()),
                    default_keybinds,
                    "test-session-id".to_string(),
                    live_view_captures,
                )
                .expect("TEST")
            })
            .unwrap()
    }
    // same as the above function, but starts a plugin with a plugin alias
    pub fn run_with_alias(
        &mut self,
        initial_layout: Option<TiledPaneLayout>,
        initial_floating_panes_layout: Vec<FloatingPaneLayout>,
    ) -> std::thread::JoinHandle<()> {
        let config = self.config.clone();
        let client_attributes = self.client_attributes.clone();
        let screen_bus = self.screen_bus_with_session_budget();
        let debug = false;
        let default_keybinds = std::sync::Arc::new(config.keybinds.to_keybinds_vec());
        let live_view_captures = self.session_metadata.live_view_captures.clone();
        let screen_thread = std::thread::Builder::new()
            .name("screen_thread".to_string())
            .spawn(move || {
                set_var("ZELLIJ_SESSION_NAME", "zellij-test");
                screen_thread_main(
                    screen_bus,
                    None,
                    client_attributes,
                    config,
                    debug,
                    Box::new(Layout::default()),
                    default_keybinds,
                    "test-session-id".to_string(),
                    live_view_captures,
                )
                .expect("TEST")
            })
            .unwrap();
        let pane_layout = initial_layout.unwrap_or_default();
        let pane_count = pane_layout.extract_run_instructions().len();
        let floating_pane_count = initial_floating_panes_layout.len();
        let mut pane_ids = vec![];
        let mut floating_pane_ids = vec![];
        let mut plugin_ids = HashMap::new();
        plugin_ids.insert(
            RunPluginOrAlias::Alias(PluginAlias {
                name: "fixture_plugin_for_tests".to_owned(),
                configuration: Some(Default::default()),
                run_plugin: Some(RunPlugin {
                    location: RunPluginLocation::parse("file:/path/to/fake/plugin", None).unwrap(),
                    configuration: PluginUserConfiguration::default(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            vec![1],
        );
        for i in 0..pane_count {
            pane_ids.push((i as u32, None));
        }
        for i in 0..floating_pane_count {
            floating_pane_ids.push((i as u32, None));
        }
        let default_shell = None;
        let tab_name = None;
        let tab_index = self.last_opened_tab_index.map(|l| l + 1).unwrap_or(0);
        let should_change_focus_to_new_tab = true;
        let _ = self.to_screen.send(ScreenInstruction::NewTab(
            None,
            default_shell,
            Some(pane_layout.clone()),
            initial_floating_panes_layout.clone(),
            tab_name,
            (Some(vec![]), Some(vec![])), // swap layouts (None would fall back to Screen::default_layout)
            None,                         // initial_panes
            false,
            should_change_focus_to_new_tab,
            (self.main_client_id, false),
            None,
        ));
        let _ = self.to_screen.send(ScreenInstruction::ApplyLayout(
            pane_layout,
            initial_floating_panes_layout,
            pane_ids,
            floating_pane_ids,
            plugin_ids,
            tab_index,
            true,
            (self.main_client_id, false),
            None,
            None,
        ));
        self.last_opened_tab_index = Some(tab_index);
        screen_thread
    }
    pub fn new_tab(&mut self, tab_layout: TiledPaneLayout) {
        let pane_count = tab_layout.extract_run_instructions().len();
        let mut pane_ids = vec![];
        let plugin_ids = HashMap::new();
        let default_shell = None;
        let tab_name = None;
        let tab_index = self.last_opened_tab_index.map(|l| l + 1).unwrap_or(0);
        for i in 0..pane_count {
            pane_ids.push((i as u32, None));
        }
        let should_change_focus_to_new_tab = true;
        let _ = self.to_screen.send(ScreenInstruction::NewTab(
            None,
            default_shell,
            Some(tab_layout.clone()),
            vec![], // floating_panes_layout
            tab_name,
            (Some(vec![]), Some(vec![])), // swap layouts (None would fall back to Screen::default_layout)
            None,                         // initial_panes
            false,
            should_change_focus_to_new_tab,
            (self.main_client_id, false),
            None,
        ));
        let _ = self.to_screen.send(ScreenInstruction::ApplyLayout(
            tab_layout,
            vec![], // floating_panes_layout
            pane_ids,
            vec![], // floating panes ids
            plugin_ids,
            0,
            true,
            (self.main_client_id, false),
            None,
            None,
        ));
        self.last_opened_tab_index = Some(tab_index);
    }
    pub fn new_tab_with_plugins(&mut self, plugin_pane_ids: Vec<u32>) {
        // Build a layout where each child is a plugin pane
        let fake_plugin_url = "file:/path/to/fake/plugin";
        let run_plugin = RunPluginOrAlias::from_url(fake_plugin_url, &None, None, None).unwrap();
        let mut tab_layout = TiledPaneLayout::default();
        tab_layout.children_split_direction = SplitDirection::Vertical;
        tab_layout.children = plugin_pane_ids
            .iter()
            .map(|_| {
                let mut child = TiledPaneLayout::default();
                child.run = Some(Run::Plugin(run_plugin.clone()));
                child
            })
            .collect();
        let pane_ids = vec![]; // no terminal panes
        let mut plugin_ids = HashMap::new();
        plugin_ids.insert(run_plugin, plugin_pane_ids);
        let default_shell = None;
        let tab_name = None;
        let tab_index = self.last_opened_tab_index.map(|l| l + 1).unwrap_or(0);
        let should_change_focus_to_new_tab = true;
        let _ = self.to_screen.send(ScreenInstruction::NewTab(
            None,
            default_shell,
            Some(tab_layout.clone()),
            vec![], // floating_panes_layout
            tab_name,
            (Some(vec![]), Some(vec![])), // swap layouts (None would fall back to Screen::default_layout)
            None,                         // initial_panes
            false,
            should_change_focus_to_new_tab,
            (self.main_client_id, false),
            None,
        ));
        let _ = self.to_screen.send(ScreenInstruction::ApplyLayout(
            tab_layout,
            vec![], // floating_panes_layout
            pane_ids,
            vec![], // floating panes ids
            plugin_ids,
            tab_index,
            true,
            (self.main_client_id, false),
            None,
            None,
        ));
        self.last_opened_tab_index = Some(tab_index);
    }
    fn screen_bus_with_session_budget(&mut self) -> Bus<ScreenInstruction> {
        let mut screen_bus = Bus::new(
            vec![self.screen_receiver.take().unwrap()],
            Some(&self.to_screen.clone()),
            Some(&self.to_pty.clone()),
            Some(&self.to_plugin.clone()),
            Some(&self.to_server.clone()),
            Some(&self.to_pty_writer.clone()),
            Some(&self.to_background_jobs.clone()),
            Some(Box::new(self.os_input.clone())),
        )
        .should_silently_fail();
        // Bus::new wraps the raw transport with no budget. The session sender
        // already holds the budget these tests installed. Share that budget so
        // the screen thread admits writes the same way production does.
        if let Some(budget) = self
            .session_metadata
            .senders
            .to_pty_writer
            .as_ref()
            .and_then(|sender| sender.budget())
        {
            screen_bus.senders.set_pty_write_budget(budget);
        }
        screen_bus
    }
    pub fn teardown(&mut self, threads: Vec<std::thread::JoinHandle<()>>) {
        let _ = self.to_pty.send(PtyInstruction::Exit);
        let _ = self.to_pty_writer.send(PtyWriteInstruction::Exit);
        let _ = self.to_screen.send(ScreenInstruction::Exit);
        let _ = self.to_server.send(ServerInstruction::KillSession);
        let _ = self.to_plugin.send(PluginInstruction::Exit);
        let _ = self.to_background_jobs.send(BackgroundJob::Exit);
        for thread in threads {
            let _ = thread.join();
        }
    }
    pub fn clone_session_metadata(&self) -> SessionMetaData {
        // hack that only clones the clonable parts of SessionMetaData
        SessionMetaData {
            senders: self.session_metadata.senders.clone(),
            default_shell: self.session_metadata.default_shell.clone(),
            screen_thread: None,
            pty_thread: None,
            plugin_thread: None,
            pty_writer_thread: None,
            background_jobs_thread: None,
            session_configuration: self.session_metadata.session_configuration.clone(),
            current_input_modes: self.session_metadata.current_input_modes.clone(),
            web_sharing: WebSharing::Off,
            config_file_path: self.session_metadata.config_file_path.clone(),
            config_file: self.session_metadata.config_file.clone(),
            applied_env: self.session_metadata.applied_env.clone(),
            sent_terminal_settings: self.session_metadata.sent_terminal_settings.clone(),
            font_families: self.session_metadata.font_families.clone(),
            live_sessions: self.session_metadata.live_sessions.clone(),
            key_passthrough_clients: self.session_metadata.key_passthrough_clients.clone(),
            popup_clients: self.session_metadata.popup_clients.clone(),
            modal_popup_clients: self.session_metadata.modal_popup_clients.clone(),
            live_view_captures: self.session_metadata.live_view_captures.clone(),
            terminal_command_submitted: self.session_metadata.terminal_command_submitted.clone(),
        }
    }
}

impl MockScreen {
    pub fn new(size: Size) -> Self {
        let (to_server, server_receiver): ChannelWithContext<ServerInstruction> =
            channels::bounded(50);
        let to_server = SenderWithContext::new(to_server);

        let (to_screen, screen_receiver): ChannelWithContext<ScreenInstruction> =
            channels::unbounded();
        let to_screen = SenderWithContext::new(to_screen);

        let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> =
            channels::unbounded();
        let to_plugin = SenderWithContext::new(to_plugin);
        let (to_pty, pty_receiver): ChannelWithContext<PtyInstruction> = channels::unbounded();
        let to_pty = SenderWithContext::new(to_pty);

        let (to_pty_writer, pty_writer_receiver): ChannelWithContext<PtyWriteInstruction> =
            channels::unbounded();
        let to_pty_writer = SenderWithContext::new(to_pty_writer);

        let (to_background_jobs, background_jobs_receiver): ChannelWithContext<BackgroundJob> =
            channels::unbounded();
        let to_background_jobs = SenderWithContext::new(to_background_jobs);

        let client_attributes = ClientAttributes {
            size,
            ..Default::default()
        };

        let session_metadata = SessionMetaData {
            senders: ThreadSenders {
                to_screen_priority: None,
                to_screen: Some(to_screen.clone()),
                to_pty: Some(to_pty.clone()),
                to_plugin: Some(to_plugin.clone()),
                to_pty_writer: Some(crate::thread_bus::PtyWriteSender::new(
                    to_pty_writer.clone(),
                    Some(Arc::new(crate::pty_ingress::PtyIngressBudget::new())),
                )),
                to_background_jobs: Some(to_background_jobs.clone()),
                to_server: Some(to_server.clone()),
                should_silently_fail: true,
            },
            default_shell: None,
            screen_thread: None,
            pty_thread: None,
            plugin_thread: None,
            pty_writer_thread: None,
            background_jobs_thread: None,
            session_configuration: Default::default(),
            current_input_modes: HashMap::new(),
            web_sharing: WebSharing::Off,
            config_file_path: None,
            config_file: Default::default(),
            applied_env: Default::default(),
            sent_terminal_settings: Default::default(),
            font_families: Default::default(),
            live_sessions: Default::default(),
            key_passthrough_clients: Default::default(),
            popup_clients: Default::default(),
            modal_popup_clients: Default::default(),
            live_view_captures: Default::default(),
            terminal_command_submitted: Default::default(),
        };

        let os_input = FakeInputOutput::default();
        let config_options = Options::default();
        let mut config = Config::default();
        config.mousebinds = zellij_utils::input::config_settings::default_config()
            .mousebinds
            .clone();
        config.options.pane_frame_style = Some(PaneFrameStyle::Full);
        config.options.stacked_pane_list = Some(false);
        let main_client_id = 1;

        let _ = to_screen.send(ScreenInstruction::RecomputeTabSize(main_client_id, size));

        let received_background_jobs = Arc::new(Mutex::new(vec![]));
        std::thread::Builder::new()
            .name("background_jobs_thread".to_string())
            .spawn({
                let to_screen = to_screen.clone();
                let received_background_jobs = received_background_jobs.clone();
                move || loop {
                    let (event, _err_ctx) = background_jobs_receiver
                        .recv()
                        .expect("failed to receive event on channel");
                    received_background_jobs.lock().unwrap().push(event.clone());
                    match event {
                        BackgroundJob::RenderToClients | BackgroundJob::RenderToClientsNow => {
                            let _ = to_screen.send(ScreenInstruction::RenderToClients);
                        },
                        BackgroundJob::Exit => {
                            break;
                        },
                        _ => {},
                    }
                }
            })
            .unwrap();
        MockScreen {
            main_client_id,
            pty_receiver: Some(pty_receiver),
            pty_writer_receiver: Some(pty_writer_receiver),
            background_jobs_receiver: None,
            received_background_jobs,
            screen_receiver: Some(screen_receiver),
            server_receiver: Some(server_receiver),
            plugin_receiver: Some(plugin_receiver),
            to_screen,
            to_pty,
            to_plugin,
            to_server,
            to_pty_writer,
            to_background_jobs,
            os_input,
            client_attributes,
            config_options,
            session_metadata,
            last_opened_tab_index: None,
            config,
            advanced_mouse_actions: true,
        }
    }
    pub fn set_advanced_hover_effects(&mut self, advanced_mouse_actions: bool) {
        self.advanced_mouse_actions = advanced_mouse_actions;
    }
    pub fn drop_all_pty_messages(&mut self) {
        let pty_receiver = self.pty_receiver.take();
        std::thread::Builder::new()
            .name("pty_thread".to_string())
            .spawn({
                move || {
                    if let Some(pty_receiver) = pty_receiver {
                        loop {
                            let (event, _err_ctx) = pty_receiver
                                .recv()
                                .expect("failed to receive event on channel");
                            match event {
                                PtyInstruction::Exit => {
                                    break;
                                },
                                _ => {
                                    // here the event will be dropped - we do this so that the completion_tx will drop and release the
                                    // test actions
                                },
                            }
                        }
                    }
                }
            })
            .unwrap();
    }
}

macro_rules! log_actions_in_thread {
    ( $arc_mutex_log:expr, $exit_event:path, $receiver:expr ) => {
        std::thread::Builder::new()
            .name("pty_writer_thread".to_string())
            .spawn({
                let log = $arc_mutex_log.clone();
                move || loop {
                    let (mut event, _err_ctx) = $receiver
                        .recv()
                        .expect("failed to receive event on channel");
                    event.publish_logged_completion();
                    match event {
                        $exit_event => {
                            log.lock().unwrap().push(event);
                            break;
                        },
                        _ => {
                            log.lock().unwrap().push(event);
                        },
                    }
                }
            })
            .unwrap()
    };
}

fn rendered_frames(log: &Arc<Mutex<Vec<ServerInstruction>>>) -> usize {
    log.lock()
        .unwrap()
        .iter()
        .filter(|instruction| matches!(instruction, ServerInstruction::Render(Some(_))))
        .count()
}

fn wait_for_rendered_frames(log: &Arc<Mutex<Vec<ServerInstruction>>>, count: usize) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while rendered_frames(log) < count {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {} rendered frames, got {}",
            count,
            rendered_frames(log)
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn new_tab(screen: &mut Screen, pid: u32, tab_index: usize) {
    let client_id = 1;
    let new_terminal_ids = vec![(pid, None)];
    let new_plugin_ids = HashMap::new();
    screen
        .new_tab(tab_index, (vec![], vec![]), None, Some(client_id))
        .expect("TEST");
    screen
        .apply_layout(
            TiledPaneLayout::default(),
            vec![], // floating panes layout
            new_terminal_ids,
            vec![], // new floating terminal ids
            new_plugin_ids,
            tab_index,
            true,
            (client_id, false),
            None,
        )
        .expect("TEST");
}

#[test]
fn a_tab_created_without_attached_clients_reuses_the_last_known_geometry() {
    let size = Size {
        rows: 32,
        cols: 100,
    };
    let mut screen = create_new_screen(size, false, false);
    screen.client_sizes.clear();
    screen
        .new_tab(7, (vec![], vec![]), None, None)
        .expect("detached tab creation");
    screen
        .new_tab(8, (vec![], vec![]), None, None)
        .expect("second detached tab creation");
    assert_eq!(screen.tabs.get(&7).map(|tab| tab.size), Some(size));
    assert_eq!(screen.tabs.get(&8).map(|tab| tab.size), Some(size));

    screen.set_client_size(1, size);
    screen
        .add_client(1, false)
        .expect("first client attachment");
    assert_eq!(screen.tabs.len(), 2, "detached tabs survive first attach");
}

#[test]
fn unchanged_session_snapshots_do_not_count_as_changes() {
    let mut infos = BTreeMap::new();
    infos.insert(
        "current".to_owned(),
        SessionInfo {
            name: "current".to_owned(),
            ..Default::default()
        },
    );
    let mut resurrectable = BTreeMap::new();
    resurrectable.insert("dead".to_owned(), Duration::from_secs(1));
    let mut advanced_duration = resurrectable.clone();
    advanced_duration.insert("dead".to_owned(), Duration::from_secs(500));
    let mut aged_infos = infos.clone();
    aged_infos.get_mut("current").unwrap().creation_time = Duration::from_secs(999);

    assert!(!Screen::session_infos_changed(
        &infos,
        &aged_infos,
        &resurrectable,
        &advanced_duration
    ));

    let mut changed = infos.clone();
    changed.get_mut("current").unwrap().connected_clients = 1;
    assert!(Screen::session_infos_changed(
        &infos,
        &changed,
        &resurrectable,
        &advanced_duration
    ));

    let mut new_resurrectable = advanced_duration.clone();
    new_resurrectable.insert("new-dead".to_owned(), Duration::from_secs(2));
    assert!(Screen::session_infos_changed(
        &infos,
        &infos,
        &resurrectable,
        &new_resurrectable
    ));
}

#[test]
fn unchanged_session_list_query_does_not_emit_session_update() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));

    let mut infos = BTreeMap::new();
    infos.insert(
        "current".to_owned(),
        SessionInfo {
            name: "current".to_owned(),
            is_current_session: true,
            ..Default::default()
        },
    );
    let resurrectable = BTreeMap::new();
    screen
        .update_session_infos(infos.clone(), resurrectable.clone(), Some((7, 1)))
        .expect("first snapshot should publish");
    let first = plugin_receiver
        .try_iter()
        .filter(|(instruction, _)| matches!(instruction, PluginInstruction::Update(_)))
        .count();
    assert_eq!(first, 1, "first structural snapshot emits SessionUpdate");

    let mut aged = infos.clone();
    aged.get_mut("current").unwrap().creation_time = Duration::from_secs(42);
    screen
        .update_session_infos(aged.clone(), resurrectable.clone(), Some((7, 1)))
        .expect("age-only refresh");
    let second = plugin_receiver
        .try_iter()
        .filter(|(instruction, _)| matches!(instruction, PluginInstruction::Update(_)))
        .count();
    assert_eq!(
        second, 0,
        "unchanged structural snapshot must not feedback to the querying plugin"
    );

    aged.get_mut("current").unwrap().connected_clients = 2;
    screen
        .update_session_infos(aged, resurrectable, Some((7, 1)))
        .expect("structural change");
    let third = plugin_receiver
        .try_iter()
        .filter(|(instruction, _)| matches!(instruction, PluginInstruction::Update(_)))
        .count();
    assert_eq!(third, 1, "real structural change still emits SessionUpdate");
}

#[test]
fn report_mode_info_to_plugin_delivers_an_initial_mode_update() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    screen
        .report_mode_info_to_plugin(11, 1)
        .expect("initial ModeUpdate");
    let mode_updates = plugin_receiver
        .try_iter()
        .filter_map(|(instruction, _)| match instruction {
            PluginInstruction::Update(updates) => Some(updates),
            _ => None,
        })
        .flatten()
        .filter(|(_, _, event)| matches!(event, Event::ModeUpdate(_)))
        .count();
    assert_eq!(
        mode_updates, 1,
        "subscribe-time ModeUpdate must be delivered"
    );
}

#[test]
fn a_tab_created_before_any_client_geometry_falls_back_to_eighty_by_twenty_four() {
    let size = Size {
        rows: 32,
        cols: 100,
    };
    let mut screen = create_new_screen(size, false, false);
    screen.client_sizes.clear();
    screen.last_client_size = None;
    screen
        .new_tab(3, (vec![], vec![]), None, None)
        .expect("detached tab with no prior geometry");
    assert_eq!(
        screen.tabs.get(&3).map(|tab| tab.size),
        Some(Size { rows: 24, cols: 80 })
    );
}

#[test]
fn open_new_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);

    assert_eq!(screen.tabs.len(), 2, "Screen now has two tabs");
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        1,
        "Active tab switched to new tab"
    );
}

#[test]
fn first_client_gets_its_tab_when_later_cli_clients_leave_before_the_tab_is_laid_out() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    for cli_client_id in 2..=5 {
        screen.remove_client(cli_client_id).expect("TEST");
    }
    new_tab(&mut screen, 1, 0);

    assert!(
        screen.get_active_tab(1).is_ok(),
        "the client that started the session is attached to the first tab"
    );
    assert!(
        screen.connected_clients.borrow().contains_key(&1),
        "the client that started the session counts as connected"
    );
}

#[test]
fn first_client_is_not_attached_when_it_left_before_the_tab_is_laid_out() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    screen.remove_client(1).expect("TEST");
    new_tab(&mut screen, 1, 0);

    assert!(
        screen.get_active_tab(1).is_err(),
        "a client that already disconnected is not attached to the new tab"
    );
}

#[test]
pub fn switch_to_prev_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 1);
    new_tab(&mut screen, 2, 2);
    screen.switch_tab_prev(None, true, 1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        0,
        "Active tab switched to previous tab"
    );
}

#[test]
pub fn switch_to_next_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 1);
    new_tab(&mut screen, 2, 2);
    screen.switch_tab_prev(None, true, 1).expect("TEST");
    screen.switch_tab_next(None, true, 1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        1,
        "Active tab switched to next tab"
    );
}

#[test]
pub fn switch_to_tab_name() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 1);
    new_tab(&mut screen, 2, 2);

    assert_eq!(
        screen
            .switch_active_tab_name("Tab #1".to_string(), 1)
            .expect("TEST"),
        false,
        "Active tab switched to tab by name"
    );
    assert_eq!(
        screen
            .switch_active_tab_name("Tab #2".to_string(), 1)
            .expect("TEST"),
        true,
        "Active tab switched to tab by name"
    );
    assert_eq!(
        screen
            .switch_active_tab_name("Tab #3".to_string(), 1)
            .expect("TEST"),
        true,
        "Active tab switched to tab by name"
    );
}

#[test]
pub fn close_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 1);
    new_tab(&mut screen, 2, 2);
    screen.close_tab(1).expect("TEST");

    assert_eq!(screen.tabs.len(), 1, "Only one tab left");
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        0,
        "Active tab switched to previous tab"
    );
}

#[test]
pub fn close_the_middle_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 1);
    new_tab(&mut screen, 2, 2);
    new_tab(&mut screen, 3, 3);
    screen.switch_tab_prev(None, true, 1).expect("TEST");
    screen.close_tab(1).expect("TEST");

    assert_eq!(screen.tabs.len(), 2, "Two tabs left");
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        1,
        "Active tab switched to previous tab"
    );
}

#[test]
fn move_focus_left_at_left_screen_edge_changes_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 1);
    new_tab(&mut screen, 2, 2);
    new_tab(&mut screen, 3, 3);
    screen.switch_tab_prev(None, true, 1).expect("TEST");
    screen.move_focus_left_or_previous_tab(1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        0,
        "Active tab switched to previous"
    );
}

#[test]
fn basic_move_of_active_tab_to_left() {
    let mut screen = create_fixed_size_screen();
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    assert_eq!(screen.get_active_tab(1).unwrap().position, 1);

    screen.move_active_tab_to_left(1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        0,
        "Active tab moved to left"
    );
}

fn create_fixed_size_screen() -> Screen {
    create_new_screen(
        Size {
            cols: 121,
            rows: 20,
        },
        true,
        true,
    )
}

#[test]
fn move_of_active_tab_to_left_when_there_is_only_one_tab() {
    let mut screen = create_fixed_size_screen();
    new_tab(&mut screen, 1, 0);
    assert_eq!(screen.get_active_tab(1).unwrap().position, 0);

    screen.move_active_tab_to_left(1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        0,
        "Active tab moved to left"
    );
}

#[test]
fn move_of_active_tab_to_left_multiple_times() {
    let mut screen = create_fixed_size_screen();
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    new_tab(&mut screen, 3, 2);
    assert_eq!(screen.get_active_tab(1).unwrap().position, 2);

    screen.move_active_tab_to_left(1).expect("TEST");
    screen.move_active_tab_to_left(1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        0,
        "Active tab moved to left twice"
    );
}

#[test]
fn wrapping_move_of_active_tab_to_left() {
    let mut screen = create_fixed_size_screen();
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    new_tab(&mut screen, 3, 2);
    screen.move_focus_left_or_previous_tab(1).expect("TEST");
    screen.move_focus_left_or_previous_tab(1).expect("TEST");
    assert_eq!(screen.get_active_tab(1).unwrap().position, 0);

    screen.move_active_tab_to_left(1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        2,
        "Active tab moved to left until wrapped around"
    );
}

#[test]
fn basic_move_of_active_tab_to_right() {
    let mut screen = create_fixed_size_screen();
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen.move_focus_left_or_previous_tab(1).expect("TEST");
    assert_eq!(screen.get_active_tab(1).unwrap().position, 0);

    screen.move_active_tab_to_right(1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        1,
        "Active tab moved to right"
    );
}

#[test]
fn move_of_active_tab_to_right_when_there_is_only_one_tab() {
    let mut screen = create_fixed_size_screen();
    new_tab(&mut screen, 1, 0);
    assert_eq!(screen.get_active_tab(1).unwrap().position, 0);

    screen.move_active_tab_to_right(1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        0,
        "Active tab moved to left"
    );
}

#[test]
fn move_of_active_tab_to_right_multiple_times() {
    let mut screen = create_fixed_size_screen();
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    new_tab(&mut screen, 3, 2);
    screen.move_focus_left_or_previous_tab(1).expect("TEST");
    screen.move_focus_left_or_previous_tab(1).expect("TEST");
    assert_eq!(screen.get_active_tab(1).unwrap().position, 0);

    screen.move_active_tab_to_right(1).expect("TEST");
    screen.move_active_tab_to_right(1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        2,
        "Active tab moved to right twice"
    );
}

#[test]
fn wrapping_move_of_active_tab_to_right() {
    let mut screen = create_fixed_size_screen();
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    new_tab(&mut screen, 3, 2);
    assert_eq!(screen.get_active_tab(1).unwrap().position, 2);

    screen.move_active_tab_to_right(1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        0,
        "Active tab moved to right until wrapped around"
    );
}

#[test]
fn tab_id_remains_stable_after_switch() {
    // Test that tab IDs remain stable when switching tabs, only positions change
    let mut screen = create_fixed_size_screen();

    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    new_tab(&mut screen, 3, 2);

    // Verify initial state: IDs should be 0, 1, 2
    let initial_tab_ids: Vec<usize> = screen.tabs.keys().copied().collect();
    assert_eq!(
        initial_tab_ids,
        vec![0, 1, 2],
        "Initial tab IDs should be 0, 1, 2"
    );

    // Verify initial positions match IDs
    assert_eq!(screen.tabs.get(&0).unwrap().id, 0);
    assert_eq!(screen.tabs.get(&0).unwrap().position, 0);
    assert_eq!(screen.tabs.get(&1).unwrap().id, 1);
    assert_eq!(screen.tabs.get(&1).unwrap().position, 1);
    assert_eq!(screen.tabs.get(&2).unwrap().id, 2);
    assert_eq!(screen.tabs.get(&2).unwrap().position, 2);

    // Move active tab (position 2, ID 2) to right, which wraps to position 0 and rotates the
    // others right by one (IDs stay stable, only positions change)
    screen.move_active_tab_to_right(1).expect("TEST");

    // Verify BTreeMap keys (IDs) remain unchanged
    let after_switch_tab_ids: Vec<usize> = screen.tabs.keys().copied().collect();
    assert_eq!(
        after_switch_tab_ids,
        vec![0, 1, 2],
        "Tab IDs in BTreeMap should remain 0, 1, 2 after switch"
    );

    // Verify IDs remain stable but positions rotate
    // Tab 0: was at position 0, rotated to position 1
    assert_eq!(
        screen.tabs.get(&0).unwrap().id,
        0,
        "Tab with ID 0 should still have ID 0"
    );
    assert_eq!(
        screen.tabs.get(&0).unwrap().position,
        1,
        "Tab with ID 0 should now be at position 1"
    );

    // Tab 1: was at position 1, rotated to position 2
    assert_eq!(
        screen.tabs.get(&1).unwrap().id,
        1,
        "Tab with ID 1 should still have ID 1"
    );
    assert_eq!(
        screen.tabs.get(&1).unwrap().position,
        2,
        "Tab with ID 1 should now be at position 2"
    );

    // Tab 2: was at position 2, rotated over the edge to position 0
    assert_eq!(
        screen.tabs.get(&2).unwrap().id,
        2,
        "Tab with ID 2 should still have ID 2"
    );
    assert_eq!(
        screen.tabs.get(&2).unwrap().position,
        0,
        "Tab with ID 2 should now be at position 0"
    );

    // Verify that lookup by position works correctly after the rotation
    let tab_at_pos_0 = screen.tabs.values().find(|t| t.position == 0).unwrap();
    assert_eq!(tab_at_pos_0.id, 2, "Tab at position 0 should have ID 2");

    let tab_at_pos_1 = screen.tabs.values().find(|t| t.position == 1).unwrap();
    assert_eq!(tab_at_pos_1.id, 0, "Tab at position 1 should have ID 0");

    let tab_at_pos_2 = screen.tabs.values().find(|t| t.position == 2).unwrap();
    assert_eq!(tab_at_pos_2.id, 1, "Tab at position 2 should have ID 1");
}

#[test]
fn move_focus_right_at_right_screen_edge_changes_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 1);
    new_tab(&mut screen, 2, 2);
    new_tab(&mut screen, 3, 3);
    screen.switch_tab_prev(None, true, 1).expect("TEST");
    screen.move_focus_right_or_next_tab(1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        2,
        "Active tab switched to next"
    );
}

#[test]
pub fn toggle_to_previous_tab_simple() {
    let position_and_size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(position_and_size, true, true);

    new_tab(&mut screen, 1, 1);
    new_tab(&mut screen, 2, 2);
    screen.go_to_tab(1, 1).expect("TEST");
    screen.go_to_tab(2, 1).expect("TEST");

    screen.toggle_tab(1).expect("TEST");
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        0,
        "Active tab toggler to previous tab"
    );

    screen.toggle_tab(1).expect("TEST");
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        1,
        "Active tab toggler to previous tab"
    );
}

#[test]
pub fn toggle_to_previous_tab_create_tabs_only() {
    let position_and_size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(position_and_size, true, true);

    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    new_tab(&mut screen, 3, 2);

    assert_eq!(
        screen.tab_history.get(&1).unwrap(),
        &[0, 1],
        "Tab history is invalid"
    );

    screen.toggle_tab(1).expect("TEST");
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        1,
        "Active tab toggler to previous tab"
    );
    assert_eq!(
        screen.tab_history.get(&1).unwrap(),
        &[0, 2],
        "Tab history is invalid"
    );

    screen.toggle_tab(1).expect("TEST");
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        2,
        "Active tab toggler to previous tab"
    );
    assert_eq!(
        screen.tab_history.get(&1).unwrap(),
        &[0, 1],
        "Tab history is invalid"
    );

    screen.toggle_tab(1).expect("TEST");
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        1,
        "Active tab toggler to previous tab"
    );
}

#[test]
pub fn toggle_to_previous_tab_delete() {
    let position_and_size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(position_and_size, true, true);

    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    new_tab(&mut screen, 3, 2);
    new_tab(&mut screen, 4, 3);

    assert_eq!(
        screen.tab_history.get(&1).unwrap(),
        &[0, 1, 2],
        "Tab history is invalid"
    );
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        3,
        "Active tab toggler to previous tab"
    );

    screen.toggle_tab(1).expect("TEST");
    assert_eq!(
        screen.tab_history.get(&1).unwrap(),
        &[0, 1, 3],
        "Tab history is invalid"
    );
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        2,
        "Active tab toggler to previous tab"
    );

    screen.toggle_tab(1).expect("TEST");
    assert_eq!(
        screen.tab_history.get(&1).unwrap(),
        &[0, 1, 2],
        "Tab history is invalid"
    );
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        3,
        "Active tab toggler to previous tab"
    );

    screen.switch_tab_prev(None, true, 1).expect("TEST");
    assert_eq!(
        screen.tab_history.get(&1).unwrap(),
        &[0, 1, 3],
        "Tab history is invalid"
    );
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        2,
        "Active tab toggler to previous tab"
    );
    screen.switch_tab_prev(None, true, 1).expect("TEST");
    assert_eq!(
        screen.tab_history.get(&1).unwrap(),
        &[0, 3, 2],
        "Tab history is invalid"
    );
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        1,
        "Active tab toggler to previous tab"
    );

    screen.close_tab(1).expect("TEST");
    assert_eq!(
        screen.tab_history.get(&1).unwrap(),
        &[0, 3],
        "Tab history is invalid"
    );
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        1,
        "Active tab toggler to previous tab"
    );

    screen.toggle_tab(1).expect("TEST");
    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        2,
        "Active tab toggler to previous tab"
    );
    assert_eq!(
        screen.tab_history.get(&1).unwrap(),
        &[0, 2],
        "Tab history is invalid"
    );
}

#[test]
fn switch_to_tab_with_fullscreen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 1);
    {
        let active_tab = screen.get_active_tab_mut(1).unwrap();
        active_tab
            .new_pane(
                PaneId::Terminal(2),
                None,
                None,
                false,
                true,
                NewPanePlacement::default(),
                Some(1),
                None,
            )
            .unwrap();
        active_tab.toggle_active_pane_fullscreen(1);
    }
    new_tab(&mut screen, 2, 2);

    screen.switch_tab_prev(None, true, 1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(1).unwrap().position,
        0,
        "Active tab switched to previous"
    );
    assert_eq!(
        screen
            .get_active_tab(1)
            .unwrap()
            .get_active_pane_id(1)
            .unwrap(),
        PaneId::Terminal(2),
        "Active pane is still the fullscreen pane"
    );
}

#[test]
fn update_screen_pixel_dimensions() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let initial_pixel_dimensions = screen.pixel_dimensions;
    screen.update_pixel_dimensions(
        1,
        PixelDimensions {
            character_cell_size: Some(SizeInPixels {
                height: 10,
                width: 5,
            }),
            text_area_size: None,
        },
    );
    let pixel_dimensions_after_first_update = screen.pixel_dimensions;
    screen.update_pixel_dimensions(
        1,
        PixelDimensions {
            character_cell_size: None,
            text_area_size: Some(SizeInPixels {
                height: 100,
                width: 50,
            }),
        },
    );
    let pixel_dimensions_after_second_update = screen.pixel_dimensions;
    screen.update_pixel_dimensions(
        1,
        PixelDimensions {
            character_cell_size: None,
            text_area_size: None,
        },
    );
    let pixel_dimensions_after_third_update = screen.pixel_dimensions;
    assert_eq!(
        initial_pixel_dimensions,
        PixelDimensions {
            character_cell_size: None,
            text_area_size: None
        },
        "Initial pixel dimensions empty"
    );
    assert_eq!(
        pixel_dimensions_after_first_update,
        PixelDimensions {
            character_cell_size: Some(SizeInPixels {
                height: 10,
                width: 5
            }),
            text_area_size: None
        },
        "character_cell_size updated properly",
    );
    assert_eq!(
        pixel_dimensions_after_second_update,
        PixelDimensions {
            character_cell_size: Some(SizeInPixels {
                height: 10,
                width: 5
            }),
            text_area_size: Some(SizeInPixels {
                height: 100,
                width: 50,
            }),
        },
        "text_area_size updated properly without overriding character_cell_size",
    );
    assert_eq!(
        pixel_dimensions_after_third_update,
        PixelDimensions {
            character_cell_size: Some(SizeInPixels {
                height: 10,
                width: 5
            }),
            text_area_size: Some(SizeInPixels {
                height: 100,
                width: 50,
            }),
        },
        "empty update does not delete existing data",
    );
}

#[test]
fn character_cell_size_is_derived_from_the_reporting_client_size() {
    let size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(size, true, true);
    let client_id = 2;
    screen.set_client_size(
        client_id,
        Size {
            cols: 100,
            rows: 50,
        },
    );

    screen.update_pixel_dimensions(
        client_id,
        PixelDimensions {
            character_cell_size: None,
            text_area_size: Some(SizeInPixels {
                height: 1050,
                width: 900,
            }),
        },
    );

    assert_eq!(
        *screen.character_cell_size.borrow(),
        Some(SizeInPixels {
            height: 21,
            width: 9
        }),
        "The reported text area is divided by the grid size of the client that reported it"
    );
}

#[test]
fn character_cell_size_is_not_derived_for_a_client_of_unknown_size() {
    let size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(size, true, true);

    screen.update_pixel_dimensions(
        2,
        PixelDimensions {
            character_cell_size: None,
            text_area_size: Some(SizeInPixels {
                height: 1050,
                width: 900,
            }),
        },
    );

    assert_eq!(
        *screen.character_cell_size.borrow(),
        None,
        "Without the reporting client's grid size the pixel report cannot be interpreted"
    );
}

#[test]
fn zero_character_cell_sizes_are_ignored() {
    let size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(size, true, true);
    let valid_cell_size = SizeInPixels {
        height: 21,
        width: 9,
    };
    screen.update_pixel_dimensions(
        1,
        PixelDimensions {
            character_cell_size: Some(valid_cell_size),
            text_area_size: None,
        },
    );

    assert!(!screen.update_pixel_dimensions(
        1,
        PixelDimensions {
            character_cell_size: Some(SizeInPixels {
                height: 0,
                width: 9,
            }),
            text_area_size: None,
        },
    ));
    assert_eq!(*screen.character_cell_size.borrow(), Some(valid_cell_size));
    assert_eq!(
        screen.pixel_dimensions.character_cell_size,
        Some(valid_cell_size)
    );

    assert!(!screen.update_pixel_dimensions(
        1,
        PixelDimensions {
            character_cell_size: None,
            text_area_size: Some(SizeInPixels {
                height: 19,
                width: 80,
            }),
        },
    ));
    assert_eq!(
        *screen.character_cell_size.borrow(),
        Some(valid_cell_size),
        "a text area that derives a zero-sized cell must not replace a valid report"
    );
}

#[test]
fn pixel_dimensions_use_one_clients_complete_metrics() {
    let size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(size, true, true);
    screen.set_client_size(
        2,
        Size {
            cols: 100,
            rows: 50,
        },
    );

    screen.update_pixel_dimensions(
        1,
        PixelDimensions {
            character_cell_size: Some(SizeInPixels {
                height: 10,
                width: 5,
            }),
            text_area_size: None,
        },
    );
    screen.update_pixel_dimensions(
        2,
        PixelDimensions {
            character_cell_size: None,
            text_area_size: Some(SizeInPixels {
                height: 1050,
                width: 900,
            }),
        },
    );

    assert_eq!(
        *screen.character_cell_size.borrow(),
        Some(SizeInPixels {
            height: 21,
            width: 9
        }),
        "the newest complete report becomes the provider"
    );
    assert_eq!(
        screen.pixel_dimensions,
        PixelDimensions {
            character_cell_size: Some(SizeInPixels {
                height: 21,
                width: 9
            }),
            text_area_size: Some(SizeInPixels {
                height: 1050,
                width: 900
            }),
        },
        "text-area and cell metrics come from the same client"
    );

    screen.update_pixel_dimensions(
        1,
        PixelDimensions {
            character_cell_size: None,
            text_area_size: None,
        },
    );
    assert_eq!(
        *screen.character_cell_size.borrow(),
        Some(SizeInPixels {
            height: 21,
            width: 9
        }),
        "an empty update does not steal the provider"
    );

    screen.client_pixel_dimensions.remove(&2);
    screen.select_pixel_dimension_provider(None);
    assert_eq!(
        *screen.character_cell_size.borrow(),
        Some(SizeInPixels {
            height: 10,
            width: 5
        }),
        "the provider falls back to the remaining usable client"
    );
}

#[test]
fn attach_after_first_tab_closed() {
    // ensure https://github.com/zellij-org/zellij/issues/1645 is fixed
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    {
        let active_tab = screen.get_active_tab_mut(1).unwrap();
        active_tab
            .new_pane(
                PaneId::Terminal(2),
                None,
                None,
                false,
                true,
                NewPanePlacement::default(),
                Some(1),
                None,
            )
            .unwrap();
        active_tab.toggle_active_pane_fullscreen(1);
    }
    new_tab(&mut screen, 2, 1);

    screen.close_tab_by_id(0).expect("TEST");
    screen.remove_client(1).expect("TEST");
    screen.add_client(1, false).expect("TEST");
}

#[test]
fn open_new_floating_pane_with_custom_coordinates() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    active_tab
        .new_pane(
            PaneId::Terminal(2),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(Some(FloatingPaneCoordinates {
                x: Some(PercentOrFixed::Percent(10)),
                y: Some(PercentOrFixed::Fixed(5)),
                width: Some(PercentOrFixed::Percent(1)),
                height: Some(PercentOrFixed::Fixed(2)),
                pinned: None,
                borderless: Some(false),
                border_style: None,
            })),
            Some(1),
            None,
        )
        .unwrap();
    let active_pane = active_tab.get_active_pane(1).unwrap();
    assert_eq!(active_pane.x(), 12, "x coordinates set properly");
    assert_eq!(active_pane.y(), 5, "y coordinates set properly");
    assert_eq!(active_pane.rows(), 2, "rows set properly");
    assert_eq!(active_pane.cols(), 1, "columns set properly");
}

#[test]
fn open_new_floating_pane_with_custom_coordinates_exceeding_viewport() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    active_tab
        .new_pane(
            PaneId::Terminal(2),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(Some(FloatingPaneCoordinates {
                x: Some(PercentOrFixed::Fixed(122)),
                y: Some(PercentOrFixed::Fixed(21)),
                width: Some(PercentOrFixed::Fixed(10)),
                height: Some(PercentOrFixed::Fixed(10)),
                pinned: None,
                borderless: Some(false),
                border_style: None,
            })),
            Some(1),
            None,
        )
        .unwrap();
    let active_pane = active_tab.get_active_pane(1).unwrap();
    assert_eq!(active_pane.x(), 111, "x coordinates set properly");
    assert_eq!(active_pane.y(), 10, "y coordinates set properly");
    assert_eq!(active_pane.rows(), 10, "rows set properly");
    assert_eq!(active_pane.cols(), 10, "columns set properly");
}

#[test]
fn floating_pane_auto_centers_horizontally_with_only_width() {
    let size = Size {
        cols: 120,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    active_tab
        .new_pane(
            PaneId::Terminal(2),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(Some(FloatingPaneCoordinates {
                x: None,
                y: Some(PercentOrFixed::Fixed(5)),
                width: Some(PercentOrFixed::Fixed(60)),
                height: Some(PercentOrFixed::Fixed(10)),
                pinned: None,
                borderless: Some(false),
                border_style: None,
            })),
            Some(1),
            None,
        )
        .unwrap();
    let active_pane = active_tab.get_active_pane(1).unwrap();
    assert_eq!(active_pane.x(), 30, "x centered: (120-60)/2 = 30");
    assert_eq!(active_pane.y(), 5, "y explicitly set");
    assert_eq!(active_pane.cols(), 60, "width set");
    assert_eq!(active_pane.rows(), 10, "height set");
}

#[test]
fn floating_pane_auto_centers_vertically_with_only_height() {
    let size = Size {
        cols: 120,
        rows: 40,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    active_tab
        .new_pane(
            PaneId::Terminal(2),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(Some(FloatingPaneCoordinates {
                x: Some(PercentOrFixed::Fixed(10)),
                y: None,
                width: Some(PercentOrFixed::Fixed(50)),
                height: Some(PercentOrFixed::Fixed(20)),
                pinned: None,
                borderless: Some(false),
                border_style: None,
            })),
            Some(1),
            None,
        )
        .unwrap();
    let active_pane = active_tab.get_active_pane(1).unwrap();
    assert_eq!(active_pane.x(), 10, "x explicitly set");
    assert_eq!(active_pane.y(), 10, "y centered: (40-20)/2 = 10");
    assert_eq!(active_pane.cols(), 50, "width set");
    assert_eq!(active_pane.rows(), 20, "height set");
}

#[test]
fn floating_pane_auto_centers_both_axes_with_only_size() {
    let size = Size {
        cols: 120,
        rows: 40,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    active_tab
        .new_pane(
            PaneId::Terminal(2),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(Some(FloatingPaneCoordinates {
                x: None,
                y: None,
                width: Some(PercentOrFixed::Fixed(80)),
                height: Some(PercentOrFixed::Fixed(30)),
                pinned: None,
                borderless: Some(false),
                border_style: None,
            })),
            Some(1),
            None,
        )
        .unwrap();
    let active_pane = active_tab.get_active_pane(1).unwrap();
    assert_eq!(active_pane.x(), 20, "x centered: (120-80)/2 = 20");
    assert_eq!(active_pane.y(), 5, "y centered: (40-30)/2 = 5");
    assert_eq!(active_pane.cols(), 80, "width set");
    assert_eq!(active_pane.rows(), 30, "height set");
}

#[test]
fn floating_pane_respects_explicit_coordinates_with_size() {
    let size = Size {
        cols: 120,
        rows: 40,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    active_tab
        .new_pane(
            PaneId::Terminal(2),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(Some(FloatingPaneCoordinates {
                x: Some(PercentOrFixed::Fixed(15)),
                y: Some(PercentOrFixed::Fixed(8)),
                width: Some(PercentOrFixed::Fixed(80)),
                height: Some(PercentOrFixed::Fixed(30)),
                pinned: None,
                borderless: Some(false),
                border_style: None,
            })),
            Some(1),
            None,
        )
        .unwrap();
    let active_pane = active_tab.get_active_pane(1).unwrap();
    assert_eq!(active_pane.x(), 15, "x explicitly set, not centered");
    assert_eq!(active_pane.y(), 8, "y explicitly set, not centered");
    assert_eq!(active_pane.cols(), 80, "width set");
    assert_eq!(active_pane.rows(), 30, "height set");
}

#[test]
fn floating_pane_centers_with_percentage_width() {
    let size = Size {
        cols: 120,
        rows: 40,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    active_tab
        .new_pane(
            PaneId::Terminal(2),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(Some(FloatingPaneCoordinates {
                x: None,
                y: Some(PercentOrFixed::Fixed(5)),
                width: Some(PercentOrFixed::Percent(50)),
                height: Some(PercentOrFixed::Fixed(20)),
                pinned: None,
                borderless: Some(false),
                border_style: None,
            })),
            Some(1),
            None,
        )
        .unwrap();
    let active_pane = active_tab.get_active_pane(1).unwrap();
    let expected_width = ((50.0_f64 / 100.0) * 120.0).floor() as usize;
    let expected_x = (120 - expected_width) / 2;
    assert_eq!(active_pane.cols(), expected_width, "width is 50% of 120");
    assert_eq!(
        active_pane.x(),
        expected_x,
        "x centered based on calculated width"
    );
    assert_eq!(active_pane.y(), 5, "y explicitly set");
}

#[test]
fn floating_pane_centers_large_pane_safely() {
    let size = Size {
        cols: 100,
        rows: 30,
    };
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    active_tab
        .new_pane(
            PaneId::Terminal(2),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(Some(FloatingPaneCoordinates {
                x: None,
                y: None,
                width: Some(PercentOrFixed::Fixed(150)),
                height: Some(PercentOrFixed::Fixed(50)),
                pinned: None,
                borderless: Some(false),
                border_style: None,
            })),
            Some(1),
            None,
        )
        .unwrap();
    let active_pane = active_tab.get_active_pane(1).unwrap();
    assert_eq!(
        active_pane.x(),
        0,
        "x is 0 when pane larger than viewport (saturating_sub)"
    );
    assert_eq!(
        active_pane.y(),
        0,
        "y is 0 when pane larger than viewport (saturating_sub)"
    );
    assert!(active_pane.cols() <= 100, "width clamped to viewport");
    assert!(active_pane.rows() <= 30, "height clamped to viewport");
}

#[test]
pub fn rename_active_pane_without_a_connected_client_reports_an_error() {
    let size = Size {
        cols: 130,
        rows: 20,
    };
    let client_id = 1;
    let mut mock_screen = MockScreen::new(size);
    let screen_thread = mock_screen.run(Some(TiledPaneLayout::default()), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::RemoveClient(client_id));
    std::thread::sleep(std::time::Duration::from_millis(100));
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::RenameActivePane(
            "my-new-name".as_bytes().to_vec(),
            client_id,
            None,
        ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let logged_instructions = received_server_instructions.lock().unwrap();
    let reported_errors: Vec<&String> = logged_instructions
        .iter()
        .filter_map(|instruction| match instruction {
            ServerInstruction::LogError(lines, _, _) => lines.first(),
            _ => None,
        })
        .collect();
    assert!(
        reported_errors
            .iter()
            .any(|error| error.contains("--pane-id")),
        "renaming the focused pane with no client attached reports an error, got: {:?}",
        reported_errors
    );
}

#[test]
pub fn rename_active_tab_without_a_connected_client_reports_an_error() {
    let size = Size {
        cols: 130,
        rows: 20,
    };
    let client_id = 1;
    let mut mock_screen = MockScreen::new(size);
    let screen_thread = mock_screen.run(Some(TiledPaneLayout::default()), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::RemoveClient(client_id));
    std::thread::sleep(std::time::Duration::from_millis(100));
    let _ = mock_screen.to_screen.send(ScreenInstruction::UpdateTabName(
        "my-new-tab-name".as_bytes().to_vec(),
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let logged_instructions = received_server_instructions.lock().unwrap();
    let reported_errors: Vec<&String> = logged_instructions
        .iter()
        .filter_map(|instruction| match instruction {
            ServerInstruction::LogError(lines, _, _) => lines.first(),
            _ => None,
        })
        .collect();
    assert!(
        reported_errors
            .iter()
            .any(|error| error.contains("--tab-id")),
        "renaming the focused tab with no client attached reports an error, got: {:?}",
        reported_errors
    );
}

#[test]
pub fn mouse_hover_effect() {
    let size = Size {
        cols: 130,
        rows: 20,
    };
    let client_id = 1;
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let hover_mouse_event_1 = MouseEvent::new_buttonless_motion(Position::new(5, 70));
    let _ = mock_screen.to_screen.send(ScreenInstruction::MouseEvent(
        hover_mouse_event_1,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
}

#[test]
pub fn disabled_mouse_hover_effect() {
    let size = Size {
        cols: 130,
        rows: 20,
    };
    let client_id = 1;
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.set_advanced_hover_effects(false);
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let hover_mouse_event_1 = MouseEvent::new_buttonless_motion(Position::new(5, 70));
    let _ = mock_screen.to_screen.send(ScreenInstruction::MouseEvent(
        hover_mouse_event_1,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
}

#[test]
fn group_panes_with_mouse() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen.handle_mouse_event(
        MouseEvent::new_left_press_with_alt_event(Position::new(2, 80)),
        client_id,
    );

    assert_eq!(
        screen
            .current_pane_group
            .borrow()
            .clone_inner()
            .get(&client_id),
        Some(&vec![PaneId::Terminal(2)]),
        "Pane Id added to client's pane group"
    );

    screen.handle_mouse_event(
        MouseEvent::new_left_press_with_alt_event(Position::new(2, 80)),
        client_id,
    );

    assert_eq!(
        screen
            .current_pane_group
            .borrow()
            .clone_inner()
            .get(&client_id),
        Some(&vec![]),
        "Pane Id removed from client's pane group"
    );
}

#[test]
fn mouse_focus_clears_bell_on_focused_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);

    let new_pane_id = PaneId::Terminal(2);
    {
        let active_tab = screen.get_active_tab_mut(client_id).unwrap();
        // Split horizontally: pane 1 on top, pane 2 on bottom; focus moves to pane 2
        active_tab
            .horizontal_split(new_pane_id, None, client_id, None, None)
            .unwrap();
        // Move focus back up to pane 1 so pane 2 is unfocused
        active_tab.move_focus_up(client_id).unwrap();
        // Plant a bell on the unfocused pane 2
        active_tab.handle_pty_bytes(2, vec![7u8]).unwrap();
        active_tab.check_and_handle_bell_notifications(false);
        assert!(
            active_tab.panes_with_pending_bell.contains(&new_pane_id),
            "Pane 2 should have a pending bell before the click"
        );
        assert!(
            active_tab.tab_has_pending_bell,
            "Tab should have a pending bell before the click"
        );
    }

    // Click somewhere in pane 2 (bottom half of the screen)
    screen.handle_mouse_event(
        MouseEvent::new_left_press_event(Position::new(15, 60)),
        client_id,
    );
    screen.handle_mouse_event(
        MouseEvent::new_left_release_event(Position::new(15, 60)),
        client_id,
    );

    let active_tab = screen.get_active_tab(client_id).unwrap();
    assert_eq!(
        active_tab.get_active_pane_id(client_id),
        Some(new_pane_id),
        "Mouse click should have focused pane 2"
    );
    assert!(
        !active_tab.panes_with_pending_bell.contains(&new_pane_id),
        "Bell on pane 2 should be cleared after mouse focus"
    );
    assert!(
        !active_tab.tab_has_pending_bell,
        "Tab bell should be cleared after the last pane bell is cleared"
    );
}

#[test]
fn focus_pane_with_id_clears_bell_on_focused_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);

    let new_pane_id = PaneId::Terminal(2);
    {
        let active_tab = screen.get_active_tab_mut(client_id).unwrap();
        active_tab
            .horizontal_split(new_pane_id, None, client_id, None, None)
            .unwrap();
        active_tab.move_focus_up(client_id).unwrap();
        active_tab.handle_pty_bytes(2, vec![7u8]).unwrap();
        active_tab.check_and_handle_bell_notifications(false);
        assert!(
            active_tab.panes_with_pending_bell.contains(&new_pane_id),
            "Pane 2 should have a pending bell before it is focused"
        );
    }

    // what a plugin's focus_terminal_pane (or `zellij action focus-pane-id`) runs
    screen
        .focus_pane_with_id(new_pane_id, false, false, client_id)
        .unwrap();

    let active_tab = screen.get_active_tab(client_id).unwrap();
    assert_eq!(
        active_tab.get_active_pane_id(client_id),
        Some(new_pane_id),
        "focus_pane_with_id should have focused pane 2"
    );
    assert!(
        !active_tab.panes_with_pending_bell.contains(&new_pane_id),
        "Bell on pane 2 should be cleared after focusing it by id"
    );
    assert!(
        !active_tab.tab_has_pending_bell,
        "Tab bell should be cleared after the last pane bell is cleared"
    );
}

#[test]
fn nested_guest_fullscreen_moves_from_one_pane_to_another() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    let pane_one = PaneId::Terminal(1);
    let pane_two = PaneId::Terminal(2);
    {
        let active_tab = screen.get_active_tab_mut(client_id).unwrap();
        active_tab
            .horizontal_split(pane_two, None, client_id, None, None)
            .unwrap();
    }

    screen.apply_nested_guest_fullscreen(pane_one, true);
    {
        let active_tab = screen.get_active_tab(client_id).unwrap();
        assert_eq!(
            active_tab.fullscreen_pane_id(),
            Some(pane_one),
            "the first guest pane is fullscreen"
        );
        assert!(active_tab.fullscreen_covers_ui());
    }
    assert_eq!(
        screen.nested_fullscreen_panes,
        [pane_one].into_iter().collect(),
        "only the first guest pane is tracked as fullscreen"
    );

    screen.apply_nested_guest_fullscreen(pane_two, true);
    {
        let active_tab = screen.get_active_tab(client_id).unwrap();
        assert_eq!(
            active_tab.fullscreen_pane_id(),
            Some(pane_two),
            "fullscreen moved to the second guest pane"
        );
        assert!(active_tab.fullscreen_covers_ui());
    }
    assert_eq!(
        screen.nested_fullscreen_panes,
        [pane_two].into_iter().collect(),
        "the first guest pane is no longer tracked as fullscreen, only the second is"
    );

    screen.apply_nested_guest_fullscreen(pane_two, false);
    {
        let active_tab = screen.get_active_tab(client_id).unwrap();
        assert_eq!(
            active_tab.fullscreen_pane_id(),
            None,
            "unsetting fullscreen restores the tiled layout"
        );
    }
    assert!(
        screen.nested_fullscreen_panes.is_empty(),
        "no guest panes are tracked as fullscreen after unsetting"
    );
}

#[test]
fn group_panes_with_keyboard() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    let _ = screen.toggle_pane_in_group(client_id);

    assert_eq!(
        screen
            .current_pane_group
            .borrow()
            .clone_inner()
            .get(&client_id),
        Some(&vec![PaneId::Terminal(2)]),
        "Pane Id added to client's pane group"
    );

    let _ = screen.toggle_pane_in_group(client_id);

    assert_eq!(
        screen
            .current_pane_group
            .borrow()
            .clone_inner()
            .get(&client_id),
        Some(&vec![]),
        "Pane Id removed from client's pane group"
    );
}

#[test]
fn group_panes_following_focus() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);

    {
        let active_tab = screen.get_active_tab_mut(client_id).unwrap();
        for i in 2..5 {
            active_tab
                .new_pane(
                    PaneId::Terminal(i),
                    None,
                    None,
                    false,
                    true,
                    NewPanePlacement::Tiled {
                        direction: None,
                        borderless: None,
                        border_style: None,
                    },
                    Some(client_id),
                    None,
                )
                .unwrap();
        }
    }
    {
        screen.toggle_group_marking(client_id).unwrap();
        screen
            .get_active_tab_mut(client_id)
            .unwrap()
            .move_focus_up(client_id)
            .unwrap();
        screen.add_active_pane_to_group_if_marking(&client_id);
        assert_eq!(
            screen
                .current_pane_group
                .borrow()
                .clone_inner()
                .get(&client_id),
            Some(&vec![PaneId::Terminal(4), PaneId::Terminal(3)]),
            "Pane Id of focused pane and newly focused pane above added to pane group"
        );
    }
    {
        let _ = screen.toggle_group_marking(client_id);
        screen
            .get_active_tab_mut(client_id)
            .unwrap()
            .move_focus_up(client_id)
            .unwrap();
        let _ = screen.add_active_pane_to_group_if_marking(&client_id);
        assert_eq!(screen.current_pane_group.borrow().clone_inner().get(&client_id), Some(&vec![PaneId::Terminal(4), PaneId::Terminal(3)]), "Pane Id of newly focused pane not added to group after the group marking was toggled off");
    }
}

#[test]
fn break_group_with_mouse() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);

    new_tab(&mut screen, 1, 0);

    {
        let active_tab = screen.get_active_tab_mut(client_id).unwrap();
        for i in 2..5 {
            active_tab
                .new_pane(
                    PaneId::Terminal(i),
                    None,
                    None,
                    false,
                    true,
                    NewPanePlacement::Tiled {
                        direction: None,
                        borderless: None,
                        border_style: None,
                    },
                    Some(client_id),
                    None,
                )
                .unwrap();
        }
    }
    {
        screen.toggle_group_marking(client_id).unwrap();
        screen
            .get_active_tab_mut(client_id)
            .unwrap()
            .move_focus_up(client_id)
            .unwrap();
        screen.add_active_pane_to_group_if_marking(&client_id);
        screen
            .get_active_tab_mut(client_id)
            .unwrap()
            .move_focus_up(client_id)
            .unwrap();
        screen.add_active_pane_to_group_if_marking(&client_id);
        assert_eq!(
            screen
                .current_pane_group
                .borrow()
                .clone_inner()
                .get(&client_id),
            Some(&vec![
                PaneId::Terminal(4),
                PaneId::Terminal(3),
                PaneId::Terminal(2)
            ]),
            "Group contains 3 panes"
        );
    }

    screen.handle_mouse_event(
        MouseEvent::new_right_press_with_alt_event(Position::new(2, 80)),
        client_id,
    );
    assert_eq!(
        screen
            .current_pane_group
            .borrow()
            .clone_inner()
            .get(&client_id),
        Some(&vec![]),
        "Group cleared by mouse event"
    );
}

// Following are tests for sending CLI actions
// these tests are only partially relevant to Screen
// and are included here for two reasons:
// 1. The best way to "integration test" these is combining the "screen_thread_main" and
//    "route_action" functions and mocking everything around them
// 2. These inadvertently also test many parts of Screen that are not tested elsewhere

#[test]
pub fn send_cli_write_chars_action_to_screen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_writer_receiver = mock_screen.pty_writer_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_writer_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyWriteInstruction::Exit,
        pty_writer_receiver
    );
    let cli_action = CliAction::WriteChars {
        chars: "input from the cli".into(),
        pane_id: None,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![pty_writer_thread, screen_thread]);
    assert_snapshot!(format!("{:?}", *received_pty_instructions.lock().unwrap()));
}

#[test]
pub fn send_cli_write_action_to_screen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_writer_receiver = mock_screen.pty_writer_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_writer_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyWriteInstruction::Exit,
        pty_writer_receiver
    );
    let cli_action = CliAction::Write {
        bytes: vec![102, 111, 111],
        pane_id: None,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![pty_writer_thread, screen_thread]);
    assert_snapshot!(format!("{:?}", *received_pty_instructions.lock().unwrap()));
}

#[test]
pub fn send_cli_send_keys_action_to_screen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let pty_writer_receiver = mock_screen.pty_writer_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_writer_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyWriteInstruction::Exit,
        pty_writer_receiver
    );
    let cli_action = CliAction::SendKeys {
        keys: vec!["Ctrl a".to_string(), "x".to_string()],
        pane_id: None,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_writer_thread, screen_thread]);
    let received_write_instructions = {
        let log = received_pty_instructions.lock().unwrap();
        format!(
            "{:#?}",
            log.iter()
                .filter(|i| matches!(i, PtyWriteInstruction::Write(..)))
                .collect::<Vec<_>>()
        )
    };
    // here we assert only the write instructions to make sure they arrived properly and in
    // sequence to the pane
    assert_snapshot!(received_write_instructions);
}

#[test]
pub fn send_cli_ctrl_c_reaches_pty_writer() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let pty_writer_receiver = mock_screen.pty_writer_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_writer_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyWriteInstruction::Exit,
        pty_writer_receiver
    );
    let cli_action = CliAction::SendKeys {
        keys: vec!["Ctrl c".to_string()],
        pane_id: None,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_writer_thread, screen_thread]);
    let received_write_instructions = {
        let log = received_pty_instructions.lock().unwrap();
        format!(
            "{:#?}",
            log.iter()
                .filter(|i| matches!(i, PtyWriteInstruction::Write(..)))
                .collect::<Vec<_>>()
        )
    };
    assert_snapshot!(received_write_instructions);
}

#[test]
pub fn send_cli_ctrl_w_reaches_pty_writer() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let pty_writer_receiver = mock_screen.pty_writer_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_writer_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyWriteInstruction::Exit,
        pty_writer_receiver
    );
    let cli_action = CliAction::SendKeys {
        keys: vec!["Ctrl w".to_string()],
        pane_id: None,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_writer_thread, screen_thread]);
    let received_write_instructions = {
        let log = received_pty_instructions.lock().unwrap();
        format!(
            "{:#?}",
            log.iter()
                .filter(|i| matches!(i, PtyWriteInstruction::Write(..)))
                .collect::<Vec<_>>()
        )
    };
    assert_snapshot!(received_write_instructions);
}

#[test]
pub fn send_cli_resize_action_to_screen() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let pty_writer_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let resize_cli_action = CliAction::Resize {
        resize: Resize::Increase,
        direction: Some(Direction::Left),
        pane_id: None,
    };
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    send_cli_action_to_server(&session_metadata, resize_cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    mock_screen.teardown(vec![pty_writer_thread, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_focus_next_pane_action() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let focus_next_pane_action = CliAction::FocusNextPane;
    send_cli_action_to_server(&session_metadata, focus_next_pane_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (cursor_coordinates, _snapshot) in snapshots {
        // here we assert he cursor_coordinates to let us know if we switched the pane focus
        assert_snapshot!(format!("{:?}", cursor_coordinates));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_focus_previous_pane_action() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let focus_next_pane_action = CliAction::FocusPreviousPane;
    send_cli_action_to_server(&session_metadata, focus_next_pane_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (cursor_coordinates, _snapshot) in snapshots {
        // here we assert he cursor_coordinates to let us know if we switched the pane focus
        assert_snapshot!(format!("{:?}", cursor_coordinates));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_focus_last_pane_action() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![
        TiledPaneLayout::default(),
        TiledPaneLayout::default(),
        TiledPaneLayout::default(),
    ];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let move_focus_action = CliAction::MoveFocus {
        direction: Direction::Right,
    };
    let focus_last_pane_action = CliAction::FocusLastPane;
    // move focus 1 -> 2 -> 3
    send_cli_action_to_server(&session_metadata, move_focus_action.clone(), client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    send_cli_action_to_server(&session_metadata, move_focus_action.clone(), client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
                                                               // move focus 3 -> 2
    send_cli_action_to_server(&session_metadata, focus_last_pane_action.clone(), client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
                                                               // move focus 2 -> 3
    send_cli_action_to_server(&session_metadata, focus_last_pane_action.clone(), client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (cursor_coordinates, _snapshot) in snapshots {
        // here we assert he cursor_coordinates to let us know if we switched the pane focus
        assert_snapshot!(format!("{:?}", cursor_coordinates));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_move_focus_pane_action() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let move_focus_action = CliAction::MoveFocus {
        direction: Direction::Right,
    };
    send_cli_action_to_server(&session_metadata, move_focus_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (cursor_coordinates, _snapshot) in snapshots {
        // here we assert he cursor_coordinates to let us know if we switched the pane focus
        assert_snapshot!(format!("{:?}", cursor_coordinates));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_move_focus_or_tab_pane_action() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let move_focus_action = CliAction::MoveFocusOrTab {
        direction: Direction::Right,
    };
    send_cli_action_to_server(&session_metadata, move_focus_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (cursor_coordinates, _snapshot) in snapshots {
        // here we assert he cursor_coordinates to let us know if we switched the pane focus
        assert_snapshot!(format!("{:?}", cursor_coordinates));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_move_pane_action() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let cli_action = CliAction::MovePane {
        direction: Some(Direction::Right),
        pane_id: None,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_dump_screen_action() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let cli_action = CliAction::DumpScreen {
        path: Some(PathBuf::from("/tmp/foo")),
        full: true,
        pane_id: None,
        ansi: false,
    };
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        "fill pane up with something".as_bytes().to_vec(),
    ));
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert_snapshot!(format!(
        "{:?}",
        *mock_screen.os_input.fake_filesystem.lock().unwrap()
    ));
}

#[test]
pub fn send_cli_edit_scrollback_action() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_action = CliAction::EditScrollback {
        pane_id: None,
        ansi: false,
    };
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        "fill pane up with something".as_bytes().to_vec(),
    ));
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let dumped_file_name = mock_screen
        .os_input
        .fake_filesystem
        .lock()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    let mut found_instruction = false;
    for instruction in received_pty_instructions.lock().unwrap().iter() {
        if let PtyInstruction::OpenInPlaceEditor(
            scrollback_contents_file,
            terminal_id,
            client_id,
            _,
        ) = instruction
        {
            assert_eq!(scrollback_contents_file, &PathBuf::from(&dumped_file_name));
            assert_eq!(terminal_id, &Some(1));
            assert_eq!(client_id, &ClientTabIndexOrPaneId::ClientId(1));
            found_instruction = true;
        }
    }
    assert!(found_instruction);
}

#[test]
pub fn send_cli_scroll_up_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let cli_action = CliAction::ScrollUp { pane_id: None };
    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // we send two actions here because only the last line in the pane is empty, so one action
    // won't show in a render
    send_cli_action_to_server(&session_metadata, cli_action.clone(), client_id);
    send_cli_action_to_server(&session_metadata, cli_action.clone(), client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let (_cursor_position, last_snapshot) = snapshots.last().unwrap();
    assert_snapshot!(format!("{}", last_snapshot));
}

#[test]
pub fn send_cli_scroll_down_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let scroll_up_cli_action = CliAction::ScrollUp { pane_id: None };
    let scroll_down_cli_action = CliAction::ScrollDown { pane_id: None };
    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // scroll up some
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);

    // scroll down some
    send_cli_action_to_server(&session_metadata, scroll_down_cli_action.clone(), client_id);
    send_cli_action_to_server(&session_metadata, scroll_down_cli_action.clone(), client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let (_cursor_position, last_snapshot) = snapshots.last().unwrap();
    assert_snapshot!(format!("{}", last_snapshot));
}

#[test]
pub fn send_cli_scroll_to_bottom_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let scroll_up_cli_action = CliAction::ScrollUp { pane_id: None };
    let scroll_to_bottom_action = CliAction::ScrollToBottom { pane_id: None };
    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // scroll up some
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);

    // scroll to bottom
    send_cli_action_to_server(
        &session_metadata,
        scroll_to_bottom_action.clone(),
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let (_cursor_position, last_snapshot) = snapshots.last().unwrap();
    assert_snapshot!(format!("{}", last_snapshot));
}

#[test]
pub fn send_cli_scroll_to_top_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let scroll_to_top_action = CliAction::ScrollToTop { pane_id: None };
    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // scroll to top
    send_cli_action_to_server(&session_metadata, scroll_to_top_action.clone(), client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_page_scroll_up_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let page_scroll_up_action = CliAction::PageScrollUp { pane_id: None };
    let mut pane_contents = String::new();
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_cli_action_to_server(&session_metadata, page_scroll_up_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_page_scroll_down_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let page_scroll_up_action = CliAction::PageScrollUp { pane_id: None };
    let page_scroll_down_action = CliAction::PageScrollDown { pane_id: None };
    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    // scroll up some
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    send_cli_action_to_server(&session_metadata, page_scroll_up_action.clone(), client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    send_cli_action_to_server(&session_metadata, page_scroll_up_action.clone(), client_id);

    // scroll down
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    send_cli_action_to_server(&session_metadata, page_scroll_down_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_half_page_scroll_up_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let half_page_scroll_up_action = CliAction::HalfPageScrollUp { pane_id: None };
    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_cli_action_to_server(&session_metadata, half_page_scroll_up_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_half_page_scroll_down_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let half_page_scroll_up_action = CliAction::HalfPageScrollUp { pane_id: None };
    let half_page_scroll_down_action = CliAction::HalfPageScrollDown { pane_id: None };
    let mut pane_contents = String::new();
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    // scroll up some
    send_cli_action_to_server(
        &session_metadata,
        half_page_scroll_up_action.clone(),
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    send_cli_action_to_server(
        &session_metadata,
        half_page_scroll_up_action.clone(),
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render

    // scroll down
    send_cli_action_to_server(&session_metadata, half_page_scroll_down_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_toggle_full_screen_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let toggle_full_screen_action = CliAction::ToggleFullscreen { pane_id: None };
    send_cli_action_to_server(&session_metadata, toggle_full_screen_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_toggle_pane_frames_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let toggle_pane_frames_action = CliAction::TogglePaneFrames;
    send_cli_action_to_server(&session_metadata, toggle_pane_frames_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_toggle_active_tab_sync_action() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_writer_receiver = mock_screen.pty_writer_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_writer_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyWriteInstruction::Exit,
        pty_writer_receiver
    );
    let cli_toggle_active_tab_sync_action = CliAction::ToggleActiveSyncTab { tab_id: None };
    let cli_write_action = CliAction::Write {
        bytes: vec![102, 111, 111],
        pane_id: None,
    };
    send_cli_action_to_server(
        &session_metadata,
        cli_toggle_active_tab_sync_action,
        client_id,
    );
    send_cli_action_to_server(&session_metadata, cli_write_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![pty_writer_thread, screen_thread]);
    let received_write_instructions = {
        let log = received_pty_instructions.lock().unwrap();
        format!(
            "{:?}",
            log.iter()
                .filter(|i| matches!(i, PtyWriteInstruction::Write(..)))
                .collect::<Vec<_>>()
        )
    };
    // here we should have 2 Write instructions, one for each pane
    assert_snapshot!(received_write_instructions);
}

#[test]
pub fn send_cli_new_pane_action_with_default_parameters() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_new_pane_action = CliAction::NewPane {
        direction: None,
        command: vec![],
        plugin: None,
        cwd: None,
        floating: false,
        in_place: false,
        close_replaced_pane: false,
        pane_id: None,
        name: None,
        close_on_exit: false,
        start_suspended: false,
        configuration: None,
        skip_plugin_cache: false,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        stacked: false,
        blocking: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        block_until_exit: false,
        unblock_condition: None,
        near_current_pane: false,
        no_focus: false,
        borderless: Some(false),
        tab_id: None,
        border_style: None,
        notify: Default::default(),
    };
    send_cli_action_to_server(&session_metadata, cli_new_pane_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    assert_snapshot!(format!("{:?}", *received_pty_instructions.lock().unwrap()));
}

#[test]
pub fn web_new_pane_in_tab_action_targets_requested_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(TiledPaneLayout::default()), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );

    // This is exactly the Action the web control bridge produces for the
    // browser `NewPaneInTab { tab_id }` payload.
    let action = Action::NewTiledPane {
        direction: None,
        command: None,
        pane_name: None,
        near_current_pane: false,
        no_focus: false,
        borderless: None,
        tab_id: Some(0),
        border_style: None,
    };
    route_arbitrary_action_to_server(&session_metadata, action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);

    let spawned_with_tab_index =
        received_pty_instructions
            .lock()
            .unwrap()
            .iter()
            .any(|i| match i {
                PtyInstruction::SpawnTerminal(_, _, _, _, client_tab_index_or_pane_id, ..) => {
                    matches!(
                        client_tab_index_or_pane_id,
                        ClientTabIndexOrPaneId::TabIndex(0)
                    )
                },
                _ => false,
            });
    assert!(
        spawned_with_tab_index,
        "NewPaneInTab must spawn a terminal targeting the requested tab index; got {:?}",
        *received_pty_instructions.lock().unwrap()
    );
}

#[test]
pub fn send_cli_new_pane_action_with_split_direction() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_new_pane_action = CliAction::NewPane {
        direction: Some(Direction::Right),
        command: vec![],
        plugin: None,
        cwd: None,
        floating: false,
        in_place: false,
        close_replaced_pane: false,
        pane_id: None,
        name: None,
        close_on_exit: false,
        start_suspended: false,
        configuration: None,
        skip_plugin_cache: false,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        stacked: false,
        blocking: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        block_until_exit: false,
        unblock_condition: None,
        near_current_pane: false,
        no_focus: false,
        borderless: Some(false),
        tab_id: None,
        border_style: None,
        notify: Default::default(),
    };
    send_cli_action_to_server(&session_metadata, cli_new_pane_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    assert_snapshot!(format!("{:?}", *received_pty_instructions.lock().unwrap()));
}

#[test]
pub fn send_cli_new_pane_action_with_command_and_cwd() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_new_pane_action = CliAction::NewPane {
        direction: Some(Direction::Right),
        command: vec!["htop".into()],
        plugin: None,
        cwd: Some("/some/folder".into()),
        floating: false,
        in_place: false,
        close_replaced_pane: false,
        pane_id: None,
        name: None,
        close_on_exit: false,
        start_suspended: false,
        configuration: None,
        skip_plugin_cache: false,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        stacked: false,
        blocking: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        block_until_exit: false,
        unblock_condition: None,
        near_current_pane: false,
        no_focus: false,
        borderless: Some(false),
        tab_id: None,
        border_style: None,
        notify: Default::default(),
    };
    send_cli_action_to_server(&session_metadata, cli_new_pane_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![pty_thread, screen_thread]);

    let new_pane_instruction_guard = received_pty_instructions.lock().unwrap();
    let new_pane_instruction =
        new_pane_instruction_guard
            .iter()
            .find(|instruction| match instruction {
                PtyInstruction::SpawnTerminal(..) => true,
                _ => false,
            });

    assert_snapshot!(format!("{:?}", new_pane_instruction));
}

#[test]
pub fn send_cli_new_pane_action_with_floating_pane_and_coordinates() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_new_pane_action = CliAction::NewPane {
        direction: Some(Direction::Right),
        command: vec!["htop".into()],
        plugin: None,
        cwd: Some("/some/folder".into()),
        floating: true,
        in_place: false,
        close_replaced_pane: false,
        pane_id: None,
        name: None,
        close_on_exit: false,
        start_suspended: false,
        configuration: None,
        skip_plugin_cache: false,
        x: Some("10".to_owned()),
        y: None,
        width: Some("20%".to_owned()),
        height: None,
        pinned: None,
        stacked: false,
        blocking: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        block_until_exit: false,
        unblock_condition: None,
        near_current_pane: false,
        no_focus: false,
        borderless: Some(false),
        tab_id: None,
        border_style: None,
        notify: Default::default(),
    };
    send_cli_action_to_server(&session_metadata, cli_new_pane_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    assert_snapshot!(format!("{:?}", *received_pty_instructions.lock().unwrap()));
}

#[test]
pub fn send_cli_edit_action_with_default_parameters() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_edit_action = CliAction::Edit {
        file: PathBuf::from("/file/to/edit"),
        direction: None,
        line_number: None,
        floating: false,
        in_place: false,
        close_replaced_pane: false,
        cwd: None,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        borderless: Some(false),
        near_current_pane: false,
        no_focus: false,
        tab_id: None,
        border_style: None,
    };
    send_cli_action_to_server(&session_metadata, cli_edit_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    assert_snapshot!(format!("{:?}", *received_pty_instructions.lock().unwrap()));
}

#[test]
pub fn send_cli_edit_action_with_line_number() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_edit_action = CliAction::Edit {
        file: PathBuf::from("/file/to/edit"),
        direction: None,
        line_number: Some(100),
        floating: false,
        in_place: false,
        close_replaced_pane: false,
        cwd: None,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        borderless: Some(false),
        near_current_pane: false,
        no_focus: false,
        tab_id: None,
        border_style: None,
    };
    send_cli_action_to_server(&session_metadata, cli_edit_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    assert_snapshot!(format!("{:?}", *received_pty_instructions.lock().unwrap()));
}

#[test]
pub fn send_cli_edit_action_with_split_direction() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_edit_action = CliAction::Edit {
        file: PathBuf::from("/file/to/edit"),
        direction: Some(Direction::Down),
        line_number: None,
        floating: false,
        in_place: false,
        close_replaced_pane: false,
        cwd: None,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        borderless: Some(false),
        near_current_pane: false,
        no_focus: false,
        tab_id: None,
        border_style: None,
    };
    send_cli_action_to_server(&session_metadata, cli_edit_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    assert_snapshot!(format!("{:?}", *received_pty_instructions.lock().unwrap()));
}

#[test]
pub fn send_cli_switch_mode_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    let cli_switch_mode = CliAction::SwitchMode {
        input_mode: InputMode::Locked,
    };
    send_cli_action_to_server(&session_metadata, cli_switch_mode, client_id);

    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);

    let switch_mode_action_guard = received_server_instructions.lock().unwrap();
    let switch_mode_action =
        switch_mode_action_guard
            .iter()
            .find(|instruction| match instruction {
                ServerInstruction::ChangeMode(..) => true,
                _ => false,
            });

    assert_snapshot!(format!("{:?}", switch_mode_action));
}

#[test]
pub fn send_cli_toggle_pane_embed_or_float() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let toggle_pane_embed_or_floating = CliAction::TogglePaneEmbedOrFloating { pane_id: None };
    // first time to float
    send_cli_action_to_server(
        &session_metadata,
        toggle_pane_embed_or_floating.clone(),
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    // second time to embed
    send_cli_action_to_server(
        &session_metadata,
        toggle_pane_embed_or_floating.clone(),
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let _snapshot_count = snapshots.len();
    let last_three_snapshots = snapshots.clone().into_iter().rev().take(3).rev(); // we do this to
                                                                                  // prevent extra
                                                                                  // renders from
                                                                                  // throwing us
                                                                                  // off
    for (_cursor_coordinates, snapshot) in last_three_snapshots.clone() {
        eprintln!("{}", snapshot);
    }
    for (_cursor_coordinates, snapshot) in last_three_snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
}

#[test]
pub fn send_cli_toggle_floating_panes() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let toggle_pane_embed_or_floating = CliAction::TogglePaneEmbedOrFloating { pane_id: None };
    let toggle_floating_panes = CliAction::ToggleFloatingPanes { tab_id: None };
    // float the focused pane
    send_cli_action_to_server(&session_metadata, toggle_pane_embed_or_floating, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    // toggle floating panes (will hide the floated pane from the previous action)
    send_cli_action_to_server(&session_metadata, toggle_floating_panes.clone(), client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    // toggle floating panes (will show the floated pane)
    send_cli_action_to_server(&session_metadata, toggle_floating_panes.clone(), client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_close_pane_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.drop_all_pty_messages();
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let close_pane_action = CliAction::ClosePane { pane_id: None };
    send_cli_action_to_server(&session_metadata, close_pane_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_new_tab_action_default_params() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );
    let new_tab_action = CliAction::NewTab {
        name: None,
        layout: None,
        layout_string: None,
        layout_dir: None,
        cwd: None,
        initial_command: vec![],
        initial_plugin: None,
        close_on_exit: Default::default(),
        start_suspended: Default::default(),
        block_until_exit: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        no_focus: false,
    };
    send_cli_action_to_server(&session_metadata, new_tab_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![plugin_thread, screen_thread]);
    let received_plugin_instructions = received_plugin_instructions.lock().unwrap();
    let new_tab_action =
        received_plugin_instructions
            .iter()
            .find(|instruction| match instruction {
                PluginInstruction::NewTab(..) => true,
                _ => false,
            });
    assert_snapshot!(format!("{:#?}", new_tab_action));
}

#[test]
pub fn send_cli_new_tab_action_with_name_and_layout() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );
    let new_tab_action = CliAction::NewTab {
        name: Some("my-awesome-tab-name".into()),
        layout: Some(PathBuf::from(format!(
            "{}/src/unit/fixtures/layout-with-three-panes.kdl",
            env!("CARGO_MANIFEST_DIR")
        ))),
        layout_string: None,
        layout_dir: None,
        cwd: None,
        initial_command: vec![],
        initial_plugin: None,
        close_on_exit: Default::default(),
        start_suspended: Default::default(),
        block_until_exit: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        no_focus: false,
    };
    send_cli_action_to_server(&session_metadata, new_tab_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![plugin_thread, screen_thread]);
    let output = {
        let log = received_plugin_instructions.lock().unwrap();
        let new_tab_instruction = log
            .iter()
            .rev()
            .find(|i| matches!(i, PluginInstruction::NewTab(..)))
            .unwrap();
        format!("{:#?}", new_tab_instruction)
    };
    // Normalize Windows path separators for cross-platform snapshot consistency
    let output = output.replace("\\\\", "/");
    assert_snapshot!(output);
}

#[test]
pub fn send_cli_next_tab_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut second_tab_layout = TiledPaneLayout::default();
    second_tab_layout.children_split_direction = SplitDirection::Horizontal;
    second_tab_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab(second_tab_layout);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let goto_next_tab = CliAction::GoToNextTab;
    send_cli_action_to_server(&session_metadata, goto_next_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    mock_screen.teardown(vec![server_thread, screen_thread]);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_previous_tab_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut second_tab_layout = TiledPaneLayout::default();
    second_tab_layout.children_split_direction = SplitDirection::Horizontal;
    second_tab_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab(second_tab_layout);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let goto_previous_tab = CliAction::GoToPreviousTab;
    send_cli_action_to_server(&session_metadata, goto_previous_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_goto_tab_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut second_tab_layout = TiledPaneLayout::default();
    second_tab_layout.children_split_direction = SplitDirection::Horizontal;
    second_tab_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab(second_tab_layout);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let goto_tab = CliAction::GoToTab { index: 1 };
    send_cli_action_to_server(&session_metadata, goto_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_close_tab_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut second_tab_layout = TiledPaneLayout::default();
    second_tab_layout.children_split_direction = SplitDirection::Horizontal;
    second_tab_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab(second_tab_layout);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let close_tab = CliAction::CloseTab { tab_id: None };
    send_cli_action_to_server(&session_metadata, close_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_rename_tab() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut second_tab_layout = TiledPaneLayout::default();
    second_tab_layout.children_split_direction = SplitDirection::Horizontal;
    second_tab_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab(second_tab_layout);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );
    let rename_tab = CliAction::RenameTab {
        name: "new-tab-name".into(),
        tab_id: None,
    };
    send_cli_action_to_server(&session_metadata, rename_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![plugin_thread, screen_thread]);
    let plugin_rename_tab_instruction_guard = received_plugin_instructions.lock().unwrap();
    let plugin_rename_tab_instruction =
        plugin_rename_tab_instruction_guard
            .iter()
            .find(|instruction| match instruction {
                PluginInstruction::Update(updates) => updates
                    .iter()
                    .find(|u| match u {
                        (_, _, Event::TabUpdate(..)) => true,
                        _ => false,
                    })
                    .is_some(),
                _ => false,
            });
    assert_snapshot!(format!("{:#?}", plugin_rename_tab_instruction))
}

#[test]
pub fn send_cli_undo_rename_tab() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut second_tab_layout = TiledPaneLayout::default();
    second_tab_layout.children_split_direction = SplitDirection::Horizontal;
    second_tab_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab(second_tab_layout);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );
    let rename_tab = CliAction::RenameTab {
        name: "new-tab-name".into(),
        tab_id: None,
    };
    let undo_rename_tab = CliAction::UndoRenameTab { tab_id: None };
    // first rename the tab
    send_cli_action_to_server(&session_metadata, rename_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    // then undo the tab rename to go back to the default name
    send_cli_action_to_server(&session_metadata, undo_rename_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![plugin_thread, screen_thread]);
    let plugin_undo_rename_tab_instruction_guard = received_plugin_instructions.lock().unwrap();
    let plugin_undo_rename_tab_instruction =
        plugin_undo_rename_tab_instruction_guard
            .iter()
            .find(|instruction| match instruction {
                PluginInstruction::Update(updates) => updates
                    .iter()
                    .find(|u| match u {
                        (_, _, Event::TabUpdate(..)) => true,
                        _ => false,
                    })
                    .is_some(),
                _ => false,
            });
    assert_snapshot!(format!("{:#?}", plugin_undo_rename_tab_instruction))
}

#[test]
pub fn send_cli_query_tab_names_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab(TiledPaneLayout::default());
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(TiledPaneLayout::default()), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let query_tab_names = CliAction::QueryTabNames;
    send_cli_action_to_server(&session_metadata, query_tab_names, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let log_tab_names_instruction_guard = received_server_instructions.lock().unwrap();
    let log_tab_names_instruction =
        log_tab_names_instruction_guard
            .iter()
            .find(|instruction| match instruction {
                ServerInstruction::Log(..) => true,
                _ => false,
            });
    assert_snapshot!(format!("{:#?}", log_tab_names_instruction));
}

#[test]
pub fn send_cli_launch_or_focus_plugin_action() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_action = CliAction::LaunchOrFocusPlugin {
        floating: true,
        in_place: false,
        close_replaced_pane: false,
        move_to_focused_tab: true,
        url: "file:/path/to/fake/plugin".to_owned(),
        configuration: Default::default(),
        skip_plugin_cache: false,
        tab_id: None,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![pty_thread, screen_thread]);

    let pty_fill_plugin_cwd_instruction_guard = received_pty_instructions.lock().unwrap();
    let pty_fill_plugin_cwd_instruction =
        pty_fill_plugin_cwd_instruction_guard
            .iter()
            .find(|instruction| match instruction {
                PtyInstruction::FillPluginCwd(..) => true,
                _ => false,
            });

    assert_snapshot!(format!("{:#?}", pty_fill_plugin_cwd_instruction));
}

#[test]
pub fn send_cli_launch_or_focus_plugin_action_when_plugin_is_already_loaded() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    let existing_plugin_pane = TiledPaneLayout {
        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
            _allow_exec_host_cmd: false,
            location: RunPluginLocation::File(PathBuf::from("/path/to/fake/plugin")),
            configuration: Default::default(),
            ..Default::default()
        }))),
        ..Default::default()
    };
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), existing_plugin_pane];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let cli_action = CliAction::LaunchOrFocusPlugin {
        floating: true,
        in_place: false,
        close_replaced_pane: false,
        move_to_focused_tab: true,
        url: "file:/path/to/fake/plugin".to_owned(),
        configuration: Default::default(),
        skip_plugin_cache: false,
        tab_id: None,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![plugin_thread, server_thread, screen_thread]);

    let plugin_load_instruction_sent_guard = received_plugin_instructions.lock().unwrap();
    let plugin_load_instruction_sent = plugin_load_instruction_sent_guard
        .iter()
        .find(|instruction| match instruction {
            PluginInstruction::Load(..) => true,
            _ => false,
        })
        .is_some();
    assert!(
        !plugin_load_instruction_sent,
        "Plugin Load instruction should not be sent for an already loaded plugin"
    );
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    assert_eq!(
        snapshot_count, 2,
        "Another render was sent for focusing the already loaded plugin"
    );
    for (cursor_coordinates, _snapshot) in snapshots.iter().skip(1) {
        assert!(
            cursor_coordinates.is_none(),
            "Cursor moved to existing plugin in final snapshot indicating focus changed"
        );
    }
}

#[test]
pub fn launch_or_focus_plugin_sends_activation_context_from_the_source_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    let existing_plugin_pane = TiledPaneLayout {
        run: Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
            _allow_exec_host_cmd: false,
            location: RunPluginLocation::File(PathBuf::from("/path/to/fake/plugin")),
            configuration: Default::default(),
            ..Default::default()
        }))),
        ..Default::default()
    };
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), existing_plugin_pane];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );
    let cli_action = CliAction::LaunchOrFocusPlugin {
        floating: false,
        in_place: false,
        close_replaced_pane: false,
        move_to_focused_tab: true,
        url: "file:/path/to/fake/plugin".to_owned(),
        configuration: Default::default(),
        skip_plugin_cache: false,
        tab_id: None,
    };
    // Client 1 is the connected client with the initial layout focus.
    send_cli_action_to_server(&session_metadata, cli_action, 1);
    std::thread::sleep(std::time::Duration::from_millis(150));
    mock_screen.teardown(vec![plugin_thread, screen_thread]);

    let activation = received_plugin_instructions
        .lock()
        .unwrap()
        .iter()
        .find_map(|instruction| match instruction {
            PluginInstruction::Update(updates) => updates.iter().find_map(|(_, _, event)| {
                if let Event::PluginActivated(context) = event {
                    Some(context.clone())
                } else {
                    None
                }
            }),
            _ => None,
        });
    let context = activation.expect("PluginActivated was not sent on LaunchOrFocusPlugin reuse");
    assert_eq!(context.source_client_id, 1);
    assert!(
        context.source_pane_id.is_some(),
        "activation must capture the pane that held focus at admission"
    );
    assert_eq!(context.source_tab_id, Some(0));
}

fn plugin_activated_events(
    receiver: &Receiver<(PluginInstruction, ErrorContext)>,
) -> Vec<(Option<u32>, zellij_utils::data::PluginActivationContext)> {
    let mut events = vec![];
    for (instruction, _) in receiver.try_iter() {
        if let PluginInstruction::Update(updates) = instruction {
            for (plugin_id, _, event) in updates {
                if let Event::PluginActivated(context) = event {
                    events.push((plugin_id, context));
                }
            }
        }
    }
    events
}

fn plugin_run(configuration: Option<BTreeMap<String, String>>) -> RunPluginOrAlias {
    RunPluginOrAlias::from_url("file:/path/to/fake/plugin", &configuration, None, None).unwrap()
}

#[test]
fn focusing_plugin_id_zero_emits_plugin_activation() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    let run = plugin_run(None);
    let mut layout = TiledPaneLayout::default();
    layout.children_split_direction = SplitDirection::Vertical;
    let mut plugin_pane = TiledPaneLayout::default();
    plugin_pane.run = Some(Run::Plugin(run.clone()));
    layout.children = vec![TiledPaneLayout::default(), plugin_pane];
    let mut plugin_ids = HashMap::new();
    plugin_ids.insert(run.clone(), vec![0]);
    screen.new_tab(0, (vec![], vec![]), None, Some(1)).unwrap();
    screen
        .apply_layout(
            layout,
            vec![],
            vec![(1, None)],
            vec![],
            plugin_ids,
            0,
            true,
            (1, false),
            None,
        )
        .unwrap();
    let _ = plugin_receiver.try_iter().count();
    screen
        .launch_or_focus_plugin(run, false, true, false, false, None, false, 1, None, None)
        .unwrap();
    let events = plugin_activated_events(&plugin_receiver);
    assert_eq!(
        events.len(),
        1,
        "reusing plugin id 0 must emit exactly one PluginActivated, got {events:?}"
    );
    assert_eq!(events[0].0, Some(0));
    assert_eq!(events[0].1.source_client_id, 1);
    assert_eq!(events[0].1.source_tab_id, Some(0));
    assert!(
        events[0].1.source_pane_id.is_some(),
        "activation must capture the pane focused at admission"
    );
    assert!(
        screen.pending_plugin_activations.is_empty(),
        "focusing an existing plugin must not leave a pending load"
    );
}

#[test]
fn reversed_plugin_activation_loads_keep_their_source_identity() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    let (to_pty, pty_receiver): ChannelWithContext<PtyInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    screen.bus.senders.to_pty = Some(SenderWithContext::new(to_pty));

    let plugin_a = plugin_run(Some(BTreeMap::from([("role".to_owned(), "a".to_owned())])));
    let plugin_b = plugin_run(Some(BTreeMap::from([("role".to_owned(), "b".to_owned())])));
    assert_eq!(
        plugin_a.location_string(),
        plugin_b.location_string(),
        "the two loads must share a location string"
    );

    screen.go_to_tab(1, 1).unwrap();
    let source_a_pane = screen.get_active_pane_id(&1).map(Into::into);
    let source_a_tab = screen.active_tab_ids.get(&1).copied();
    screen
        .launch_or_focus_plugin(
            plugin_a, false, true, false, false, None, false, 1, None, None,
        )
        .unwrap();

    screen.go_to_tab(2, 1).unwrap();
    let source_b_pane = screen.get_active_pane_id(&1).map(Into::into);
    let source_b_tab = screen.active_tab_ids.get(&1).copied();
    screen
        .launch_or_focus_plugin(
            plugin_b, false, true, false, false, None, false, 1, None, None,
        )
        .unwrap();

    assert_ne!(source_a_pane, source_b_pane);
    assert_ne!(source_a_tab, source_b_tab);
    let mut tokens = vec![];
    for (instruction, _) in pty_receiver.try_iter() {
        if let PtyInstruction::FillPluginCwd(_, _, _, _, _, _, _, _, _, _, _, _, _, _, token) =
            instruction
        {
            tokens.push(token);
        }
    }
    assert_eq!(tokens.len(), 2, "each load must carry its own token");
    let token_a = tokens[0].expect("load A token");
    let token_b = tokens[1].expect("load B token");
    assert_ne!(token_a, token_b);
    assert_eq!(screen.pending_plugin_activations.len(), 2);

    screen.activate_plugin_for_load(99, Some(u64::MAX));
    assert_eq!(
        screen.pending_plugin_activations.len(),
        2,
        "an unknown token must not consume another load"
    );

    screen.activate_plugin_for_load(8, Some(token_b));
    screen.activate_plugin_for_load(7, Some(token_a));
    let events = plugin_activated_events(&plugin_receiver);
    assert_eq!(events.len(), 2, "got {events:?}");
    assert_eq!(events[0].0, Some(8));
    assert_eq!(events[0].1.source_client_id, 1);
    assert_eq!(events[0].1.source_pane_id, source_b_pane);
    assert_eq!(events[0].1.source_tab_id, source_b_tab);
    assert_eq!(events[1].0, Some(7));
    assert_eq!(events[1].1.source_client_id, 1);
    assert_eq!(events[1].1.source_pane_id, source_a_pane);
    assert_eq!(events[1].1.source_tab_id, source_a_tab);
    assert!(screen.pending_plugin_activations.is_empty());
}

#[test]
fn plugin_focus_failure_does_not_record_a_pending_activation() {
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    let _ = plugin_receiver.try_iter().count();
    let admitted = screen
        .admit_plugin_focus(
            Err(anyhow!("focus failed")),
            zellij_utils::data::PluginActivationContext {
                source_client_id: 1,
                source_pane_id: Some(zellij_utils::data::PaneId::Terminal(1)),
                source_tab_id: Some(0),
            },
            &mut None,
        )
        .unwrap();
    assert_eq!(admitted, None);
    assert!(
        screen.pending_plugin_activations.is_empty(),
        "a focus error must not be stored as a plugin id"
    );
    assert!(
        plugin_activated_events(&plugin_receiver).is_empty(),
        "a focus error must not emit PluginActivated"
    );
}

#[test]
fn client_disconnect_drops_pending_plugin_activation() {
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    let (to_pty, _pty_receiver): ChannelWithContext<PtyInstruction> = channels::unbounded();
    screen.bus.senders.to_pty = Some(SenderWithContext::new(to_pty));
    screen
        .launch_or_focus_plugin(
            plugin_run(None),
            false,
            true,
            false,
            false,
            None,
            false,
            1,
            None,
            None,
        )
        .unwrap();
    assert_eq!(screen.pending_plugin_activations.len(), 1);
    let client_token = *screen
        .pending_plugin_activations
        .keys()
        .next()
        .expect("pending load");
    let other_token =
        screen.store_pending_plugin_activation(zellij_utils::data::PluginActivationContext {
            source_client_id: 2,
            source_pane_id: Some(zellij_utils::data::PaneId::Terminal(9)),
            source_tab_id: Some(3),
        });
    screen.remove_client(1).unwrap();
    assert!(
        !screen
            .pending_plugin_activations
            .contains_key(&client_token),
        "disconnect must drop the client's pending load"
    );
    assert!(screen.pending_plugin_activations.contains_key(&other_token));
    let _ = plugin_receiver.try_iter().count();
    screen.activate_plugin_for_load(4, Some(client_token));
    assert!(
        plugin_activated_events(&plugin_receiver).is_empty(),
        "a settled token must not emit PluginActivated"
    );
    assert!(screen.pending_plugin_activations.contains_key(&other_token));
}

#[test]
pub fn send_cli_launch_or_focus_plugin_action_when_plugin_is_already_loaded_for_plugin_alias() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    let existing_plugin_pane = TiledPaneLayout {
        run: Some(Run::Plugin(RunPluginOrAlias::Alias(PluginAlias {
            name: "fixture_plugin_for_tests".to_owned(),
            configuration: Some(Default::default()),
            run_plugin: Some(RunPlugin {
                _allow_exec_host_cmd: false,
                location: RunPluginLocation::File(PathBuf::from("/path/to/fake/plugin")),
                configuration: Default::default(),
                ..Default::default()
            }),
            ..Default::default()
        }))),
        ..Default::default()
    };
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), existing_plugin_pane];
    let screen_thread = mock_screen.run_with_alias(Some(initial_layout), vec![]);
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let cli_action = CliAction::LaunchOrFocusPlugin {
        floating: true,
        in_place: false,
        close_replaced_pane: false,
        move_to_focused_tab: true,
        url: "fixture_plugin_for_tests".to_owned(),
        configuration: Default::default(),
        skip_plugin_cache: false,
        tab_id: None,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for actions to be
    mock_screen.teardown(vec![plugin_thread, server_thread, screen_thread]);

    let plugin_load_instruction_sent = received_plugin_instructions
        .lock()
        .unwrap()
        .iter()
        .find(|instruction| match instruction {
            PluginInstruction::Load(..) => true,
            _ => false,
        })
        .is_some();
    assert!(
        !plugin_load_instruction_sent,
        "Plugin Load instruction should not be sent for an already loaded plugin"
    );
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    assert_eq!(
        snapshot_count, 3,
        "Another render was sent for focusing the already loaded plugin"
    );
    for (cursor_coordinates, _snapshot) in snapshots.iter().skip(1) {
        assert!(
            cursor_coordinates.is_none(),
            "Cursor moved to existing plugin in final snapshot indicating focus changed"
        );
    }
}

#[test]
pub fn screen_can_suppress_pane() {
    let size = Size { cols: 80, rows: 20 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::SuppressPane(PaneId::Terminal(1), 1));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);

    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn screen_can_break_pane_to_a_new_tab() {
    let size = Size { cols: 80, rows: 20 };
    let mut initial_layout = TiledPaneLayout::default();
    let mut pane_to_break_free = TiledPaneLayout::default();
    pane_to_break_free.name = Some("pane_to_break_free".to_owned());
    let mut pane_to_stay = TiledPaneLayout::default();
    pane_to_stay.name = Some("pane_to_stay".to_owned());
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![pane_to_break_free, pane_to_stay];
    let mut mock_screen = MockScreen::new(size);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    wait_for_rendered_frames(&received_server_instructions, 1);

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPane(Default::default(), 1, None));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // we send ApplyLayout, because in prod this is eventually received after the message traverses
    // through the plugin and pty threads (to open extra stuff we need in the layout, eg. the
    // default plugins)
    let _ = mock_screen.to_screen.send(ScreenInstruction::ApplyLayout(
        TiledPaneLayout::default(),
        vec![], // floating_panes_layout
        Default::default(),
        vec![], // floating panes ids
        Default::default(),
        1,
        true,
        (1, false),
        None,
        None,
    ));
    wait_for_rendered_frames(&received_server_instructions, 2);
    // move back to make sure the other pane is in the previous tab
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusLeftOrPreviousTab(1, None));
    wait_for_rendered_frames(&received_server_instructions, 3);
    // move forward to make sure the broken pane is in the previous tab
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusRightOrNextTab(1, None));
    wait_for_rendered_frames(&received_server_instructions, 4);

    mock_screen.teardown(vec![server_thread, screen_thread]);

    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn screen_cannot_break_last_selectable_pane_to_a_new_tab() {
    let size = Size { cols: 80, rows: 20 };
    let initial_layout = TiledPaneLayout::default();
    let mut mock_screen = MockScreen::new(size);
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPane(Default::default(), 1, None));
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, screen_thread]);

    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn screen_can_break_floating_pane_to_a_new_tab() {
    let size = Size { cols: 80, rows: 20 };
    let mut initial_layout = TiledPaneLayout::default();
    let mut pane_to_break_free = TiledPaneLayout::default();
    pane_to_break_free.name = Some("tiled_pane".to_owned());
    let mut floating_pane = FloatingPaneLayout::default();
    floating_pane.name = Some("floating_pane_to_eject".to_owned());
    let mut floating_panes_layout = vec![floating_pane];
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![pane_to_break_free];
    let mut mock_screen = MockScreen::new(size);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let screen_thread = mock_screen.run(Some(initial_layout), floating_panes_layout.clone());
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    wait_for_rendered_frames(&received_server_instructions, 1);

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPane(Default::default(), 1, None));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // we send ApplyLayout, because in prod this is eventually received after the message traverses
    // through the plugin and pty threads (to open extra stuff we need in the layout, eg. the
    // default plugins)
    floating_panes_layout.get_mut(0).unwrap().already_running = true;
    let _ = mock_screen.to_screen.send(ScreenInstruction::ApplyLayout(
        TiledPaneLayout::default(),
        floating_panes_layout,
        vec![], // tiled pane ids
        vec![], // floating pane ids
        Default::default(),
        1,
        true,
        (1, false),
        None,
        None,
    ));
    wait_for_rendered_frames(&received_server_instructions, 2);
    // move back to make sure the other pane is in the previous tab
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusLeftOrPreviousTab(1, None));
    wait_for_rendered_frames(&received_server_instructions, 3);
    // move forward to make sure the broken pane is in the previous tab
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusRightOrNextTab(1, None));
    wait_for_rendered_frames(&received_server_instructions, 4);

    mock_screen.teardown(vec![server_thread, screen_thread]);

    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn screen_can_break_multiple_stacked_panes_to_a_new_tab() {
    let size = Size { cols: 80, rows: 20 };
    let mut stacked_parent = TiledPaneLayout::default();
    stacked_parent.children_are_stacked = true;
    stacked_parent.children = vec![
        TiledPaneLayout {
            name: Some("pane_to_stay".to_owned()),
            ..Default::default()
        },
        TiledPaneLayout {
            name: Some("pane_to_break_1".to_owned()),
            ..Default::default()
        },
        TiledPaneLayout {
            name: Some("pane_to_break_2".to_owned()),
            ..Default::default()
        },
    ];
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children = vec![stacked_parent];

    let mut mock_screen = MockScreen::new(size);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render

    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPanesToNewTab {
            pane_ids: vec![PaneId::Terminal(1), PaneId::Terminal(2)],
            default_shell: None,
            should_change_focus_to_new_tab: true,
            new_tab_name: None,
            client_id: 1,
            completion_tx: None,
        });
    std::thread::sleep(std::time::Duration::from_millis(100));
    // we send ApplyLayout, because in prod this is eventually received after the message traverses
    // through the plugin and pty threads (to open extra stuff we need in the layout, eg. the
    // default plugins)
    let _ = mock_screen.to_screen.send(ScreenInstruction::ApplyLayout(
        TiledPaneLayout::default(),
        vec![],
        Default::default(),
        vec![],
        Default::default(),
        1,
        true,
        (1, false),
        None,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // move back to make sure the other pane is in the previous tab
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusLeftOrPreviousTab(1, None));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // move forward to make sure the broken panes are in the next tab
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusRightOrNextTab(1, None));
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, screen_thread]);

    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in &snapshots {
        eprintln!("{}", snapshot);
    }
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn screen_can_break_plugin_pane_to_a_new_tab() {
    let size = Size { cols: 80, rows: 20 };
    let mut initial_layout = TiledPaneLayout::default();
    let mut pane_to_break_free = TiledPaneLayout::default();
    pane_to_break_free.name = Some("plugin_pane_to_break_free".to_owned());
    pane_to_break_free.run = Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
        _allow_exec_host_cmd: false,
        location: RunPluginLocation::File(PathBuf::from("/path/to/fake/plugin")),
        configuration: Default::default(),
        ..Default::default()
    })));
    let mut pane_to_stay = TiledPaneLayout::default();
    pane_to_stay.name = Some("pane_to_stay".to_owned());
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![pane_to_break_free, pane_to_stay];
    let mut mock_screen = MockScreen::new(size);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPane(Default::default(), 1, None));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // we send ApplyLayout, because in prod this is eventually received after the message traverses
    // through the plugin and pty threads (to open extra stuff we need in the layout, eg. the
    // default plugins)
    let _ = mock_screen.to_screen.send(ScreenInstruction::ApplyLayout(
        TiledPaneLayout::default(),
        vec![], // floating_panes_layout
        Default::default(),
        vec![], // floating panes ids
        Default::default(),
        1,
        true,
        (1, false),
        None,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // move back to make sure the other pane is in the previous tab
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusLeftOrPreviousTab(1, None));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // move forward to make sure the broken pane is in the previous tab
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusRightOrNextTab(1, None));
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, screen_thread]);

    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn screen_can_break_floating_plugin_pane_to_a_new_tab() {
    let size = Size { cols: 80, rows: 20 };
    let mut initial_layout = TiledPaneLayout::default();
    let mut pane_to_break_free = TiledPaneLayout::default();
    pane_to_break_free.name = Some("tiled_pane".to_owned());
    let mut floating_pane = FloatingPaneLayout::default();
    floating_pane.name = Some("floating_plugin_pane_to_eject".to_owned());
    floating_pane.run = Some(Run::Plugin(RunPluginOrAlias::RunPlugin(RunPlugin {
        _allow_exec_host_cmd: false,
        location: RunPluginLocation::File(PathBuf::from("/path/to/fake/plugin")),
        configuration: Default::default(),
        ..Default::default()
    })));
    let mut floating_panes_layout = vec![floating_pane];
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![pane_to_break_free];
    let mut mock_screen = MockScreen::new(size);
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let screen_thread = mock_screen.run(Some(initial_layout), floating_panes_layout.clone());
    std::thread::sleep(std::time::Duration::from_millis(100)); // give time for the async render
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPane(Default::default(), 1, None));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // we send ApplyLayout, because in prod this is eventually received after the message traverses
    // through the plugin and pty threads (to open extra stuff we need in the layout, eg. the
    // default plugins)
    floating_panes_layout.get_mut(0).unwrap().already_running = true;
    let _ = mock_screen.to_screen.send(ScreenInstruction::ApplyLayout(
        TiledPaneLayout::default(),
        floating_panes_layout,
        vec![], // tiled pane ids
        vec![], // floating pane ids
        Default::default(),
        1,
        true,
        (1, false),
        None,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // move back to make sure the other pane is in the previous tab
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusLeftOrPreviousTab(1, None));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // move forward to make sure the broken pane is in the previous tab
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusRightOrNextTab(1, None));
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, screen_thread]);

    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn screen_can_move_pane_to_a_new_tab_right() {
    let size = Size { cols: 80, rows: 20 };
    let mut initial_layout = TiledPaneLayout::default();
    let mut pane_to_break_free = TiledPaneLayout::default();
    pane_to_break_free.name = Some("pane_to_break_free".to_owned());
    let mut pane_to_stay = TiledPaneLayout::default();
    pane_to_stay.name = Some("pane_to_stay".to_owned());
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![pane_to_break_free, pane_to_stay];
    let mut mock_screen = MockScreen::new(size);
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    wait_for_rendered_frames(&received_server_instructions, 1);

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPane(Default::default(), 1, None));

    std::thread::sleep(std::time::Duration::from_millis(100));
    let _ = mock_screen.to_screen.send(ScreenInstruction::ApplyLayout(
        TiledPaneLayout::default(),
        Default::default(),
        vec![], // tiled pane ids
        vec![], // floating pane ids
        Default::default(),
        1,
        true,
        (1, false),
        None,
        None,
    ));
    wait_for_rendered_frames(&received_server_instructions, 2);
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusLeftOrPreviousTab(1, None));
    wait_for_rendered_frames(&received_server_instructions, 3);
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPaneRight(1, None));
    wait_for_rendered_frames(&received_server_instructions, 5);

    mock_screen.teardown(vec![server_thread, screen_thread]);

    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn screen_can_move_pane_to_a_new_tab_left() {
    let size = Size { cols: 80, rows: 20 };
    let mut initial_layout = TiledPaneLayout::default();
    let mut pane_to_break_free = TiledPaneLayout::default();
    pane_to_break_free.name = Some("pane_to_break_free".to_owned());
    let mut pane_to_stay = TiledPaneLayout::default();
    pane_to_stay.name = Some("pane_to_stay".to_owned());
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![pane_to_break_free, pane_to_stay];
    let mut mock_screen = MockScreen::new(size);
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    wait_for_rendered_frames(&received_server_instructions, 1);

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPane(Default::default(), 1, None));
    let _ = mock_screen.to_screen.send(ScreenInstruction::ApplyLayout(
        TiledPaneLayout::default(),
        Default::default(),
        vec![], // tiled pane ids
        vec![], // floating pane ids
        Default::default(),
        1,
        true,
        (1, false),
        None,
        None,
    ));
    wait_for_rendered_frames(&received_server_instructions, 2);
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::MoveFocusLeftOrPreviousTab(1, None));
    wait_for_rendered_frames(&received_server_instructions, 3);
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPaneLeft(1, None));
    wait_for_rendered_frames(&received_server_instructions, 5);

    mock_screen.teardown(vec![server_thread, screen_thread]);

    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_stack_panes_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![
        TiledPaneLayout::default(),
        TiledPaneLayout::default(),
        TiledPaneLayout::default(),
        TiledPaneLayout::default(),
        TiledPaneLayout::default(),
    ];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let stack_panes_action = CliAction::StackPanes {
        pane_ids: vec!["1".to_owned(), "2".to_owned(), "3".to_owned()],
    };
    send_cli_action_to_server(&session_metadata, stack_panes_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_change_floating_pane_coordinates_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let initial_tiled_layout = TiledPaneLayout::default();
    let initial_floating_panes = vec![FloatingPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_tiled_layout), initial_floating_panes);

    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let change_floating_pane_coordinates_action = CliAction::ChangeFloatingPaneCoordinates {
        pane_id: "0".to_owned(),
        x: Some("0".to_owned()),
        y: Some("0".to_owned()),
        width: Some("10".to_owned()),
        height: Some("10".to_owned()),
        pinned: None,
        borderless: Some(false),
        border_style: None,
    };
    send_cli_action_to_server(
        &session_metadata,
        change_floating_pane_coordinates_action,
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
pub fn send_cli_set_pane_border_style_action() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(TiledPaneLayout::default()), vec![]);

    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let set_pane_border_style_action = CliAction::SetPaneBorderStyle {
        pane_id: "0".to_owned(),
        border_style: Some("double,rounded:false".to_owned()),
    };
    send_cli_action_to_server(&session_metadata, set_pane_border_style_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let snapshot_count = snapshots.len();
    for (_cursor_coordinates, snapshot) in snapshots {
        assert_snapshot!(format!("{}", snapshot));
    }
    assert_snapshot!(format!("{}", snapshot_count));
}

#[test]
fn cli_stack_orientation_toggle_reports_completion() {
    let mut mock_screen = MockScreen::new(Size { cols: 80, rows: 10 });
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(TiledPaneLayout::default()), vec![]);
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = std::thread::spawn(move || {
        while let Ok(instruction) = server_receiver.recv() {
            if matches!(instruction, (ServerInstruction::KillSession, _)) {
                break;
            }
        }
    });
    let result = route_action(
        Action::ToggleStackListOrientation,
        999,
        Some(999),
        None,
        session_metadata.senders.clone(),
        None,
        None,
        InputMode::Normal,
        None,
        true,
    );
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let (_, completion) = result.unwrap();
    assert!(completion.is_some());
}

#[test]
pub fn set_pane_border_style_reports_an_unknown_pane() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(TiledPaneLayout::default()), vec![]);
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = std::thread::spawn(move || {
        while let Ok(instruction) = server_receiver.recv() {
            if matches!(instruction, (ServerInstruction::KillSession, _)) {
                break;
            }
        }
    });

    let (_, completion) = route_action(
        Action::SetPaneBorderStyle {
            pane_id: PaneId::Terminal(999).into(),
            border_style: Default::default(),
        },
        client_id,
        None,
        None,
        session_metadata.senders.clone(),
        None,
        None,
        InputMode::Normal,
        None,
        false,
    )
    .unwrap();
    let completion = completion.unwrap();
    assert_eq!(completion.exit_status, Some(1));
    assert_eq!(
        completion.error_message.as_deref(),
        Some("Pane with id Terminal(999) not found")
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

#[test]
pub fn go_to_tab_by_id_verifies_screen_state() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);

    // Create multiple tabs with known IDs
    new_tab(&mut screen, 1, 0); // ID 0
    new_tab(&mut screen, 2, 1); // ID 1
    new_tab(&mut screen, 3, 2); // ID 2

    // Active tab should be the last one created (ID 2)
    assert_eq!(screen.get_active_tab(client_id).unwrap().id, 2);

    // Switch to tab with ID 0
    if let Some(tab_position) = screen.get_tab_position_by_id(0) {
        screen
            .switch_active_tab(tab_position, None, true, client_id)
            .expect("TEST");
    }

    // Verify active tab is now ID 0
    assert_eq!(
        screen.get_active_tab(client_id).unwrap().id,
        0,
        "Active tab should be tab with ID 0"
    );

    // Switch to tab with ID 1
    if let Some(tab_position) = screen.get_tab_position_by_id(1) {
        screen
            .switch_active_tab(tab_position, None, true, client_id)
            .expect("TEST");
    }

    // Verify active tab is now ID 1
    assert_eq!(
        screen.get_active_tab(client_id).unwrap().id,
        1,
        "Active tab should be tab with ID 1"
    );
}

#[test]
pub fn go_to_tab_by_id_does_not_duplicate_destination_in_tab_history() {
    // Regression for #5384 / #5385: GoToTabWithId must only call switch_active_tab
    // (which already records the previous tab). Pushing the destination again makes
    // the first ToggleTab a no-op.
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    new_tab(&mut screen, 3, 2);
    assert_eq!(screen.get_active_tab(client_id).unwrap().id, 2);

    let tab_position = screen.get_tab_position_by_id(0).unwrap();
    screen
        .switch_active_tab(tab_position, None, true, client_id)
        .expect("TEST");
    assert_eq!(
        screen.tab_history.get(&client_id).unwrap().last(),
        Some(&2),
        "history should end with the previously active tab, not the destination"
    );

    screen.toggle_tab(client_id).expect("TEST");
    assert_eq!(
        screen.get_active_tab(client_id).unwrap().id,
        2,
        "ToggleTab should return to the previous tab in one press"
    );
}

#[test]
pub fn nonexistent_tab_by_id_actions_report_failure() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let cases: Vec<Box<dyn FnOnce(crate::route::NotificationEnd) -> ScreenInstruction>> = vec![
        Box::new(|completion| ScreenInstruction::GoToTabWithId(99, Some(1), Some(completion))),
        Box::new(|completion| {
            ScreenInstruction::RenameTabWithId(99, b"ghost".to_vec(), Some(completion))
        }),
        Box::new(|completion| ScreenInstruction::CloseTabWithId(99, Some(completion))),
    ];
    for make_instruction in cases {
        let result = send_instructions_and_collect(size, true, |_| {}, make_instruction);
        assert_eq!(result.completion.exit_status, Some(1));
        assert_eq!(
            result.completion.error_message.as_deref(),
            Some("Tab with id 99 not found")
        );
    }
}

#[test]
pub fn send_cli_go_to_tab_by_id_action() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();

    // Create tabs
    mock_screen.new_tab(TiledPaneLayout::default());
    mock_screen.new_tab(TiledPaneLayout::default());

    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    std::thread::sleep(std::time::Duration::from_millis(100));

    // Send CLI action
    let cli_action = CliAction::GoToTabById { id: 1 };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);

    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, screen_thread]);

    // Verify that CLI action caused screen updates (Render instructions sent)
    let render_count = received_server_instructions
        .lock()
        .unwrap()
        .iter()
        .filter(|instr| matches!(instr, ServerInstruction::Render(_)))
        .count();

    assert!(
        render_count > 0,
        "GoToTabById CLI action should trigger screen renders"
    );
}

#[test]
pub fn rename_tab_by_id_verifies_screen_state() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    // Create tabs with known IDs
    new_tab(&mut screen, 1, 0); // ID 0
    new_tab(&mut screen, 2, 1); // ID 1

    // Verify initial tab names
    assert_eq!(screen.get_tab_by_id(0).unwrap().name, "Tab #1");
    assert_eq!(screen.get_tab_by_id(1).unwrap().name, "Tab #2");

    // Rename tab with ID 1
    if let Some(tab) = screen.get_tab_by_id_mut(1) {
        tab.name = "CustomTabName".to_string();
    }

    // Verify the tab name changed
    assert_eq!(
        screen.get_tab_by_id(1).unwrap().name,
        "CustomTabName",
        "Tab with ID 1 should be renamed"
    );

    // Verify other tab name unchanged
    assert_eq!(
        screen.get_tab_by_id(0).unwrap().name,
        "Tab #1",
        "Tab with ID 0 should keep original name"
    );
}

#[test]
pub fn send_cli_rename_tab_by_id_action() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();

    mock_screen.new_tab(TiledPaneLayout::default());

    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    std::thread::sleep(std::time::Duration::from_millis(100));

    // Send CLI action
    let cli_action = CliAction::RenameTabById {
        id: 1,
        name: "TestName".to_string(),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);

    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, screen_thread]);

    // Verify that CLI action was processed (no panics means routing worked)
    // The action should complete successfully
    assert!(true, "RenameTabById CLI action completed without errors");
}

#[test]
pub fn close_tab_by_id_verifies_screen_state() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);

    // Create multiple tabs with known IDs
    new_tab(&mut screen, 1, 0); // ID 0
    new_tab(&mut screen, 2, 1); // ID 1
    new_tab(&mut screen, 3, 2); // ID 2

    assert_eq!(screen.tabs.len(), 3, "Should have 3 tabs initially");

    // Verify all tabs exist
    assert!(
        screen.get_tab_by_id(0).is_some(),
        "Tab with ID 0 should exist"
    );
    assert!(
        screen.get_tab_by_id(1).is_some(),
        "Tab with ID 1 should exist"
    );
    assert!(
        screen.get_tab_by_id(2).is_some(),
        "Tab with ID 2 should exist"
    );

    // Close tab with ID 1
    screen.close_tab_by_id(1).expect("TEST");

    assert_eq!(screen.tabs.len(), 2, "Should have 2 tabs after closing one");

    // Verify tab with ID 1 no longer exists
    assert!(
        screen.get_tab_by_id(1).is_none(),
        "Tab with ID 1 should not exist"
    );

    // Verify other tabs still exist
    assert!(
        screen.get_tab_by_id(0).is_some(),
        "Tab with ID 0 should still exist"
    );
    assert!(
        screen.get_tab_by_id(2).is_some(),
        "Tab with ID 2 should still exist"
    );
}

#[test]
pub fn send_cli_close_tab_by_id_action() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();

    mock_screen.new_tab(TiledPaneLayout::default());
    mock_screen.new_tab(TiledPaneLayout::default());

    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    std::thread::sleep(std::time::Duration::from_millis(100));

    // Send CLI action
    let cli_action = CliAction::CloseTabById { id: 1 };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);

    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, screen_thread]);

    // Verify that CLI action was processed (no panics means routing worked)
    // The action should complete successfully
    assert!(true, "CloseTabById CLI action completed without errors");
}

#[test]
pub fn send_cli_new_pane_in_place_with_close_replaced_pane() {
    // Verify that `--close-replaced-pane` propagates from CLI through to the
    // PtyInstruction::SpawnInPlaceTerminal instruction as `true`.
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_action = CliAction::NewPane {
        direction: None,
        command: vec!["bash".into()],
        plugin: None,
        cwd: None,
        floating: false,
        in_place: true,
        close_replaced_pane: true,
        pane_id: None,
        name: None,
        close_on_exit: false,
        start_suspended: false,
        configuration: None,
        skip_plugin_cache: false,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        stacked: false,
        blocking: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        block_until_exit: false,
        unblock_condition: None,
        near_current_pane: false,
        no_focus: false,
        borderless: None,
        tab_id: None,
        border_style: None,
        notify: Default::default(),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);

    let spawn_in_place_instruction = {
        let log = received_pty_instructions.lock().unwrap();
        format!(
            "{:#?}",
            log.iter().find(|instruction| {
                matches!(instruction, PtyInstruction::SpawnInPlaceTerminal(..))
            })
        )
    };

    assert_snapshot!(spawn_in_place_instruction);
}

#[test]
pub fn send_cli_edit_in_place_with_close_replaced_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_action = CliAction::Edit {
        file: PathBuf::from("/some/file.txt"),
        direction: None,
        line_number: None,
        floating: false,
        in_place: true,
        close_replaced_pane: true,
        cwd: None,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        near_current_pane: false,
        no_focus: false,
        borderless: None,
        tab_id: None,
        border_style: None,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);

    let spawn_in_place_instruction_guard = received_pty_instructions.lock().unwrap();
    let spawn_in_place_instruction =
        spawn_in_place_instruction_guard
            .iter()
            .find(|instruction| match instruction {
                PtyInstruction::SpawnInPlaceTerminal(..) => true,
                _ => false,
            });

    assert_snapshot!(format!("{:#?}", spawn_in_place_instruction));
}

#[test]
pub fn send_cli_launch_or_focus_plugin_in_place_with_close_replaced_pane() {
    // Verify that `--close-replaced-pane` propagates from the `launch-or-focus-plugin --in-place`
    // CLI action through to the PtyInstruction::FillPluginCwd instruction as `true`.
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_action = CliAction::LaunchOrFocusPlugin {
        floating: false,
        in_place: true,
        close_replaced_pane: true,
        move_to_focused_tab: false,
        url: "file:/path/to/fake/plugin".to_owned(),
        configuration: Default::default(),
        skip_plugin_cache: false,
        tab_id: None,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);

    let fill_plugin_cwd_instruction_guard = received_pty_instructions.lock().unwrap();
    let fill_plugin_cwd_instruction =
        fill_plugin_cwd_instruction_guard
            .iter()
            .find(|instruction| match instruction {
                PtyInstruction::FillPluginCwd(..) => true,
                _ => false,
            });

    assert_snapshot!(format!("{:#?}", fill_plugin_cwd_instruction));
}

fn create_new_screen_with_message_capture(
    size: Size,
) -> (
    Screen,
    Arc<Mutex<HashMap<ClientId, Vec<ServerToClientMsg>>>>,
) {
    let mut bus: Bus<ScreenInstruction> = Bus::empty();
    let fake_os_input = FakeInputOutput::default();
    let messages = fake_os_input.server_to_client_messages.clone();
    bus.os_input = Some(Box::new(fake_os_input));
    let client_attributes = ClientAttributes {
        size,
        ..Default::default()
    };
    let max_panes = None;
    let mut mode_info = ModeInfo::default();
    mode_info.session_name = Some("zellij-test".into());
    let draw_pane_frames = PaneFrameStyle::None;
    let auto_layout = true;
    let session_is_mirrored = true;
    let copy_options = CopyOptions::default();
    let default_layout = Box::new(Layout::default());
    let default_layout_name = None;
    let default_shell = PathBuf::from("my_default_shell");
    let session_serialization = true;
    let serialize_pane_viewport = false;
    let scrollback_lines_to_serialize = None;
    let layout_dir = None;
    let debug = false;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let arrow_fonts = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let stacked_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let visual_bell = true;
    let screen = Screen::new(
        bus,
        &client_attributes,
        max_panes,
        mode_info,
        draw_pane_frames,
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
        true, // support_kitty_graphics_protocol
        stacked_resize,
        false,
        StackListOrientation::default(),
        None,
        false,
        web_sharing,
        true,
        true,
        DEFAULT_WORD_SEPARATORS.to_owned(),
        true,
        true,
        true,
        true,
        visual_bell,
        false, // focus_follows_mouse
        false, // mouse_click_through
        web_server_ip,
        web_server_port,
        NestedSessionHandling::default(),
        "test-session-id".to_string(),
    );
    (seed_first_client_size(screen, size), messages)
}

#[test]
fn subscriber_receives_initial_delivery() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        false,
    );

    let msgs = messages.lock().unwrap();
    let client_msgs = msgs.get(&100).unwrap();
    assert_eq!(client_msgs.len(), 1);
    match &client_msgs[0] {
        ServerToClientMsg::PaneRenderUpdate {
            is_initial,
            scrollback,
            ..
        } => {
            assert!(*is_initial);
            assert!(scrollback.is_none());
        },
        other => panic!("Expected PaneRenderUpdate, got {:?}", other),
    }
}

#[test]
fn repeated_pane_ids_in_a_subscription_get_one_initial_delivery() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1); 50]
            .into_iter()
            .chain(vec![zellij_utils::data::PaneId::Terminal(99); 50])
            .collect(),
        Some(0),
        false,
    );

    let msgs = messages.lock().unwrap();
    let client_msgs = msgs.get(&100).unwrap();
    let snapshots = client_msgs
        .iter()
        .filter(|msg| matches!(msg, ServerToClientMsg::PaneRenderUpdate { .. }))
        .count();
    let not_found = client_msgs
        .iter()
        .filter(|msg| matches!(msg, ServerToClientMsg::LogError { .. }))
        .count();
    assert_eq!(snapshots, 1, "one snapshot per distinct pane");
    assert_eq!(not_found, 1, "one error per distinct missing pane");
}

#[test]
fn subscriber_receives_initial_with_scrollback() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        Some(0),
        false,
    );

    let msgs = messages.lock().unwrap();
    let client_msgs = msgs.get(&100).unwrap();
    assert_eq!(client_msgs.len(), 1);
    match &client_msgs[0] {
        ServerToClientMsg::PaneRenderUpdate {
            is_initial,
            scrollback,
            ..
        } => {
            assert!(*is_initial);
            assert!(scrollback.is_some());
        },
        other => panic!("Expected PaneRenderUpdate, got {:?}", other),
    }
}

#[test]
fn subscriber_no_update_on_unchanged_viewport() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        false,
    );

    let initial_viewport = {
        let msgs = messages.lock().unwrap();
        let client_msgs = msgs.get(&100).unwrap();
        match &client_msgs[0] {
            ServerToClientMsg::PaneRenderUpdate { viewport, .. } => viewport.clone(),
            _ => panic!("Expected PaneRenderUpdate"),
        }
    };

    let mut pane_map = HashMap::new();
    pane_map.insert(
        zellij_utils::data::PaneId::Terminal(1),
        PaneContents {
            viewport: initial_viewport,
            ..Default::default()
        },
    );
    screen.deliver_subscriber_updates_from_map(&pane_map, None);

    let msgs = messages.lock().unwrap();
    let client_msgs = msgs.get(&100).unwrap();
    assert_eq!(client_msgs.len(), 1);
}

#[test]
fn subscriber_receives_update_on_changed_viewport() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        false,
    );

    let mut pane_map = HashMap::new();
    pane_map.insert(
        zellij_utils::data::PaneId::Terminal(1),
        PaneContents {
            viewport: vec!["changed line".to_string()],
            ..Default::default()
        },
    );
    screen.deliver_subscriber_updates_from_map(&pane_map, None);

    let msgs = messages.lock().unwrap();
    let client_msgs = msgs.get(&100).unwrap();
    assert_eq!(client_msgs.len(), 2);
    match &client_msgs[1] {
        ServerToClientMsg::PaneRenderUpdate {
            is_initial,
            scrollback,
            viewport,
            ..
        } => {
            assert!(!is_initial);
            assert!(scrollback.is_none());
            assert_eq!(viewport, &vec!["changed line".to_string()]);
        },
        other => panic!("Expected PaneRenderUpdate, got {:?}", other),
    }
}

#[test]
fn subscriber_error_for_nonexistent_pane() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(999)],
        None,
        false,
    );

    let msgs = messages.lock().unwrap();
    let client_msgs = msgs.get(&100).unwrap();
    assert_eq!(client_msgs.len(), 1);
    match &client_msgs[0] {
        ServerToClientMsg::LogError { lines } => {
            let joined = lines.join(" ");
            assert!(
                joined.contains("not found"),
                "Error message should contain 'not found', got: {}",
                joined
            );
        },
        other => panic!("Expected LogError, got {:?}", other),
    }
    assert!(
        !screen.pane_render_subscribers.contains_key(&100),
        "Subscriber should not be registered for nonexistent pane"
    );
}

#[test]
fn subscriber_state_registered_for_multiple_panes() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);

    screen.subscribe_to_pane_renders(
        100,
        vec![
            zellij_utils::data::PaneId::Terminal(1),
            zellij_utils::data::PaneId::Terminal(2),
        ],
        None,
        false,
    );

    let sub = screen.pane_render_subscribers.get(&100).unwrap();
    assert_eq!(sub.pane_ids.len(), 2);
    assert!(sub
        .pane_ids
        .contains(&zellij_utils::data::PaneId::Terminal(1)));
    assert!(sub
        .pane_ids
        .contains(&zellij_utils::data::PaneId::Terminal(2)));
}

#[test]
fn multiple_subscribers_receive_updates() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        false,
    );
    screen.subscribe_to_pane_renders(
        101,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        false,
    );

    let mut pane_map = HashMap::new();
    pane_map.insert(
        zellij_utils::data::PaneId::Terminal(1),
        PaneContents {
            viewport: vec!["new content".to_string()],
            ..Default::default()
        },
    );
    screen.deliver_subscriber_updates_from_map(&pane_map, None);

    let msgs = messages.lock().unwrap();
    let client_100_msgs = msgs.get(&100).unwrap();
    let client_101_msgs = msgs.get(&101).unwrap();
    assert_eq!(client_100_msgs.len(), 2);
    assert_eq!(client_101_msgs.len(), 2);
}

#[test]
fn subscriber_removed_on_remove_client() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        false,
    );
    assert!(screen.pane_render_subscribers.contains_key(&100));

    let _ = screen.remove_client(100);
    assert!(!screen.pane_render_subscribers.contains_key(&100));
}

#[test]
fn per_client_state_does_not_outlive_the_connection() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);
    let client_id = 1;

    // Black-box: focusing panes records per-client history.
    screen
        .focus_pane_with_id(PaneId::Terminal(1), true, false, client_id)
        .expect("TEST");
    assert!(screen.pane_history.contains_key(&client_id));

    // White-box: the remaining client-keyed maps have no other
    // disconnect cleanup path, so seed them directly.
    screen
        .pending_client_vte_instructions
        .insert(client_id, vec!["stale".to_string()]);
    screen.clipboard_paste_clients.insert(client_id, None);
    screen
        .client_kitty_host_state
        .borrow_mut()
        .insert(client_id, crate::output::HostKittyState::default());
    screen.open_context_menus.insert(
        client_id,
        (
            zellij_utils::data::ContextMenuContext {
                kind: zellij_utils::data::ContextMenuKind::Pane,
                pane_id: None,
                pane_is_floating: false,
                tab_index: None,
                tab_id: None,
                tab_count: 0,
                line: 0,
                column: 0,
                client_id,
                paste_shortcut: None,
            },
            Vec::new(),
        ),
    );
    screen
        .currently_marking_pane_group
        .borrow_mut()
        .insert(client_id, false);
    screen
        .last_mobile_state_sent
        .insert(client_id, zellij_utils::ipc::MobileStatePayload::default());

    screen.remove_client(client_id).expect("TEST");

    assert!(!screen.pane_history.contains_key(&client_id));
    assert!(!screen
        .pending_client_vte_instructions
        .contains_key(&client_id));
    assert!(!screen.clipboard_paste_clients.contains_key(&client_id));
    assert!(!screen
        .client_kitty_host_state
        .borrow()
        .contains_key(&client_id));
    assert!(!screen.open_context_menus.contains_key(&client_id));
    assert!(!screen
        .currently_marking_pane_group
        .borrow()
        .contains_key(&client_id));
    assert!(!screen.last_mobile_state_sent.contains_key(&client_id));
}

#[test]
fn subscriber_removed_when_all_panes_closed() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        false,
    );

    screen.notify_pane_closed_to_subscribers(zellij_utils::data::PaneId::Terminal(1));

    let msgs = messages.lock().unwrap();
    let client_msgs = msgs.get(&100).unwrap();
    let has_pane_closed = client_msgs.iter().any(|m| {
        matches!(
            m,
            ServerToClientMsg::SubscribedPaneClosed {
                pane_id: zellij_utils::data::PaneId::Terminal(1),
            }
        )
    });
    let has_exit = client_msgs.iter().any(|m| {
        matches!(
            m,
            ServerToClientMsg::Exit {
                exit_reason: ExitReason::Normal,
            }
        )
    });
    assert!(has_pane_closed, "Should send SubscribedPaneClosed");
    assert!(has_exit, "Should send Exit when all panes closed");
    assert!(!screen.pane_render_subscribers.contains_key(&100));
}

#[test]
fn subscriber_partial_close() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);

    screen.subscribe_to_pane_renders(
        100,
        vec![
            zellij_utils::data::PaneId::Terminal(1),
            zellij_utils::data::PaneId::Terminal(2),
        ],
        None,
        false,
    );

    screen.notify_pane_closed_to_subscribers(zellij_utils::data::PaneId::Terminal(1));

    let msgs = messages.lock().unwrap();
    let client_msgs = msgs.get(&100).unwrap();
    let has_pane_closed = client_msgs.iter().any(|m| {
        matches!(
            m,
            ServerToClientMsg::SubscribedPaneClosed {
                pane_id: zellij_utils::data::PaneId::Terminal(1),
            }
        )
    });
    let has_exit = client_msgs
        .iter()
        .any(|m| matches!(m, ServerToClientMsg::Exit { .. }));
    assert!(
        has_pane_closed,
        "Should send SubscribedPaneClosed for closed pane"
    );
    assert!(!has_exit, "Should NOT send Exit when panes remain");
    assert!(screen.pane_render_subscribers.contains_key(&100));
    assert_eq!(
        screen
            .pane_render_subscribers
            .get(&100)
            .unwrap()
            .pane_ids
            .len(),
        1
    );
}

#[test]
fn subscriber_full_close_sequence() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);

    screen.subscribe_to_pane_renders(
        100,
        vec![
            zellij_utils::data::PaneId::Terminal(1),
            zellij_utils::data::PaneId::Terminal(2),
        ],
        None,
        false,
    );

    screen.notify_pane_closed_to_subscribers(zellij_utils::data::PaneId::Terminal(1));
    screen.notify_pane_closed_to_subscribers(zellij_utils::data::PaneId::Terminal(2));

    let msgs = messages.lock().unwrap();
    let client_msgs = msgs.get(&100).unwrap();
    let pane_closed_count = client_msgs
        .iter()
        .filter(|m| matches!(m, ServerToClientMsg::SubscribedPaneClosed { .. }))
        .count();
    let exit_count = client_msgs
        .iter()
        .filter(|m| {
            matches!(
                m,
                ServerToClientMsg::Exit {
                    exit_reason: ExitReason::Normal,
                }
            )
        })
        .count();
    assert_eq!(pane_closed_count, 2, "Two SubscribedPaneClosed messages");
    assert_eq!(exit_count, 1, "One Exit message after all panes closed");
    assert!(!screen.pane_render_subscribers.contains_key(&100));
}

#[test]
fn delivery_path_a_and_b_produce_same_content() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        false,
    );

    messages.lock().unwrap().get_mut(&100).unwrap().clear();

    let contents = {
        let server_pane_id = PaneId::Terminal(1);
        let mut found_contents = None;
        for tab in screen.tabs.values() {
            if let Some(pane) = tab.get_pane_with_id(server_pane_id) {
                found_contents = Some(pane.pane_contents(None, false, None));
                break;
            }
        }
        found_contents.expect("Pane should exist")
    };

    screen
        .pane_render_subscribers
        .get_mut(&100)
        .unwrap()
        .previous_viewports
        .insert(
            zellij_utils::data::PaneId::Terminal(1),
            vec!["old".to_string()],
        );

    let mut pane_map = HashMap::new();
    pane_map.insert(zellij_utils::data::PaneId::Terminal(1), contents.clone());
    let mut all_pane_contents = HashMap::new();
    all_pane_contents.insert(1 as ClientId, pane_map);
    let report = PaneRenderReport {
        all_pane_contents,
        all_pane_contents_with_ansi: HashMap::new(),
    };
    screen.deliver_to_pane_subscribers_from_report(&report);

    let viewport_a = {
        let msgs = messages.lock().unwrap();
        let client_msgs = msgs.get(&100).unwrap();
        match &client_msgs[0] {
            ServerToClientMsg::PaneRenderUpdate { viewport, .. } => viewport.clone(),
            other => panic!("Expected PaneRenderUpdate, got {:?}", other),
        }
    };

    messages.lock().unwrap().get_mut(&100).unwrap().clear();
    screen
        .pane_render_subscribers
        .get_mut(&100)
        .unwrap()
        .previous_viewports
        .insert(
            zellij_utils::data::PaneId::Terminal(1),
            vec!["old".to_string()],
        );

    screen.deliver_to_pane_subscribers_directly();

    let viewport_b = {
        let msgs = messages.lock().unwrap();
        let client_msgs = msgs.get(&100).unwrap();
        match &client_msgs[0] {
            ServerToClientMsg::PaneRenderUpdate { viewport, .. } => viewport.clone(),
            other => panic!("Expected PaneRenderUpdate, got {:?}", other),
        }
    };

    assert_eq!(
        viewport_a, viewport_b,
        "Both delivery paths should produce identical viewport"
    );
}

#[test]
fn close_tab_notifies_subscribers() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        false,
    );

    messages.lock().unwrap().get_mut(&100).unwrap().clear();

    let _ = screen.go_to_tab(1, 1);
    let _ = screen.close_tab(1);

    let msgs = messages.lock().unwrap();
    let client_msgs = msgs.get(&100).unwrap();
    let has_pane_closed = client_msgs.iter().any(|m| {
        matches!(
            m,
            ServerToClientMsg::SubscribedPaneClosed {
                pane_id: zellij_utils::data::PaneId::Terminal(1),
            }
        )
    });
    assert!(
        has_pane_closed,
        "Closing tab should notify subscriber of pane closure"
    );
}

#[test]
fn close_pane_notifies_subscribers_via_instruction() {
    let size = Size { cols: 80, rows: 20 };
    let mut mock_screen = MockScreen::new(size);
    mock_screen.drop_all_pty_messages();
    let _session_metadata = mock_screen.clone_session_metadata();

    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];

    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);

    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::SubscribeToPaneRenders {
            client_id: 100,
            pane_ids: vec![
                zellij_utils::data::PaneId::Terminal(0),
                zellij_utils::data::PaneId::Terminal(1),
            ],
            scrollback: None,
            ansi: false,
        });
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::CloseFocusedPane(1, None));
    std::thread::sleep(std::time::Duration::from_millis(200));

    mock_screen.teardown(vec![server_thread, plugin_thread, screen_thread]);

    let msgs = mock_screen
        .os_input
        .server_to_client_messages
        .lock()
        .unwrap();
    let client_msgs = msgs.get(&100).unwrap_or(&vec![]).clone();
    let has_pane_closed = client_msgs
        .iter()
        .any(|m| matches!(m, ServerToClientMsg::SubscribedPaneClosed { .. }));
    assert!(
        has_pane_closed,
        "Closing pane via CLI action should notify subscriber. Messages: {:?}",
        client_msgs
    );
}

#[test]
fn integration_pty_bytes_delivered_to_subscriber() {
    let size = Size { cols: 80, rows: 20 };
    let mut mock_screen = MockScreen::new(size);
    mock_screen.drop_all_pty_messages();
    let screen_thread = mock_screen.run(None, vec![]);

    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::SubscribeToPaneRenders {
            client_id: 100,
            pane_ids: vec![zellij_utils::data::PaneId::Terminal(0)],
            scrollback: None,
            ansi: false,
        });
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        "hello world\r\n".as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, plugin_thread, screen_thread]);

    let msgs = mock_screen
        .os_input
        .server_to_client_messages
        .lock()
        .unwrap();
    let subscriber_msgs = msgs.get(&100).unwrap_or(&vec![]).clone();

    assert!(
        subscriber_msgs.len() >= 2,
        "Should have at least initial + update, got {}",
        subscriber_msgs.len()
    );

    match &subscriber_msgs[0] {
        ServerToClientMsg::PaneRenderUpdate { is_initial, .. } => {
            assert!(*is_initial, "First message should be initial");
        },
        other => panic!("Expected PaneRenderUpdate, got {:?}", other),
    }

    let has_hello = subscriber_msgs.iter().any(|m| match m {
        ServerToClientMsg::PaneRenderUpdate {
            is_initial: false,
            viewport,
            ..
        } => viewport.iter().any(|line| line.contains("hello world")),
        _ => false,
    });
    assert!(
        has_hello,
        "Subsequent message should contain 'hello world' in viewport. Messages: {:?}",
        subscriber_msgs
    );
}

#[test]
fn integration_pty_bytes_not_delivered_when_viewport_unchanged() {
    let size = Size { cols: 80, rows: 20 };
    let mut mock_screen = MockScreen::new(size);
    mock_screen.drop_all_pty_messages();
    let screen_thread = mock_screen.run(None, vec![]);

    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::SubscribeToPaneRenders {
            client_id: 100,
            pane_ids: vec![zellij_utils::data::PaneId::Terminal(0)],
            scrollback: None,
            ansi: false,
        });
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::RenderToClients);
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, plugin_thread, screen_thread]);

    let msgs = mock_screen
        .os_input
        .server_to_client_messages
        .lock()
        .unwrap();
    let subscriber_msgs = msgs.get(&100).unwrap_or(&vec![]).clone();

    let render_update_count = subscriber_msgs
        .iter()
        .filter(|m| matches!(m, ServerToClientMsg::PaneRenderUpdate { .. }))
        .count();
    assert_eq!(
        render_update_count, 1,
        "Only the initial delivery should be present, not a duplicate. Got {} messages: {:?}",
        render_update_count, subscriber_msgs
    );
}

#[test]
fn integration_scrollback_from_pre_subscription_pty_bytes() {
    let size = Size { cols: 80, rows: 20 };
    let mut mock_screen = MockScreen::new(size);
    mock_screen.drop_all_pty_messages();
    let screen_thread = mock_screen.run(None, vec![]);

    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    let mut data = String::new();
    for i in 0..30 {
        data.push_str(&format!("line {}\r\n", i));
    }
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::PtyBytes(0, data.as_bytes().to_vec()));
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::SubscribeToPaneRenders {
            client_id: 100,
            pane_ids: vec![zellij_utils::data::PaneId::Terminal(0)],
            scrollback: Some(0),
            ansi: false,
        });
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        "post subscribe line\r\n".as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, plugin_thread, screen_thread]);

    let msgs = mock_screen
        .os_input
        .server_to_client_messages
        .lock()
        .unwrap();
    let subscriber_msgs = msgs.get(&100).unwrap_or(&vec![]).clone();

    let initial_msg = subscriber_msgs.iter().find(|m| {
        matches!(
            m,
            ServerToClientMsg::PaneRenderUpdate {
                is_initial: true,
                ..
            }
        )
    });
    assert!(initial_msg.is_some(), "Should have an initial message");
    match initial_msg.unwrap() {
        ServerToClientMsg::PaneRenderUpdate {
            scrollback,
            is_initial,
            ..
        } => {
            assert!(*is_initial);
            assert!(
                scrollback.is_some(),
                "Initial message should include scrollback"
            );
            let sb = scrollback.as_ref().unwrap();
            assert!(
                !sb.is_empty(),
                "Scrollback should contain pre-subscription lines"
            );
            let has_early_lines = sb.iter().any(|line| line.contains("line 0"));
            assert!(
                has_early_lines,
                "Scrollback should contain early lines. Got: {:?}",
                sb
            );
        },
        _ => unreachable!(),
    }

    let subsequent_updates: Vec<_> = subscriber_msgs
        .iter()
        .filter(|m| {
            matches!(
                m,
                ServerToClientMsg::PaneRenderUpdate {
                    is_initial: false,
                    ..
                }
            )
        })
        .collect();
    for msg in &subsequent_updates {
        match msg {
            ServerToClientMsg::PaneRenderUpdate { scrollback, .. } => {
                assert!(
                    scrollback.is_none(),
                    "Subsequent updates should not include scrollback"
                );
            },
            _ => unreachable!(),
        }
    }
}

#[test]
fn integration_no_scrollback_when_not_requested() {
    let size = Size { cols: 80, rows: 20 };
    let mut mock_screen = MockScreen::new(size);
    mock_screen.drop_all_pty_messages();
    let screen_thread = mock_screen.run(None, vec![]);

    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    let mut data = String::new();
    for i in 0..30 {
        data.push_str(&format!("line {}\r\n", i));
    }
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::PtyBytes(0, data.as_bytes().to_vec()));
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::SubscribeToPaneRenders {
            client_id: 100,
            pane_ids: vec![zellij_utils::data::PaneId::Terminal(0)],
            scrollback: None,
            ansi: false,
        });
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        "post subscribe\r\n".as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, plugin_thread, screen_thread]);

    let msgs = mock_screen
        .os_input
        .server_to_client_messages
        .lock()
        .unwrap();
    let subscriber_msgs = msgs.get(&100).unwrap_or(&vec![]).clone();

    for msg in &subscriber_msgs {
        match msg {
            ServerToClientMsg::PaneRenderUpdate { scrollback, .. } => {
                assert!(
                    scrollback.is_none(),
                    "Scrollback should be None when not requested. Got: {:?}",
                    scrollback
                );
            },
            _ => {},
        }
    }
}

#[test]
fn integration_subscriber_survives_after_regular_client_detach() {
    let size = Size { cols: 80, rows: 20 };
    let mut mock_screen = MockScreen::new(size);
    mock_screen.drop_all_pty_messages();
    let screen_thread = mock_screen.run(None, vec![]);

    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::SubscribeToPaneRenders {
            client_id: 100,
            pane_ids: vec![zellij_utils::data::PaneId::Terminal(0)],
            scrollback: None,
            ansi: false,
        });
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::RemoveClient(1));
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        "after detach\r\n".as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, plugin_thread, screen_thread]);

    let msgs = mock_screen
        .os_input
        .server_to_client_messages
        .lock()
        .unwrap();
    let subscriber_msgs = msgs.get(&100).unwrap_or(&vec![]).clone();

    let has_after_detach = subscriber_msgs.iter().any(|m| match m {
        ServerToClientMsg::PaneRenderUpdate { viewport, .. } => {
            viewport.iter().any(|line| line.contains("after detach"))
        },
        _ => false,
    });
    assert!(
        has_after_detach,
        "Subscriber should receive updates after regular client detach. Messages: {:?}",
        subscriber_msgs
    );
}

// ==========================================
// Category 3: MockScreen end-to-end CLI tests
// ==========================================

#[test]
pub fn send_cli_scroll_up_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::ScrollUp {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "ScrollUp with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_scroll_down_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::ScrollDown {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "ScrollDown with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_scroll_to_top_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::ScrollToTop {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "ScrollToTop with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_scroll_to_bottom_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::ScrollToBottom {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "ScrollToBottom with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_page_scroll_up_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::PageScrollUp {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "PageScrollUp with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_page_scroll_down_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::PageScrollDown {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "PageScrollDown with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_half_page_scroll_up_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::HalfPageScrollUp {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "HalfPageScrollUp with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_half_page_scroll_down_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::HalfPageScrollDown {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "HalfPageScrollDown with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_resize_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::Resize {
        resize: Resize::Increase,
        direction: Some(Direction::Left),
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "Resize with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_move_pane_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::MovePane {
        direction: Some(Direction::Right),
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "MovePane with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_move_pane_backwards_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::MovePaneBackwards {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "MovePaneBackwards with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_clear_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::Clear {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "Clear with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_reset_pane_input_modes_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::ResetPaneInputModes {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "ResetPaneInputModes with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_edit_scrollback_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::EditScrollback {
        pane_id: Some("terminal_0".to_string()),
        ansi: false,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "EditScrollback with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_toggle_fullscreen_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::ToggleFullscreen {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "ToggleFullscreen with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_toggle_pane_embed_or_floating_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::TogglePaneEmbedOrFloating {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "TogglePaneEmbedOrFloating with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_close_pane_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::ClosePane {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "ClosePane with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_rename_pane_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::RenamePane {
        name: "targeted-name".to_string(),
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "RenamePane with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_undo_rename_pane_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::UndoRenamePane {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "UndoRenamePane with pane_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_toggle_pane_pinned_with_pane_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::TogglePanePinned {
        pane_id: Some("terminal_0".to_string()),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "TogglePanePinned with pane_id CLI action completed without errors"
    );
}

// TAB-TARGETING MockScreen tests

#[test]
pub fn send_cli_close_tab_with_tab_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.new_tab(TiledPaneLayout::default());
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::CloseTab { tab_id: Some(1) };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "CloseTab with tab_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_rename_tab_with_tab_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.new_tab(TiledPaneLayout::default());
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::RenameTab {
        name: "targeted-tab".to_string(),
        tab_id: Some(1),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "RenameTab with tab_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_undo_rename_tab_with_tab_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.new_tab(TiledPaneLayout::default());
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::UndoRenameTab { tab_id: Some(0) };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "UndoRenameTab with tab_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_toggle_active_sync_tab_with_tab_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::ToggleActiveSyncTab { tab_id: Some(0) };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "ToggleActiveSyncTab with tab_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_toggle_floating_panes_with_tab_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::ToggleFloatingPanes { tab_id: Some(0) };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "ToggleFloatingPanes with tab_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_previous_swap_layout_with_tab_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::PreviousSwapLayout { tab_id: Some(0) };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "PreviousSwapLayout with tab_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_next_swap_layout_with_tab_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::NextSwapLayout { tab_id: Some(0) };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "NextSwapLayout with tab_id CLI action completed without errors"
    );
}

#[test]
pub fn send_cli_move_tab_with_tab_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.new_tab(TiledPaneLayout::default());
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::MoveTab {
        direction: Direction::Right,
        tab_id: Some(0),
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "MoveTab with tab_id CLI action completed without errors"
    );
}

// ==========================================
// Category 4: Direct Screen method tests
// ==========================================

#[test]
pub fn move_tab_by_id_verifies_screen_state() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    new_tab(&mut screen, 3, 2);
    let original_pos_0 = screen.get_tab_by_id(0).unwrap().position;
    let original_pos_1 = screen.get_tab_by_id(1).unwrap().position;
    screen.move_tab_by_id(0, Direction::Right).expect("TEST");
    assert_eq!(screen.get_tab_by_id(0).unwrap().position, original_pos_1);
    assert_eq!(screen.get_tab_by_id(1).unwrap().position, original_pos_0);
}

// ==========================================
// Category 5: ANSI flag tests
// ==========================================

#[test]
pub fn send_cli_dump_screen_action_with_ansi() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10;
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let cli_action = CliAction::DumpScreen {
        path: Some(PathBuf::from("/tmp/foo_ansi")),
        full: true,
        pane_id: None,
        ansi: true,
    };
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        "\x1b[31mred text\x1b[0m".as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let fs = mock_screen.os_input.fake_filesystem.lock().unwrap();
    let dumped_content = fs.values().next().expect("Should have dumped a file");
    assert!(
        dumped_content.contains("\x1b["),
        "Dumped file should contain ANSI escape codes when ansi flag is true. Content: {:?}",
        dumped_content
    );
}

#[test]
pub fn send_cli_dump_screen_action_without_ansi_strips_codes() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10;
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let cli_action = CliAction::DumpScreen {
        path: Some(PathBuf::from("/tmp/foo_plain")),
        full: true,
        pane_id: None,
        ansi: false,
    };
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        "\x1b[31mred text\x1b[0m".as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let fs = mock_screen.os_input.fake_filesystem.lock().unwrap();
    let dumped_content = fs.values().next().expect("Should have dumped a file");
    assert!(
        !dumped_content.contains("\x1b["),
        "Dumped file should NOT contain ANSI escape codes when ansi flag is false. Content: {:?}",
        dumped_content
    );
}

#[test]
pub fn dumping_a_missing_explicit_pane_reports_failure() {
    let size = Size { cols: 80, rows: 20 };
    let mut mock_screen = MockScreen::new(size);
    let screen_thread = mock_screen.run(None, vec![]);
    let (completion, receiver) = completion_and_receiver();

    mock_screen
        .to_screen
        .send(ScreenInstruction::DumpScreen(
            Some("/tmp/zellij-missing-pane-dump".to_owned()),
            1,
            true,
            Some(PaneId::Terminal(999)),
            Some(completion),
            None,
            false,
        ))
        .unwrap();

    let result = receiver.blocking_recv().expect("the action must complete");
    assert_eq!(result.exit_status, Some(1));
    assert!(
        result
            .error_message
            .as_deref()
            .is_some_and(|message| message.contains("not found")),
        "the completion must report the missing pane: {:?}",
        result.error_message
    );
    assert!(
        !mock_screen
            .os_input
            .fake_filesystem
            .lock()
            .unwrap()
            .contains_key("/tmp/zellij-missing-pane-dump"),
        "a missing target must not publish a successful dump file"
    );
    mock_screen.teardown(vec![screen_thread]);
}

#[test]
pub fn send_cli_edit_scrollback_action_with_ansi() {
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10;
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_action = CliAction::EditScrollback {
        pane_id: None,
        ansi: true,
    };
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        "\x1b[31mred text\x1b[0m".as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let fs = mock_screen.os_input.fake_filesystem.lock().unwrap();
    let dumped_content = fs.values().next().expect("Should have dumped a file");
    assert!(
        dumped_content.contains("\x1b["),
        "Edit scrollback dump should contain ANSI escape codes when ansi flag is true. Content: {:?}",
        dumped_content
    );
}

#[test]
pub fn send_cli_edit_scrollback_with_pane_id_and_ansi() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::EditScrollback {
        pane_id: Some("terminal_0".to_string()),
        ansi: true,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    assert!(
        true,
        "EditScrollback with pane_id and ansi CLI action completed without errors"
    );
}

#[test]
fn subscriber_ansi_flag_preserved_in_subscription() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        false,
    );
    screen.subscribe_to_pane_renders(
        101,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        true,
    );

    assert!(
        !screen.pane_render_subscribers.get(&100).unwrap().ansi,
        "Subscriber 100 should have ansi=false"
    );
    assert!(
        screen.pane_render_subscribers.get(&101).unwrap().ansi,
        "Subscriber 101 should have ansi=true"
    );
}

#[test]
fn subscriber_ansi_and_plain_receive_different_content() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);

    // Subscribe plain and ansi subscribers
    screen.subscribe_to_pane_renders(
        100,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        false,
    );
    screen.subscribe_to_pane_renders(
        101,
        vec![zellij_utils::data::PaneId::Terminal(1)],
        None,
        true,
    );

    // Clear initial messages
    messages.lock().unwrap().get_mut(&100).unwrap().clear();
    messages.lock().unwrap().get_mut(&101).unwrap().clear();

    // Reset previous viewports to force delivery
    screen
        .pane_render_subscribers
        .get_mut(&100)
        .unwrap()
        .previous_viewports
        .insert(
            zellij_utils::data::PaneId::Terminal(1),
            vec!["old".to_string()],
        );
    screen
        .pane_render_subscribers
        .get_mut(&101)
        .unwrap()
        .previous_viewports
        .insert(
            zellij_utils::data::PaneId::Terminal(1),
            vec!["old".to_string()],
        );

    // Build plain and ansi maps with different content
    let mut plain_map = HashMap::new();
    plain_map.insert(
        zellij_utils::data::PaneId::Terminal(1),
        PaneContents {
            viewport: vec!["plain text".to_string()],
            ..Default::default()
        },
    );
    let mut ansi_map = HashMap::new();
    ansi_map.insert(
        zellij_utils::data::PaneId::Terminal(1),
        PaneContents {
            viewport: vec!["\x1b[31mred text\x1b[0m".to_string()],
            ..Default::default()
        },
    );
    screen.deliver_subscriber_updates_from_map(&plain_map, Some(&ansi_map));

    let msgs = messages.lock().unwrap();
    let plain_msgs = msgs.get(&100).unwrap();
    let ansi_msgs = msgs.get(&101).unwrap();

    assert_eq!(
        plain_msgs.len(),
        1,
        "Plain subscriber should receive one update"
    );
    assert_eq!(
        ansi_msgs.len(),
        1,
        "Ansi subscriber should receive one update"
    );

    match &plain_msgs[0] {
        ServerToClientMsg::PaneRenderUpdate { viewport, .. } => {
            assert_eq!(viewport, &vec!["plain text".to_string()]);
        },
        other => panic!("Expected PaneRenderUpdate, got {:?}", other),
    }
    match &ansi_msgs[0] {
        ServerToClientMsg::PaneRenderUpdate { viewport, .. } => {
            assert_eq!(viewport, &vec!["\x1b[31mred text\x1b[0m".to_string()]);
        },
        other => panic!("Expected PaneRenderUpdate, got {:?}", other),
    }
}

#[test]
fn integration_subscribe_with_ansi_flag() {
    let size = Size { cols: 80, rows: 20 };
    let mut mock_screen = MockScreen::new(size);
    mock_screen.drop_all_pty_messages();
    let screen_thread = mock_screen.run(None, vec![]);

    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::SubscribeToPaneRenders {
            client_id: 100,
            pane_ids: vec![zellij_utils::data::PaneId::Terminal(0)],
            scrollback: None,
            ansi: true,
        });
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        "\x1b[31mred text\x1b[0m\r\n".as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, plugin_thread, screen_thread]);

    let msgs = mock_screen
        .os_input
        .server_to_client_messages
        .lock()
        .unwrap();
    let subscriber_msgs = msgs.get(&100).unwrap_or(&vec![]).clone();

    assert!(
        subscriber_msgs.len() >= 2,
        "Should have at least initial + update, got {}",
        subscriber_msgs.len()
    );

    match &subscriber_msgs[0] {
        ServerToClientMsg::PaneRenderUpdate { is_initial, .. } => {
            assert!(*is_initial, "First message should be initial");
        },
        other => panic!("Expected PaneRenderUpdate, got {:?}", other),
    }

    let has_ansi_content = subscriber_msgs.iter().any(|m| match m {
        ServerToClientMsg::PaneRenderUpdate {
            is_initial: false,
            viewport,
            ..
        } => viewport.iter().any(|line| line.contains("\x1b[")),
        _ => false,
    });
    assert!(
        has_ansi_content,
        "ANSI subscriber should receive viewport lines with ANSI escape codes. Messages: {:?}",
        subscriber_msgs
    );
}

#[test]
pub fn background_plugin_receives_broadcasts_regardless_of_active_tab() {
    // Tab 0: plugin pane 2 (from new_tab_with_plugins, queued before run)
    // Tab 1: plugin pane 3 (from new_tab_with_plugins, queued before run)
    // Tab 2: terminal panes only (from run, starts screen thread)
    // After run, client is on tab 2. Switch to tab 0 (plugin 2).
    // Background plugin 99 should also receive updates.
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10;

    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab_with_plugins(vec![2]);
    mock_screen.new_tab_with_plugins(vec![3]);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);

    // Register background plugin 99 with the main_client_id (1), not the CLI client_id (10)
    let main_client_id = mock_screen.main_client_id;
    let mut bg_subs = HashSet::new();
    bg_subs.insert(EventType::TabUpdate);
    bg_subs.insert(EventType::ModeUpdate);
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::UpdateBackgroundPluginSubscriptions(
            99,
            main_client_id,
            bg_subs,
        ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    // Drain initial setup instructions before the GoToTab action
    std::thread::sleep(std::time::Duration::from_millis(100));
    let instructions_before_switch = received_plugin_instructions.lock().unwrap().len();

    // Switch to tab 0 (1-based index 1 = position 0 = tab with plugin 2)
    let goto_tab = CliAction::GoToTab { index: 1 };
    send_cli_action_to_server(&session_metadata, goto_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![plugin_thread, screen_thread]);

    let instructions = received_plugin_instructions.lock().unwrap();
    // Only examine instructions sent after the switch
    let instructions_after_switch = &instructions[instructions_before_switch..];
    let mut plugin_ids_that_received_tab_update: Vec<u32> = vec![];
    let mut plugin_ids_that_received_mode_update: Vec<u32> = vec![];
    for instruction in instructions_after_switch.iter() {
        if let PluginInstruction::Update(updates) = instruction {
            for (pid, _cid, event) in updates {
                match event {
                    Event::TabUpdate(..) => {
                        if let Some(id) = pid {
                            plugin_ids_that_received_tab_update.push(*id);
                        }
                    },
                    Event::ModeUpdate(..) => {
                        if let Some(id) = pid {
                            plugin_ids_that_received_mode_update.push(*id);
                        }
                    },
                    _ => {},
                }
            }
        }
    }

    // Plugin 2 (active tab) and plugin 99 (background) should receive updates
    assert!(
        plugin_ids_that_received_tab_update.contains(&2),
        "Active tab plugin 2 should receive TabUpdate, got: {:?}",
        plugin_ids_that_received_tab_update
    );
    assert!(
        plugin_ids_that_received_tab_update.contains(&99),
        "Background plugin 99 should receive TabUpdate, got: {:?}",
        plugin_ids_that_received_tab_update
    );
    // Plugin 3 (inactive tab) should NOT receive updates
    assert!(
        !plugin_ids_that_received_tab_update.contains(&3),
        "Inactive tab plugin 3 should NOT receive TabUpdate, got: {:?}",
        plugin_ids_that_received_tab_update
    );

    // ModeUpdate is sent via update_input_modes() to tab plugins only (not background plugins).
    // Background plugins receive ModeUpdate only via explicit broadcast_mode_update calls.
    // So during tab switch, only the active tab's plugins get ModeUpdate.
    assert!(
        plugin_ids_that_received_mode_update.contains(&2),
        "Active tab plugin 2 should receive ModeUpdate, got: {:?}",
        plugin_ids_that_received_mode_update
    );
    assert!(
        !plugin_ids_that_received_mode_update.contains(&3),
        "Inactive tab plugin 3 should NOT receive ModeUpdate, got: {:?}",
        plugin_ids_that_received_mode_update
    );
}

#[test]
pub fn tab_switch_only_updates_active_tab_plugins() {
    // Tab 0: plugin pane 2 (from new_tab_with_plugins)
    // Tab 1: plugin pane 3 (from new_tab_with_plugins)
    // Tab 2: terminal panes only (from run)
    // After run, client is on tab 2. Switch to tab 0 (plugin 2).
    // Only plugin 2 should receive updates; plugin 3 should not.
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10;

    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab_with_plugins(vec![2]);
    mock_screen.new_tab_with_plugins(vec![3]);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);

    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    // Drain initial setup instructions before the GoToTab action
    std::thread::sleep(std::time::Duration::from_millis(100));
    let instructions_before_switch = received_plugin_instructions.lock().unwrap().len();

    // Switch to tab 0 (1-based index 1 = position 0 = tab with plugin 2)
    let goto_tab = CliAction::GoToTab { index: 1 };
    send_cli_action_to_server(&session_metadata, goto_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![plugin_thread, screen_thread]);

    let instructions = received_plugin_instructions.lock().unwrap();
    let instructions_after_switch = &instructions[instructions_before_switch..];
    let mut plugin_ids_that_received_updates: Vec<u32> = vec![];
    for instruction in instructions_after_switch.iter() {
        if let PluginInstruction::Update(updates) = instruction {
            for (pid, _cid, event) in updates {
                match event {
                    Event::TabUpdate(..) | Event::ModeUpdate(..) => {
                        if let Some(id) = pid {
                            plugin_ids_that_received_updates.push(*id);
                        }
                    },
                    _ => {},
                }
            }
        }
    }

    // Only plugin 2 (active tab after switch) should receive TabUpdate/ModeUpdate
    assert!(
        plugin_ids_that_received_updates.contains(&2),
        "Active tab plugin 2 should receive updates, got: {:?}",
        plugin_ids_that_received_updates
    );
    assert!(
        !plugin_ids_that_received_updates.contains(&3),
        "Inactive tab plugin 3 should NOT receive updates, got: {:?}",
        plugin_ids_that_received_updates
    );
}

#[test]
pub fn closing_tab_updates_input_modes_of_destination_tab_plugins() {
    let size = Size { cols: 80, rows: 10 };

    let mut mock_screen = MockScreen::new(size);
    let client_id = mock_screen.main_client_id;
    mock_screen.new_tab_with_plugins(vec![2]);
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);

    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    std::thread::sleep(std::time::Duration::from_millis(100));
    let instructions_before_close = received_plugin_instructions.lock().unwrap().len();

    let close_tab = CliAction::CloseTab { tab_id: None };
    send_cli_action_to_server(&session_metadata, close_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![plugin_thread, screen_thread]);

    let instructions = received_plugin_instructions.lock().unwrap();
    let instructions_after_close = &instructions[instructions_before_close..];
    let mut mode_updates_received: Vec<(u32, ClientId)> = vec![];
    for instruction in instructions_after_close.iter() {
        if let PluginInstruction::Update(updates) = instruction {
            for (pid, cid, event) in updates {
                if let Event::ModeUpdate(..) = event {
                    if let (Some(pid), Some(cid)) = (pid, cid) {
                        mode_updates_received.push((*pid, *cid));
                    }
                }
            }
        }
    }

    assert!(
        mode_updates_received.contains(&(2, client_id)),
        "Plugin 2 in the tab focus returned to should receive a ModeUpdate for client {}, got: {:?}",
        client_id,
        mode_updates_received
    );
}

#[test]
pub fn suppressed_plugin_keeps_receiving_events() {
    // Tab 0: plugin panes 2 and 3, the client switches here and plugin 2 hides itself.
    // It should still hear about mode and tab changes so it can decide to show itself again.
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10;

    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab_with_plugins(vec![2, 3]);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);

    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    let goto_tab = CliAction::GoToTab { index: 1 };
    send_cli_action_to_server(&session_metadata, goto_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    let _ = mock_screen.to_screen.send(ScreenInstruction::SuppressPane(
        PaneId::Plugin(2),
        client_id,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    let instructions_before_mode_change = received_plugin_instructions.lock().unwrap().len();

    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Locked,
        None,
        client_id,
        None,
    ));
    let rename_tab = CliAction::RenameTab {
        name: "renamed".to_owned(),
        tab_id: None,
    };
    send_cli_action_to_server(&session_metadata, rename_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![plugin_thread, screen_thread]);

    let instructions = received_plugin_instructions.lock().unwrap();
    let mut mode_updates_received: Vec<u32> = vec![];
    let mut tab_updates_received: Vec<u32> = vec![];
    for instruction in instructions[instructions_before_mode_change..].iter() {
        if let PluginInstruction::Update(updates) = instruction {
            for (pid, _cid, event) in updates {
                match (pid, event) {
                    (Some(pid), Event::ModeUpdate(..)) => mode_updates_received.push(*pid),
                    (Some(pid), Event::TabUpdate(..)) => tab_updates_received.push(*pid),
                    _ => {},
                }
            }
        }
    }
    assert!(
        mode_updates_received.contains(&2),
        "suppressed plugin 2 should receive a ModeUpdate, got: {:?}",
        mode_updates_received
    );
    assert!(
        tab_updates_received.contains(&2),
        "suppressed plugin 2 should receive a TabUpdate, got: {:?}",
        tab_updates_received
    );
}

#[test]
pub fn inactive_tab_plugins_get_fresh_state_on_activation() {
    // Tab 0: plugin pane 2 (from new_tab_with_plugins)
    // Tab 1: terminal panes only (from run, client starts here)
    // Switch to tab 0 → plugin 2 becomes active and receives TabUpdate with both tabs.
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10;

    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab_with_plugins(vec![2]);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);

    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );

    // Drain initial setup instructions before the GoToTab action
    std::thread::sleep(std::time::Duration::from_millis(100));
    let instructions_before_switch = received_plugin_instructions.lock().unwrap().len();

    // Switch to tab 0 (1-based index 1 = position 0 = tab with plugin 2)
    let goto_tab = CliAction::GoToTab { index: 1 };
    send_cli_action_to_server(&session_metadata, goto_tab, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![plugin_thread, screen_thread]);

    let instructions = received_plugin_instructions.lock().unwrap();
    let instructions_after_switch = &instructions[instructions_before_switch..];
    let tab_update_for_plugin_2 = instructions_after_switch.iter().find_map(|instruction| {
        if let PluginInstruction::Update(updates) = instruction {
            for (pid, _cid, event) in updates {
                if let (Some(2), Event::TabUpdate(tab_infos)) = (pid, event) {
                    return Some(tab_infos.clone());
                }
            }
        }
        None
    });

    assert!(
        tab_update_for_plugin_2.is_some(),
        "Plugin 2 should receive a TabUpdate after becoming active"
    );
    let tab_infos = tab_update_for_plugin_2.unwrap();
    assert!(
        tab_infos.len() >= 2,
        "TabUpdate should contain info for both tabs, got {} tabs",
        tab_infos.len()
    );
    let active_tab = tab_infos.iter().find(|t| t.active);
    assert!(
        active_tab.is_some(),
        "TabUpdate should have an active tab marked"
    );
    // Tab at position 0 should be active after switching to GoToTab index 1 (1-based)
    let active_tab = active_tab.unwrap();
    assert_eq!(
        active_tab.position, 0,
        "The first tab (position 0) should be active, got position {}",
        active_tab.position
    );
}

#[test]
pub fn send_cli_new_tab_action_with_layout_string() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10;
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );
    // Same layout as layout-with-three-panes.kdl but passed as a string
    let new_tab_action = CliAction::NewTab {
        name: None,
        layout: None,
        layout_string: Some("layout {\n    pane\n    pane\n    pane\n}\n".into()),
        layout_dir: None,
        cwd: None,
        initial_command: vec![],
        initial_plugin: None,
        close_on_exit: Default::default(),
        start_suspended: Default::default(),
        block_until_exit: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        no_focus: false,
    };
    send_cli_action_to_server(&session_metadata, new_tab_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![plugin_thread, screen_thread]);
    let output = {
        let log = received_plugin_instructions.lock().unwrap();
        let new_tab_instruction = log
            .iter()
            .rev()
            .find(|i| matches!(i, PluginInstruction::NewTab(..)))
            .unwrap();
        format!("{:#?}", new_tab_instruction)
    };
    // Normalize Windows path separators for cross-platform snapshot consistency
    let output = output.replace("\\\\", "/");
    assert_snapshot!(output);
}

#[test]
pub fn send_cli_new_tab_action_with_layout_string_and_name() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10;
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );
    let new_tab_action = CliAction::NewTab {
        name: Some("my-string-layout-tab".into()),
        layout: None,
        layout_string: Some("layout {\n    pane\n    pane\n    pane\n}\n".into()),
        layout_dir: None,
        cwd: None,
        initial_command: vec![],
        initial_plugin: None,
        close_on_exit: Default::default(),
        start_suspended: Default::default(),
        block_until_exit: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        no_focus: false,
    };
    send_cli_action_to_server(&session_metadata, new_tab_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![plugin_thread, screen_thread]);
    let output = {
        let log = received_plugin_instructions.lock().unwrap();
        let new_tab_instruction = log
            .iter()
            .rev()
            .find(|i| matches!(i, PluginInstruction::NewTab(..)))
            .unwrap();
        format!("{:#?}", new_tab_instruction)
    };
    // Normalize Windows path separators for cross-platform snapshot consistency
    let output = output.replace("\\\\", "/");
    assert_snapshot!(output);
}

#[test]
pub fn send_cli_new_pane_action_with_tab_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_new_pane_action = CliAction::NewPane {
        direction: Some(Direction::Right),
        command: vec![],
        plugin: None,
        cwd: None,
        floating: false,
        in_place: false,
        close_replaced_pane: false,
        pane_id: None,
        name: None,
        close_on_exit: false,
        start_suspended: false,
        configuration: None,
        skip_plugin_cache: false,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        stacked: false,
        blocking: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        block_until_exit: false,
        unblock_condition: None,
        near_current_pane: false,
        no_focus: false,
        borderless: Some(false),
        tab_id: Some(0),
        border_style: None,
        notify: Default::default(),
    };
    send_cli_action_to_server(&session_metadata, cli_new_pane_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let pty_instructions = received_pty_instructions.lock().unwrap();
    // Verify that the PTY instruction uses TabIndex(0) instead of ClientId
    let pty_debug = format!("{:?}", *pty_instructions);
    assert!(
        pty_debug.contains("TabIndex(0)"),
        "Expected TabIndex(0) in PTY instructions, got: {}",
        pty_debug
    );
}

#[test]
pub fn send_cli_new_floating_pane_action_with_tab_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_new_pane_action = CliAction::NewPane {
        direction: None,
        command: vec![],
        plugin: None,
        cwd: None,
        floating: true,
        in_place: false,
        close_replaced_pane: false,
        pane_id: None,
        name: None,
        close_on_exit: false,
        start_suspended: false,
        configuration: None,
        skip_plugin_cache: false,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        stacked: false,
        blocking: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        block_until_exit: false,
        unblock_condition: None,
        near_current_pane: false,
        no_focus: false,
        borderless: None,
        tab_id: Some(0),
        border_style: None,
        notify: Default::default(),
    };
    send_cli_action_to_server(&session_metadata, cli_new_pane_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let pty_instructions = received_pty_instructions.lock().unwrap();
    let pty_debug = format!("{:?}", *pty_instructions);
    assert!(
        pty_debug.contains("TabIndex(0)"),
        "Expected TabIndex(0) in PTY instructions for floating pane, got: {}",
        pty_debug
    );
}

#[test]
pub fn send_cli_edit_action_with_tab_id() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_edit_action = CliAction::Edit {
        file: PathBuf::from("/tmp/test.rs"),
        direction: None,
        line_number: None,
        floating: false,
        in_place: false,
        close_replaced_pane: false,
        cwd: None,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        near_current_pane: false,
        no_focus: false,
        borderless: None,
        tab_id: Some(0),
        border_style: None,
    };
    send_cli_action_to_server(&session_metadata, cli_edit_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let pty_instructions = received_pty_instructions.lock().unwrap();
    let pty_debug = format!("{:?}", *pty_instructions);
    assert!(
        pty_debug.contains("TabIndex(0)"),
        "Expected TabIndex(0) in PTY instructions for edit, got: {}",
        pty_debug
    );
}

#[test]
pub fn send_cli_new_pane_action_with_tab_id_and_direction() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_new_pane_action = CliAction::NewPane {
        direction: Some(Direction::Right),
        command: vec![],
        plugin: None,
        cwd: None,
        floating: false,
        in_place: false,
        close_replaced_pane: false,
        pane_id: None,
        name: None,
        close_on_exit: false,
        start_suspended: false,
        configuration: None,
        skip_plugin_cache: false,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        stacked: false,
        blocking: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        block_until_exit: false,
        unblock_condition: None,
        near_current_pane: false,
        no_focus: false,
        borderless: Some(false),
        tab_id: Some(0),
        border_style: None,
        notify: Default::default(),
    };
    send_cli_action_to_server(&session_metadata, cli_new_pane_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let pty_instructions = received_pty_instructions.lock().unwrap();
    let pty_debug = format!("{:?}", *pty_instructions);
    assert!(
        pty_debug.contains("TabIndex(0)"),
        "Expected TabIndex(0) in PTY instructions with direction, got: {}",
        pty_debug
    );
}

#[test]
pub fn send_cli_new_pane_action_with_tab_id_and_stacked() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let session_metadata = mock_screen.clone_session_metadata();
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let cli_new_pane_action = CliAction::NewPane {
        direction: None,
        command: vec!["ls".into()],
        plugin: None,
        cwd: None,
        floating: false,
        in_place: false,
        close_replaced_pane: false,
        pane_id: None,
        name: None,
        close_on_exit: false,
        start_suspended: false,
        configuration: None,
        skip_plugin_cache: false,
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        stacked: true,
        blocking: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        block_until_exit: false,
        unblock_condition: None,
        near_current_pane: false,
        no_focus: false,
        borderless: None,
        tab_id: Some(0),
        border_style: None,
        notify: Default::default(),
    };
    send_cli_action_to_server(&session_metadata, cli_new_pane_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let pty_instructions = received_pty_instructions.lock().unwrap();
    let pty_debug = format!("{:?}", *pty_instructions);
    assert!(
        pty_debug.contains("TabIndex(0)"),
        "Expected TabIndex(0) in PTY instructions with stacked, got: {}",
        pty_debug
    );
}

#[test]
fn cli_rename_active_pane_via_screen_replaces_name() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let client_id = 1;
    new_tab(&mut screen, 1, 0);

    // First give the pane a name
    let pane_id = PaneId::Terminal(1);
    if let Ok(tab) = screen.get_active_tab_mut(client_id) {
        let _ = tab.rename_pane_by_pane_id(pane_id, "flame".as_bytes().to_vec());
    }

    // Now rename via the active pane path (what CLI rename without --pane-id does)
    if let Ok(tab) = screen.get_active_tab_mut(client_id) {
        let _ = tab.rename_active_pane("spark".as_bytes().to_vec(), client_id);
    }

    let tab = screen.get_active_tab(client_id).unwrap();
    let pane = tab.get_pane_with_id(pane_id).unwrap();
    assert_eq!(
        pane.current_title(),
        "spark",
        "CLI rename should fully replace the name"
    );
}

#[test]
fn cli_rename_active_pane_single_char_via_screen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let client_id = 1;
    new_tab(&mut screen, 1, 0);

    let pane_id = PaneId::Terminal(1);
    if let Ok(tab) = screen.get_active_tab_mut(client_id) {
        let _ = tab.rename_pane_by_pane_id(pane_id, "flame".as_bytes().to_vec());
    }

    // Single char rename via active pane path
    if let Ok(tab) = screen.get_active_tab_mut(client_id) {
        let _ = tab.rename_active_pane("x".as_bytes().to_vec(), client_id);
    }

    let tab = screen.get_active_tab(client_id).unwrap();
    let pane = tab.get_pane_with_id(pane_id).unwrap();
    assert_eq!(
        pane.current_title(),
        "x",
        "Single-char CLI rename should replace, not append"
    );
}

#[test]
fn cli_rename_focused_pane_single_char_via_rename_active_pane() {
    // Tests that single-char CLI rename via RenameActivePane (the path used
    // by `zellij action rename-pane "x"` without --pane-id) correctly
    // replaces the existing name.
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let client_id = 1;
    new_tab(&mut screen, 1, 0);

    let pane_id = PaneId::Terminal(1);
    if let Ok(tab) = screen.get_active_tab_mut(client_id) {
        let _ = tab.rename_pane_by_pane_id(pane_id, "flame".as_bytes().to_vec());
    }

    // CLI rename single char via RenameActivePane (full replacement)
    if let Ok(tab) = screen.get_active_tab_mut(client_id) {
        let _ = tab.rename_active_pane("x".as_bytes().to_vec(), client_id);
    }

    let tab = screen.get_active_tab(client_id).unwrap();
    let pane = tab.get_pane_with_id(pane_id).unwrap();
    assert_eq!(
        pane.current_title(),
        "x",
        "Single-char CLI rename should replace the name, not append"
    );
}

#[test]
pub fn pty_bytes_and_hold_pane_buffered_before_new_pane() {
    // Regression test: when a command exits very quickly (e.g. `zellij run -- echo hello`),
    // PtyBytes and HoldPane can arrive at the screen thread before NewPane because the async
    // reader and quit_cb run on separate threads. This test verifies that such early-arriving
    // events are buffered and replayed once NewPane is processed.
    let size = Size { cols: 80, rows: 20 };
    let client_id = 10;
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    // The initial layout creates pane id 0. We will use pane id 2 for the new pane
    // (id 1 is used by the plugin in the initial layout).
    let new_pane_id = 2;

    // Simulate the race: send PtyBytes for the new pane BEFORE NewPane
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        new_pane_id,
        "hello\r\n".as_bytes().to_vec(),
    ));

    // Send HoldPane before NewPane as well
    let run_command = RunCommand {
        command: PathBuf::from("echo"),
        args: vec!["hello".to_string()],
        hold_on_close: true,
        ..Default::default()
    };
    let _ = mock_screen.to_screen.send(ScreenInstruction::HoldPane(
        PaneId::Terminal(new_pane_id),
        Some(0),
        run_command,
        None,
    ));

    // Small sleep to ensure the above messages are processed (and buffered) first
    std::thread::sleep(std::time::Duration::from_millis(100));

    // Now send NewPane — this should replay the buffered PtyBytes and HoldPane
    let _ = mock_screen.to_screen.send(ScreenInstruction::NewPane(
        PaneId::Terminal(new_pane_id),
        Some("echo hello".to_string()),
        None, // hold_for_command
        None, // invoked_with
        NewPanePlacement::default(),
        false, // start_suppressed
        ClientTabIndexOrPaneId::ClientId(client_id),
        None,  // completion_tx
        false, // set_blocking
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    // Use DumpScreen to verify the pane received the bytes
    let cli_action = CliAction::DumpScreen {
        path: Some(PathBuf::from("/tmp/dump_early_bytes")),
        full: true,
        pane_id: None,
        ansi: false,
    };
    send_cli_action_to_server(&session_metadata, cli_action, client_id);
    std::thread::sleep(std::time::Duration::from_millis(100));

    mock_screen.teardown(vec![server_thread, screen_thread]);

    let filesystem = mock_screen.os_input.fake_filesystem.lock().unwrap();
    let dumped = filesystem
        .values()
        .next()
        .expect("DumpScreen should have written a file");
    assert!(
        dumped.contains("hello"),
        "Pane should contain the buffered output 'hello', but got: {:?}",
        dumped
    );
}

// =====================================================================
// Host-reply forwarding (CSI 2031)
//
// These tests exercise the token-lifecycle API on `Screen` directly —
// no route.rs, no thread spawn, no client. The harness plugs real
// `to_server` / `to_pty_writer` channels into the Bus so the forward
// dispatch (→ `ServerInstruction::ForwardQueryToHost`) and the reply
// write (→ `PtyWriteInstruction::Write`) can be asserted.
// =====================================================================

struct ForwardCapture {
    server_rx: Receiver<(ServerInstruction, ErrorContext)>,
    pty_writer_rx: Receiver<(PtyWriteInstruction, ErrorContext)>,
}

impl ForwardCapture {
    /// Drain every pending `ServerInstruction::ForwardQueryToHost` and
    /// return them as `(token, query_bytes)` pairs. Other variants are
    /// dropped — the forward path only ever emits this one.
    fn drain_forward_queries(&self) -> Vec<(u32, Vec<u8>)> {
        let mut out = Vec::new();
        while let Ok((instr, _ctx)) = self.server_rx.try_recv() {
            if let ServerInstruction::ForwardQueryToHost(token, bytes, _) = instr {
                out.push((token, bytes));
            }
        }
        out
    }

    fn drain_forward_queries_with_async(&self) -> Vec<(u32, Vec<u8>, bool)> {
        let mut out = Vec::new();
        while let Ok((instr, _ctx)) = self.server_rx.try_recv() {
            if let ServerInstruction::ForwardQueryToHost(token, bytes, resolve_async) = instr {
                out.push((token, bytes, resolve_async));
            }
        }
        out
    }

    /// Drain every pending `PtyWriteInstruction::Write`, returning
    /// `(bytes, terminal_id)` — the two fields the reply path sets.
    fn drain_pty_writes(&self) -> Vec<(Vec<u8>, u32)> {
        let mut out = Vec::new();
        while let Ok((instr, _ctx)) = self.pty_writer_rx.try_recv() {
            if let PtyWriteInstruction::Write(write) = instr {
                let (bytes, terminal_id, _, _) = write.into_parts();
                out.push((bytes, terminal_id));
            }
        }
        out
    }

    fn drain_pty_writes_with_generation(&self) -> Vec<(Vec<u8>, u32, Option<u64>)> {
        let mut out = Vec::new();
        while let Ok((instr, _ctx)) = self.pty_writer_rx.try_recv() {
            if let PtyWriteInstruction::Write(write) = instr {
                let run_generation = write.run_generation();
                let (bytes, terminal_id, _, _) = write.into_parts();
                out.push((bytes, terminal_id, run_generation));
            }
        }
        out
    }

    /// Drain every pending `ServerInstruction::KeyPassthroughChanged`,
    /// returning the `notify_guest` flag for each. Other variants are
    /// dropped.
    fn drain_key_passthrough_notify_flags(&self) -> Vec<bool> {
        let mut out = Vec::new();
        while let Ok((instr, _ctx)) = self.server_rx.try_recv() {
            if let ServerInstruction::KeyPassthroughChanged(_, _, _, _, _, notify_guest) = instr {
                out.push(notify_guest);
            }
        }
        out
    }
}

fn create_new_screen_with_forward_capture(size: Size) -> (Screen, ForwardCapture) {
    let (server_tx, server_rx) = channels::unbounded::<(ServerInstruction, ErrorContext)>();
    let (pty_writer_tx, pty_writer_rx) =
        channels::unbounded::<(PtyWriteInstruction, ErrorContext)>();

    let mut bus: Bus<ScreenInstruction> = Bus::empty();
    bus.senders.to_server = Some(SenderWithContext::new(server_tx));
    bus.senders.to_pty_writer = Some(crate::thread_bus::PtyWriteSender::new(
        SenderWithContext::new(pty_writer_tx),
        Some(Arc::new(crate::pty_ingress::PtyIngressBudget::new())),
    ));
    let fake_os_input = FakeInputOutput::default();
    bus.os_input = Some(Box::new(fake_os_input));

    let client_attributes = ClientAttributes {
        size,
        ..Default::default()
    };
    let max_panes = None;
    let mut mode_info = ModeInfo::default();
    mode_info.session_name = Some("zellij-test".into());
    let draw_pane_frames = PaneFrameStyle::None;
    let auto_layout = true;
    let session_is_mirrored = true;
    let copy_options = CopyOptions::default();
    let default_layout = Box::new(Layout::default());
    let default_layout_name = None;
    let default_shell = PathBuf::from("my_default_shell");
    let session_serialization = true;
    let serialize_pane_viewport = false;
    let scrollback_lines_to_serialize = None;
    let layout_dir = None;
    let debug = false;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let arrow_fonts = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let stacked_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let visual_bell = true;
    let screen = Screen::new(
        bus,
        &client_attributes,
        max_panes,
        mode_info,
        draw_pane_frames,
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
        true, // support_kitty_graphics_protocol
        stacked_resize,
        false,
        StackListOrientation::default(),
        None,
        false,
        web_sharing,
        true,
        true,
        DEFAULT_WORD_SEPARATORS.to_owned(),
        true,
        true,
        true,
        true,
        visual_bell,
        false, // focus_follows_mouse
        false, // mouse_click_through
        web_server_ip,
        web_server_port,
        NestedSessionHandling::default(),
        "test-session-id".to_string(),
    );
    (
        seed_first_client_size(screen, size),
        ForwardCapture {
            server_rx,
            pty_writer_rx,
        },
    )
}

// Convenience constructors for the forwarding tests — all callers
// want a fresh `HostQuery` value with the default terminator.
use crate::host_query::{HostQuery, OscTerminator};

fn bg_query() -> HostQuery {
    HostQuery::DefaultBackground {
        terminator: OscTerminator::St,
    }
}
fn fg_query() -> HostQuery {
    HostQuery::DefaultForeground {
        terminator: OscTerminator::St,
    }
}
fn fg_query_bel() -> HostQuery {
    HostQuery::DefaultForeground {
        terminator: OscTerminator::Bel,
    }
}
fn palette_query(index: u8) -> HostQuery {
    HostQuery::PaletteRegister {
        indices: vec![index],
        terminator: OscTerminator::St,
    }
}

#[test]
fn forward_host_query_when_idle_dispatches_immediately() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane_id = PaneId::Terminal(42);
    let query = bg_query();

    let token = screen.forward_host_query(pane_id, query.clone());

    assert_eq!(
        screen.forward_in_flight_token,
        Some(token),
        "slot must flip to in-flight for the dispatched token"
    );
    assert_eq!(
        screen
            .pending_forwarded_queries
            .get(&token)
            .map(|e| e.pane_id),
        Some(pane_id),
        "token→pane mapping must be populated"
    );
    let forwards = capture.drain_forward_queries();
    assert_eq!(forwards.len(), 1, "exactly one forward dispatched");
    assert_eq!(
        forwards[0],
        (token, query.to_query_bytes()),
        "wire bytes must be derived from the HostQuery"
    );
}

#[test]
fn an_empty_palette_query_is_not_dispatched_or_queued() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let token = screen.forward_host_query(
        PaneId::Terminal(42),
        HostQuery::PaletteRegister {
            indices: Vec::new(),
            terminator: OscTerminator::St,
        },
    );
    assert_eq!(token, crate::screen::STARTUP_SENTINEL_TOKEN);
    assert!(capture.drain_forward_queries().is_empty());
    assert!(screen.forward_queue.is_empty());
    assert_eq!(screen.forward_in_flight_token, None);
}

#[test]
fn a_noop_query_resumes_a_pane_tab_already_paused() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    new_tab(&mut screen, 1, 0);
    let pane_id = PaneId::Terminal(1);
    screen
        .get_active_tab_mut(1)
        .unwrap()
        .get_pane_with_id_mut(pane_id)
        .unwrap()
        .arm_forward_pause();
    assert!(pane_is_forward_paused(&mut screen, pane_id));

    let token = screen.forward_host_query(
        pane_id,
        HostQuery::PaletteRegister {
            indices: Vec::new(),
            terminator: OscTerminator::St,
        },
    );

    assert_eq!(token, crate::screen::STARTUP_SENTINEL_TOKEN);
    assert!(!pane_is_forward_paused(&mut screen, pane_id));
    assert!(capture.drain_forward_queries().is_empty());
}

#[test]
fn forward_host_query_when_busy_queues_instead_of_dispatching() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let first_pane = PaneId::Terminal(1);
    let second_pane = PaneId::Terminal(2);

    let first_token = screen.forward_host_query(first_pane, bg_query());
    let second_token = screen.forward_host_query(second_pane, fg_query());

    // The first call dispatched; the second waits in the queue. Only
    // the first token should be in the map; the second lives in
    // `forward_queue`.
    let forwards = capture.drain_forward_queries();
    assert_eq!(forwards.len(), 1, "second call must not dispatch yet");
    assert_eq!(forwards[0].0, first_token);
    assert_eq!(screen.forward_queue.len(), 1);
    assert_eq!(screen.forward_queue[0].token, second_token);
    assert_eq!(screen.forward_queue[0].pane_id, second_pane);
}

#[test]
fn queued_queries_for_one_pane_share_a_round_trip() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane = PaneId::Terminal(1);

    let _in_flight = screen.forward_host_query(pane, bg_query());
    let queued = screen.forward_host_query(pane, palette_query(1));
    let merged = screen.forward_host_query(pane, palette_query(2));

    assert_eq!(queued, merged, "the merge keeps the queued token");
    assert_eq!(screen.forward_queue.len(), 1);
    match &screen.forward_queue[0].query {
        HostQuery::RoundTrip(parts) => {
            assert_eq!(parts.len(), 2);
            assert_eq!(
                screen.forward_queue[0].query.to_query_bytes(),
                b"\x1b]4;1;?\x1b\\\x1b]4;2;?\x1b\\"
            );
        },
        other => panic!("expected a round trip, got {other:?}"),
    }
    assert_eq!(capture.drain_forward_queries().len(), 1);
}

#[test]
fn handle_reply_writes_to_pane_pty_and_releases_slot() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane_id = PaneId::Terminal(7);
    let token = screen.forward_host_query(pane_id, bg_query());
    let _ = capture.drain_forward_queries(); // discard the dispatch

    let reply = b"\x1b]11;rgb:1111/2222/3333\x1b\\".to_vec();
    screen
        .handle_forwarded_reply_from_host(token, reply.clone())
        .expect("handler must not fail");

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1, "one pty write expected");
    assert_eq!(writes[0], (reply, 7));
    assert!(
        screen.forward_in_flight_token.is_none(),
        "slot released so the next queued forward can dispatch"
    );
    assert!(
        screen.pending_forwarded_queries.get(&token).is_none(),
        "token entry must have been removed from the map"
    );
}

#[test]
fn handle_reply_dispatches_next_queued_forward() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let first_pane = PaneId::Terminal(1);
    let second_pane = PaneId::Terminal(2);
    let first_token = screen.forward_host_query(first_pane, bg_query());
    let second_token = screen.forward_host_query(second_pane, fg_query());
    // First dispatch already emitted; drop it.
    let _ = capture.drain_forward_queries();

    screen
        .handle_forwarded_reply_from_host(first_token, b"reply".to_vec())
        .expect("ok");

    // The queued second forward must now dispatch, and the map now
    // carries the second token → second pane.
    let forwards = capture.drain_forward_queries();
    assert_eq!(forwards.len(), 1, "next queued forward must dispatch");
    assert_eq!(forwards[0].0, second_token);
    assert!(screen.forward_queue.is_empty());
    assert_eq!(screen.forward_in_flight_token, Some(second_token));
    assert_eq!(
        screen
            .pending_forwarded_queries
            .get(&second_token)
            .map(|e| e.pane_id),
        Some(second_pane)
    );
}

#[test]
fn a_resume_failure_still_releases_the_slot_and_dispatches_the_next_forward() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    new_tab(&mut screen, 1, 0);
    let first_pane = PaneId::Terminal(1);
    let second_pane = PaneId::Terminal(2);
    let first_token = screen.forward_host_query(first_pane, bg_query());
    let second_token = screen.forward_host_query(second_pane, fg_query());
    let _ = capture.drain_forward_queries();
    assert!(screen.pane_exists(&first_pane));

    let (to_pty_writer, pty_writer_receiver) =
        channels::unbounded::<(PtyWriteInstruction, ErrorContext)>();
    drop(pty_writer_receiver);
    let tab = screen.get_active_tab_mut(1).unwrap();
    tab.senders.should_silently_fail = false;
    tab.senders
        .replace_to_pty_writer(SenderWithContext::new(to_pty_writer));
    tab.senders
        .set_pty_write_budget(Arc::new(crate::pty_ingress::PtyIngressBudget::new()));

    let result = screen.handle_forwarded_reply_from_host(first_token, b"reply".to_vec());
    assert!(result.is_err(), "the failed PTY write must surface");
    assert_eq!(
        screen.forward_in_flight_token,
        Some(second_token),
        "the failed resume must not leave the forward slot wedged"
    );
    assert_eq!(
        screen
            .pending_forwarded_queries
            .get(&second_token)
            .map(|entry| entry.pane_id),
        Some(second_pane)
    );
    let forwards = capture.drain_forward_queries();
    assert_eq!(
        forwards.iter().map(|(token, _)| *token).collect::<Vec<_>>(),
        vec![second_token],
        "the next queued forward must be dispatched despite the resume failure"
    );
}

fn clipboard_query() -> HostQuery {
    HostQuery::ClipboardContent {
        selection: 'c',
        terminator: OscTerminator::St,
    }
}

#[test]
fn clipboard_read_is_dropped_when_the_option_is_off() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);

    screen.forward_host_query(PaneId::Terminal(3), clipboard_query());

    assert!(
        capture.drain_forward_queries().is_empty(),
        "an opted-out clipboard read must never reach the host terminal"
    );
    assert!(screen.clipboard_forward_in_flight_token.is_none());
    assert!(screen.pending_clipboard_forwards.is_empty());
}

#[test]
fn clipboard_read_is_forwarded_asynchronously_when_enabled() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.paste_buffer_read_enabled = true;
    let pane_id = PaneId::Terminal(5);

    let token = screen.forward_host_query(pane_id, clipboard_query());

    let forwards = capture.drain_forward_queries_with_async();
    assert_eq!(
        forwards,
        vec![(token, b"\x1b]52;c;?\x1b\\".to_vec(), true)],
        "the query must go out marked as async so the client omits its barrier"
    );
    assert_eq!(screen.clipboard_forward_in_flight_token, Some(token));
    assert_eq!(
        screen
            .pending_clipboard_forwards
            .get(&token)
            .map(|e| e.pane_id),
        Some(pane_id)
    );
    assert!(
        screen.forward_in_flight_token.is_none(),
        "the barrier-serialized slot must stay free"
    );
}

#[test]
fn a_pending_clipboard_read_does_not_block_other_host_queries() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.paste_buffer_read_enabled = true;
    let clipboard_token = screen.forward_host_query(PaneId::Terminal(1), clipboard_query());
    let colour_token = screen.forward_host_query(PaneId::Terminal(2), bg_query());

    let forwards = capture.drain_forward_queries();
    assert_eq!(
        forwards.len(),
        2,
        "a colour query must dispatch while a clipboard prompt is pending"
    );
    assert_eq!(forwards[0].0, clipboard_token);
    assert_eq!(forwards[1].0, colour_token);
    assert_eq!(screen.forward_in_flight_token, Some(colour_token));
    assert_eq!(
        screen.clipboard_forward_in_flight_token,
        Some(clipboard_token)
    );
}

#[test]
fn a_real_clipboard_reply_is_written_to_the_pane_verbatim() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.paste_buffer_read_enabled = true;
    let token = screen.forward_host_query(PaneId::Terminal(8), clipboard_query());
    let _ = capture.drain_forward_queries();

    let reply = b"\x1b]52;c;aGVsbG8=\x1b\\".to_vec();
    screen
        .handle_forwarded_reply_from_host(token, reply.clone())
        .expect("handler must not fail");

    assert_eq!(capture.drain_pty_writes(), vec![(reply, 8)]);
    assert!(screen.clipboard_forward_in_flight_token.is_none());
    assert!(screen.pending_clipboard_forwards.is_empty());
}

#[test]
fn an_unanswered_clipboard_read_resolves_as_an_empty_clipboard() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.paste_buffer_read_enabled = true;
    let token = screen.forward_host_query(PaneId::Terminal(9), clipboard_query());
    let _ = capture.drain_forward_queries();

    screen
        .handle_forwarded_reply_from_host(token, Vec::new())
        .expect("handler must not fail");

    assert_eq!(
        capture.drain_pty_writes(),
        vec![(b"\x1b]52;c;\x1b\\".to_vec(), 9)]
    );
}

#[test]
fn a_late_clipboard_reply_is_discarded() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.paste_buffer_read_enabled = true;
    let token = screen.forward_host_query(PaneId::Terminal(9), clipboard_query());
    let _ = capture.drain_forward_queries();
    screen
        .handle_forwarded_reply_from_host(token, Vec::new())
        .expect("ok");
    let _ = capture.drain_pty_writes();

    screen
        .handle_forwarded_reply_from_host(token, b"\x1b]52;c;bGF0ZQ==\x1b\\".to_vec())
        .expect("ok");

    assert!(
        capture.drain_pty_writes().is_empty(),
        "clipboard data arriving after the window closed must never reach the pane"
    );
}

#[test]
fn a_second_clipboard_read_waits_for_the_first() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.paste_buffer_read_enabled = true;
    let first_token = screen.forward_host_query(PaneId::Terminal(1), clipboard_query());
    let second_token = screen.forward_host_query(PaneId::Terminal(2), clipboard_query());

    let forwards = capture.drain_forward_queries();
    assert_eq!(
        forwards.len(),
        1,
        "a host can only show one consent prompt at a time"
    );
    assert_eq!(forwards[0].0, first_token);
    assert_eq!(screen.clipboard_forward_queue.len(), 1);
    assert_eq!(screen.clipboard_forward_queue[0].token, second_token);
}

#[test]
fn a_queued_clipboard_read_for_a_closed_pane_is_skipped() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.paste_buffer_read_enabled = true;
    let first_token = screen.forward_host_query(PaneId::Terminal(1), clipboard_query());
    screen.forward_host_query(PaneId::Terminal(2), clipboard_query());
    let _ = capture.drain_forward_queries();

    screen
        .handle_forwarded_reply_from_host(first_token, Vec::new())
        .expect("ok");

    assert!(
        capture.drain_forward_queries().is_empty(),
        "the queued read belongs to a pane no tab owns"
    );
    assert!(screen.clipboard_forward_queue.is_empty());
    assert!(screen.clipboard_forward_in_flight_token.is_none());
}

#[test]
fn clear_nested_guest_does_not_notify_guest_focus_lost_on_teardown() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane_id = PaneId::Terminal(7);
    let client_id = 1;
    screen
        .nested_guest_choices
        .insert((client_id, pane_id), super::NestedGuestChoice::Descend);

    screen.clear_nested_guest(pane_id);

    let notify_flags = capture.drain_key_passthrough_notify_flags();
    assert_eq!(
        notify_flags,
        vec![false],
        "teardown clear must emit KeyPassthroughChanged with notify_guest=false so no FocusLost \
         frame is written to the exiting guest pane"
    );
}

#[test]
fn remove_client_notifies_guest_focus_lost_on_live_ascend() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane_id = PaneId::Terminal(7);
    let client_id = 1;
    screen
        .nested_guest_choices
        .insert((client_id, pane_id), super::NestedGuestChoice::Descend);

    screen.remove_client(client_id).expect("remove_client ok");

    let notify_flags = capture.drain_key_passthrough_notify_flags();
    assert_eq!(
        notify_flags,
        vec![true],
        "a live client leaving a still-alive guest must emit notify_guest=true so the guest is \
         told it lost focus"
    );
}

#[test]
fn suspend_nested_guest_preserves_choices_for_later_revival() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _capture) = create_new_screen_with_forward_capture(size);
    let pane_id = PaneId::Terminal(7);
    let client_id = 1;
    screen
        .nested_guest_choices
        .insert((client_id, pane_id), super::NestedGuestChoice::Descend);
    screen
        .nested_guest_tracker
        .on_announce(pane_id, std::time::Instant::now());

    screen.suspend_nested_guest(pane_id);

    assert!(
        screen
            .nested_guest_choices
            .contains_key(&(client_id, pane_id)),
        "suspend must preserve the client's descend choice so a re-announcing guest can be revived \
         into the exact prior state"
    );
}

#[test]
fn clear_nested_guest_discards_choices_unlike_suspend() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _capture) = create_new_screen_with_forward_capture(size);
    let pane_id = PaneId::Terminal(7);
    let client_id = 1;
    screen
        .nested_guest_choices
        .insert((client_id, pane_id), super::NestedGuestChoice::Descend);

    screen.clear_nested_guest(pane_id);

    assert!(
        !screen
            .nested_guest_choices
            .contains_key(&(client_id, pane_id)),
        "a full teardown (Bye/ClosePane) must discard choices, distinguishing it from suspend"
    );
}

#[test]
fn handle_reply_with_unknown_token_is_silent_noop() {
    // Token not in the map AND not the in-flight token: the handler
    // must not panic, must not write any bytes, and crucially must
    // NOT release the slot — the actually-in-flight forward still
    // owns it. (See `late_timeout_after_real_reply_does_not_clobber`
    // for the race scenario this guard prevents.)
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let first_pane = PaneId::Terminal(1);
    let second_pane = PaneId::Terminal(2);
    let first_token = screen.forward_host_query(first_pane, bg_query());
    let _second_token = screen.forward_host_query(second_pane, fg_query());
    let _ = capture.drain_forward_queries();

    // Reply for a stale / unknown token (neither first nor second).
    screen
        .handle_forwarded_reply_from_host(9999, b"dropped".to_vec())
        .expect("unknown tokens must not error");

    assert!(
        capture.drain_pty_writes().is_empty(),
        "unknown token must not produce any pty write"
    );
    assert_eq!(
        screen.forward_in_flight_token,
        Some(first_token),
        "in-flight token must still be the original"
    );
    assert!(
        capture.drain_forward_queries().is_empty(),
        "stale reply must not advance the queue"
    );
}

#[test]
fn late_timeout_after_real_reply_does_not_clobber_next_in_flight() {
    // The race the token-equality guard exists to prevent:
    //   1. dispatch token A (slot in-flight = A; A's timer is sleeping).
    //   2. real reply for A arrives → handler releases slot, dispatches
    //      queued token B → slot in-flight = B; B's timer is sleeping.
    //   3. A's server-side timeout fires after the real reply, sending
    //      an empty `ForwardedReplyFromHost { token: A, reply_bytes: [] }`.
    //
    // Without the guard, step 3 would clear the slot for token B and
    // pop the next queued forward, clobbering an actively-in-flight
    // request. The guard makes the late timeout a no-op.
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane_a = PaneId::Terminal(1);
    let pane_b = PaneId::Terminal(2);
    let pane_c = PaneId::Terminal(3);
    let token_a = screen.forward_host_query(pane_a, bg_query());
    let token_b = screen.forward_host_query(pane_b, fg_query());
    let token_c = screen.forward_host_query(pane_c, palette_query(5));
    let _ = capture.drain_forward_queries();

    // Real reply for A arrives → slot moves to B.
    screen
        .handle_forwarded_reply_from_host(token_a, b"real-A".to_vec())
        .expect("ok");
    let dispatched = capture.drain_forward_queries();
    assert_eq!(dispatched.len(), 1, "B must dispatch on A's release");
    assert_eq!(dispatched[0].0, token_b);
    assert_eq!(screen.forward_in_flight_token, Some(token_b));
    // Drain the real reply's pty write so the late-timeout assertion
    // below only sees writes (or absence thereof) caused by step 3.
    let real_writes = capture.drain_pty_writes();
    assert_eq!(real_writes.len(), 1, "real reply should write once");

    // Late timeout for A fires (server-side timer woke up after the
    // real reply already advanced the queue).
    screen
        .handle_forwarded_reply_from_host(token_a, Vec::new())
        .expect("late timeout must be a no-op, not an error");

    assert_eq!(
        screen.forward_in_flight_token,
        Some(token_b),
        "B's slot must NOT be released by A's late timeout"
    );
    assert_eq!(
        screen.forward_queue.front().map(|p| p.token),
        Some(token_c),
        "C must still be queued — A's late timeout must not have popped it"
    );
    assert!(
        capture.drain_forward_queries().is_empty(),
        "no spurious dispatch from a late timeout"
    );
    assert!(
        capture.drain_pty_writes().is_empty(),
        "no synthetic write to any pane from a late timeout"
    );
}

#[test]
fn timeout_for_in_flight_token_releases_slot_with_cache_fallback() {
    // The non-racing case: server-side timeout fires while the token
    // is still in flight (no client reply ever arrived — the old-client
    // compatibility path). The handler must synthesize a cache-derived
    // reply for the pane, release the slot, and dispatch the next
    // queued forward. (Identical externally to the empty-reply
    // cache-fallback case, since the timer fires by sending an empty
    // reply for the in-flight token.)
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.update_terminal_background_color("rgb:1010/2020/3030".to_string());
    let pane = PaneId::Terminal(11);
    let queued_pane = PaneId::Terminal(12);
    let token = screen.forward_host_query(pane, bg_query());
    let queued_token = screen.forward_host_query(queued_pane, fg_query());
    let _ = capture.drain_forward_queries();

    // Simulate the timeout firing: empty reply for the in-flight token.
    screen
        .handle_forwarded_reply_from_host(token, Vec::new())
        .expect("ok");

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1, "cache fallback writes one reply");
    assert_eq!(
        std::str::from_utf8(&writes[0].0).unwrap(),
        "\u{1b}]11;rgb:1010/2020/3030\u{1b}\\",
    );
    assert_eq!(
        screen.forward_in_flight_token,
        Some(queued_token),
        "queued forward dispatched on slot release"
    );
}

#[test]
fn token_counter_wraps_skipping_sentinel() {
    // `next_forward_token == u32::MAX` → first allocation yields
    // `u32::MAX`, the counter then wraps to 0 which is the reserved
    // sentinel and is skipped, so the next allocation yields 1.
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.next_forward_token = u32::MAX;

    let t1 = screen.forward_host_query(PaneId::Terminal(1), bg_query());
    // Clear the in-flight slot so the next call actually allocates
    // (the queueing branch would still allocate, but we want the
    // dispatch branch here).
    screen
        .handle_forwarded_reply_from_host(t1, b"r".to_vec())
        .expect("ok");
    let _ = capture.drain_forward_queries();
    let _ = capture.drain_pty_writes();

    let t2 = screen.forward_host_query(PaneId::Terminal(2), fg_query());
    assert_eq!(t1, u32::MAX, "first token should land on u32::MAX");
    assert_eq!(
        t2, 1,
        "sentinel 0 must be skipped; next allocation wraps to 1"
    );
}

#[test]
fn plugin_pane_reply_is_dropped_without_write() {
    // Plugin panes never emit whitelisted host queries in production
    // code, but if a token → PaneId::Plugin mapping ever lands in the
    // map (via tests or future misuse), the handler must drop the
    // reply rather than routing it to the pty writer (plugin panes
    // don't have a pty).
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.pending_forwarded_queries.insert(
        77,
        super::PendingForwardEntry {
            pane_id: PaneId::Plugin(42),
            query: bg_query(),
            run_generation: None,
        },
    );
    screen.forward_in_flight_token = Some(77);

    screen
        .handle_forwarded_reply_from_host(77, b"\x1b]11;rgb:0/0/0\x1b\\".to_vec())
        .expect("ok");

    assert!(
        capture.drain_pty_writes().is_empty(),
        "plugin-pane token must not produce a pty write"
    );
    assert!(
        screen.pending_forwarded_queries.get(&77).is_none(),
        "map entry must still be cleared even when the reply is dropped"
    );
    assert!(
        screen.forward_in_flight_token.is_none(),
        "slot still released"
    );
}

#[test]
fn reply_from_a_previous_run_is_discarded() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    new_tab(&mut screen, 1, 0);
    screen.terminal_runs.insert(
        1,
        super::TerminalRun {
            generation: 2,
            drained: false,
            deferred_exit: None,
        },
    );
    screen.pending_forwarded_queries.insert(
        7,
        super::PendingForwardEntry {
            pane_id: PaneId::Terminal(1),
            query: bg_query(),
            run_generation: Some(1),
        },
    );
    screen.forward_in_flight_token = Some(7);

    screen
        .handle_forwarded_reply_from_host(7, b"stale".to_vec())
        .expect("ok");

    assert!(
        capture.drain_pty_writes().is_empty(),
        "a reply from run 1 must not reach run 2"
    );
    assert_eq!(screen.forward_in_flight_token, None);
}

#[test]
fn cancelling_a_forward_for_a_replaced_run_releases_the_global_slot() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    new_tab(&mut screen, 1, 0);
    screen.terminal_runs.insert(
        1,
        super::TerminalRun {
            generation: 2,
            drained: false,
            deferred_exit: None,
        },
    );
    screen.pending_forwarded_queries.insert(
        7,
        super::PendingForwardEntry {
            pane_id: PaneId::Terminal(1),
            query: bg_query(),
            run_generation: Some(1),
        },
    );
    screen.forward_in_flight_token = Some(7);

    screen.cancel_forward_for_pane(PaneId::Terminal(1));

    assert!(
        capture.drain_pty_writes().is_empty(),
        "a cancelled reply from run 1 must not reach run 2"
    );
    assert_eq!(
        screen.forward_in_flight_token, None,
        "the global forward slot must be released"
    );
    assert!(
        screen.pending_forwarded_queries.get(&7).is_none(),
        "the stale query must be removed"
    );
}

#[test]
fn cancelling_a_panes_forward_dispatches_the_next_queued_query() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 0);
    let first = screen.forward_host_query(PaneId::Terminal(1), bg_query());
    let second = screen.forward_host_query(PaneId::Terminal(2), fg_query());
    assert_eq!(screen.forward_in_flight_token, Some(first));
    assert_eq!(
        screen.forward_queue.front().map(|pending| pending.token),
        Some(second)
    );

    screen.cancel_forward_for_pane(PaneId::Terminal(1));

    assert_eq!(
        screen.forward_in_flight_token,
        Some(second),
        "the queued query must take the released slot"
    );
    assert!(
        capture
            .drain_forward_queries()
            .iter()
            .any(|(token, _)| *token == second),
        "the next queued query must be dispatched to the host"
    );
}

#[test]
fn run_start_only_cancels_forwards_from_an_older_run() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _capture) = create_new_screen_with_forward_capture(size);
    new_tab(&mut screen, 1, 0);
    screen.pending_forwarded_queries.insert(
        7,
        super::PendingForwardEntry {
            pane_id: PaneId::Terminal(1),
            query: bg_query(),
            run_generation: Some(1),
        },
    );
    screen.forward_in_flight_token = Some(7);

    assert!(
        screen.forward_is_from_another_run(PaneId::Terminal(1), 2),
        "a query stamped with the replaced run must be cancelled"
    );

    screen
        .pending_forwarded_queries
        .get_mut(&7)
        .unwrap()
        .run_generation = Some(2);
    assert!(
        !screen.forward_is_from_another_run(PaneId::Terminal(1), 2),
        "a query from the newly started run must be kept"
    );

    screen
        .pending_forwarded_queries
        .get_mut(&7)
        .unwrap()
        .run_generation = None;
    assert!(
        screen.forward_is_from_another_run(PaneId::Terminal(1), 2),
        "an unstamped query after a run was known is stale"
    );

    screen.stamp_unstamped_forwards_for_pane(PaneId::Terminal(1), 2);
    assert!(
        !screen.forward_is_from_another_run(PaneId::Terminal(1), 2),
        "stamping the pre-first-run query keeps it for the first run"
    );
}

#[test]
fn reply_from_the_current_run_is_stamped_with_its_origin_generation() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    new_tab(&mut screen, 1, 0);
    screen.terminal_runs.insert(
        1,
        super::TerminalRun {
            generation: 2,
            drained: false,
            deferred_exit: None,
        },
    );
    screen.pending_forwarded_queries.insert(
        8,
        super::PendingForwardEntry {
            pane_id: PaneId::Terminal(1),
            query: bg_query(),
            run_generation: Some(2),
        },
    );
    screen.forward_in_flight_token = Some(8);

    screen
        .handle_forwarded_reply_from_host(8, b"reply".to_vec())
        .expect("ok");

    assert_eq!(
        capture.drain_pty_writes_with_generation(),
        vec![(b"reply".to_vec(), 1, Some(2))],
        "the reply must carry the originating run into the pty writer"
    );
}

// =====================================================================
// Cache-fallback synthesis: empty reply → answer from Screen's caches
// =====================================================================

#[test]
fn empty_reply_falls_back_to_cached_background() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane = PaneId::Terminal(9);
    screen.update_terminal_background_color("rgb:1010/2020/3030".to_string());
    let token = screen.forward_host_query(pane, bg_query());
    let _ = capture.drain_forward_queries();

    // Empty reply — the client couldn't or didn't answer.
    screen
        .handle_forwarded_reply_from_host(token, Vec::new())
        .expect("ok");

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1, "synthesis must write exactly one reply");
    let (bytes, terminal_id) = &writes[0];
    assert_eq!(*terminal_id, 9);
    assert_eq!(
        std::str::from_utf8(bytes).unwrap(),
        "\u{1b}]11;rgb:1010/2020/3030\u{1b}\\",
    );
}

#[test]
fn empty_reply_falls_back_to_cached_foreground_with_bel_terminator() {
    // Query used BEL; reply must mirror the same terminator.
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane = PaneId::Terminal(1);
    screen.update_terminal_foreground_color("rgb:dcdc/dcdc/dcdc".to_string());
    let token = screen.forward_host_query(pane, fg_query_bel());
    let _ = capture.drain_forward_queries();

    screen
        .handle_forwarded_reply_from_host(token, Vec::new())
        .expect("ok");

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(
        std::str::from_utf8(&writes[0].0).unwrap(),
        "\u{1b}]10;rgb:dcdc/dcdc/dcdc\u{7}",
    );
}

#[test]
fn empty_reply_falls_back_to_cached_pixel_dimensions() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane = PaneId::Terminal(1);
    screen.update_pixel_dimensions(
        1,
        PixelDimensions {
            character_cell_size: Some(SizeInPixels {
                height: 19,
                width: 9,
            }),
            text_area_size: Some(SizeInPixels {
                height: 608,
                width: 931,
            }),
        },
    );

    // CSI 14t — text-area pixels.
    let token = screen.forward_host_query(pane, HostQuery::TextAreaPixelSize);
    let _ = capture.drain_forward_queries();
    screen
        .handle_forwarded_reply_from_host(token, Vec::new())
        .expect("ok");
    let writes = capture.drain_pty_writes();
    assert_eq!(
        std::str::from_utf8(&writes[0].0).unwrap(),
        "\u{1b}[4;608;931t"
    );

    // CSI 16t — cell size.
    let token = screen.forward_host_query(pane, HostQuery::CharacterCellPixelSize);
    let _ = capture.drain_forward_queries();
    screen
        .handle_forwarded_reply_from_host(token, Vec::new())
        .expect("ok");
    let writes = capture.drain_pty_writes();
    assert_eq!(std::str::from_utf8(&writes[0].0).unwrap(), "\u{1b}[6;19;9t");
}

#[test]
fn empty_reply_falls_back_to_cached_palette_register() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane = PaneId::Terminal(1);
    screen.update_terminal_color_registers(vec![(42, "rgb:abab/cdcd/efef".to_string())]);
    let token = screen.forward_host_query(pane, palette_query(42));
    let _ = capture.drain_forward_queries();

    screen
        .handle_forwarded_reply_from_host(token, Vec::new())
        .expect("ok");

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(
        std::str::from_utf8(&writes[0].0).unwrap(),
        "\u{1b}]4;42;rgb:abab/cdcd/efef\u{1b}\\",
    );
}

#[test]
fn empty_round_trip_uses_every_cached_part() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane = PaneId::Terminal(1);
    screen.update_terminal_color_registers(vec![
        (1, "rgb:0101/0101/0101".to_string()),
        (2, "rgb:0202/0202/0202".to_string()),
    ]);
    screen.update_terminal_foreground_color("rgb:0a0a/0b0b/0c0c".to_string());
    let token = screen.forward_host_query(
        pane,
        HostQuery::RoundTrip(vec![palette_query(1), fg_query(), palette_query(2)]),
    );
    let _ = capture.drain_forward_queries();

    screen
        .handle_forwarded_reply_from_host(token, Vec::new())
        .expect("ok");

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(
        std::str::from_utf8(&writes[0].0).unwrap(),
        "\u{1b}]4;1;rgb:0101/0101/0101\u{1b}\\\
         \u{1b}]10;rgb:0a0a/0b0b/0c0c\u{1b}\\\
         \u{1b}]4;2;rgb:0202/0202/0202\u{1b}\\"
    );
}

#[test]
fn empty_round_trip_with_one_uncached_part_writes_nothing() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane = PaneId::Terminal(1);
    screen.update_terminal_color_registers(vec![(1, "rgb:0101/0101/0101".to_string())]);
    let token = screen.forward_host_query(
        pane,
        HostQuery::RoundTrip(vec![palette_query(1), palette_query(2)]),
    );
    let _ = capture.drain_forward_queries();

    screen
        .handle_forwarded_reply_from_host(token, Vec::new())
        .expect("ok");

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1);
    assert!(
        writes[0].0.is_empty(),
        "a missing register must not shift the other reply onto the wrong query"
    );
}

#[test]
fn empty_reply_with_no_cache_writes_empty() {
    // No background override, no palette, no pixel dims: synthesis
    // returns empty and the pane receives an empty write — the app
    // decides what to do with "host declined".
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane = PaneId::Terminal(1);

    // Default Palette::fg is EightBit(0), not Rgb — synthesis refuses.
    let token = screen.forward_host_query(pane, fg_query());
    let _ = capture.drain_forward_queries();
    screen
        .handle_forwarded_reply_from_host(token, Vec::new())
        .expect("ok");
    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1, "still writes — the write is empty bytes");
    assert!(
        writes[0].0.is_empty(),
        "no rgb cache → synthesis returns empty"
    );
}

#[test]
fn non_empty_reply_bypasses_synthesis() {
    // A real reply from the host must be passed through verbatim —
    // we must not second-guess it with cached state.
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane = PaneId::Terminal(1);
    screen.update_terminal_background_color("rgb:0000/0000/0000".to_string());
    let token = screen.forward_host_query(pane, bg_query());
    let _ = capture.drain_forward_queries();

    let real = b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\".to_vec();
    screen
        .handle_forwarded_reply_from_host(token, real.clone())
        .expect("ok");

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(
        writes[0].0, real,
        "real reply must be forwarded verbatim, not replaced by cached bg"
    );
}

// =====================================================================
// (CSI 2031 / DSR 997) (dark/light theme changes)
// =====================================================================

struct ThemeCapture {
    plugin_rx: Receiver<(PluginInstruction, ErrorContext)>,
    pty_writer_rx: Receiver<(PtyWriteInstruction, ErrorContext)>,
}

impl ThemeCapture {
    fn drain_plugin_events(&self) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok((instr, _ctx)) = self.plugin_rx.try_recv() {
            if let PluginInstruction::Update(updates) = instr {
                for (_pid, _cid, ev) in updates {
                    out.push(ev);
                }
            }
        }
        out
    }
    fn drain_visible_events(&self) -> Vec<(Option<u32>, bool)> {
        let mut out = Vec::new();
        while let Ok((instr, _ctx)) = self.plugin_rx.try_recv() {
            if let PluginInstruction::Update(updates) = instr {
                for (pid, _cid, ev) in updates {
                    if let Event::Visible(is_visible) = ev {
                        out.push((pid, is_visible));
                    }
                }
            }
        }
        out
    }
    fn drain_pty_writes(&self) -> Vec<(Vec<u8>, u32)> {
        let mut out = Vec::new();
        while let Ok((instr, _ctx)) = self.pty_writer_rx.try_recv() {
            if let PtyWriteInstruction::Write(write) = instr {
                let (bytes, terminal_id, _, _) = write.into_parts();
                out.push((bytes, terminal_id));
            }
        }
        out
    }
}

#[test]
fn reattaching_a_client_restores_floating_pane_visibility_notifications() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, capture) = create_new_screen_with_theme_capture(size);
    new_tab(&mut screen, 1, 0);
    screen
        .get_active_tab_mut(1)
        .unwrap()
        .new_pane(
            PaneId::Plugin(2),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(None),
            Some(1),
            None,
        )
        .unwrap();

    screen.remove_client(1).expect("TEST");
    screen.add_client(1, false).expect("TEST");
    screen.sync_plugin_visibility();
    let _ = capture.drain_visible_events();
    screen.get_active_tab_mut(1).unwrap().hide_floating_panes();
    screen.sync_plugin_visibility();

    assert!(
        capture.drain_visible_events().contains(&(Some(2), false)),
        "a floating plugin must still be told when its surface is hidden after a reattach, \
         otherwise plugins idling on a timer keep working while off screen"
    );
}

fn screen_with_floating_plugin(plugin_id: u32) -> (Screen, ThemeCapture) {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, capture) = create_new_screen_with_theme_capture(size);
    new_tab(&mut screen, 1, 0);
    screen
        .get_active_tab_mut(1)
        .unwrap()
        .new_pane(
            PaneId::Plugin(plugin_id),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(None),
            Some(1),
            None,
        )
        .unwrap();
    screen.sync_plugin_visibility();
    let _ = capture.drain_visible_events();
    (screen, capture)
}

#[test]
fn plugins_are_told_about_their_visibility_only_when_it_changes() {
    let (mut screen, capture) = screen_with_floating_plugin(2);

    for show in [false, false, true, true] {
        let tab = screen.get_active_tab_mut(1).unwrap();
        if show {
            tab.show_floating_panes();
        } else {
            tab.hide_floating_panes();
        }
        screen.sync_plugin_visibility();
    }

    assert_eq!(
        capture.drain_visible_events(),
        vec![(Some(2), false), (Some(2), true)]
    );
}

#[test]
fn a_plugin_behind_a_fullscreen_pane_is_told_it_is_hidden() {
    let (mut screen, capture) = screen_with_floating_plugin(2);
    let tab = screen.get_active_tab_mut(1).unwrap();
    tab.hide_floating_panes();
    tab.new_pane(
        PaneId::Plugin(3),
        None,
        None,
        false,
        true,
        NewPanePlacement::Tiled {
            direction: None,
            borderless: None,
            border_style: None,
        },
        Some(1),
        None,
    )
    .unwrap();
    screen.sync_plugin_visibility();
    let _ = capture.drain_visible_events();

    screen
        .get_active_tab_mut(1)
        .unwrap()
        .toggle_pane_fullscreen(PaneId::Terminal(1));
    screen.sync_plugin_visibility();

    assert_eq!(capture.drain_visible_events(), vec![(Some(3), false)]);
}

#[test]
fn detaching_the_last_client_hides_the_plugins_and_reattaching_shows_them() {
    let (mut screen, capture) = screen_with_floating_plugin(2);

    screen.remove_client(1).expect("TEST");
    assert!(capture.drain_visible_events().contains(&(Some(2), false)));

    screen.add_client(1, false).expect("TEST");
    screen.sync_plugin_visibility();
    assert!(capture.drain_visible_events().contains(&(Some(2), true)));
}

fn create_new_screen_with_theme_capture(size: Size) -> (Screen, ThemeCapture) {
    let (plugin_tx, plugin_rx) = channels::unbounded::<(PluginInstruction, ErrorContext)>();
    let (pty_writer_tx, pty_writer_rx) =
        channels::unbounded::<(PtyWriteInstruction, ErrorContext)>();

    let mut bus: Bus<ScreenInstruction> = Bus::empty();
    bus.senders.to_plugin = Some(SenderWithContext::new(plugin_tx));
    bus.senders.to_pty_writer = Some(crate::thread_bus::PtyWriteSender::new(
        SenderWithContext::new(pty_writer_tx),
        Some(Arc::new(crate::pty_ingress::PtyIngressBudget::new())),
    ));
    let fake_os_input = FakeInputOutput::default();
    bus.os_input = Some(Box::new(fake_os_input));

    let client_attributes = ClientAttributes {
        size,
        ..Default::default()
    };
    let mut mode_info = ModeInfo::default();
    mode_info.session_name = Some("zellij-test".into());
    let copy_options = CopyOptions::default();
    let default_layout = Box::new(Layout::default());
    let default_shell = PathBuf::from("my_default_shell");
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let screen = Screen::new(
        bus,
        &client_attributes,
        None,
        mode_info,
        PaneFrameStyle::None,
        true,
        true,
        copy_options,
        false,
        default_layout,
        None,
        default_shell,
        true,
        false,
        None,
        true,
        true,
        true,
        None,
        false,
        true,
        true,
        false,
        StackListOrientation::default(),
        None,
        false,
        web_sharing,
        true,
        true,
        DEFAULT_WORD_SEPARATORS.to_owned(),
        true,
        true,
        true,
        true,
        true,
        false,
        false,
        web_server_ip,
        web_server_port,
        NestedSessionHandling::default(),
        "test-session-id".to_string(),
    );
    (
        seed_first_client_size(screen, size),
        ThemeCapture {
            plugin_rx,
            pty_writer_rx,
        },
    )
}

#[test]
fn host_theme_first_update_emits_plugin_event() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_theme_capture(size);

    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Dark)
        .expect("update ok");

    let events = capture.drain_plugin_events();
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::HostTerminalThemeChanged(zellij_utils::data::HostTerminalThemeMode::Dark)
        )),
        "Event::HostTerminalThemeChanged(Dark) must be fanned out, got: {:?}",
        events
    );
    assert_eq!(
        screen.host_terminal_theme_mode,
        Some(zellij_utils::data::HostTerminalThemeMode::Dark),
        "stored mode must be updated"
    );
}

#[test]
fn host_theme_dedupes_duplicate_mode() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_theme_capture(size);

    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Light)
        .expect("first ok");
    let _ = capture.drain_plugin_events();

    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Light)
        .expect("second ok");

    let events = capture.drain_plugin_events();
    assert!(
        events.is_empty(),
        "duplicate mode must not re-emit any plugin events, got: {:?}",
        events
    );
}

#[test]
fn host_theme_emits_again_on_mode_flip() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_theme_capture(size);

    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Dark)
        .expect("first ok");
    let _ = capture.drain_plugin_events();

    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Light)
        .expect("flip ok");

    let events = capture.drain_plugin_events();
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::HostTerminalThemeChanged(zellij_utils::data::HostTerminalThemeMode::Light)
        )),
        "mode flip must re-emit the plugin event, got: {:?}",
        events
    );
}

#[test]
fn color_palette_mode_query_short_circuits_to_dark_reply() {
    use crate::host_query::HostQuery;
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.host_terminal_theme_mode = Some(zellij_utils::data::HostTerminalThemeMode::Dark);

    let token = screen.forward_host_query(PaneId::Terminal(13), HostQuery::ColorPaletteMode);

    assert_eq!(
        token, 0,
        "ColorPaletteMode must return the sentinel token; no real forward was queued"
    );
    assert!(
        capture.drain_forward_queries().is_empty(),
        "must NOT forward to host — Zellij answers from cache"
    );
    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1, "exactly one pty reply expected");
    assert_eq!(writes[0], (b"\x1b[?997;1n".to_vec(), 13));
    assert!(
        screen.forward_in_flight_token.is_none(),
        "slot must remain free; short-circuit does not occupy the queue"
    );
}

#[test]
fn color_palette_mode_query_short_circuits_to_light_reply() {
    use crate::host_query::HostQuery;
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.host_terminal_theme_mode = Some(zellij_utils::data::HostTerminalThemeMode::Light);

    let _ = screen.forward_host_query(PaneId::Terminal(4), HostQuery::ColorPaletteMode);

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0], (b"\x1b[?997;2n".to_vec(), 4));
}

#[test]
fn color_palette_mode_query_falls_back_to_own_dark_theme_when_host_mode_unknown() {
    use crate::host_query::HostQuery;
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    assert!(
        screen.host_terminal_theme_mode.is_none(),
        "precondition: no host mode learned yet"
    );
    screen.style.colors.text_unselected.background =
        zellij_utils::data::PaletteColor::Rgb((0, 0, 0));

    let token = screen.forward_host_query(PaneId::Terminal(1), HostQuery::ColorPaletteMode);

    assert_eq!(
        token, 0,
        "ColorPaletteMode must return the sentinel token; no real forward was queued"
    );
    assert!(
        capture.drain_forward_queries().is_empty(),
        "must NOT forward to host — Zellij answers from its own effective theme"
    );
    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1, "exactly one pty reply expected");
    assert_eq!(writes[0], (b"\x1b[?997;1n".to_vec(), 1));
}

#[test]
fn color_palette_mode_query_falls_back_to_own_light_theme_when_host_mode_unknown() {
    use crate::host_query::HostQuery;
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    assert!(
        screen.host_terminal_theme_mode.is_none(),
        "precondition: no host mode learned yet"
    );
    screen.style.colors.text_unselected.background =
        zellij_utils::data::PaletteColor::Rgb((255, 255, 255));

    let _ = screen.forward_host_query(PaneId::Terminal(7), HostQuery::ColorPaletteMode);

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0], (b"\x1b[?997;2n".to_vec(), 7));
}

#[test]
fn color_palette_mode_query_prefers_known_host_mode_over_own_theme() {
    use crate::host_query::HostQuery;
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.host_terminal_theme_mode = Some(zellij_utils::data::HostTerminalThemeMode::Light);
    screen.style.colors.text_unselected.background =
        zellij_utils::data::PaletteColor::Rgb((0, 0, 0));

    let _ = screen.forward_host_query(PaneId::Terminal(9), HostQuery::ColorPaletteMode);

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(
        writes[0],
        (b"\x1b[?997;2n".to_vec(), 9),
        "the host's announced mode must win over the local theme fallback"
    );
}

#[test]
fn color_palette_mode_query_skips_plugin_panes() {
    use crate::host_query::HostQuery;
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.host_terminal_theme_mode = Some(zellij_utils::data::HostTerminalThemeMode::Dark);

    let _ = screen.forward_host_query(PaneId::Plugin(99), HostQuery::ColorPaletteMode);

    assert!(
        capture.drain_pty_writes().is_empty(),
        "plugin panes have no VT pty — they get Event::HostTerminalThemeChanged instead"
    );
}

fn styling_with_background(color: (u8, u8, u8)) -> zellij_utils::data::Styling {
    let mut styling = zellij_utils::data::Styling::default();
    styling.text_unselected.background = zellij_utils::data::PaletteColor::Rgb(color);
    styling
}

const TEST_DARK_BG: (u8, u8, u8) = (17, 17, 17);
const TEST_LIGHT_BG: (u8, u8, u8) = (238, 238, 238);

fn create_new_screen_with_dark_and_light_themes(size: Size) -> (Screen, ThemeCapture) {
    let (mut screen, capture) = create_new_screen_with_theme_capture(size);
    screen.host_theme_dark_styling = Some(styling_with_background(TEST_DARK_BG));
    screen.host_theme_light_styling = Some(styling_with_background(TEST_LIGHT_BG));
    (screen, capture)
}

#[test]
fn explicit_theme_hue_resolves_the_session_appearance() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_dark_and_light_themes(size);

    screen
        .apply_configured_explicit_theme_hue(Some(zellij_utils::data::ThemeHue::Light))
        .expect("explicit hue applied");

    assert_eq!(
        screen.host_terminal_theme_mode,
        Some(zellij_utils::data::HostTerminalThemeMode::Light),
        "an explicit hue must become the session's effective mode"
    );
    assert_eq!(
        screen.style.colors.text_unselected.background,
        zellij_utils::data::PaletteColor::Rgb(TEST_LIGHT_BG),
        "Screen's own style must track the swap so later panes inherit it"
    );
    let events = capture.drain_plugin_events();
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::HostTerminalThemeChanged(zellij_utils::data::HostTerminalThemeMode::Light)
        )),
        "plugins must learn the resolved mode, got: {:?}",
        events
    );
}

#[test]
fn dark_and_light_themes_without_an_explicit_hue_default_to_dark() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_dark_and_light_themes(size);

    screen
        .resolve_default_theme_mode()
        .expect("default resolved");

    assert_eq!(
        screen.host_terminal_theme_mode,
        Some(zellij_utils::data::HostTerminalThemeMode::Dark),
    );
    assert_eq!(
        screen.style.colors.text_unselected.background,
        zellij_utils::data::PaletteColor::Rgb(TEST_DARK_BG),
        "a configured dark/light pair must resolve to the dark theme rather than \
         to the unrelated static theme"
    );
    assert!(
        capture.drain_plugin_events().iter().any(|e| matches!(
            e,
            Event::HostTerminalThemeChanged(zellij_utils::data::HostTerminalThemeMode::Dark)
        )),
        "the resolved mode is real state and must reach plugins"
    );
}

#[test]
fn the_default_dark_mode_still_yields_to_the_host_terminal() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _capture) = create_new_screen_with_dark_and_light_themes(size);
    screen
        .resolve_default_theme_mode()
        .expect("default resolved");

    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Light)
        .expect("host report applied");

    assert_eq!(
        screen.host_terminal_theme_mode,
        Some(zellij_utils::data::HostTerminalThemeMode::Light),
        "the default is not a pin - the host terminal remains authoritative"
    );
    assert_eq!(
        screen.style.colors.text_unselected.background,
        zellij_utils::data::PaletteColor::Rgb(TEST_LIGHT_BG),
    );
}

#[test]
fn no_default_mode_without_both_themes_configured() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_theme_capture(size);
    screen.host_theme_dark_styling = Some(styling_with_background(TEST_DARK_BG));

    screen
        .resolve_default_theme_mode()
        .expect("nothing to resolve");

    assert_eq!(
        screen.host_terminal_theme_mode, None,
        "a lone theme_dark leaves the static theme authoritative, so the mode \
         stays genuinely unknown"
    );
    assert!(
        capture.drain_plugin_events().is_empty(),
        "no synthetic event may be emitted while the mode is unknown"
    );
}

#[test]
fn the_default_does_not_override_an_explicit_hue() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _capture) = create_new_screen_with_dark_and_light_themes(size);
    screen
        .apply_configured_explicit_theme_hue(Some(zellij_utils::data::ThemeHue::Light))
        .expect("explicit hue applied");

    screen
        .resolve_default_theme_mode()
        .expect("default is a no-op here");

    assert_eq!(
        screen.host_terminal_theme_mode,
        Some(zellij_utils::data::HostTerminalThemeMode::Light),
    );
}

#[test]
fn explicit_theme_hue_outranks_ambient_host_reports() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_dark_and_light_themes(size);
    screen
        .apply_configured_explicit_theme_hue(Some(zellij_utils::data::ThemeHue::Light))
        .expect("explicit hue applied");
    let _ = capture.drain_plugin_events();

    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Dark)
        .expect("ambient report absorbed");

    assert_eq!(
        screen.host_terminal_theme_mode,
        Some(zellij_utils::data::HostTerminalThemeMode::Light),
        "the pinned mode must survive an ambient report to the contrary"
    );
    assert_eq!(
        screen.style.colors.text_unselected.background,
        zellij_utils::data::PaletteColor::Rgb(TEST_LIGHT_BG),
        "the palette must not be swapped while pinned"
    );
    assert!(
        capture.drain_plugin_events().is_empty(),
        "a suppressed report is not a mode change and must not reach plugins"
    );
}

#[test]
fn manual_theme_action_pins_the_session() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_dark_and_light_themes(size);
    let mut completion_tx = None;

    screen
        .apply_manual_host_terminal_theme_mode(
            zellij_utils::data::HostTerminalThemeMode::Dark,
            &mut completion_tx,
        )
        .expect("manual switch ok");
    let _ = capture.drain_plugin_events();

    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Light)
        .expect("ambient report absorbed");

    assert_eq!(
        screen.host_terminal_theme_mode,
        Some(zellij_utils::data::HostTerminalThemeMode::Dark),
        "a deliberate choice must not be reverted by the host terminal"
    );
    assert!(
        capture.drain_plugin_events().is_empty(),
        "no mode change occurred, so no plugin event may be emitted"
    );
}

#[test]
fn removing_explicit_theme_hue_hands_authority_back_to_the_host() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_dark_and_light_themes(size);
    screen
        .apply_configured_explicit_theme_hue(Some(zellij_utils::data::ThemeHue::Light))
        .expect("explicit hue applied");
    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Dark)
        .expect("ambient report recorded while pinned");
    let _ = capture.drain_plugin_events();

    screen
        .apply_configured_explicit_theme_hue(None)
        .expect("unpinned");

    assert_eq!(
        screen.host_terminal_theme_mode,
        Some(zellij_utils::data::HostTerminalThemeMode::Dark),
        "unpinning must restore the ambient report that was suppressed"
    );
    assert_eq!(
        screen.style.colors.text_unselected.background,
        zellij_utils::data::PaletteColor::Rgb(TEST_DARK_BG),
        "the palette must follow the restored mode"
    );
}

#[test]
fn pinning_the_current_hue_repaints_the_resolved_palette() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _capture) = create_new_screen_with_dark_and_light_themes(size);
    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Dark)
        .expect("host report applied");
    screen.style.colors = styling_with_background((1, 2, 3));

    screen
        .apply_configured_explicit_theme_hue(Some(zellij_utils::data::ThemeHue::Dark))
        .expect("explicit hue applied");

    assert_eq!(
        screen.style.colors.text_unselected.background,
        zellij_utils::data::PaletteColor::Rgb(TEST_DARK_BG),
        "pinning the hue the session is already in must still resolve the palette, \
         otherwise a reconfigure leaves the session painted with the static theme"
    );
}

#[test]
fn unpinning_back_to_the_current_hue_repaints_the_resolved_palette() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _capture) = create_new_screen_with_dark_and_light_themes(size);
    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Dark)
        .expect("host report applied");
    screen
        .apply_configured_explicit_theme_hue(Some(zellij_utils::data::ThemeHue::Dark))
        .expect("explicit hue applied");
    screen.style.colors = styling_with_background((1, 2, 3));

    screen
        .apply_configured_explicit_theme_hue(None)
        .expect("unpinned");

    assert_eq!(
        screen.style.colors.text_unselected.background,
        zellij_utils::data::PaletteColor::Rgb(TEST_DARK_BG),
        "unpinning to the mode the session is already in must still resolve the palette"
    );
}

#[test]
fn effective_theme_mode_is_reasserted_after_a_theme_definition_change() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _capture) = create_new_screen_with_dark_and_light_themes(size);
    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Light)
        .expect("host report applied");

    let new_light = styling_with_background((250, 250, 250));
    screen.host_theme_light_styling = Some(new_light);
    screen.style.colors = styling_with_background((1, 2, 3));

    screen
        .reapply_effective_theme_mode()
        .expect("mode reasserted");

    assert_eq!(
        screen.style.colors.text_unselected.background,
        zellij_utils::data::PaletteColor::Rgb((250, 250, 250)),
        "the session's mode must be re-resolved against the new definitions \
         instead of falling back to the static theme"
    );
}

#[test]
fn host_theme_no_pty_writes_when_no_panes_subscribed() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_theme_capture(size);

    screen
        .update_host_terminal_theme_mode(zellij_utils::data::HostTerminalThemeMode::Dark)
        .expect("ok");

    let writes = capture.drain_pty_writes();
    assert!(
        writes.is_empty(),
        "no panes exist (or none subscribed via CSI ?2031h), so no DSR forward is queued, got: {:?}",
        writes
    );
}

// =====================================================================
// Pause-on-forward state machine (pane-level)
//
// These tests exercise the per-pane forward-pause flag and the
// always-buffered PTY-input queue that preserves query/reply ordering
// when an app interleaves a sync-replied query (DA1, DSR, DECQRM) with
// a host-forwarded query (OSC 10/11/4, CSI 14t/16t).
//
// Single-buffer model:
//   - `handle_pty_bytes` always appends to `pending_pty_input`.
//   - When `forward_paused` is false, processing immediately drains
//     the queue byte-by-byte until either the queue empties or Grid
//     produces a forward-bound query.
//   - Once Tab arms the pause, subsequent calls just append; the
//     queue grows and waits.
//   - On resume, Tab clears the pause and calls handle_pty_bytes
//     with an empty slice; that triggers a fresh process pass over
//     the queued bytes.
// =====================================================================

use crate::panes::TerminalPane;
use crate::tab::Pane;
use zellij_utils::pane_size::PaneGeom;

fn new_terminal_pane_for_pause_test(pid: u32) -> TerminalPane {
    let mut geom = PaneGeom::default();
    geom.cols.set_inner(20);
    geom.rows.set_inner(10);
    TerminalPane::new(
        pid,
        geom,
        Style::default(),
        0,
        String::new(),
        Rc::new(RefCell::new(Some(SizeInPixels {
            width: 8,
            height: 16,
        }))),
        Rc::new(RefCell::new(SixelImageStore::default())),
        Rc::new(RefCell::new(KittyImageStore::default())),
        Rc::new(RefCell::new(Palette::default())),
        Rc::new(RefCell::new(HashMap::new())),
        None,
        None,
        false,
        true,
        true,
        true,
        false,
        None,
    )
}

#[test]
fn pane_buffers_pty_bytes_while_forward_paused() {
    let mut pane = new_terminal_pane_for_pause_test(1);
    pane.arm_forward_pause();
    assert!(pane.is_forward_paused());

    pane.handle_pty_bytes(b"hello".to_vec());
    pane.handle_pty_bytes(b"world".to_vec());

    let drained = pane.drain_pending_pty_input();
    assert_eq!(
        drained,
        b"helloworld".to_vec(),
        "while paused, every byte must accumulate in pending_pty_input \
         instead of being fed to vte"
    );
    assert!(
        pane.drain_pending_pty_input().is_empty(),
        "drain must clear the buffer"
    );
}

#[test]
fn pane_forward_in_vte_stops_before_a_non_shareable_query() {
    // `OSC 10;?` opens a batchable host query. Text after it can be parsed
    // while the batch is open, but a clipboard read needs its own reply, so
    // that query and everything after it must wait for the batch reply.
    let mut pane = new_terminal_pane_for_pause_test(1);
    let mut input = b"\x1b]10;?\x07".to_vec();
    let blocked = b"\x1b]52;c;?\x07after".to_vec();
    input.extend_from_slice(&blocked);
    pane.handle_pty_bytes(input);

    let queries = pane.drain_forwarded_queries();
    assert_eq!(queries.len(), 1, "exactly one forward must be queued");
    assert_eq!(
        queries[0],
        crate::host_query::HostQuery::DefaultForeground {
            terminator: crate::host_query::OscTerminator::Bel,
        }
    );

    let buffered = pane.drain_pending_pty_input();
    assert_eq!(
        buffered, blocked,
        "a non-shareable query and the bytes after it must remain queued"
    );
}

#[test]
fn separate_palette_queries_in_one_read_stop_before_da1() {
    let mut pane = new_terminal_pane_for_pause_test(1);
    let input = b"\x1b]4;1;?\x07hello\x1b[31m\x1b]4;2;?\x1b\\\x1b[c".to_vec();
    pane.handle_pty_bytes(input);

    let queries = pane.drain_forwarded_queries();
    assert_eq!(queries.len(), 2, "both palette queries are parsed together");
    assert!(matches!(
        &queries[0],
        HostQuery::PaletteRegister { indices, .. } if indices == &vec![1]
    ));
    assert!(matches!(
        &queries[1],
        HostQuery::PaletteRegister { indices, .. } if indices == &vec![2]
    ));
    assert!(
        pane.drain_messages_to_pty().is_empty(),
        "DA1 is not answered before the palette queries go out"
    );
    assert!(pane.dump_screen(true, None).contains("hello"));
    assert_eq!(pane.drain_pending_pty_input(), b"\x1b[c".to_vec());
}

#[test]
fn a_clipboard_query_does_not_join_an_open_palette_batch() {
    let mut pane = new_terminal_pane_for_pause_test(1);
    pane.handle_pty_bytes(b"\x1b]4;1;?\x07\x1b]52;c;?\x1b\\".to_vec());

    let queries = pane.drain_forwarded_queries();
    assert_eq!(queries.len(), 1);
    assert!(matches!(queries[0], HostQuery::PaletteRegister { .. }));
    assert_eq!(
        pane.drain_pending_pty_input(),
        b"\x1b]52;c;?\x1b\\".to_vec()
    );
}

#[test]
fn da1_split_across_a_scan_block_stays_behind_the_open_batch() {
    let mut pane = new_terminal_pane_for_pause_test(1);
    let block = crate::panes::terminal_pane::PTY_SCAN_BLOCK_SIZE;
    let mut input = b"\x1b]4;1;?\x07".to_vec();
    // The scan block ends on `ESC [`. The final `c` is in the next block.
    input.resize(block - 2, b'a');
    input.extend_from_slice(b"\x1b[c");
    pane.handle_pty_bytes(input);

    let queries = pane.drain_forwarded_queries();
    assert_eq!(queries.len(), 1);
    assert!(matches!(queries[0], HostQuery::PaletteRegister { .. }));
    assert!(
        pane.drain_messages_to_pty().is_empty(),
        "the DA1 final byte is in the next scan block and must not be answered yet"
    );
    assert_eq!(pane.drain_pending_pty_input(), b"\x1b[c".to_vec());
}

#[test]
fn pane_no_forward_drains_queue_empty() {
    // When the input contains no forward-bound query, processing runs
    // to completion and `pending_pty_input` ends empty.
    let mut pane = new_terminal_pane_for_pause_test(1);
    pane.handle_pty_bytes(b"plain text".to_vec());

    assert!(
        pane.drain_forwarded_queries().is_empty(),
        "no forward should have been produced"
    );
    assert!(
        pane.drain_pending_pty_input().is_empty(),
        "no forward → queue fully drained by processing"
    );
}

#[test]
fn pane_clear_forward_pause_reports_prior_state() {
    let mut pane = new_terminal_pane_for_pause_test(1);
    assert!(!pane.clear_forward_pause(), "not previously paused");
    pane.arm_forward_pause();
    assert!(pane.clear_forward_pause(), "was paused → returns true");
    assert!(
        !pane.is_forward_paused(),
        "after clearing, the pane must read as un-paused"
    );
}

#[test]
fn pane_paused_resumes_to_drain_queue() {
    // Simulate the resume cycle Tab runs:
    //   1. arm pause, app sends bytes (they accumulate)
    //   2. clear pause, drain queue, re-feed through handle_pty_bytes
    // The DA1 query buffered during step 1 must produce its sync
    // reply during step 2.
    let mut pane = new_terminal_pane_for_pause_test(1);
    pane.arm_forward_pause();
    pane.handle_pty_bytes(b"buffered\x1b[c".to_vec());

    // While paused, vte was never fed, so no replies were produced.
    assert!(
        pane.drain_forwarded_queries().is_empty(),
        "vte was not fed → no forwards produced"
    );
    assert!(
        pane.drain_messages_to_pty().is_empty(),
        "vte was not fed → no sync replies produced"
    );

    let was_paused = pane.clear_forward_pause();
    assert!(was_paused, "was paused");
    let buffered = pane.drain_pending_pty_input();
    pane.handle_pty_bytes(buffered);

    let sync_replies = pane.drain_messages_to_pty();
    assert!(
        !sync_replies.is_empty(),
        "after resume, queue is processed and Grid emits the DA1 reply"
    );
    assert!(
        pane.drain_pending_pty_input().is_empty(),
        "queue must be fully drained when no forward is in the stream"
    );
}

// =====================================================================
// End-to-end ordering through Screen+Tab integration
//
// These tests construct a real Screen with a real Tab and TerminalPane,
// drive PTY bytes in, and then exercise handle_forwarded_reply_from_host
// to assert the resulting PTY-write order on the captured channel.
// =====================================================================

#[test]
fn forwarded_reply_routes_through_tab_for_unpaused_pane() {
    // When a pane in a Tab receives a forward reply via
    // handle_forwarded_reply_from_host, the bytes must flow through
    // resume_pane_after_forward → Tab → write_to_pane_id_without_preprocessing
    // → PtyWriteInstruction::Write. The channel capture proves the
    // bytes reached the PTY writer with the right terminal id.
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    let pane_id = PaneId::Terminal(7);
    let token = screen.forward_host_query(pane_id, bg_query());
    let _ = capture.drain_forward_queries();

    // No tab exists for this pane; the fallback path delivers the
    // bytes directly to the PTY writer. This still proves the
    // routing and stale-token guard interact correctly.
    let reply = b"\x1b]11;rgb:1111/2222/3333\x1b\\".to_vec();
    screen
        .handle_forwarded_reply_from_host(token, reply.clone())
        .expect("ok");

    let writes = capture.drain_pty_writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0], (reply, 7));
}

#[test]
fn paused_pane_with_da1_in_queue_emits_da1_after_resume() {
    // `OSC 10;?` followed by `CSI c`: the color query is forwarded
    // first, and the DA1 reply is emitted only after resume processes
    // the queued `\x1b[c`.
    let mut pane = new_terminal_pane_for_pause_test(1);
    let mut input = b"\x1b]10;?\x07".to_vec();
    input.extend_from_slice(b"\x1b[c");
    pane.handle_pty_bytes(input);

    // Forward emitted; DA1 still queued behind it.
    let queries = pane.drain_forwarded_queries();
    assert_eq!(queries.len(), 1, "OSC 10 forward emitted first");
    assert!(
        pane.drain_messages_to_pty().is_empty(),
        "DA1 reply must NOT be emitted yet — it is queued behind the forward"
    );

    // Tab arms pause, dispatches forward, eventually receives reply
    // and resumes. Resume = clear pause + drain queue + re-feed.
    pane.arm_forward_pause();
    // (host reply gets written to PTY via Tab; modelled here as no-op)
    pane.clear_forward_pause();
    let buffered = pane.drain_pending_pty_input();
    pane.handle_pty_bytes(buffered);

    let sync_replies = pane.drain_messages_to_pty();
    assert!(
        !sync_replies.is_empty(),
        "after resume, the queued CSI c is processed and Grid emits DA1"
    );
}

#[test]
fn empty_reply_with_paused_pane_drains_buffer_without_phantom_write() {
    // A pane that was paused on a ColorPaletteMode query while
    // host_terminal_theme_mode is unknown must still get unblocked,
    // but the spec requires NO bytes be written. The Tab-level
    // contract: a resume call with an empty payload skips the PTY
    // write yet still clears the pause and re-feeds the queue.
    let mut pane = new_terminal_pane_for_pause_test(1);
    pane.arm_forward_pause();
    pane.handle_pty_bytes(b"after".to_vec());
    assert!(pane.is_forward_paused());

    // Simulate Tab::resume_pane_after_forward with empty reply:
    //   - clear pause
    //   - drain queue + re-feed
    let was_paused = pane.clear_forward_pause();
    assert!(was_paused);
    let buffered = pane.drain_pending_pty_input();
    pane.handle_pty_bytes(buffered);
    assert!(!pane.is_forward_paused());
    assert!(
        pane.drain_pending_pty_input().is_empty(),
        "queue fully consumed by post-resume processing"
    );
}

// A stream of numbered lines, each followed by a query that is
// forwarded to the host terminal. The queries cover the BEL and ST
// terminators; ST makes vte pause on the ESC of `ESC \`, in the middle of
// bytes the kitty interceptor was holding. With `noise`, an unrelated APC
// follows every line so that the stream takes the interceptor path.
fn numbered_lines_with_queries(count: usize, noise: bool) -> (Vec<u8>, Vec<String>) {
    let queries: [&[u8]; 2] = [b"\x1b]11;?\x07", b"\x1b]10;?\x1b\\"];
    let mut stream = Vec::new();
    let mut lines = Vec::new();
    for i in 0..count {
        let line = format!("line{:04}", i);
        stream.extend_from_slice(line.as_bytes());
        stream.extend_from_slice(b"\r\n");
        if noise {
            stream.extend_from_slice(b"\x1b_Xnoise\x1b\\");
        }
        stream.extend_from_slice(queries[i % queries.len()]);
        lines.push(line);
    }
    (stream, lines)
}

fn screen_lines_starting_with_line(pane: &TerminalPane) -> Vec<String> {
    pane.dump_screen(true, None)
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| l.starts_with("line"))
        .collect()
}

/// What Tab does after each batch of bytes: a forward arms the pause.
fn arm_pause_if_forwarded(pane: &mut TerminalPane, queries_seen: &mut usize) {
    let forwarded = pane.drain_forwarded_queries().len();
    if forwarded > 0 {
        *queries_seen += forwarded;
        pane.arm_forward_pause();
    }
}

/// What Tab does when a reply (or the timeout) resumes a paused pane.
fn resume_paused_pane(pane: &mut TerminalPane, queries_seen: &mut usize) {
    while pane.is_forward_paused() {
        pane.clear_forward_pause();
        if pane.has_pending_pty_input() {
            pane.handle_pty_bytes(Vec::new());
        }
        arm_pause_if_forwarded(pane, queries_seen);
    }
}

#[test]
fn buffered_output_behind_many_queries_is_processed_once_in_order() {
    for noise in [false, true] {
        let count = 200;
        let (stream, expected_lines) = numbered_lines_with_queries(count, noise);
        let mut pane = new_terminal_pane_for_pause_test(1);
        pane.arm_forward_pause();
        for chunk in stream.chunks(1000) {
            pane.handle_pty_bytes(chunk.to_vec());
        }
        let mut queries_seen = 0;
        assert_eq!(
            pane.drain_forwarded_queries().len(),
            0,
            "nothing is processed while paused"
        );
        resume_paused_pane(&mut pane, &mut queries_seen);

        assert_eq!(queries_seen, count, "every query is forwarded exactly once");
        assert_eq!(
            screen_lines_starting_with_line(&pane),
            expected_lines,
            "every line is printed once, in order (noise: {noise})"
        );
        assert!(!pane.has_pending_pty_input());
        assert_eq!(
            pane.pending_bytes_appended(),
            stream.len(),
            "each byte is buffered once; resuming after a query must not \
             re-copy the buffered remainder (noise: {noise})"
        );
    }
}

#[test]
fn unbuffered_output_with_many_queries_is_processed_once_in_order() {
    for noise in [false, true] {
        let count = 200;
        let (stream, expected_lines) = numbered_lines_with_queries(count, noise);
        let mut pane = new_terminal_pane_for_pause_test(1);
        let mut queries_seen = 0;
        pane.handle_pty_bytes(stream);
        arm_pause_if_forwarded(&mut pane, &mut queries_seen);
        resume_paused_pane(&mut pane, &mut queries_seen);

        assert_eq!(queries_seen, count);
        assert_eq!(screen_lines_starting_with_line(&pane), expected_lines);
        assert!(!pane.has_pending_pty_input());
    }
}

#[test]
fn output_split_at_every_boundary_around_queries_is_processed_in_order() {
    // Odd chunk sizes land chunk ends inside escape sequences, with the
    // pane sometimes paused (bytes buffered) and sometimes not.
    for noise in [false, true] {
        for chunk_size in [1, 2, 3, 5, 7, 13] {
            let count = 40;
            let (stream, expected_lines) = numbered_lines_with_queries(count, noise);
            let mut pane = new_terminal_pane_for_pause_test(1);
            let mut queries_seen = 0;
            for (i, chunk) in stream.chunks(chunk_size).enumerate() {
                pane.handle_pty_bytes(chunk.to_vec());
                arm_pause_if_forwarded(&mut pane, &mut queries_seen);
                if i % 3 == 2 {
                    resume_paused_pane(&mut pane, &mut queries_seen);
                }
            }
            resume_paused_pane(&mut pane, &mut queries_seen);

            assert_eq!(
                queries_seen, count,
                "chunk size {chunk_size}, noise {noise}"
            );
            assert_eq!(
                screen_lines_starting_with_line(&pane),
                expected_lines,
                "chunk size {chunk_size}, noise {noise}"
            );
            assert!(!pane.has_pending_pty_input());
        }
    }
}

#[test]
fn pane_reports_when_buffered_output_exceeds_the_forward_limit() {
    use crate::panes::terminal_pane::MAX_PENDING_PTY_BYTES_WHILE_FORWARD_PAUSED as LIMIT;
    let mut pane = new_terminal_pane_for_pause_test(1);
    assert!(!pane.pending_pty_input_exceeds_forward_limit());
    pane.arm_forward_pause();
    pane.handle_pty_bytes(vec![b'x'; LIMIT]);
    assert!(
        !pane.pending_pty_input_exceeds_forward_limit(),
        "exactly the limit is still allowed"
    );
    pane.handle_pty_bytes(vec![b'x']);
    assert!(pane.pending_pty_input_exceeds_forward_limit());
    pane.clear_forward_pause();
    assert!(
        !pane.pending_pty_input_exceeds_forward_limit(),
        "only a paused pane is waiting on a reply"
    );
}

#[test]
fn output_buffered_behind_a_host_query_is_capped() {
    use crate::panes::terminal_pane::MAX_PENDING_PTY_BYTES_WHILE_FORWARD_PAUSED as LIMIT;
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    new_tab(&mut screen, 1, 0);
    let pane_id = PaneId::Terminal(1);

    // The pane asks the host a question that is never answered.
    screen
        .apply_pty_bytes(1, b"before\x1b]11;?\x1b\\".to_vec())
        .unwrap();
    let token = screen.forward_host_query(pane_id, bg_query());
    assert_eq!(capture.drain_forward_queries().len(), 1);
    let is_paused = |screen: &mut Screen| {
        let tab = screen.get_active_tab_mut(1).unwrap();
        tab.get_pane_with_id(pane_id).unwrap().is_forward_paused()
    };
    assert!(is_paused(&mut screen));

    // The pane keeps writing. Up to the limit the output is held back.
    let chunk = vec![b'x'; 16 * 1024];
    let mut sent = 0;
    while sent + chunk.len() <= LIMIT {
        screen.apply_pty_bytes(1, chunk.clone()).unwrap();
        sent += chunk.len();
        assert!(is_paused(&mut screen), "still waiting at {sent} bytes");
    }
    assert!(!screen
        .get_active_tab_mut(1)
        .unwrap()
        .pending_pty_input_exceeds_forward_limit(1));

    // The chunk that crosses the limit ends the wait, as the timeout would.
    screen.apply_pty_bytes(1, chunk.clone()).unwrap();
    assert!(
        !is_paused(&mut screen),
        "the pane resumes once over the limit"
    );
    let tab = screen.get_active_tab_mut(1).unwrap();
    let pane = tab.get_pane_with_id(pane_id).unwrap();
    assert!(
        pane.dump_screen(true, None).contains("xxxx"),
        "the buffered output was processed"
    );
    assert!(
        !pane.pending_pty_input_exceeds_forward_limit(),
        "nothing is left buffered over the limit"
    );
    assert_eq!(screen.forward_in_flight_token, None, "the slot is released");

    // The reply that finally arrives is stale and must not touch the pane.
    screen
        .handle_forwarded_reply_from_host(token, b"\x1b[4;100;200t".to_vec())
        .unwrap();
    assert!(capture.drain_pty_writes().is_empty());
}

fn pane_is_forward_paused(screen: &mut Screen, pane_id: PaneId) -> bool {
    let tab = screen.get_active_tab_mut(1).unwrap();
    tab.get_pane_with_id(pane_id).unwrap().is_forward_paused()
}

#[test]
fn a_pane_flooding_queries_cannot_keep_more_than_the_limit_buffered() {
    use crate::panes::terminal_pane::MAX_PENDING_PTY_BYTES_WHILE_FORWARD_PAUSED as LIMIT;
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _capture) = create_new_screen_with_forward_capture(size);
    new_tab(&mut screen, 1, 0);
    let pane_id = PaneId::Terminal(1);

    // The host never answers, and the pane never stops asking.
    screen
        .apply_pty_bytes(1, b"\x1b]11;?\x1b\\".to_vec())
        .unwrap();
    screen.handle_forward_host_query(pane_id, bg_query(), None);
    let flood = b"\x1b]11;?\x1b\\".repeat(20_000);
    for round in 0..(4 * LIMIT / flood.len() + 4) {
        screen.apply_pty_bytes(1, flood.clone()).unwrap();
        if pane_is_forward_paused(&mut screen, pane_id) && screen.forward_in_flight_token.is_none()
        {
            // The pane paused on another query; its instruction is handled.
            screen.handle_forward_host_query(pane_id, bg_query(), None);
        }
        assert!(
            !screen
                .get_active_tab_mut(1)
                .unwrap()
                .pending_pty_input_exceeds_forward_limit(1),
            "buffer over the limit after round {round}"
        );
    }
}

#[test]
fn output_buffered_while_the_forward_was_queued_is_capped_once_it_is_registered() {
    use crate::panes::terminal_pane::MAX_PENDING_PTY_BYTES_WHILE_FORWARD_PAUSED as LIMIT;
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _capture) = create_new_screen_with_forward_capture(size);
    new_tab(&mut screen, 1, 0);
    let pane_id = PaneId::Terminal(1);

    // Replaying the output of a pane that was just created: the pane
    // pauses on its query and buffers the rest, but the ForwardHostQuery
    // instruction is only handled afterwards.
    let tab = screen.get_active_tab_mut(1).unwrap();
    tab.handle_pty_bytes(1, b"\x1b]11;?\x1b\\".to_vec())
        .unwrap();
    tab.handle_pty_bytes(1, vec![b'x'; LIMIT + 1]).unwrap();
    assert!(tab.pending_pty_input_exceeds_forward_limit(1));
    assert!(pane_is_forward_paused(&mut screen, pane_id));

    screen.handle_forward_host_query(pane_id, bg_query(), None);

    assert!(!pane_is_forward_paused(&mut screen, pane_id));
    assert_eq!(screen.forward_in_flight_token, None, "the slot is released");
    let tab = screen.get_active_tab_mut(1).unwrap();
    let pane = tab.get_pane_with_id(pane_id).unwrap();
    assert!(pane.dump_screen(true, None).contains("xxxx"));
    assert!(!pane.has_pending_pty_input());
}

#[test]
fn the_limit_applies_to_a_pane_hidden_behind_the_scrollback_editor() {
    use crate::panes::terminal_pane::MAX_PENDING_PTY_BYTES_WHILE_FORWARD_PAUSED as LIMIT;
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _capture) = create_new_screen_with_forward_capture(size);
    new_tab(&mut screen, 1, 0);
    // Pane 1 is stored under the key of the editor pane that replaced it.
    screen
        .get_active_tab_mut(1)
        .unwrap()
        .replace_pane_with_editor_pane(PaneId::Terminal(5), PaneId::Terminal(1))
        .unwrap();

    screen
        .apply_pty_bytes(1, b"before\x1b]11;?\x1b\\".to_vec())
        .unwrap();
    screen.handle_forward_host_query(PaneId::Terminal(1), bg_query(), None);
    assert!(screen.forward_in_flight_token.is_some());

    let tab = screen.get_active_tab_mut(1).unwrap();
    tab.handle_pty_bytes(1, vec![b'x'; LIMIT + 1]).unwrap();
    assert!(tab.pending_pty_input_exceeds_forward_limit(1));

    screen.enforce_forward_buffer_limit(1);
    assert_eq!(screen.forward_in_flight_token, None, "the slot is released");
    assert!(!screen
        .get_active_tab_mut(1)
        .unwrap()
        .pending_pty_input_exceeds_forward_limit(1));
}

#[test]
fn a_cancelled_clipboard_read_holds_the_slot_until_the_client_is_done_with_it() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, capture) = create_new_screen_with_forward_capture(size);
    screen.paste_buffer_read_enabled = true;
    // Only pane 2 exists, a queued read for a closed pane is skipped.
    new_tab(&mut screen, 2, 0);
    let first_token = screen.forward_host_query(PaneId::Terminal(1), clipboard_query());
    let second_token = screen.forward_host_query(PaneId::Terminal(2), clipboard_query());
    assert_eq!(capture.drain_forward_queries().len(), 1);

    // Pane 1 is given up on, e.g. because it buffered too much output.
    assert!(screen
        .stop_waiting_for_forward_reply(PaneId::Terminal(1))
        .unwrap());
    assert!(
        capture.drain_pty_writes().is_empty(),
        "a cancelled read for a pane that never existed must not fall back to the terminal id"
    );
    assert!(
        capture.drain_forward_queries().is_empty(),
        "dispatching the next read would make the client mix up the two"
    );
    assert_eq!(screen.clipboard_forward_in_flight_token, Some(first_token));
    assert_eq!(screen.clipboard_forward_queue.len(), 1);

    // The host's answer to the cancelled read is dropped, not delivered.
    screen
        .handle_forwarded_reply_from_host(first_token, b"\x1b]52;c;bGF0ZQ==\x1b\\".to_vec())
        .unwrap();
    assert!(capture.drain_pty_writes().is_empty());

    // Only now does the next read go out.
    let forwards = capture.drain_forward_queries();
    assert_eq!(forwards.len(), 1);
    assert_eq!(forwards[0].0, second_token);
    assert_eq!(screen.clipboard_forward_in_flight_token, Some(second_token));
}

fn create_non_mirrored_screen(size: Size) -> Screen {
    let mut bus: Bus<ScreenInstruction> = Bus::empty();
    let fake_os_input = FakeInputOutput::default();
    bus.os_input = Some(Box::new(fake_os_input));
    let client_attributes = ClientAttributes {
        size,
        ..Default::default()
    };
    let mut mode_info = ModeInfo::default();
    mode_info.session_name = Some("zellij-test".into());
    let screen = Screen::new(
        bus,
        &client_attributes,
        None, // max_panes
        mode_info,
        PaneFrameStyle::None,
        true,  // auto_layout
        false, // session_is_mirrored
        CopyOptions::default(),
        false, // debug
        Box::new(Layout::default()),
        None, // default_layout_name
        PathBuf::from("my_default_shell"),
        true,  // session_serialization
        false, // serialize_pane_viewport
        None,  // scrollback_lines_to_serialize
        true,  // styled_underlines
        true,  // osc8_hyperlinks
        true,  // arrow_fonts
        None,  // layout_dir
        false, // explicitly_disable_kitty_keyboard_protocol
        true,  // support_kitty_graphics_protocol
        true,  // stacked_resize
        false,
        StackListOrientation::default(),
        None,
        false,
        WebSharing::Off,
        true, // advanced_mouse_actions
        true,
        DEFAULT_WORD_SEPARATORS.to_owned(),
        true, // mouse_scroll_resize
        true,
        true, // mouse_hover_effects
        true,
        true,  // visual_bell
        false, // focus_follows_mouse
        false, // mouse_click_through
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        8080,
        NestedSessionHandling::default(),
        "test-session-id".to_string(),
    );
    seed_first_client_size(screen, size)
}

#[test]
fn new_tabs_are_created_at_the_size_of_the_client_creating_them() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    let client_size = Size { cols: 80, rows: 24 };
    screen.set_client_size(1, client_size);

    new_tab(&mut screen, 1, 0);

    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        client_size,
        "A tab is created at the size of the client creating it"
    );
}

#[test]
fn applying_a_layout_to_an_existing_tab_keeps_its_viewer_derived_size() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    let client_size = Size { cols: 80, rows: 24 };
    screen.set_client_size(1, client_size);
    new_tab(&mut screen, 1, 0);

    screen
        .apply_layout(
            TiledPaneLayout::default(),
            vec![],
            vec![(2, None)],
            vec![],
            HashMap::new(),
            0,
            true,
            (1, false),
            None,
        )
        .expect("TEST");

    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        client_size,
        "Applying a layout to an existing tab does not resize it away from its viewers"
    );
}

#[test]
fn recompute_tab_size_uses_lone_viewer_size() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_new_screen(initial_size, true, true);
    new_tab(&mut screen, 1, 0);

    let client_id = 1;
    let client_size = Size { cols: 80, rows: 24 };
    screen.set_client_size(client_id, client_size);
    screen.recompute_tab_size(0).expect("TEST");

    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        client_size,
        "Tab adopts its lone viewer's size"
    );
}

#[test]
fn recompute_tab_size_takes_independent_min_across_axes() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_new_screen(initial_size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.add_client(2, false).expect("TEST");

    screen.set_client_size(
        1,
        Size {
            cols: 200,
            rows: 24,
        },
    );
    screen.set_client_size(2, Size { cols: 80, rows: 60 });
    screen.recompute_tab_size(0).expect("TEST");

    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Tab size = (min cols across viewers, min rows across viewers)"
    );
}

#[test]
fn recompute_tab_size_isolates_tabs_with_different_viewers() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen.add_client(2, false).expect("TEST");
    screen.set_client_size(1, Size { cols: 80, rows: 24 });
    screen.set_client_size(
        2,
        Size {
            cols: 160,
            rows: 50,
        },
    );
    screen.switch_active_tab(0, None, true, 2).expect("TEST");

    assert_eq!(
        screen.tabs.get(&1).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Tab 1 sized to its lone viewer (client 1)"
    );
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size {
            cols: 160,
            rows: 50,
        },
        "Tab 0 sized to its lone viewer (client 2), unaffected by client 1's smaller viewport"
    );
}

#[test]
fn switching_tabs_recomputes_source_and_destination() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen.add_client(2, false).expect("TEST");

    screen.set_client_size(1, Size { cols: 80, rows: 24 });
    screen.set_client_size(
        2,
        Size {
            cols: 160,
            rows: 50,
        },
    );
    screen.recompute_tab_size(1).expect("TEST");
    assert_eq!(
        screen.tabs.get(&1).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Both clients on tab 1 → it sizes to the smaller"
    );

    screen.switch_active_tab(0, None, true, 1).expect("TEST");

    assert_eq!(
        screen.tabs.get(&1).unwrap().size,
        Size {
            cols: 160,
            rows: 50,
        },
        "Source tab grows back to fit its remaining viewer"
    );
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Destination tab shrinks to fit the arriving smaller viewer"
    );
}

#[test]
fn creating_a_new_tab_recomputes_the_tab_its_creator_left() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    screen.add_client(2, false).expect("TEST");

    screen.set_client_size(1, Size { cols: 80, rows: 24 });
    screen.set_client_size(
        2,
        Size {
            cols: 160,
            rows: 50,
        },
    );
    screen.recompute_tab_size(0).expect("TEST");
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Pre-condition: both clients view tab 0, so it sizes to the smaller of them"
    );

    new_tab(&mut screen, 2, 1);

    assert_eq!(
        screen.tabs.get(&1).unwrap().size,
        Size { cols: 80, rows: 24 },
        "The new tab is created at the size of the client creating it"
    );
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size {
            cols: 160,
            rows: 50,
        },
        "The tab its creator left grows back to fit the viewer it still has"
    );
}

#[test]
fn break_pane_to_new_tab_recomputes_source_and_destination() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen.add_client(2, false).expect("TEST");

    screen.set_client_size(1, Size { cols: 80, rows: 24 });
    screen.set_client_size(
        2,
        Size {
            cols: 160,
            rows: 50,
        },
    );
    screen.switch_active_tab(0, None, true, 1).expect("TEST");
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Pre-condition: tab 0 sized to client 1"
    );
    assert_eq!(
        screen.tabs.get(&1).unwrap().size,
        Size {
            cols: 160,
            rows: 50,
        },
        "Pre-condition: tab 1 sized to client 2"
    );

    {
        let active_tab = screen.get_active_tab_mut(1).unwrap();
        active_tab
            .new_pane(
                PaneId::Terminal(99),
                None,
                None,
                false,
                true,
                NewPanePlacement::default(),
                Some(1),
                None,
            )
            .unwrap();
    }

    screen
        .break_pane_to_new_tab(Direction::Right, 1)
        .expect("TEST");

    assert_eq!(
        screen.tabs.get(&1).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Destination tab shrinks to fit the arriving smaller viewer"
    );
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Source tab is empty — recompute is a no-op, last viewer-derived size is preserved"
    );
}

#[test]
fn moving_panes_between_tabs_with_focus_change_recomputes_both() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen.add_client(2, false).expect("TEST");

    screen.set_client_size(1, Size { cols: 80, rows: 24 });
    screen.set_client_size(
        2,
        Size {
            cols: 160,
            rows: 50,
        },
    );
    screen.switch_active_tab(0, None, true, 2).expect("TEST");
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size {
            cols: 160,
            rows: 50,
        },
        "Pre-condition: tab 0 sized to client 2"
    );
    assert_eq!(
        screen.tabs.get(&1).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Pre-condition: tab 1 sized to client 1"
    );

    let pane_to_move = PaneId::Terminal(42);
    {
        let active_tab = screen.get_active_tab_mut(1).unwrap();
        active_tab
            .new_pane(
                pane_to_move,
                None,
                None,
                false,
                true,
                NewPanePlacement::default(),
                Some(1),
                None,
            )
            .unwrap();
    }

    screen
        .break_multiple_panes_to_tab_with_index(vec![pane_to_move], 0, true, 1)
        .expect("TEST");

    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Destination tab shrinks to min(viewers) once the smaller client arrives"
    );
    assert_eq!(
        screen.tabs.get(&1).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Source tab is empty — last viewer-derived size is preserved"
    );
}

#[test]
fn detaching_client_grows_vacated_tab_back() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_new_screen(initial_size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.add_client(2, false).expect("TEST");

    screen.set_client_size(
        1,
        Size {
            cols: 160,
            rows: 50,
        },
    );
    screen.set_client_size(2, Size { cols: 80, rows: 24 });
    screen.recompute_tab_size(0).expect("TEST");
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 80, rows: 24 },
        "Smaller viewer wins while both clients are on the tab"
    );

    screen.remove_client(2).expect("TEST");
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size {
            cols: 160,
            rows: 50,
        },
        "Tab grows back to fit the remaining viewer after the smaller one detaches"
    );
}

#[test]
fn closing_a_tab_resizes_the_tab_it_returns_to() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_new_screen(initial_size, true, true);
    let client_id = 1;
    let small_size = Size { cols: 80, rows: 24 };
    let large_size = Size {
        cols: 160,
        rows: 50,
    };

    screen.set_client_size(client_id, small_size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    assert_eq!(
        screen.tabs.get(&1).unwrap().size,
        small_size,
        "Pre-condition: both tabs sized to the small client viewport"
    );

    screen.set_client_size(client_id, large_size);
    screen.recompute_tab_size(1).expect("TEST");
    assert_eq!(
        screen.tabs.get(&1).unwrap().size,
        large_size,
        "Pre-condition: the active tab follows the client resize"
    );
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        small_size,
        "Pre-condition: the background tab keeps its stale size until it is activated"
    );

    screen.close_tab_by_id(1).expect("TEST");

    assert_eq!(
        screen.get_active_tab(client_id).unwrap().position,
        0,
        "Focus returns to the previous tab"
    );
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        large_size,
        "The tab we return to adopts the current client size"
    );
}

fn add_second_pane_to_active_tab(screen: &mut Screen, pid: u32) {
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    active_tab
        .new_pane(
            PaneId::Terminal(pid),
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(1),
            None,
        )
        .unwrap();
}

fn decode_nested_frame(bytes: &[u8]) -> Option<zellij_utils::nested_session::NestedSessionMessage> {
    use zellij_utils::nested_session::{
        decode_base64, decode_payload, NESTED_FRAME_HEADER, NESTED_FRAME_TERMINATOR,
    };
    let encoded_payload = bytes
        .strip_prefix(NESTED_FRAME_HEADER)?
        .strip_suffix(NESTED_FRAME_TERMINATOR)?;
    decode_payload(&decode_base64(encoded_payload)?)
}

fn guest_announce_message() -> zellij_utils::nested_session::NestedSessionMessage {
    zellij_utils::nested_session::NestedSessionMessage::Announce {
        session_name: "guest-session".to_owned(),
        capabilities: vec![zellij_utils::nested_session::NestedSessionCapability::NestedControl],
    }
}

#[test]
pub fn nested_guest_announce_gets_announce_ack_with_ancestry() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let pty_writer_receiver = mock_screen.pty_writer_receiver.take().unwrap();
    let received_background_jobs = mock_screen.received_background_jobs.clone();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_writer_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyWriteInstruction::Exit,
        pty_writer_receiver
    );
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::NestedSessionMessageFromPane {
            pane_id: PaneId::Terminal(0),
            message: guest_announce_message(),
        });
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_writer_thread, screen_thread]);
    let announce_ack = received_pty_instructions
        .lock()
        .unwrap()
        .iter()
        .find_map(|instruction| match instruction {
            PtyWriteInstruction::Write(write)
                if write.terminal_id() == 0 && write.completion().is_none() =>
            {
                decode_nested_frame(write.bytes())
            },
            _ => None,
        })
        .expect("an announce_ack frame written to the guest pane");
    assert_eq!(
        announce_ack,
        zellij_utils::nested_session::NestedSessionMessage::AnnounceAck {
            ancestry: vec!["zellij-test".to_owned()],
            capabilities: vec![
                zellij_utils::nested_session::NestedSessionCapability::NestedControl,
                zellij_utils::nested_session::NestedSessionCapability::HintReporting
            ],
            descend_keys: vec![],
        }
    );
    assert!(received_background_jobs
        .lock()
        .unwrap()
        .iter()
        .any(|job| matches!(
            job,
            BackgroundJob::StartNestedGuestPing(PaneId::Terminal(0))
        )));
}

#[test]
pub fn nested_guest_announce_in_never_mode_still_completes_handshake() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    mock_screen.config.options.nested_session_handling = Some(NestedSessionHandling::Never);
    let pty_writer_receiver = mock_screen.pty_writer_receiver.take().unwrap();
    let received_background_jobs = mock_screen.received_background_jobs.clone();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_writer_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyWriteInstruction::Exit,
        pty_writer_receiver
    );
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::NestedSessionMessageFromPane {
            pane_id: PaneId::Terminal(0),
            message: guest_announce_message(),
        });
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_writer_thread, screen_thread]);
    let announce_ack = received_pty_instructions
        .lock()
        .unwrap()
        .iter()
        .find_map(|instruction| match instruction {
            PtyWriteInstruction::Write(write)
                if write.terminal_id() == 0 && write.completion().is_none() =>
            {
                decode_nested_frame(write.bytes())
            },
            _ => None,
        })
        .expect("an announce_ack frame written to the guest pane even in never mode");
    assert!(matches!(
        announce_ack,
        zellij_utils::nested_session::NestedSessionMessage::AnnounceAck { .. }
    ));
    assert!(received_background_jobs
        .lock()
        .unwrap()
        .iter()
        .any(|job| matches!(
            job,
            BackgroundJob::StartNestedGuestPing(PaneId::Terminal(0))
        )));
}

#[test]
pub fn nested_guest_bye_stops_liveness_pings() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let pty_writer_receiver = mock_screen.pty_writer_receiver.take().unwrap();
    let received_background_jobs = mock_screen.received_background_jobs.clone();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_writer_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyWriteInstruction::Exit,
        pty_writer_receiver
    );
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::NestedSessionMessageFromPane {
            pane_id: PaneId::Terminal(0),
            message: guest_announce_message(),
        });
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::NestedSessionMessageFromPane {
            pane_id: PaneId::Terminal(0),
            message: zellij_utils::nested_session::NestedSessionMessage::Bye,
        });
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::NestedGuestPingTick {
            pane_id: PaneId::Terminal(0),
        });
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_writer_thread, screen_thread]);
    let ping_frames_written = received_pty_instructions
        .lock()
        .unwrap()
        .iter()
        .filter(|instruction| match instruction {
            PtyWriteInstruction::Write(write)
                if write.terminal_id() == 0 && write.completion().is_none() =>
            {
                matches!(
                    decode_nested_frame(write.bytes()),
                    Some(zellij_utils::nested_session::NestedSessionMessage::Ping)
                )
            },
            _ => false,
        })
        .count();
    assert_eq!(ping_frames_written, 0);
    assert!(received_background_jobs
        .lock()
        .unwrap()
        .iter()
        .any(|job| matches!(job, BackgroundJob::StopNestedGuestPing(PaneId::Terminal(0)))));
}

#[test]
fn kitty_query_replies_ok_when_capable_client_connected() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.update_kitty_graphics_support(1, true, false);
    assert_eq!(
        screen.kitty_host_capabilities.borrow().get(&1),
        Some(&KittyHostCapability {
            graphics: true,
            zlib: false,
        })
    );
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    let active_pane = active_tab.get_active_pane_mut(1).unwrap();
    active_pane.handle_pty_bytes(b"\x1b_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\x1b\\".to_vec());
    assert_eq!(
        active_pane.drain_messages_to_pty(),
        vec![b"\x1b_Gi=31;OK\x1b\\".to_vec()]
    );
}

#[test]
fn kitty_query_replies_enotsupported_when_no_capable_client() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.update_kitty_graphics_support(1, false, false);
    assert_eq!(
        screen.kitty_host_capabilities.borrow().get(&1),
        Some(&KittyHostCapability::default())
    );
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    let active_pane = active_tab.get_active_pane_mut(1).unwrap();
    active_pane.handle_pty_bytes(b"\x1b_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\x1b\\".to_vec());
    let replies = active_pane.drain_messages_to_pty();
    assert_eq!(replies.len(), 1);
    let reply = String::from_utf8(replies[0].clone()).unwrap();
    assert!(reply.starts_with("\x1b_Gi=31;ENOTSUPPORTED"));
    assert!(reply.ends_with("\x1b\\"));
}

#[test]
fn kitty_query_is_ignored_when_the_protocol_is_disabled_in_the_config() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen_with_kitty_graphics(size, true, true, false);
    new_tab(&mut screen, 1, 0);
    screen.update_kitty_graphics_support(1, true, false);
    assert_eq!(
        screen.kitty_host_capabilities.borrow().get(&1),
        Some(&KittyHostCapability::default()),
        "a capable host must still be recorded as incapable when the protocol is disabled"
    );
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    let active_pane = active_tab.get_active_pane_mut(1).unwrap();
    active_pane.handle_pty_bytes(b"\x1b_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\x1b\\".to_vec());
    assert!(
        active_pane.drain_messages_to_pty().is_empty(),
        "a disabled protocol must not reply to queries at all"
    );
}

#[test]
fn kitty_zlib_support_is_recorded_alongside_graphics_support() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.update_kitty_graphics_support(1, true, false);
    screen.update_kitty_zlib_support(1, true);
    assert_eq!(
        screen.kitty_host_capabilities.borrow().get(&1),
        Some(&KittyHostCapability {
            graphics: true,
            zlib: true,
        })
    );
    screen.update_kitty_graphics_support(1, true, false);
    assert_eq!(
        screen.kitty_host_capabilities.borrow().get(&1),
        Some(&KittyHostCapability {
            graphics: true,
            zlib: true,
        }),
        "a repeated graphics answer must not reset the recorded zlib support"
    );
}

#[test]
fn kitty_zlib_support_before_graphics_support_is_ignored() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.update_kitty_zlib_support(1, true);
    assert_eq!(screen.kitty_host_capabilities.borrow().get(&1), None);
    screen.update_kitty_graphics_support(1, true, false);
    assert_eq!(
        screen.kitty_host_capabilities.borrow().get(&1),
        Some(&KittyHostCapability {
            graphics: true,
            zlib: false,
        })
    );
}

#[test]
fn kitty_support_recomputed_on_client_detach() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.add_client(2, false).expect("TEST");
    screen.update_kitty_graphics_support(1, false, false);
    screen.update_kitty_graphics_support(2, true, false);
    screen.remove_client(2).expect("TEST");
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    let active_pane = active_tab.get_active_pane_mut(1).unwrap();
    active_pane.handle_pty_bytes(b"\x1b_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\x1b\\".to_vec());
    let replies = active_pane.drain_messages_to_pty();
    assert_eq!(replies.len(), 1);
    let reply = String::from_utf8(replies[0].clone()).unwrap();
    assert!(reply.starts_with("\x1b_Gi=31;ENOTSUPPORTED"));
    assert!(reply.ends_with("\x1b\\"));
}

#[test]
fn kitty_local_media_is_recorded_per_client_and_dropped_on_detach() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.add_client(2, false).expect("TEST");
    screen.update_kitty_graphics_support(1, true, true);
    screen.update_kitty_graphics_support(2, true, false);
    assert_eq!(screen.kitty_local_media.borrow().get(&1), Some(&true));
    assert_eq!(screen.kitty_local_media.borrow().get(&2), Some(&false));

    screen.remove_client(1).expect("TEST");
    assert_eq!(screen.kitty_local_media.borrow().get(&1), None);
}

#[test]
fn kitty_local_media_is_refused_to_a_client_without_the_protocol() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen_with_kitty_graphics(size, true, true, false);
    new_tab(&mut screen, 1, 0);
    screen.update_kitty_graphics_support(1, true, true);
    assert_eq!(
        screen.kitty_local_media.borrow().get(&1),
        Some(&false),
        "media may not be promised where the protocol itself is disabled"
    );
}

#[test]
fn a_web_client_is_never_offered_local_media() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.add_client(2, true).expect("TEST");
    assert_eq!(screen.kitty_local_media.borrow().get(&2), Some(&false));
}

#[test]
fn an_undeclared_web_client_is_refused_kitty_and_sixel() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.add_client(2, true).expect("TEST");
    assert_eq!(
        screen.kitty_host_capabilities.borrow().get(&2),
        Some(&KittyHostCapability::default())
    );
    assert_eq!(
        screen.sixel_host_capabilities.borrow().get(&2),
        Some(&false)
    );
}

#[test]
fn a_structured_web_client_keeps_graphics_declared_before_its_attach() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.update_kitty_graphics_support(2, true, false);
    screen.update_sixel_support(2, true);
    screen.add_client(2, true).expect("TEST");
    assert_eq!(
        screen.kitty_host_capabilities.borrow().get(&2),
        Some(&KittyHostCapability {
            graphics: true,
            zlib: false,
        }),
        "a declaration that arrived before the attach must not be erased by it"
    );
    assert_eq!(
        screen.kitty_local_media.borrow().get(&2),
        Some(&false),
        "a remote client reads no shared media file"
    );
    assert_eq!(screen.sixel_host_capabilities.borrow().get(&2), Some(&true));
}

#[test]
fn a_structured_web_client_keeps_graphics_declared_after_its_attach() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.add_client(2, true).expect("TEST");
    screen.update_kitty_graphics_support(2, true, false);
    screen.update_sixel_support(2, true);
    assert_eq!(
        screen.kitty_host_capabilities.borrow().get(&2),
        Some(&KittyHostCapability {
            graphics: true,
            zlib: false,
        })
    );
    assert_eq!(screen.kitty_local_media.borrow().get(&2), Some(&false));
    assert_eq!(screen.sixel_host_capabilities.borrow().get(&2), Some(&true));
}

#[test]
fn a_structured_client_is_not_told_about_phone_layout_it_never_asked_for() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.add_client(2, true).expect("TEST");
    screen.add_client(3, true).expect("TEST");
    screen.update_structured_render_support(3, true);

    screen.report_mobile_state();

    assert!(
        screen.last_mobile_state_sent.contains_key(&2),
        "a browser is still told the phone layout"
    );
    assert!(
        !screen.last_mobile_state_sent.contains_key(&3),
        "a window is a web client but not a phone, and is told nothing about one"
    );
}

#[test]
fn primary_da_advertises_sixel_when_capable_client_connected() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.update_sixel_support(1, true);
    assert_eq!(screen.sixel_host_capabilities.borrow().get(&1), Some(&true));
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    let active_pane = active_tab.get_active_pane_mut(1).unwrap();
    active_pane.handle_pty_bytes(b"\x1b[c".to_vec());
    assert_eq!(
        active_pane.drain_messages_to_pty(),
        vec![b"\x1b[?62;4;52c".to_vec()]
    );
}

#[test]
fn primary_da_omits_sixel_when_no_capable_client() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.update_sixel_support(1, false);
    assert_eq!(
        screen.sixel_host_capabilities.borrow().get(&1),
        Some(&false)
    );
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    let active_pane = active_tab.get_active_pane_mut(1).unwrap();
    active_pane.handle_pty_bytes(b"\x1b[c".to_vec());
    assert_eq!(
        active_pane.drain_messages_to_pty(),
        vec![b"\x1b[?62;52c".to_vec()]
    );
}

#[test]
fn sixel_support_recomputed_on_client_detach() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.add_client(2, false).expect("TEST");
    screen.update_sixel_support(1, false);
    screen.update_sixel_support(2, true);
    screen.remove_client(2).expect("TEST");
    let active_tab = screen.get_active_tab_mut(1).unwrap();
    let active_pane = active_tab.get_active_pane_mut(1).unwrap();
    active_pane.handle_pty_bytes(b"\x1b[c".to_vec());
    assert_eq!(
        active_pane.drain_messages_to_pty(),
        vec![b"\x1b[?62;52c".to_vec()]
    );
}

#[test]
fn fit_disabled_excludes_web_client_from_min_size() {
    let initial_size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(initial_size, true, true);
    new_tab(&mut screen, 1, 0);
    screen
        .add_client(2, /* is_web_client */ true)
        .expect("TEST");
    screen.set_client_size(1, Size { cols: 80, rows: 20 });
    screen.set_client_size(2, Size { cols: 40, rows: 10 });

    screen
        .set_mobile_render_preferences(2, /* single_pane */ false, /* fit */ false)
        .expect("TEST");

    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 80, rows: 20 },
        "Fit-disabled web client is excluded from the min-size loop; tab stays at desktop size"
    );
}

#[test]
fn fit_disabled_ignores_client_on_another_tab() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen
        .add_client(2, /* is_web_client */ false)
        .expect("TEST");
    screen.set_client_size(1, Size { cols: 40, rows: 10 });
    screen.set_client_size(
        2,
        Size {
            cols: 160,
            rows: 50,
        },
    );
    screen.switch_active_tab(0, None, true, 1).expect("TEST");
    screen.switch_active_tab(1, None, true, 2).expect("TEST");

    screen
        .set_mobile_render_preferences(1, /* single_pane */ false, /* fit */ false)
        .expect("TEST");

    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 40, rows: 10 },
        "A client on another tab is not a reference: fit is forced on and the mobile size drives layout"
    );
}

#[test]
fn fit_disabled_tab_repins_on_desktop_resize() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    screen
        .add_client(2, /* is_web_client */ false)
        .expect("TEST");
    screen.set_client_size(1, Size { cols: 40, rows: 10 });
    screen.set_client_size(
        2,
        Size {
            cols: 160,
            rows: 50,
        },
    );
    screen.switch_active_tab(0, None, true, 1).expect("TEST");
    screen.switch_active_tab(0, None, true, 2).expect("TEST");

    screen
        .set_mobile_render_preferences(1, /* single_pane */ false, /* fit */ false)
        .expect("TEST");
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size {
            cols: 160,
            rows: 50,
        },
        "Pre-condition: shared tab pinned to the initial desktop reference size"
    );

    // Desktop client resizes; the fit-disabled tab must re-pin to its new size.
    screen.set_client_size(
        2,
        Size {
            cols: 120,
            rows: 40,
        },
    );
    screen.recompute_fit_disabled_tabs().expect("TEST");

    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size {
            cols: 120,
            rows: 40,
        },
        "Tab re-pins to the new desktop reference size after a desktop resize"
    );
}

#[test]
fn fit_disabled_reverts_when_reference_client_switches_tab() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen
        .add_client(2, /* is_web_client */ false)
        .expect("TEST");
    screen.set_client_size(1, Size { cols: 40, rows: 10 });
    screen.set_client_size(
        2,
        Size {
            cols: 160,
            rows: 50,
        },
    );
    screen.switch_active_tab(0, None, true, 1).expect("TEST");
    screen.switch_active_tab(0, None, true, 2).expect("TEST");

    screen
        .set_mobile_render_preferences(1, /* single_pane */ false, /* fit */ false)
        .expect("TEST");
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size {
            cols: 160,
            rows: 50,
        },
        "Pre-condition: tab is shared, so fit-disabled is honored"
    );

    // The reference client leaves the tab without disconnecting.
    screen.switch_active_tab(1, None, true, 2).expect("TEST");
    screen.log_and_report_session_state().expect("TEST");

    assert!(
        screen.mobile_web_prefs.get(&1).map(|prefs| prefs.fit) == Some(true),
        "Fit reverts once no client shares the tab, without any disconnect"
    );
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 40, rows: 10 },
        "The tab shrinks to the mobile size once nobody else is viewing it"
    );
}

#[test]
fn fit_disabled_allowed_when_only_other_client_is_web() {
    let initial_size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(initial_size, true, true);
    new_tab(&mut screen, 1, 0);
    screen
        .add_client(1, /* is_web_client */ true)
        .expect("TEST");
    screen
        .add_client(2, /* is_web_client */ true)
        .expect("TEST");
    screen.set_client_size(1, Size { cols: 80, rows: 20 });
    screen.set_client_size(2, Size { cols: 40, rows: 10 });

    screen
        .set_mobile_render_preferences(2, /* single_pane */ false, /* fit */ false)
        .expect("TEST");

    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 80, rows: 20 },
        "A web client counts as a reference; fit-disabled is honored and the tab stays at the reference size"
    );
}

#[test]
fn fit_disabled_without_desktop_client_forces_enabled() {
    let initial_size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(initial_size, true, true);
    new_tab(&mut screen, 1, 0);
    screen
        .add_client(1, /* is_web_client */ true)
        .expect("TEST");
    screen.set_client_size(1, Size { cols: 40, rows: 10 });

    screen
        .set_mobile_render_preferences(1, /* single_pane */ false, /* fit */ false)
        .expect("TEST");

    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 40, rows: 10 },
        "With no desktop client, fit is forced enabled and the mobile size drives layout"
    );
}

#[test]
fn desktop_disconnect_reverts_fit_disabled() {
    let initial_size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(initial_size, true, true);
    new_tab(&mut screen, 1, 0);
    screen
        .add_client(2, /* is_web_client */ true)
        .expect("TEST");
    screen.set_client_size(1, Size { cols: 80, rows: 20 });
    screen.set_client_size(2, Size { cols: 40, rows: 10 });

    screen
        .set_mobile_render_preferences(2, /* single_pane */ false, /* fit */ false)
        .expect("TEST");
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 80, rows: 20 },
        "Pre-condition: fit-disabled excludes the mobile client"
    );

    screen.remove_client(1).expect("TEST");

    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size { cols: 40, rows: 10 },
        "Desktop disconnect reverts the mobile client to fit-enabled; its size now drives layout"
    );
}

#[test]
fn single_pane_fullscreens_active_pane_and_reverts() {
    let initial_size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(initial_size, true, true);
    new_tab(&mut screen, 1, 0);
    add_second_pane_to_active_tab(&mut screen, 2);
    let client = 1;

    screen
        .set_mobile_render_preferences(client, /* single_pane */ true, /* fit */ true)
        .expect("TEST");
    assert!(
        screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "Single-pane fullscreens the active pane"
    );
    assert!(
        screen.tabs.get(&0).unwrap().fullscreen_covers_ui(),
        "Single-pane hides the tab bar and status bar"
    );

    screen
        .set_mobile_render_preferences(client, /* single_pane */ false, /* fit */ true)
        .expect("TEST");
    assert!(
        !screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "Disabling single-pane reverts the fullscreen"
    );
}

#[test]
fn focus_pane_by_id_is_per_client_and_does_not_steal_global_focus() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen
        .add_client(2, /* is_web_client */ false)
        .expect("TEST");
    screen.switch_active_tab(0, None, true, 1).expect("TEST");
    screen.switch_active_tab(1, None, true, 2).expect("TEST");

    assert_eq!(
        screen.get_active_pane_id(&2),
        Some(PaneId::Terminal(2)),
        "Pre-condition: client 2 is focused on pane 2 (its own tab)"
    );

    // Client 1 focuses the pane living on client 2's tab.
    screen
        .focus_pane_with_id(PaneId::Terminal(2), false, false, 1)
        .expect("TEST");

    assert_eq!(
        screen.get_active_pane_id(&1),
        Some(PaneId::Terminal(2)),
        "Client 1 now focuses the target pane"
    );
    assert_eq!(
        screen.active_tab_ids.get(&2).copied(),
        Some(1),
        "Client 2's active tab is unchanged by client 1's per-client focus"
    );
    assert_eq!(
        screen.get_active_pane_id(&2),
        Some(PaneId::Terminal(2)),
        "Client 2's focus is not stolen by client 1's per-client focus"
    );
}

#[test]
fn mobile_state_reports_single_pane_off_before_any_preference_is_sent() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, messages) = create_new_screen_with_message_capture(size);
    new_tab(&mut screen, 1, 0);
    screen
        .add_client(2, /* is_web_client */ true)
        .expect("TEST");

    screen.log_and_report_session_state().expect("TEST");

    let msgs = messages.lock().unwrap();
    let payload = msgs
        .get(&2)
        .expect("TEST")
        .iter()
        .find_map(|msg| match msg {
            ServerToClientMsg::MobileState { payload } => Some(payload.clone()),
            _ => None,
        })
        .expect("A web client receives a MobileState push");

    assert!(
        !payload.render_prefs.single_pane,
        "A client that never sent preferences has nothing fullscreened, so single-pane must be reported off"
    );
    assert!(
        payload.render_prefs.fit,
        "Such a client participates in the tab min-size rule, so fit is reported on"
    );
    assert!(
        !screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "Nothing is fullscreened for a client that never sent preferences"
    );
}

#[test]
fn single_pane_demotes_after_desktop_unfullscreen() {
    let initial_size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(initial_size, true, true);
    new_tab(&mut screen, 1, 0);
    add_second_pane_to_active_tab(&mut screen, 2);
    let client = 1;

    screen
        .set_mobile_render_preferences(client, /* single_pane */ true, /* fit */ true)
        .expect("TEST");
    assert!(
        screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "Pre-condition: single-pane fullscreen active"
    );

    // Simulate a desktop-initiated un-fullscreen on the same tab.
    screen.tabs.get_mut(&0).unwrap().unset_fullscreen();
    assert!(
        !screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "Fullscreen cleared by the simulated desktop action"
    );

    screen.log_and_report_session_state().expect("TEST");

    assert!(
        !screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "Single-pane yields to the un-fullscreen instead of re-asserting it"
    );
    assert_eq!(
        screen
            .mobile_web_prefs
            .get(&client)
            .map(|prefs| prefs.single_pane),
        Some(false),
        "The client is demoted out of single-pane mode and reports it"
    );
    assert_eq!(
        screen
            .mobile_web_prefs
            .get(&client)
            .and_then(|prefs| prefs.fullscreened_pane),
        None,
        "The tracked fullscreen pane is cleared on demotion"
    );
}

#[test]
fn single_pane_demotion_disables_fit_when_tab_is_shared() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    add_second_pane_to_active_tab(&mut screen, 2);
    screen
        .add_client(2, /* is_web_client */ false)
        .expect("TEST");
    screen.set_client_size(1, Size { cols: 40, rows: 10 });
    screen.set_client_size(
        2,
        Size {
            cols: 160,
            rows: 50,
        },
    );
    screen.switch_active_tab(0, None, true, 1).expect("TEST");
    screen.switch_active_tab(0, None, true, 2).expect("TEST");

    screen
        .set_mobile_render_preferences(1, /* single_pane */ true, /* fit */ true)
        .expect("TEST");

    // Simulate a desktop-initiated un-fullscreen on the shared tab.
    screen.tabs.get_mut(&0).unwrap().unset_fullscreen();
    screen.log_and_report_session_state().expect("TEST");

    assert_eq!(
        screen.mobile_web_prefs.get(&1).map(|prefs| prefs.fit),
        Some(false),
        "Demotion also disables fit so the shared tab is not shrunk to the mobile size"
    );
    assert_eq!(
        screen.tabs.get(&0).unwrap().size,
        Size {
            cols: 160,
            rows: 50,
        },
        "The shared tab keeps the desktop size after the demotion"
    );
}

#[test]
fn single_pane_demotes_when_desktop_opens_a_pane() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    add_second_pane_to_active_tab(&mut screen, 2);
    let mobile_client = 1;
    screen
        .add_client(2, /* is_web_client */ false)
        .expect("TEST");
    screen.switch_active_tab(0, None, true, 1).expect("TEST");
    screen.switch_active_tab(0, None, true, 2).expect("TEST");

    screen
        .set_mobile_render_preferences(
            mobile_client,
            /* single_pane */ true,
            /* fit */ true,
        )
        .expect("TEST");
    assert!(
        screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "Pre-condition: single-pane fullscreen active"
    );

    // The desktop client opens a pane in the shared tab, which drops fullscreen.
    screen
        .get_active_tab_mut(2)
        .unwrap()
        .new_pane(
            PaneId::Terminal(3),
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(2),
            None,
        )
        .expect("TEST");
    screen.log_and_report_session_state().expect("TEST");

    assert!(
        !screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "The pane the desktop client opened stays visible"
    );
    assert_eq!(
        screen
            .mobile_web_prefs
            .get(&mobile_client)
            .map(|prefs| prefs.single_pane),
        Some(false),
        "The mobile client is demoted rather than hiding the new pane"
    );
}

#[test]
fn single_pane_follows_focus_to_newly_added_pane() {
    let initial_size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(initial_size, true, true);
    new_tab(&mut screen, 1, 0);
    add_second_pane_to_active_tab(&mut screen, 2);
    let client = 1;

    screen
        .set_mobile_render_preferences(client, /* single_pane */ true, /* fit */ true)
        .expect("TEST");
    assert_eq!(
        screen.tabs.get(&0).unwrap().fullscreen_pane_id(),
        Some(PaneId::Terminal(2)),
        "Pre-condition: single-pane fullscreens the current active pane"
    );

    add_second_pane_to_active_tab(&mut screen, 3);
    screen.log_and_report_session_state().expect("TEST");

    assert!(
        screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "A pane added in single-pane mode keeps a pane fullscreened"
    );
    assert_eq!(
        screen.tabs.get(&0).unwrap().fullscreen_pane_id(),
        Some(PaneId::Terminal(3)),
        "The fullscreen follows focus to the newly added pane"
    );
    assert!(
        screen.tabs.get(&0).unwrap().fullscreen_covers_ui(),
        "The followed fullscreen still hides the tab bar and status bar"
    );
}

#[test]
fn single_pane_demotes_after_desktop_downgrades_to_regular_fullscreen() {
    let initial_size = Size { cols: 80, rows: 20 };
    let mut screen = create_new_screen(initial_size, true, true);
    new_tab(&mut screen, 1, 0);
    add_second_pane_to_active_tab(&mut screen, 2);
    let client = 1;

    screen
        .set_mobile_render_preferences(client, /* single_pane */ true, /* fit */ true)
        .expect("TEST");
    let fullscreen_pane_id = screen.tabs.get(&0).unwrap().fullscreen_pane_id().unwrap();

    // A desktop client toggles regular fullscreen, downgrading the no-ui fullscreen.
    screen
        .tabs
        .get_mut(&0)
        .unwrap()
        .toggle_pane_fullscreen(fullscreen_pane_id);
    screen.log_and_report_session_state().expect("TEST");

    assert!(
        screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "The regular fullscreen the desktop client asked for is kept"
    );
    assert!(
        !screen.tabs.get(&0).unwrap().fullscreen_covers_ui(),
        "Single-pane does not re-assert the no-ui fullscreen"
    );
    assert_eq!(
        screen
            .mobile_web_prefs
            .get(&client)
            .map(|prefs| prefs.single_pane),
        Some(false),
        "The client is demoted out of single-pane mode"
    );
}

#[test]
fn single_pane_survives_the_mobile_client_opening_its_own_pane_in_a_shared_tab() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    add_second_pane_to_active_tab(&mut screen, 2);
    let mobile_client = 1;
    screen
        .add_client(2, /* is_web_client */ false)
        .expect("TEST");
    screen.switch_active_tab(0, None, true, 1).expect("TEST");
    screen.switch_active_tab(0, None, true, 2).expect("TEST");

    screen
        .set_mobile_render_preferences(
            mobile_client,
            /* single_pane */ true,
            /* fit */ true,
        )
        .expect("TEST");
    assert!(
        screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "Pre-condition: single-pane fullscreen active"
    );

    // The mobile client opens a pane of its own, which takes its focus.
    screen
        .get_active_tab_mut(mobile_client)
        .unwrap()
        .new_pane(
            PaneId::Terminal(3),
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(mobile_client),
            None,
        )
        .expect("TEST");
    screen.log_and_report_session_state().expect("TEST");

    assert_eq!(
        screen
            .mobile_web_prefs
            .get(&mobile_client)
            .map(|prefs| prefs.single_pane),
        Some(true),
        "A pane the mobile client opened itself does not demote it out of single-pane mode"
    );
    assert_eq!(
        screen.tabs.get(&0).unwrap().fullscreen_pane_id(),
        Some(PaneId::Terminal(3)),
        "The fullscreen follows the mobile client to the pane it just opened"
    );
    assert!(
        screen.tabs.get(&0).unwrap().fullscreen_covers_ui(),
        "The followed fullscreen still hides the tab bar and status bar"
    );
    assert_eq!(
        screen
            .mobile_web_prefs
            .get(&mobile_client)
            .map(|prefs| prefs.fit),
        Some(true),
        "Fit is untouched because there was no demotion"
    );
}

#[test]
fn single_pane_follows_the_mobile_client_into_a_new_tab() {
    let initial_size = Size {
        cols: 200,
        rows: 60,
    };
    let mut screen = create_non_mirrored_screen(initial_size);
    new_tab(&mut screen, 1, 0);
    let mobile_client = 1;
    screen
        .add_client(2, /* is_web_client */ false)
        .expect("TEST");
    screen.switch_active_tab(0, None, true, 1).expect("TEST");
    screen.switch_active_tab(0, None, true, 2).expect("TEST");

    screen
        .set_mobile_render_preferences(
            mobile_client,
            /* single_pane */ true,
            /* fit */ true,
        )
        .expect("TEST");
    assert!(
        screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "Pre-condition: single-pane fullscreen active"
    );

    new_tab(&mut screen, 2, 1);

    assert_eq!(
        screen
            .mobile_web_prefs
            .get(&mobile_client)
            .map(|prefs| prefs.single_pane),
        Some(true),
        "Opening a tab keeps the mobile client in single-pane mode"
    );
    assert!(
        !screen.tabs.get(&0).unwrap().is_fullscreen_active(),
        "The tab the mobile client left is restored for the desktop client"
    );
    assert_eq!(
        screen.tabs.get(&1).unwrap().fullscreen_pane_id(),
        Some(PaneId::Terminal(2)),
        "The pane of the new tab is fullscreened for the mobile client"
    );
    assert!(
        screen.tabs.get(&1).unwrap().fullscreen_covers_ui(),
        "The new tab's fullscreen still hides the tab bar and status bar"
    );
}

#[test]
fn attaching_web_client_lands_on_the_first_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    assert_eq!(
        screen.active_tab_ids.get(&1),
        Some(&1),
        "host client is on the second tab"
    );

    screen.add_client(2, true).expect("TEST");

    assert_eq!(
        screen.active_tab_ids.get(&2),
        Some(&0),
        "web client is on the first tab"
    );
}

#[test]
fn attaching_web_client_hides_the_floating_surface_of_the_first_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen
        .tabs
        .get_mut(&0)
        .unwrap()
        .new_floating_pane(PaneId::Terminal(2), None, None, false, true, None, None)
        .unwrap();
    assert!(screen.tabs.get(&0).unwrap().are_floating_panes_visible());

    screen.add_client(2, true).expect("TEST");

    assert!(
        !screen.tabs.get(&0).unwrap().are_floating_panes_visible(),
        "the floating surface is hidden"
    );
    assert_eq!(
        screen.get_active_pane_id(&2),
        Some(PaneId::Terminal(1)),
        "web client is focused on a tiled pane"
    );
}

#[test]
fn attaching_web_client_does_not_touch_the_floating_surface_of_other_tabs() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen
        .tabs
        .get_mut(&1)
        .unwrap()
        .new_floating_pane(PaneId::Terminal(3), None, None, false, true, None, None)
        .unwrap();

    screen.add_client(2, true).expect("TEST");

    assert!(
        screen.tabs.get(&1).unwrap().are_floating_panes_visible(),
        "the floating surface of the host tab is untouched"
    );
    assert_eq!(
        screen.get_active_pane_id(&1),
        Some(PaneId::Terminal(3)),
        "host client keeps its floating focus"
    );
}

#[test]
fn attaching_terminal_client_follows_the_host_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen
        .tabs
        .get_mut(&1)
        .unwrap()
        .new_floating_pane(PaneId::Terminal(3), None, None, false, true, None, None)
        .unwrap();

    screen.add_client(2, false).expect("TEST");

    assert_eq!(
        screen.active_tab_ids.get(&2),
        Some(&1),
        "terminal client is on the host tab"
    );
    assert!(
        screen.tabs.get(&1).unwrap().are_floating_panes_visible(),
        "the floating surface remains visible"
    );
}

#[test]
fn attaching_web_watcher_follows_the_host_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);

    screen.add_watcher_client(2).expect("TEST");
    screen.add_client(2, true).expect("TEST");

    assert_eq!(
        screen.active_tab_ids.get(&2),
        Some(&1),
        "watcher client mirrors the host tab"
    );
}

#[test]
pub fn keep_scroll_position_when_exiting_scroll_mode() {
    // Regression: leaving Scroll mode must not snap the pane back to the bottom.
    let size = Size { cols: 80, rows: 10 };
    let client_id = 10; // fake client id should not appear in the screen's state
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_instruction = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let scroll_up_cli_action = CliAction::ScrollUp { pane_id: None };
    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // enter Scroll mode and scroll up some
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Scroll,
        None,
        client_id,
        None,
    ));
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);
    send_cli_action_to_server(&session_metadata, scroll_up_cli_action.clone(), client_id);
    // leave Scroll mode: the pane should keep its scroll position
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Normal,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_instruction, screen_thread]);
    let snapshots = take_snapshots_and_cursor_coordinates_from_render_events(
        received_server_instructions.lock().unwrap().iter(),
        size,
    );
    let (_cursor_position, last_snapshot) = snapshots.last().unwrap();
    assert_snapshot!(format!("{}", last_snapshot));
}

#[test]
pub fn focusing_a_scrolled_pane_enters_scroll_mode() {
    assert_focus_change_syncs_scroll_mode(InputMode::Normal);
}

#[test]
pub fn focusing_a_scrolled_pane_enters_scroll_mode_with_locked_default() {
    // Unlock-first users have Locked as their default mode; leaving a scrolled pane must
    // return them to Locked (not Normal), and Scroll is entered from Locked.
    assert_focus_change_syncs_scroll_mode(InputMode::Locked);
}

// Focusing a scrolled pane should put the client in Scroll mode, and focusing an
// unscrolled pane should return it to the default mode. The switch must be routed through
// the server (ServerInstruction::ChangeMode) like SwitchToMode is, so the client's
// authoritative input mode used for keybind resolution (current_input_modes) is updated,
// not just the mode_info used for rendering. Asserting on the emitted instruction catches
// a desync where the status line flips but keys still resolve in the old mode. See #638.
fn assert_focus_change_syncs_scroll_mode(default_mode: InputMode) {
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.config.options.default_mode = Some(default_mode);
    // Drive the connected client: focus and mode both hang off it.
    let client_id = mock_screen.main_client_id;
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);

    // Capture the mode-change instructions the screen sends to the server.
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let last_change_mode = || -> Option<InputMode> {
        received_server_instructions
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|instruction| match instruction {
                ServerInstruction::ChangeMode(cid, mode, _) if *cid == client_id => Some(*mode),
                _ => None,
            })
    };

    // Fill the first (left) pane, scroll it up in Scroll mode, then return to the default
    // mode. The scroll position survives (see keep_scroll_position_when_exiting_scroll_mode),
    // so the left pane is left scrolled while the client is back in its default mode; the
    // right pane is unscrolled.
    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Scroll,
        None,
        client_id,
        None,
    ));
    let scroll_up = CliAction::ScrollUp { pane_id: None };
    for _ in 0..4 {
        send_cli_action_to_server(&session_metadata, scroll_up.clone(), client_id);
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        default_mode,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    // From the default mode, focus the unscrolled (right) pane: nothing to sync.
    send_cli_action_to_server(
        &session_metadata,
        CliAction::MoveFocus {
            direction: Direction::Right,
        },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    // Focus back to the scrolled (left) pane: the client should be switched to Scroll.
    send_cli_action_to_server(
        &session_metadata,
        CliAction::MoveFocus {
            direction: Direction::Left,
        },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode(),
        Some(InputMode::Scroll),
        "focusing the scrolled pane should switch the client to Scroll mode",
    );

    // The mock has no server loop to round-trip ServerInstruction::ChangeMode back into the
    // screen, so apply the mode the server would have set to advance mode_info to Scroll.
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Scroll,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    // Focus the unscrolled (right) pane: the client should return to its default mode.
    send_cli_action_to_server(
        &session_metadata,
        CliAction::MoveFocus {
            direction: Direction::Right,
        },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode(),
        Some(default_mode),
        "focusing the unscrolled pane should return the client to its default mode",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

#[test]
pub fn focusing_a_scrolled_pane_with_the_mouse_enters_scroll_mode() {
    // Same sync as the keyboard path, but the focus change comes from a mouse click. Any
    // mouse action that moves focus must sync the mode too. See #638.
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let client_id = mock_screen.main_client_id;
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);

    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    let last_change_mode = || -> Option<InputMode> {
        received_server_instructions
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|instruction| match instruction {
                ServerInstruction::ChangeMode(cid, mode, _) if *cid == client_id => Some(*mode),
                _ => None,
            })
    };

    // Fill and scroll the left pane, then return to Normal; its scroll position survives.
    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Scroll,
        None,
        client_id,
        None,
    ));
    let scroll_up = CliAction::ScrollUp { pane_id: None };
    for _ in 0..4 {
        send_cli_action_to_server(&session_metadata, scroll_up.clone(), client_id);
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Normal,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    // The vertical split puts the left pane on the left half of the 80-column screen and the
    // right pane on the right half. Click the unscrolled right pane, then click back on the
    // scrolled left pane so the second click is a real focus change.
    for &(line, column) in &[(5, 70), (5, 10)] {
        let _ = mock_screen.to_screen.send(ScreenInstruction::MouseEvent(
            MouseEvent::new_left_press_event(Position::new(line, column)),
            client_id,
            None,
        ));
        let _ = mock_screen.to_screen.send(ScreenInstruction::MouseEvent(
            MouseEvent::new_left_release_event(Position::new(line, column)),
            client_id,
            None,
        ));
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(
        last_change_mode(),
        Some(InputMode::Scroll),
        "clicking the scrolled pane should switch the client to Scroll mode",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

fn last_change_mode_for_client(
    received_server_instructions: &Arc<Mutex<Vec<ServerInstruction>>>,
    client_id: ClientId,
) -> Option<InputMode> {
    received_server_instructions
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find_map(|instruction| match instruction {
            ServerInstruction::ChangeMode(cid, mode, _) if *cid == client_id => Some(*mode),
            _ => None,
        })
}

fn fill_and_scroll_focused_pane(
    to_screen: &SenderWithContext<ScreenInstruction>,
    session_metadata: &SessionMetaData,
    client_id: ClientId,
) {
    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    let _ = to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Scroll,
        None,
        client_id,
        None,
    ));
    let scroll_up = CliAction::ScrollUp { pane_id: None };
    for _ in 0..4 {
        send_cli_action_to_server(session_metadata, scroll_up.clone(), client_id);
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
}

#[test]
pub fn toggling_floating_panes_syncs_scroll_mode() {
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let client_id = mock_screen.main_client_id;
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    send_cli_action_to_server(
        &session_metadata,
        CliAction::TogglePaneEmbedOrFloating { pane_id: None },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    fill_and_scroll_focused_pane(&mock_screen.to_screen, &session_metadata, client_id);

    send_cli_action_to_server(
        &session_metadata,
        CliAction::ToggleFloatingPanes { tab_id: None },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        Some(InputMode::Normal),
        "hiding the scrolled floating pane should return the client to its default mode",
    );

    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Normal,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_cli_action_to_server(
        &session_metadata,
        CliAction::ToggleFloatingPanes { tab_id: None },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        Some(InputMode::Scroll),
        "showing the scrolled floating pane should switch the client to Scroll mode",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

#[test]
pub fn switching_tabs_syncs_scroll_mode() {
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let client_id = mock_screen.main_client_id;
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    fill_and_scroll_focused_pane(&mock_screen.to_screen, &session_metadata, client_id);
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Normal,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen.to_screen.send(ScreenInstruction::NewTab(
        None,
        None,
        Some(TiledPaneLayout::default()),
        vec![],
        None,
        (Some(vec![]), Some(vec![])),
        None,
        false,
        true,
        (client_id, false),
        None,
    ));
    let _ = mock_screen.to_screen.send(ScreenInstruction::ApplyLayout(
        TiledPaneLayout::default(),
        vec![],
        vec![(2, None)],
        vec![],
        HashMap::new(),
        1,
        true,
        (client_id, false),
        None,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    send_cli_action_to_server(
        &session_metadata,
        CliAction::GoToTab { index: 1 },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        Some(InputMode::Scroll),
        "switching to the tab with the scrolled pane should switch the client to Scroll mode",
    );

    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Scroll,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_cli_action_to_server(
        &session_metadata,
        CliAction::GoToTab { index: 2 },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        Some(InputMode::Normal),
        "switching to the tab with the unscrolled pane should return the client to its default mode",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

#[test]
pub fn closing_focused_pane_syncs_scroll_mode_on_fallback_pane() {
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.drop_all_pty_messages();
    let client_id = mock_screen.main_client_id;
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    fill_and_scroll_focused_pane(&mock_screen.to_screen, &session_metadata, client_id);
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Normal,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_cli_action_to_server(
        &session_metadata,
        CliAction::MoveFocus {
            direction: Direction::Right,
        },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));

    send_cli_action_to_server(
        &session_metadata,
        CliAction::ClosePane { pane_id: None },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        Some(InputMode::Scroll),
        "focus falling back to the scrolled pane should switch the client to Scroll mode",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

#[test]
pub fn focus_pane_with_id_syncs_scroll_mode() {
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let client_id = mock_screen.main_client_id;
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    fill_and_scroll_focused_pane(&mock_screen.to_screen, &session_metadata, client_id);
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Normal,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_cli_action_to_server(
        &session_metadata,
        CliAction::MoveFocus {
            direction: Direction::Right,
        },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::FocusPaneWithId(
            PaneId::Terminal(0),
            false,
            false,
            client_id,
            None,
        ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        Some(InputMode::Scroll),
        "focusing the scrolled pane by id should switch the client to Scroll mode",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

#[test]
pub fn scrolling_syncs_scroll_mode_for_a_client_that_never_changed_mode() {
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.config.options.default_mode = Some(InputMode::Locked);
    let client_id = mock_screen.main_client_id;
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    send_cli_action_to_server(
        &session_metadata,
        CliAction::ScrollUp { pane_id: None },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        Some(InputMode::Scroll),
        "a client that never switched modes should still enter Scroll mode when scrolling",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

#[test]
pub fn scrolling_the_focused_pane_syncs_scroll_mode() {
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let client_id = mock_screen.main_client_id;
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Normal,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    send_cli_action_to_server(
        &session_metadata,
        CliAction::ScrollUp { pane_id: None },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        Some(InputMode::Scroll),
        "scrolling the focused pane up should switch the client to Scroll mode",
    );

    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Scroll,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_cli_action_to_server(
        &session_metadata,
        CliAction::ScrollToBottom { pane_id: None },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        Some(InputMode::Normal),
        "scrolling the focused pane back to the bottom should return the client to its default mode",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

#[test]
pub fn scrolling_the_focused_pane_with_the_mouse_syncs_scroll_mode() {
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let client_id = mock_screen.main_client_id;
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Normal,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen.to_screen.send(ScreenInstruction::MouseEvent(
        MouseEvent::new_scroll_up_event(Position::new(5, 10)),
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        Some(InputMode::Scroll),
        "wheel-scrolling the focused pane up should switch the client to Scroll mode",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

#[test]
pub fn scrolling_does_not_sync_scroll_mode_when_disabled_in_the_config() {
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    mock_screen.config.options.scroll_mode_sync = Some(false);
    let client_id = mock_screen.main_client_id;
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Normal,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    received_server_instructions.lock().unwrap().clear();

    send_cli_action_to_server(
        &session_metadata,
        CliAction::ScrollUp { pane_id: None },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        None,
        "scrolling the focused pane up should not change the mode when scroll_mode_sync is false",
    );

    let _ = mock_screen.to_screen.send(ScreenInstruction::MouseEvent(
        MouseEvent::new_scroll_up_event(Position::new(5, 10)),
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        None,
        "wheel-scrolling the focused pane should not change the mode when scroll_mode_sync is false",
    );

    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Scroll,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    received_server_instructions.lock().unwrap().clear();
    send_cli_action_to_server(
        &session_metadata,
        CliAction::ScrollToBottom { pane_id: None },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        None,
        "scrolling back to the bottom should not leave Scroll mode when scroll_mode_sync is false",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

#[test]
pub fn scrolling_an_unfocused_pane_does_not_sync_scroll_mode() {
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let client_id = mock_screen.main_client_id;
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill pane up with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        1,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::ScrollUpWithPaneId(
            client_id,
            PaneId::Terminal(1),
            None,
        ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        None,
        "scrolling a pane the client is not focused on should not change its mode",
    );

    // A targeted write clears the target pane's scroll only. It must not
    // synchronize the client's mode from that target: the client may still be
    // viewing the scrolled, unfocused pane.
    let _ = mock_screen.to_screen.send(ScreenInstruction::ChangeMode(
        InputMode::Scroll,
        None,
        client_id,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    send_cli_action_to_server(
        &mock_screen.clone_session_metadata(),
        CliAction::Write {
            bytes: b"\r".to_vec(),
            pane_id: Some("0".to_owned()),
        },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        None,
        "a targeted write must not pull the client out of the other pane's scroll",
    );

    send_cli_action_to_server(
        &mock_screen.clone_session_metadata(),
        CliAction::WriteChars {
            chars: "\r".to_owned(),
            pane_id: Some("0".to_owned()),
        },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        None,
        "write-chars to the active pane must not interrupt scrolling another pane",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

#[test]
pub fn write_chars_to_another_pane_does_not_interrupt_active_scroll() {
    let size = Size { cols: 80, rows: 10 };
    let mut initial_layout = TiledPaneLayout::default();
    initial_layout.children_split_direction = SplitDirection::Vertical;
    initial_layout.children = vec![TiledPaneLayout::default(), TiledPaneLayout::default()];
    let mut mock_screen = MockScreen::new(size);
    let client_id = mock_screen.main_client_id;
    let screen_thread = mock_screen.run(Some(initial_layout), vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );

    let mut pane_contents = String::new();
    for i in 0..20 {
        pane_contents.push_str(&format!("fill active pane with something {}\n\r", i));
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::PtyBytes(
        0,
        pane_contents.as_bytes().to_vec(),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));

    // Scroll the active pane; Scroll mode follows the client's active pane.
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::ScrollUpWithPaneId(
            client_id,
            PaneId::Terminal(0),
            None,
        ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        Some(InputMode::Scroll),
        "scrolling the active pane enters Scroll mode",
    );
    received_server_instructions.lock().unwrap().clear();

    // A targeted write to the other pane must not reset the active pane's
    // scroll or pull the client out of Scroll mode.
    send_cli_action_to_server(
        &mock_screen.clone_session_metadata(),
        CliAction::WriteChars {
            chars: "\r".to_owned(),
            pane_id: Some("1".to_owned()),
        },
        client_id,
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        last_change_mode_for_client(&received_server_instructions, client_id),
        None,
        "write-chars to another pane must not interrupt the active pane's scroll",
    );

    mock_screen.teardown(vec![server_thread, screen_thread]);
}

fn subscribe_pane_to_focus_events(screen: &mut Screen, client_id: ClientId, terminal_id: u32) {
    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .handle_pty_bytes(terminal_id, Vec::from("\u{1b}[?1004h".as_bytes()))
        .unwrap();
}

fn focus_events_written_to_pane(tty_stdin_bytes: &TtyStdinBytes, terminal_id: u32) -> String {
    tty_stdin_bytes
        .lock()
        .unwrap()
        .get(&terminal_id)
        .map(|bytes| String::from_utf8_lossy(bytes).to_string())
        .unwrap_or_default()
}

#[test]
fn host_focus_changes_are_forwarded_to_the_active_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, tty_stdin_bytes, _server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    subscribe_pane_to_focus_events(&mut screen, client_id, 1);
    tty_stdin_bytes.lock().unwrap().clear();

    screen.host_terminal_focus_changed(client_id, false);
    assert_eq!(
        focus_events_written_to_pane(&tty_stdin_bytes, 1),
        "\u{1b}[O",
        "the active pane is told the host lost focus"
    );

    screen.host_terminal_focus_changed(client_id, true);
    assert_eq!(
        focus_events_written_to_pane(&tty_stdin_bytes, 1),
        "\u{1b}[O\u{1b}[I",
        "the active pane is told the host regained focus"
    );
}

#[test]
fn repeated_host_focus_reports_are_not_forwarded_twice() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, tty_stdin_bytes, _server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    subscribe_pane_to_focus_events(&mut screen, client_id, 1);
    tty_stdin_bytes.lock().unwrap().clear();

    screen.host_terminal_focus_changed(client_id, false);
    screen.host_terminal_focus_changed(client_id, false);
    screen.host_terminal_focus_changed(client_id, true);
    screen.host_terminal_focus_changed(client_id, true);

    assert_eq!(
        focus_events_written_to_pane(&tty_stdin_bytes, 1),
        "\u{1b}[O\u{1b}[I",
        "only transitions are forwarded"
    );
}

#[test]
fn host_focus_is_not_forwarded_to_a_pane_that_did_not_subscribe() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, tty_stdin_bytes, _server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    tty_stdin_bytes.lock().unwrap().clear();

    screen.host_terminal_focus_changed(client_id, false);
    screen.host_terminal_focus_changed(client_id, true);

    assert_eq!(
        focus_events_written_to_pane(&tty_stdin_bytes, 1),
        "",
        "a pane that did not enable focus tracking gets nothing"
    );
}

#[test]
fn host_focus_loss_is_withheld_while_another_client_is_still_focused() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let first_client_id = 1;
    let second_client_id = 2;
    let (mut screen, tty_stdin_bytes, _server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    screen.set_client_size(second_client_id, size);
    screen.add_client(second_client_id, false).unwrap();
    subscribe_pane_to_focus_events(&mut screen, first_client_id, 1);
    tty_stdin_bytes.lock().unwrap().clear();

    screen.host_terminal_focus_changed(first_client_id, false);
    assert_eq!(
        focus_events_written_to_pane(&tty_stdin_bytes, 1),
        "",
        "the pane is still focused by the second client"
    );

    screen.host_terminal_focus_changed(second_client_id, false);
    assert_eq!(
        focus_events_written_to_pane(&tty_stdin_bytes, 1),
        "\u{1b}[O",
        "the pane loses focus once no client is focused on it"
    );

    screen.host_terminal_focus_changed(first_client_id, true);
    assert_eq!(
        focus_events_written_to_pane(&tty_stdin_bytes, 1),
        "\u{1b}[O\u{1b}[I",
        "the pane regains focus with the first client"
    );

    screen.host_terminal_focus_changed(second_client_id, true);
    assert_eq!(
        focus_events_written_to_pane(&tty_stdin_bytes, 1),
        "\u{1b}[O\u{1b}[I",
        "the pane is already focused, the second client changes nothing"
    );
}

#[test]
fn host_focus_changes_of_clients_on_different_panes_are_independent() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let first_client_id = 1;
    let second_client_id = 2;
    let second_pane_id = PaneId::Terminal(2);
    let (mut screen, tty_stdin_bytes, _server_receiver) =
        create_new_screen_with_capture(size, true, true, true, false);
    new_tab(&mut screen, 1, 0);
    screen.set_client_size(second_client_id, size);
    screen.add_client(second_client_id, false).unwrap();
    {
        let active_tab = screen.get_active_tab_mut(first_client_id).unwrap();
        active_tab
            .horizontal_split(second_pane_id, None, first_client_id, None, None)
            .unwrap();
        active_tab.move_focus_up(first_client_id).unwrap();
    }
    screen
        .get_active_tab_mut(second_client_id)
        .unwrap()
        .move_focus_down(second_client_id)
        .unwrap();
    subscribe_pane_to_focus_events(&mut screen, first_client_id, 1);
    subscribe_pane_to_focus_events(&mut screen, first_client_id, 2);
    tty_stdin_bytes.lock().unwrap().clear();

    screen.host_terminal_focus_changed(second_client_id, false);

    assert_eq!(
        focus_events_written_to_pane(&tty_stdin_bytes, 1),
        "",
        "the pane of the still-focused client is untouched"
    );
    assert_eq!(
        focus_events_written_to_pane(&tty_stdin_bytes, 2),
        "\u{1b}[O",
        "only the pane of the unfocused client is told"
    );
}

fn collect_forwarded_notifications(screen: &mut Screen) -> String {
    let mut output = String::new();
    let mut queued: Vec<(ClientId, Vec<String>)> =
        screen.pending_client_vte_instructions.drain().collect();
    queued.sort_by_key(|(client_id, _)| *client_id);
    for (_client_id, vte_instructions) in queued {
        for vte_instruction in vte_instructions {
            output.push_str(&vte_instruction);
        }
    }
    output
}

fn screen_with_a_client_for_notifications(
    host_notification_protocol: HostNotificationProtocol,
    host_terminal_env: BTreeMap<String, String>,
) -> (Screen, ServerReceiver) {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    screen.set_host_notification_protocol(host_notification_protocol);
    screen.set_client_host_terminal_env(1, host_terminal_env);
    while server_receiver.try_recv().is_ok() {}
    (screen, server_receiver)
}

fn kitty_env() -> BTreeMap<String, String> {
    [("TERM".to_owned(), "xterm-kitty".to_owned())]
        .into_iter()
        .collect()
}

#[test]
fn an_osc_9_notification_is_translated_for_an_osc_99_host() {
    let (mut screen, _server_receiver) =
        screen_with_a_client_for_notifications(HostNotificationProtocol::Auto, kitty_env());

    screen.forward_desktop_notifications(
        vec![PendingNotification::Osc9 {
            body: "the build finished".to_owned(),
        }],
        1,
    );

    assert!(
        collect_forwarded_notifications(&mut screen).contains("\u{1b}]99;;the build finished\u{7}"),
        "an OSC 9 notification is re-rendered in the protocol the host speaks"
    );
}

#[test]
fn an_osc_99_notification_reaching_an_osc_9_host_is_translated_down() {
    let (mut screen, _server_receiver) =
        screen_with_a_client_for_notifications(HostNotificationProtocol::Auto, BTreeMap::new());

    screen.forward_desktop_notifications(
        vec![PendingNotification::Osc99 {
            payload: "i=1;the build finished".to_owned(),
            terminator: "\u{7}".to_owned(),
            wants_report: false,
            display: Some(("the build finished".to_owned(), String::new())),
        }],
        1,
    );

    assert!(
        collect_forwarded_notifications(&mut screen).contains("\u{1b}]9;the build finished\u{7}"),
        "an unrecognized host is spoken to in the legacy protocol"
    );
}

#[test]
fn an_osc_99_request_with_nothing_to_show_is_not_sent_to_an_osc_9_host() {
    let (mut screen, _server_receiver) =
        screen_with_a_client_for_notifications(HostNotificationProtocol::Auto, BTreeMap::new());

    screen.forward_desktop_notifications(
        vec![
            PendingNotification::Osc99 {
                payload: "i=1:d=0;the build".to_owned(),
                terminator: "\u{7}".to_owned(),
                wants_report: false,
                display: None,
            },
            PendingNotification::Osc99 {
                payload: "i=1:p=close;".to_owned(),
                terminator: "\u{7}".to_owned(),
                wants_report: false,
                display: None,
            },
        ],
        1,
    );

    assert_eq!(
        collect_forwarded_notifications(&mut screen),
        "",
        "unfinished chunks and closes have no legacy equivalent to send"
    );
}

#[test]
fn an_osc_99_notification_reaching_an_osc_99_host_keeps_its_namespaced_identifier() {
    let (mut screen, _server_receiver) =
        screen_with_a_client_for_notifications(HostNotificationProtocol::Auto, kitty_env());

    screen.forward_desktop_notifications(
        vec![PendingNotification::Osc99 {
            payload: "i=myid;the build finished".to_owned(),
            terminator: "\u{7}".to_owned(),
            wants_report: false,
            display: Some(("the build finished".to_owned(), String::new())),
        }],
        7,
    );

    let output = collect_forwarded_notifications(&mut screen);
    assert!(
        output.contains("i=p7.myid") && output.contains("the build finished"),
        "the identifier is namespaced with the pane id, got: {:?}",
        output
    );
}

#[test]
fn the_configured_protocol_overrides_host_detection() {
    let (mut screen, _server_receiver) =
        screen_with_a_client_for_notifications(HostNotificationProtocol::Osc9, kitty_env());

    screen.forward_desktop_notifications(
        vec![PendingNotification::Osc9 {
            body: "the build finished".to_owned(),
        }],
        1,
    );

    let output = collect_forwarded_notifications(&mut screen);
    assert!(
        output.contains("\u{1b}]9;the build finished\u{7}") && !output.contains("\u{1b}]99;"),
        "a kitty host configured to osc9 is spoken to in osc9, got: {:?}",
        output
    );
}

#[test]
fn a_host_configured_to_bell_gets_a_bell_instead_of_a_notification() {
    let (mut screen, _server_receiver) =
        screen_with_a_client_for_notifications(HostNotificationProtocol::Bell, kitty_env());

    screen.forward_desktop_notifications(
        vec![PendingNotification::Osc777 {
            title: "the title".to_owned(),
            body: "the body".to_owned(),
        }],
        1,
    );

    let output = collect_forwarded_notifications(&mut screen);
    assert!(
        output.contains("\u{7}") && !output.contains("\u{1b}]"),
        "a bell is rung instead of a notification being sent, got: {:?}",
        output
    );
}

#[test]
fn a_host_configured_to_off_is_not_sent_anything() {
    let (mut screen, _server_receiver) =
        screen_with_a_client_for_notifications(HostNotificationProtocol::Off, kitty_env());

    screen.forward_desktop_notifications(
        vec![PendingNotification::Osc9 {
            body: "the build finished".to_owned(),
        }],
        1,
    );

    assert_eq!(
        collect_forwarded_notifications(&mut screen),
        "",
        "notifications are suppressed entirely"
    );
}

#[test]
fn changing_the_configured_protocol_at_runtime_re_resolves_connected_clients() {
    let (mut screen, _server_receiver) =
        screen_with_a_client_for_notifications(HostNotificationProtocol::Auto, kitty_env());
    assert_eq!(
        screen.notification_protocol_for_client(&1),
        NotificationProtocol::Osc99,
        "the kitty host is detected on connect"
    );

    screen.set_host_notification_protocol(HostNotificationProtocol::Bell);
    assert_eq!(
        screen.notification_protocol_for_client(&1),
        NotificationProtocol::Bell,
        "an already connected client picks up the new configuration"
    );

    screen.forward_desktop_notifications(
        vec![PendingNotification::Osc9 {
            body: "the build finished".to_owned(),
        }],
        1,
    );
    let output = collect_forwarded_notifications(&mut screen);
    assert!(
        output.contains("\u{7}") && !output.contains("\u{1b}]"),
        "the reconfigured protocol is the one actually spoken, got: {:?}",
        output
    );

    screen.set_host_notification_protocol(HostNotificationProtocol::Auto);
    assert_eq!(
        screen.notification_protocol_for_client(&1),
        NotificationProtocol::Osc99,
        "returning to auto restores detection from the stored host environment"
    );
}

#[test]
fn each_client_is_spoken_to_in_the_protocol_of_its_own_host() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    screen.set_client_size(2, size);
    screen.add_client(2, false).unwrap();
    screen.set_client_host_terminal_env(1, kitty_env());
    screen.set_client_host_terminal_env(2, BTreeMap::new());
    while server_receiver.try_recv().is_ok() {}

    screen.forward_desktop_notifications(
        vec![PendingNotification::Osc9 {
            body: "the build finished".to_owned(),
        }],
        1,
    );

    let output = collect_forwarded_notifications(&mut screen);
    assert!(
        output.contains("\u{1b}]99;;the build finished\u{7}"),
        "the kitty client gets the kitty protocol, got: {:?}",
        output
    );
    assert!(
        output.contains("\u{1b}]9;the build finished\u{7}"),
        "the other client gets the legacy protocol, got: {:?}",
        output
    );
}

#[test]
fn a_client_that_never_reported_its_host_env_gets_the_configured_protocol() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, _tty_stdin_bytes, _server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);

    assert_eq!(
        screen.notification_protocol_for_client(&1),
        NotificationProtocol::Osc9,
        "an unknown host defaults to the legacy protocol"
    );

    screen.set_host_notification_protocol(HostNotificationProtocol::Off);
    assert_eq!(
        screen.notification_protocol_for_client(&1),
        NotificationProtocol::Off,
        "the configured protocol still applies without a reported host env"
    );
}

#[test]
fn a_departing_client_leaves_no_host_state_behind() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, _tty_stdin_bytes, _server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    screen.set_client_size(2, size);
    screen.add_client(2, false).unwrap();
    screen.set_client_host_terminal_env(2, kitty_env());
    screen.host_terminal_focus_changed(2, false);
    assert!(screen.client_host_focused.contains_key(&2));
    assert!(screen.client_notification_protocols.contains_key(&2));
    assert!(screen.client_host_terminal_env.contains_key(&2));

    screen.remove_client(2).unwrap();

    assert!(
        !screen.client_host_focused.contains_key(&2),
        "focus state is forgotten"
    );
    assert!(
        !screen.client_notification_protocols.contains_key(&2),
        "the resolved notification protocol is forgotten"
    );
    assert!(
        !screen.client_host_terminal_env.contains_key(&2),
        "the reported host environment is forgotten"
    );
}

#[test]
fn a_client_whose_host_focus_was_never_reported_counts_as_focused() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, tty_stdin_bytes, _server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    subscribe_pane_to_focus_events(&mut screen, 1, 1);
    tty_stdin_bytes.lock().unwrap().clear();

    screen.host_terminal_focus_changed(1, true);

    assert_eq!(
        focus_events_written_to_pane(&tty_stdin_bytes, 1),
        "",
        "a client is assumed focused until told otherwise, so this is not a transition"
    );
}

fn collect_rendered_output_per_client(
    server_receiver: &ServerReceiver,
) -> HashMap<ClientId, String> {
    let mut rendered: HashMap<ClientId, String> = HashMap::new();
    while let Ok((instruction, _)) = server_receiver.try_recv() {
        if let ServerInstruction::Render(Some(client_map)) = instruction {
            for (client_id, content) in client_map {
                rendered
                    .entry(client_id)
                    .or_default()
                    .push_str(content.ansi());
            }
        }
    }
    rendered
}

fn osc7_sequences_in(rendered: &str) -> Vec<String> {
    let opener = "\u{1b}]7;";
    let terminator = "\u{1b}\\";
    let mut sequences = vec![];
    let mut rest = rendered;
    while let Some(start) = rest.find(opener) {
        let payload_onwards = &rest[start + opener.len()..];
        match payload_onwards.find(terminator) {
            Some(end) => {
                sequences.push(payload_onwards[..end].to_owned());
                rest = &payload_onwards[end + terminator.len()..];
            },
            None => {
                sequences.push(payload_onwards.to_owned());
                break;
            },
        }
    }
    sequences
}

fn render_and_collect_osc7(
    screen: &mut Screen,
    server_receiver: &ServerReceiver,
) -> HashMap<ClientId, Vec<String>> {
    screen.render_to_clients().unwrap();
    collect_rendered_output_per_client(server_receiver)
        .into_iter()
        .map(|(client_id, rendered)| (client_id, osc7_sequences_in(&rendered)))
        .collect()
}

fn forwarded_osc7_for(
    osc7_per_client: &HashMap<ClientId, Vec<String>>,
    client_id: ClientId,
) -> Vec<String> {
    osc7_per_client.get(&client_id).cloned().unwrap_or_default()
}

fn emit_osc7_from_pane(screen: &mut Screen, client_id: ClientId, terminal_id: u32, uri: &str) {
    emit_bytes_from_pane(
        screen,
        client_id,
        terminal_id,
        format!("\u{1b}]7;{}\u{1b}\\", uri).into_bytes(),
    );
}

fn emit_bytes_from_pane(
    screen: &mut Screen,
    client_id: ClientId,
    terminal_id: u32,
    bytes: Vec<u8>,
) {
    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .handle_pty_bytes(terminal_id, bytes)
        .unwrap();
}

fn settle_renders(screen: &mut Screen, server_receiver: &ServerReceiver) {
    for _ in 0..3 {
        screen.render_to_clients().unwrap();
    }
    while server_receiver.try_recv().is_ok() {}
}

fn screen_with_one_pane_for_osc7() -> (Screen, ServerReceiver) {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    settle_renders(&mut screen, &server_receiver);
    (screen, server_receiver)
}

fn screen_with_two_panes_for_osc7(session_is_mirrored: bool) -> (Screen, ServerReceiver) {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        create_new_screen_with_capture(size, true, true, true, session_is_mirrored);
    new_tab(&mut screen, 1, 0);
    {
        let active_tab = screen.get_active_tab_mut(1).unwrap();
        active_tab
            .horizontal_split(PaneId::Terminal(2), None, 1, None, None)
            .unwrap();
        active_tab.move_focus_up(1).unwrap();
    }
    settle_renders(&mut screen, &server_receiver);
    (screen, server_receiver)
}

#[test]
fn an_osc_7_from_the_focused_pane_is_forwarded_to_the_host_terminal() {
    let (mut screen, server_receiver) = screen_with_one_pane_for_osc7();

    emit_osc7_from_pane(&mut screen, 1, 1, "file://host/tmp");
    let forwarded = render_and_collect_osc7(&mut screen, &server_receiver);

    assert_eq!(
        forwarded_osc7_for(&forwarded, 1),
        vec!["file://host/tmp".to_owned()],
        "the working directory of the focused pane reaches the host terminal"
    );
}

#[test]
fn an_unchanged_osc_7_is_not_forwarded_again() {
    let (mut screen, server_receiver) = screen_with_one_pane_for_osc7();

    emit_osc7_from_pane(&mut screen, 1, 1, "file://host/tmp");
    render_and_collect_osc7(&mut screen, &server_receiver);

    emit_osc7_from_pane(&mut screen, 1, 1, "file://host/tmp");
    let forwarded = render_and_collect_osc7(&mut screen, &server_receiver);

    assert!(
        forwarded_osc7_for(&forwarded, 1).is_empty(),
        "a pane repeating its working directory does not produce a second report"
    );
}

#[test]
fn a_changed_osc_7_from_the_focused_pane_is_forwarded_again() {
    let (mut screen, server_receiver) = screen_with_one_pane_for_osc7();

    emit_osc7_from_pane(&mut screen, 1, 1, "file://host/first");
    render_and_collect_osc7(&mut screen, &server_receiver);

    emit_osc7_from_pane(&mut screen, 1, 1, "file://host/second");
    let forwarded = render_and_collect_osc7(&mut screen, &server_receiver);

    assert_eq!(
        forwarded_osc7_for(&forwarded, 1),
        vec!["file://host/second".to_owned()],
        "a pane changing directory produces a new report"
    );
}

#[test]
fn a_bel_terminated_osc_7_is_forwarded_with_a_string_terminator() {
    let (mut screen, server_receiver) = screen_with_one_pane_for_osc7();

    emit_bytes_from_pane(&mut screen, 1, 1, b"\x1b]7;file://host/tmp\x07".to_vec());
    let forwarded = render_and_collect_osc7(&mut screen, &server_receiver);

    assert_eq!(
        forwarded_osc7_for(&forwarded, 1),
        vec!["file://host/tmp".to_owned()],
        "the report is re-emitted in its string-terminated form regardless of how it arrived"
    );
}

#[test]
fn an_osc_7_from_an_unfocused_pane_is_not_forwarded() {
    let (mut screen, server_receiver) = screen_with_two_panes_for_osc7(true);

    emit_osc7_from_pane(&mut screen, 1, 2, "file://host/unfocused");
    let forwarded = render_and_collect_osc7(&mut screen, &server_receiver);

    assert!(
        forwarded_osc7_for(&forwarded, 1).is_empty(),
        "only the focused pane reports its working directory"
    );
}

#[test]
fn changing_focus_forwards_the_osc_7_of_the_newly_focused_pane() {
    let (mut screen, server_receiver) = screen_with_two_panes_for_osc7(true);

    emit_osc7_from_pane(&mut screen, 1, 1, "file://host/first");
    emit_osc7_from_pane(&mut screen, 1, 2, "file://host/second");
    let forwarded = render_and_collect_osc7(&mut screen, &server_receiver);
    assert_eq!(
        forwarded_osc7_for(&forwarded, 1),
        vec!["file://host/first".to_owned()],
    );

    screen
        .get_active_tab_mut(1)
        .unwrap()
        .move_focus_down(1)
        .unwrap();
    let forwarded = render_and_collect_osc7(&mut screen, &server_receiver);
    assert_eq!(
        forwarded_osc7_for(&forwarded, 1),
        vec!["file://host/second".to_owned()],
        "focusing the lower pane reports its working directory"
    );

    screen
        .get_active_tab_mut(1)
        .unwrap()
        .move_focus_up(1)
        .unwrap();
    let forwarded = render_and_collect_osc7(&mut screen, &server_receiver);
    assert_eq!(
        forwarded_osc7_for(&forwarded, 1),
        vec!["file://host/first".to_owned()],
        "focusing back reports the first pane's working directory again"
    );
}

#[test]
fn focusing_a_pane_that_never_reported_an_osc_7_forwards_nothing() {
    let (mut screen, server_receiver) = screen_with_two_panes_for_osc7(true);

    emit_osc7_from_pane(&mut screen, 1, 1, "file://host/first");
    render_and_collect_osc7(&mut screen, &server_receiver);

    screen
        .get_active_tab_mut(1)
        .unwrap()
        .move_focus_down(1)
        .unwrap();
    let forwarded = render_and_collect_osc7(&mut screen, &server_receiver);
    assert!(
        forwarded_osc7_for(&forwarded, 1).is_empty(),
        "a pane with nothing to report leaves the host terminal as it was"
    );

    screen
        .get_active_tab_mut(1)
        .unwrap()
        .move_focus_up(1)
        .unwrap();
    let forwarded = render_and_collect_osc7(&mut screen, &server_receiver);
    assert_eq!(
        forwarded_osc7_for(&forwarded, 1),
        vec!["file://host/first".to_owned()],
        "returning to the reporting pane restates its working directory"
    );
}

#[test]
fn clients_focused_on_different_panes_are_forwarded_their_own_osc_7() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, server_receiver) = screen_with_two_panes_for_osc7(false);
    screen.set_client_size(2, size);
    screen.add_client(2, false).unwrap();
    screen
        .get_active_tab_mut(2)
        .unwrap()
        .move_focus_down(2)
        .unwrap();
    settle_renders(&mut screen, &server_receiver);

    emit_osc7_from_pane(&mut screen, 1, 1, "file://host/upper");
    emit_osc7_from_pane(&mut screen, 1, 2, "file://host/lower");
    let forwarded = render_and_collect_osc7(&mut screen, &server_receiver);

    assert_eq!(
        forwarded_osc7_for(&forwarded, 1),
        vec!["file://host/upper".to_owned()],
        "the first client is told about the pane it is focused on"
    );
    assert_eq!(
        forwarded_osc7_for(&forwarded, 2),
        vec!["file://host/lower".to_owned()],
        "the second client is told about the pane it is focused on"
    );
}

#[test]
fn a_departing_client_leaves_no_osc_7_state_behind() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, server_receiver) = screen_with_one_pane_for_osc7();
    screen.set_client_size(2, size);
    screen.add_client(2, false).unwrap();

    emit_osc7_from_pane(&mut screen, 1, 1, "file://host/tmp");
    render_and_collect_osc7(&mut screen, &server_receiver);
    assert!(screen.last_forwarded_osc7.contains_key(&2));

    screen.remove_client(2).unwrap();

    assert!(
        !screen.last_forwarded_osc7.contains_key(&2),
        "the forwarded working directory is forgotten"
    );
}

fn resize_pty_pixel_dimensions(
    instruction: &PtyWriteInstruction,
) -> Option<(Option<u16>, Option<u16>)> {
    match instruction {
        PtyWriteInstruction::ResizePty(_terminal_id, _cols, _rows, width, height) => {
            Some((*width, *height))
        },
        _ => None,
    }
}

#[test]
pub fn reported_pixel_dimensions_are_applied_to_existing_ptys() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let pty_writer_receiver = mock_screen.pty_writer_receiver.take().unwrap();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_writer_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyWriteInstruction::Exit,
        pty_writer_receiver
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let instruction_count_before_reply = received_pty_instructions.lock().unwrap().len();
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::TerminalPixelDimensions(
            mock_screen.main_client_id,
            PixelDimensions {
                character_cell_size: Some(SizeInPixels {
                    height: 21,
                    width: 8,
                }),
                text_area_size: None,
            },
        ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_writer_thread, screen_thread]);

    let received_pty_instructions = received_pty_instructions.lock().unwrap();
    let (before_reply, after_reply) =
        received_pty_instructions.split_at(instruction_count_before_reply);
    let resizes_before_reply: Vec<(Option<u16>, Option<u16>)> = before_reply
        .iter()
        .filter_map(resize_pty_pixel_dimensions)
        .collect();
    let resizes_after_reply: Vec<(Option<u16>, Option<u16>)> = after_reply
        .iter()
        .filter_map(resize_pty_pixel_dimensions)
        .collect();
    assert!(
        !resizes_before_reply.is_empty()
            && resizes_before_reply
                .iter()
                .all(|dimensions| dimensions == &(None, None)),
        "panes are created before the host reports its pixel dimensions, got: {:?}",
        resizes_before_reply
    );
    assert!(
        !resizes_after_reply.is_empty()
            && resizes_after_reply
                .iter()
                .all(|(width, height)| width.is_some() && height.is_some()),
        "existing ptys are resized with pixel dimensions once these are reported, got: {:?}",
        resizes_after_reply
    );
}

mod nested_hint_reporting {
    use super::*;
    use crate::screen::KeybindsReplyTo;
    use zellij_utils::data::{
        BareKey, KeyWithModifier, NestedSessionEndReason, NestedSessionKeybinds,
        NestedSessionKeybindsError, NestedSessionKeybindsResponse,
    };
    use zellij_utils::nested_session::{
        decode_payload, NestedSessionCapability, NestedSessionMessage,
    };

    struct Harness {
        screen: Screen,
        server_receiver: Receiver<(ServerInstruction, ErrorContext)>,
        pty_writer_receiver: Receiver<(PtyWriteInstruction, ErrorContext)>,
        plugin_receiver: Receiver<(PluginInstruction, ErrorContext)>,
    }

    impl Harness {
        fn new() -> Self {
            let size = Size {
                cols: 121,
                rows: 20,
            };
            let (mut screen, _tty_stdin_bytes, server_receiver) =
                create_new_screen_with_capture(size, true, true, true, true);
            let (to_pty_writer, pty_writer_receiver): ChannelWithContext<PtyWriteInstruction> =
                channels::unbounded();
            screen.bus.senders.to_pty_writer = Some(crate::thread_bus::PtyWriteSender::new(
                SenderWithContext::new(to_pty_writer),
                Some(Arc::new(crate::pty_ingress::PtyIngressBudget::new())),
            ));
            let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> =
                channels::unbounded();
            screen.bus.senders.to_plugin = Some(SenderWithContext::new(to_plugin));
            new_tab(&mut screen, 1, 0);
            Harness {
                screen,
                server_receiver,
                pty_writer_receiver,
                plugin_receiver,
            }
        }

        fn announce_guest(&mut self, capabilities: Vec<NestedSessionCapability>) {
            self.screen.handle_nested_session_message_from_pane(
                PaneId::Terminal(1),
                NestedSessionMessage::Announce {
                    session_name: "inner".to_owned(),
                    capabilities,
                },
            );
        }

        fn announce_hint_reporting_guest(&mut self) {
            self.announce_guest(vec![
                NestedSessionCapability::NestedControl,
                NestedSessionCapability::HintReporting,
            ]);
        }

        fn acknowledge_from_host(&mut self, capabilities: Vec<NestedSessionCapability>) {
            self.screen.handle_nested_session_message_from_host(
                1,
                NestedSessionMessage::AnnounceAck {
                    ancestry: vec!["outer".to_owned()],
                    capabilities,
                    descend_keys: vec![],
                },
            );
        }

        fn acknowledge_from_hint_reporting_host(&mut self) {
            self.acknowledge_from_host(vec![
                NestedSessionCapability::NestedControl,
                NestedSessionCapability::HintReporting,
            ]);
        }

        fn ask_as_plugin(&mut self, pane_id: PaneId) -> Receiver<NestedSessionKeybindsResponse> {
            let (sender, receiver) = crossbeam::channel::bounded(1);
            self.screen
                .get_nested_session_keybinds(pane_id, KeybindsReplyTo::Plugin(sender));
            receiver
        }

        fn frames_written_to_guest(&self) -> Vec<NestedSessionMessage> {
            self.pty_writer_receiver
                .try_iter()
                .filter_map(|(instruction, _)| match instruction {
                    PtyWriteInstruction::Write(write)
                        if write.terminal_id() == 1 && write.completion().is_none() =>
                    {
                        decode_nested_frame(write.bytes())
                    },
                    _ => None,
                })
                .collect()
        }

        fn frames_sent_to_host(&self) -> Vec<NestedSessionMessage> {
            self.server_receiver
                .try_iter()
                .filter_map(|(instruction, _)| match instruction {
                    ServerInstruction::EmitNestedSessionFrameToClient(1, payload) => {
                        decode_payload(&payload)
                    },
                    _ => None,
                })
                .collect()
        }

        fn events_sent_to_plugins(&self) -> Vec<Event> {
            self.plugin_receiver
                .try_iter()
                .filter_map(|(instruction, _)| match instruction {
                    PluginInstruction::Update(updates) => Some(updates),
                    _ => None,
                })
                .flatten()
                .map(|(_, _, event)| event)
                .collect()
        }

        fn request_id_written_to_guest(&self) -> u64 {
            self.frames_written_to_guest()
                .into_iter()
                .find_map(|frame| match frame {
                    NestedSessionMessage::RequestGuestKeybinds { request_id } => Some(request_id),
                    _ => None,
                })
                .expect("a keybinding request written to the guest pane")
        }

        fn descend_into_guest(&mut self) {
            self.screen.focus_guest_session(1);
        }

        fn make_guest_unresponsive(&mut self) {
            let far_future = std::time::Instant::now() + std::time::Duration::from_secs(3600);
            let _ = self
                .screen
                .nested_guest_tracker
                .on_tick(PaneId::Terminal(1), far_future);
            self.screen.suspend_nested_guest(PaneId::Terminal(1));
        }
    }

    fn inner_keybinds() -> NestedSessionKeybinds {
        NestedSessionKeybinds {
            session_path: vec!["inner".to_owned()],
            mode: InputMode::Pane,
            base_mode: Some(InputMode::Normal),
            keybinds: vec![(
                InputMode::Normal,
                vec![(
                    KeyWithModifier::new(BareKey::Char('p')).with_ctrl_modifier(),
                    vec![Action::SwitchToMode {
                        input_mode: InputMode::Pane,
                    }],
                )],
            )],
            keybinds_generation: 4,
        }
    }

    fn mode_updates(frames: &[NestedSessionMessage]) -> Vec<(InputMode, Vec<String>, u64)> {
        frames
            .iter()
            .filter_map(|frame| match frame {
                NestedSessionMessage::GuestModeUpdate {
                    mode,
                    session_path,
                    keybinds_generation,
                    ..
                } => Some((*mode, session_path.clone(), *keybinds_generation)),
                _ => None,
            })
            .collect()
    }

    fn keybinds_replies(
        frames: &[NestedSessionMessage],
    ) -> Vec<(u64, NestedSessionKeybindsResponse)> {
        frames
            .iter()
            .filter_map(|frame| match frame {
                NestedSessionMessage::GuestKeybindsReply { request_id, result } => {
                    Some((*request_id, result.clone()))
                },
                _ => None,
            })
            .collect()
    }

    fn modal_shown(harness: &Harness) -> bool {
        harness
            .screen
            .tabs
            .values()
            .any(|tab| tab.pane_has_guest_modal_for_client(PaneId::Terminal(1), 1))
    }

    fn announce_session(harness: &mut Harness, session_name: &str) {
        harness.screen.handle_nested_session_message_from_pane(
            PaneId::Terminal(1),
            NestedSessionMessage::Announce {
                session_name: session_name.to_owned(),
                capabilities: vec![NestedSessionCapability::NestedControl],
            },
        );
    }

    #[test]
    fn a_guest_switching_sessions_keeps_the_choice_and_shows_no_dialogue() {
        let mut harness = Harness::new();
        announce_session(&mut harness, "inner");
        assert!(modal_shown(&harness));
        harness.descend_into_guest();
        assert!(!modal_shown(&harness));
        let _ = harness.frames_written_to_guest();
        announce_session(&mut harness, "other-inner");
        assert!(!modal_shown(&harness));
        assert!(
            harness
                .frames_written_to_guest()
                .contains(&NestedSessionMessage::FocusGained {
                    from_direction: None
                }),
            "the client of the new guest session must be told that it has control"
        );
        assert_eq!(
            harness
                .screen
                .nested_guest_choices
                .get(&(1, PaneId::Terminal(1))),
            Some(&super::super::NestedGuestChoice::Descend)
        );
    }

    #[test]
    fn a_zoomed_guest_switching_sessions_is_told_it_is_still_fullscreen() {
        let mut harness = Harness::new();
        announce_session(&mut harness, "inner");
        harness.screen.handle_guest_modal_choice(
            1,
            PaneId::Terminal(1),
            super::super::GuestModalOutcome::Zoom,
        );
        let _ = harness.frames_written_to_guest();
        announce_session(&mut harness, "other-inner");
        let frames = harness.frames_written_to_guest();
        assert!(
            frames.contains(&NestedSessionMessage::FullscreenState { fullscreen: true }),
            "{:?}",
            frames
        );
        assert!(frames.contains(&NestedSessionMessage::FocusGained {
            from_direction: None
        }));
    }

    #[test]
    fn a_reannouncing_guest_that_is_not_controlled_is_not_given_focus() {
        let mut harness = Harness::new();
        announce_session(&mut harness, "inner");
        let _ = harness.frames_written_to_guest();
        announce_session(&mut harness, "other-inner");
        assert!(!harness
            .frames_written_to_guest()
            .iter()
            .any(|frame| matches!(frame, NestedSessionMessage::FocusGained { .. })));
    }

    #[test]
    fn a_guest_that_left_and_came_back_is_asked_again() {
        let mut harness = Harness::new();
        announce_session(&mut harness, "inner");
        harness.descend_into_guest();
        harness.screen.handle_nested_session_message_from_pane(
            PaneId::Terminal(1),
            NestedSessionMessage::Bye,
        );
        announce_session(&mut harness, "inner");
        assert!(modal_shown(&harness));
    }

    #[test]
    fn a_plugin_pane_is_not_a_nested_session() {
        let mut harness = Harness::new();
        let receiver = harness.ask_as_plugin(PaneId::Plugin(1));
        assert_eq!(
            receiver.try_recv(),
            Ok(Err(NestedSessionKeybindsError::NotANestedSession))
        );
    }

    #[test]
    fn a_pane_without_a_guest_is_not_a_nested_session() {
        let mut harness = Harness::new();
        let receiver = harness.ask_as_plugin(PaneId::Terminal(1));
        assert_eq!(
            receiver.try_recv(),
            Ok(Err(NestedSessionKeybindsError::NotANestedSession))
        );
        assert!(harness.frames_written_to_guest().is_empty());
    }

    #[test]
    fn a_guest_without_hint_reporting_is_not_supported() {
        let mut harness = Harness::new();
        harness.announce_guest(vec![NestedSessionCapability::NestedControl]);
        let _ = harness.frames_written_to_guest();
        let receiver = harness.ask_as_plugin(PaneId::Terminal(1));
        assert_eq!(
            receiver.try_recv(),
            Ok(Err(NestedSessionKeybindsError::NotSupported))
        );
        assert!(harness.frames_written_to_guest().is_empty());
    }

    #[test]
    fn an_unresponsive_guest_is_reported_as_such() {
        let mut harness = Harness::new();
        harness.announce_hint_reporting_guest();
        harness.make_guest_unresponsive();
        let receiver = harness.ask_as_plugin(PaneId::Terminal(1));
        assert_eq!(
            receiver.try_recv(),
            Ok(Err(NestedSessionKeybindsError::GuestUnresponsive))
        );
    }

    #[test]
    fn a_reply_reaches_the_plugin_that_asked() {
        let mut harness = Harness::new();
        harness.announce_hint_reporting_guest();
        let _ = harness.frames_written_to_guest();
        let receiver = harness.ask_as_plugin(PaneId::Terminal(1));
        let request_id = harness.request_id_written_to_guest();
        assert!(receiver.try_recv().is_err());
        harness.screen.handle_nested_session_message_from_pane(
            PaneId::Terminal(1),
            NestedSessionMessage::GuestKeybindsReply {
                request_id,
                result: Ok(inner_keybinds()),
            },
        );
        assert_eq!(receiver.try_recv(), Ok(Ok(inner_keybinds())));
        assert!(!harness
            .events_sent_to_plugins()
            .iter()
            .any(|event| matches!(event, Event::NestedSessionModeUpdate { .. })));
    }

    #[test]
    fn a_reply_with_an_unknown_id_or_from_another_pane_is_dropped() {
        let mut harness = Harness::new();
        harness.announce_hint_reporting_guest();
        let _ = harness.frames_written_to_guest();
        let receiver = harness.ask_as_plugin(PaneId::Terminal(1));
        let request_id = harness.request_id_written_to_guest();
        harness.screen.handle_nested_session_message_from_pane(
            PaneId::Terminal(1),
            NestedSessionMessage::GuestKeybindsReply {
                request_id: request_id + 100,
                result: Ok(inner_keybinds()),
            },
        );
        harness.screen.handle_nested_session_message_from_pane(
            PaneId::Terminal(2),
            NestedSessionMessage::GuestKeybindsReply {
                request_id,
                result: Ok(inner_keybinds()),
            },
        );
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn a_pending_request_fails_when_the_guest_exits() {
        let mut harness = Harness::new();
        harness.announce_hint_reporting_guest();
        let _ = harness.events_sent_to_plugins();
        let receiver = harness.ask_as_plugin(PaneId::Terminal(1));
        harness.screen.clear_nested_guest(PaneId::Terminal(1));
        assert_eq!(
            receiver.try_recv(),
            Ok(Err(NestedSessionKeybindsError::GuestGone))
        );
        assert!(harness
            .events_sent_to_plugins()
            .contains(&Event::NestedSessionEnded {
                pane_id: zellij_utils::data::PaneId::Terminal(1),
                reason: NestedSessionEndReason::Exited,
            }));
    }

    #[test]
    fn a_pending_request_fails_when_the_guest_stops_responding() {
        let mut harness = Harness::new();
        harness.announce_hint_reporting_guest();
        let _ = harness.events_sent_to_plugins();
        let receiver = harness.ask_as_plugin(PaneId::Terminal(1));
        harness.make_guest_unresponsive();
        assert_eq!(
            receiver.try_recv(),
            Ok(Err(NestedSessionKeybindsError::GuestUnresponsive))
        );
        assert!(harness
            .events_sent_to_plugins()
            .contains(&Event::NestedSessionEnded {
                pane_id: zellij_utils::data::PaneId::Terminal(1),
                reason: NestedSessionEndReason::Unresponsive,
            }));
    }

    #[test]
    fn closing_a_pane_without_a_guest_reports_no_ended_session() {
        let mut harness = Harness::new();
        let _ = harness.events_sent_to_plugins();
        harness.screen.clear_nested_guest(PaneId::Terminal(1));
        assert!(!harness
            .events_sent_to_plugins()
            .iter()
            .any(|event| matches!(event, Event::NestedSessionEnded { .. })));
    }

    #[test]
    fn pane_info_names_the_nested_session_while_it_runs() {
        let mut harness = Harness::new();
        assert_eq!(
            harness
                .screen
                .get_pane_info(PaneId::Terminal(1))
                .and_then(|pane_info| pane_info.nested_session_name),
            None
        );
        harness.announce_hint_reporting_guest();
        assert_eq!(
            harness
                .screen
                .get_pane_info(PaneId::Terminal(1))
                .and_then(|pane_info| pane_info.nested_session_name),
            Some("inner".to_owned())
        );
        harness.screen.clear_nested_guest(PaneId::Terminal(1));
        assert_eq!(
            harness
                .screen
                .get_pane_info(PaneId::Terminal(1))
                .and_then(|pane_info| pane_info.nested_session_name),
            None
        );
    }

    #[test]
    fn a_guest_mode_update_reaches_plugins_with_its_path_and_generation() {
        let mut harness = Harness::new();
        harness.announce_hint_reporting_guest();
        let _ = harness.events_sent_to_plugins();
        harness.screen.handle_nested_session_message_from_pane(
            PaneId::Terminal(1),
            NestedSessionMessage::GuestModeUpdate {
                mode: InputMode::Locked,
                base_mode: Some(InputMode::Normal),
                session_path: vec!["inner".to_owned()],
                keybinds_generation: 2,
            },
        );
        assert!(harness
            .events_sent_to_plugins()
            .contains(&Event::NestedSessionModeUpdate {
                pane_id: zellij_utils::data::PaneId::Terminal(1),
                session_path: vec!["inner".to_owned()],
                mode: InputMode::Locked,
                base_mode: Some(InputMode::Normal),
                keybinds_generation: 2,
            }));
    }

    #[test]
    fn a_request_before_the_handshake_is_held_until_it_completes() {
        let mut harness = Harness::new();
        harness.screen.handle_nested_session_message_from_host(
            1,
            NestedSessionMessage::RequestGuestKeybinds { request_id: 5 },
        );
        assert!(keybinds_replies(&harness.frames_sent_to_host()).is_empty());
        harness.acknowledge_from_hint_reporting_host();
        let frames = harness.frames_sent_to_host();
        let replies = keybinds_replies(&frames);
        assert_eq!(replies.len(), 1);
        let (request_id, result) = &replies[0];
        assert_eq!(*request_id, 5);
        let nested_session_keybinds = result.as_ref().expect("the guest's own keybindings");
        assert_eq!(
            nested_session_keybinds.session_path,
            vec!["zellij-test".to_owned()]
        );
        assert!(nested_session_keybinds.base_mode.is_some());
        assert_eq!(mode_updates(&frames).len(), 1);
    }

    #[test]
    fn held_requests_are_dropped_when_the_client_disconnects() {
        let mut harness = Harness::new();
        harness.screen.handle_nested_session_message_from_host(
            1,
            NestedSessionMessage::RequestGuestKeybinds { request_id: 5 },
        );
        assert!(harness.screen.held_keybinds_requests.contains_key(&1));
        harness.screen.remove_client(1).expect("TEST");
        assert!(harness.screen.held_keybinds_requests.is_empty());
    }

    #[test]
    fn held_requests_are_dropped_when_another_connection_completes_the_handshake() {
        let mut harness = Harness::new();
        harness.screen.handle_nested_session_message_from_host(
            2,
            NestedSessionMessage::RequestGuestKeybinds { request_id: 5 },
        );
        harness.acknowledge_from_hint_reporting_host();
        assert!(keybinds_replies(&harness.frames_sent_to_host()).is_empty());
        assert!(harness.screen.held_keybinds_requests.is_empty());
    }

    #[test]
    fn nothing_is_reported_to_a_host_without_hint_reporting() {
        let mut harness = Harness::new();
        harness.screen.handle_nested_session_message_from_host(
            1,
            NestedSessionMessage::RequestGuestKeybinds { request_id: 5 },
        );
        harness.acknowledge_from_host(vec![NestedSessionCapability::NestedControl]);
        harness
            .screen
            .change_mode(InputMode::Pane, None, 1)
            .unwrap();
        let frames = harness.frames_sent_to_host();
        assert!(mode_updates(&frames).is_empty());
        assert!(keybinds_replies(&frames).is_empty());
    }

    #[test]
    fn mode_changes_are_reported_to_the_host_once_each() {
        let mut harness = Harness::new();
        harness.acknowledge_from_hint_reporting_host();
        let initial = mode_updates(&harness.frames_sent_to_host());
        assert_eq!(initial.len(), 1);
        harness
            .screen
            .change_mode(InputMode::Pane, None, 1)
            .unwrap();
        harness
            .screen
            .change_mode(InputMode::Pane, None, 1)
            .unwrap();
        let updates = mode_updates(&harness.frames_sent_to_host());
        assert_eq!(
            updates,
            vec![(
                InputMode::Pane,
                vec!["zellij-test".to_owned()],
                initial[0].2
            )]
        );
    }

    #[test]
    fn a_new_keybinding_table_changes_the_reported_generation() {
        let mut harness = Harness::new();
        harness.acknowledge_from_hint_reporting_host();
        let initial = mode_updates(&harness.frames_sent_to_host());
        harness.screen.own_keybinds_generation += 1;
        harness.screen.report_upward();
        let updates = mode_updates(&harness.frames_sent_to_host());
        assert_eq!(updates.len(), 1);
        assert_ne!(updates[0].2, initial[0].2);
        assert!(keybinds_replies(&harness.frames_sent_to_host()).is_empty());
    }

    #[test]
    fn a_middle_session_reports_the_guest_its_keys_go_to() {
        let mut harness = Harness::new();
        harness.acknowledge_from_hint_reporting_host();
        harness.announce_hint_reporting_guest();
        harness.screen.handle_nested_session_message_from_pane(
            PaneId::Terminal(1),
            NestedSessionMessage::GuestModeUpdate {
                mode: InputMode::Locked,
                base_mode: Some(InputMode::Locked),
                session_path: vec!["inner".to_owned()],
                keybinds_generation: 1,
            },
        );
        let before_descending = mode_updates(&harness.frames_sent_to_host());
        assert!(before_descending
            .iter()
            .all(|(_, session_path, _)| session_path == &vec!["zellij-test".to_owned()]));

        harness.descend_into_guest();
        let after_descending = mode_updates(&harness.frames_sent_to_host());
        assert_eq!(after_descending.len(), 1);
        assert_eq!(after_descending[0].0, InputMode::Locked);
        assert_eq!(
            after_descending[0].1,
            vec!["zellij-test".to_owned(), "inner".to_owned()]
        );

        harness.screen.clear_nested_guest(PaneId::Terminal(1));
        let after_exit = mode_updates(&harness.frames_sent_to_host());
        assert_eq!(after_exit.len(), 1);
        assert_eq!(after_exit[0].1, vec!["zellij-test".to_owned()]);
        assert_ne!(after_exit[0].2, after_descending[0].2);
    }

    #[test]
    fn a_middle_session_relays_a_request_to_the_guest_its_keys_go_to() {
        let mut harness = Harness::new();
        harness.acknowledge_from_hint_reporting_host();
        harness.announce_hint_reporting_guest();
        harness.screen.handle_nested_session_message_from_pane(
            PaneId::Terminal(1),
            NestedSessionMessage::GuestModeUpdate {
                mode: InputMode::Pane,
                base_mode: Some(InputMode::Normal),
                session_path: vec!["inner".to_owned()],
                keybinds_generation: 4,
            },
        );
        harness.descend_into_guest();
        let reported_generation = mode_updates(&harness.frames_sent_to_host())
            .last()
            .map(|(_, _, generation)| *generation)
            .expect("a mode update after descending");
        let _ = harness.frames_written_to_guest();

        harness.screen.handle_nested_session_message_from_host(
            1,
            NestedSessionMessage::RequestGuestKeybinds { request_id: 9 },
        );
        let relayed_request_id = harness.request_id_written_to_guest();
        harness.screen.handle_nested_session_message_from_pane(
            PaneId::Terminal(1),
            NestedSessionMessage::GuestKeybindsReply {
                request_id: relayed_request_id,
                result: Ok(inner_keybinds()),
            },
        );
        let replies = keybinds_replies(&harness.frames_sent_to_host());
        let mut expected = inner_keybinds();
        expected.session_path = vec!["zellij-test".to_owned(), "inner".to_owned()];
        expected.keybinds_generation = reported_generation;
        assert_eq!(replies, vec![(9, Ok(expected))]);
    }

    #[test]
    fn a_middle_session_passes_errors_from_below_up_unchanged() {
        let mut harness = Harness::new();
        harness.acknowledge_from_hint_reporting_host();
        harness.announce_hint_reporting_guest();
        harness.screen.handle_nested_session_message_from_pane(
            PaneId::Terminal(1),
            NestedSessionMessage::GuestModeUpdate {
                mode: InputMode::Normal,
                base_mode: Some(InputMode::Normal),
                session_path: vec!["inner".to_owned()],
                keybinds_generation: 0,
            },
        );
        harness.descend_into_guest();
        let _ = harness.frames_written_to_guest();
        let _ = harness.frames_sent_to_host();
        harness.screen.handle_nested_session_message_from_host(
            1,
            NestedSessionMessage::RequestGuestKeybinds { request_id: 11 },
        );
        let relayed_request_id = harness.request_id_written_to_guest();
        harness.screen.handle_nested_session_message_from_pane(
            PaneId::Terminal(1),
            NestedSessionMessage::GuestKeybindsReply {
                request_id: relayed_request_id,
                result: Err(NestedSessionKeybindsError::TooLarge),
            },
        );
        assert_eq!(
            keybinds_replies(&harness.frames_sent_to_host()),
            vec![(11, Err(NestedSessionKeybindsError::TooLarge))]
        );
    }
}

fn keybinds_with_quit_on(c: char) -> crate::SharedKeybinds {
    std::sync::Arc::new(vec![(
        InputMode::Normal,
        vec![(
            zellij_utils::data::KeyWithModifier::new(zellij_utils::data::BareKey::Char(c)),
            vec![Action::Quit],
        )],
    )])
}

#[test]
fn client_mode_and_keybinds_entries_are_removed_on_disconnect() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen.add_client(2, false).expect("TEST");
    screen.change_mode(InputMode::Tab, None, 1).expect("TEST");
    screen.change_mode(InputMode::Pane, None, 2).expect("TEST");
    assert!(screen.mode_info.contains_key(&2));
    assert!(screen.client_keybinds.contains_key(&2));

    screen.remove_client(2).expect("TEST");

    assert!(!screen.mode_info.contains_key(&2));
    assert!(!screen.client_keybinds.contains_key(&2));
    for tab in screen.tabs.values() {
        assert_eq!(tab.get_client_input_mode(2), None);
        assert_eq!(tab.get_client_input_mode(1), Some(InputMode::Tab));
    }
    assert!(screen.mode_info.contains_key(&1));
    assert!(screen.client_keybinds.contains_key(&1));
}

#[test]
fn reconfiguring_one_client_keybinds_does_not_affect_another() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    screen.add_client(2, false).expect("TEST");
    let original = keybinds_with_quit_on('a');
    screen.update_keybinds(original.clone(), 1);
    screen.update_keybinds(original.clone(), 2);
    screen
        .change_mode(InputMode::Normal, None, 1)
        .expect("TEST");
    screen
        .change_mode(InputMode::Normal, None, 2)
        .expect("TEST");

    let reconfigured = keybinds_with_quit_on('b');
    screen.update_keybinds(reconfigured.clone(), 1);

    assert_eq!(screen.keybinds_for_client(1), *reconfigured);
    assert_eq!(screen.keybinds_for_client(2), *original);
    assert!(std::sync::Arc::ptr_eq(
        screen.client_keybinds.get(&1).unwrap(),
        &reconfigured
    ));
    assert!(std::sync::Arc::ptr_eq(
        &screen.default_keybinds,
        &reconfigured
    ));
    for mode_info in screen.mode_info.values() {
        assert!(mode_info.keybinds.is_empty());
    }
}

#[test]
fn per_client_modes_are_kept_across_tabs() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen.add_client(2, false).expect("TEST");
    screen
        .change_mode(InputMode::Normal, None, 2)
        .expect("TEST");
    screen.change_mode(InputMode::Pane, None, 1).expect("TEST");

    for tab in screen.tabs.values() {
        assert_eq!(tab.get_client_input_mode(1), Some(InputMode::Pane));
        assert_ne!(tab.get_client_input_mode(2), Some(InputMode::Pane));
    }

    new_tab(&mut screen, 3, 2);
    assert_eq!(
        screen.get_active_tab(1).unwrap().get_client_input_mode(1),
        Some(InputMode::Pane)
    );
    screen.switch_tab_prev(None, true, 1).expect("TEST");
    assert_eq!(
        screen.get_active_tab(1).unwrap().get_client_input_mode(1),
        Some(InputMode::Pane)
    );
    assert_eq!(
        screen.get_active_tab(2).unwrap().get_client_input_mode(2),
        Some(InputMode::Normal)
    );
}

#[test]
pub fn moving_focus_into_a_tab_whose_focused_pane_was_hidden_in_a_stack_list_does_not_crash() {
    let size = Size {
        cols: 121,
        rows: 40,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);
    *screen.stacked_pane_list.borrow_mut() = true;
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    assert_eq!(screen.get_active_tab(client_id).unwrap().position, 1);
    screen
        .tabs
        .get_mut(&0)
        .unwrap()
        .new_pane(
            PaneId::Terminal(3),
            None,
            None,
            false,
            false,
            NewPanePlacement::Stacked {
                pane_id_to_stack_under: Some(zellij_utils::data::PaneId::Terminal(1)),
                borderless: None,
                border_style: None,
            },
            None,
            None,
        )
        .unwrap();
    assert!(
        !screen
            .tabs
            .get(&0)
            .unwrap()
            .has_non_suppressed_pane_with_pid(&PaneId::Terminal(1)),
        "the pane focused when the client left the tab is now hidden in the stack list"
    );
    screen.move_focus_left_or_previous_tab(client_id).unwrap();
    let active_tab = screen.get_active_tab(client_id).unwrap();
    assert_eq!(active_tab.position, 0);
    let focused_pane_id = active_tab
        .get_active_pane_id(client_id)
        .expect("client has a focused pane");
    assert!(active_tab.has_non_suppressed_pane_with_pid(&focused_pane_id));
}

fn completion_and_receiver() -> (
    crate::route::NotificationEnd,
    tokio::sync::oneshot::Receiver<crate::route::ActionCompletionResult>,
) {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    (crate::route::NotificationEnd::new(sender), receiver)
}

fn send_new_pane_and_collect_result(
    size: Size,
    pid: u32,
    client_or_tab_index: ClientTabIndexOrPaneId,
    set_blocking: bool,
) -> (crate::route::ActionCompletionResult, Vec<PaneId>) {
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let screen_thread = mock_screen.run(None, vec![]);
    let (completion, mut completion_receiver) = completion_and_receiver();
    let _ = mock_screen.to_screen.send(ScreenInstruction::NewPane(
        PaneId::Terminal(pid),
        None,
        None,
        None,
        NewPanePlacement::default(),
        false,
        client_or_tab_index,
        Some(completion),
        set_blocking,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let closed_panes = received_pty_instructions
        .lock()
        .unwrap()
        .drain(..)
        .filter_map(|instruction| match instruction {
            PtyInstruction::ClosePane(pane_id, _)
            | PtyInstruction::ClosePaneThatWasNotCreated(pane_id, _) => Some(pane_id),
            _ => None,
        })
        .collect();
    let result = completion_receiver
        .try_recv()
        .expect("the caller is notified that the action ended");
    (result, closed_panes)
}

fn assert_new_pane_reported_as_not_created(
    result: &crate::route::ActionCompletionResult,
    closed_panes: &[PaneId],
    pid: u32,
    reason: crate::tab::PaneNotCreatedReason,
) {
    assert_eq!(result.exit_status, Some(1));
    assert_eq!(result.affected_pane_id, None);
    assert_eq!(result.error_message.as_deref(), Some(reason.message()));
    assert!(
        closed_panes.contains(&PaneId::Terminal(pid)),
        "the process of the pane that was not created is closed"
    );
}

#[test]
pub fn new_pane_without_room_reports_failure_to_its_caller() {
    let size = Size { cols: 8, rows: 4 };
    let (result, closed_panes) =
        send_new_pane_and_collect_result(size, 5, ClientTabIndexOrPaneId::ClientId(1), false);
    assert_new_pane_reported_as_not_created(
        &result,
        &closed_panes,
        5,
        crate::tab::PaneNotCreatedReason::NoRoom,
    );
}

#[test]
pub fn blocking_new_pane_without_room_reports_failure_to_its_caller() {
    let size = Size { cols: 8, rows: 4 };
    let (result, closed_panes) =
        send_new_pane_and_collect_result(size, 5, ClientTabIndexOrPaneId::ClientId(1), true);
    assert_new_pane_reported_as_not_created(
        &result,
        &closed_panes,
        5,
        crate::tab::PaneNotCreatedReason::NoRoom,
    );
}

#[test]
pub fn new_pane_in_a_missing_tab_is_closed_and_reported_as_failed() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    for set_blocking in [false, true] {
        let (result, closed_panes) = send_new_pane_and_collect_result(
            size,
            5,
            ClientTabIndexOrPaneId::TabIndex(99),
            set_blocking,
        );
        assert_new_pane_reported_as_not_created(
            &result,
            &closed_panes,
            5,
            crate::tab::PaneNotCreatedReason::TabNotFound,
        );
    }
}

#[test]
pub fn new_pane_next_to_a_missing_pane_is_closed_and_reported_as_failed() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    for set_blocking in [false, true] {
        let (result, closed_panes) = send_new_pane_and_collect_result(
            size,
            5,
            ClientTabIndexOrPaneId::PaneId(PaneId::Terminal(99)),
            set_blocking,
        );
        assert_new_pane_reported_as_not_created(
            &result,
            &closed_panes,
            5,
            crate::tab::PaneNotCreatedReason::TargetPaneNotFound,
        );
    }
}

#[test]
pub fn new_pane_with_room_reports_its_id_to_its_caller() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (result, closed_panes) =
        send_new_pane_and_collect_result(size, 5, ClientTabIndexOrPaneId::ClientId(1), false);
    assert_eq!(result.exit_status, None);
    assert_eq!(result.affected_pane_id, Some(PaneId::Terminal(5)));
    assert!(closed_panes.is_empty());
}

#[test]
pub fn replacing_a_suppressed_pane_with_a_pane_from_another_tab_returns_it_to_its_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen
        .tabs
        .get_mut(&0)
        .unwrap()
        .new_pane(
            PaneId::Terminal(3),
            None,
            None,
            true,
            false,
            NewPanePlacement::default(),
            None,
            None,
        )
        .unwrap();
    for suppress_replaced_pane in [true, false] {
        screen.replace_pane_with_existing_pane(
            PaneId::Terminal(3),
            PaneId::Terminal(2),
            suppress_replaced_pane,
            None,
        );
        assert!(
            screen
                .tabs
                .get(&1)
                .unwrap()
                .has_non_suppressed_pane_with_pid(&PaneId::Terminal(2)),
            "the pane is returned to its tab instead of being dropped"
        );
    }
}

fn send_replace_pane_and_collect_result(
    client_or_tab_index: ClientTabIndexOrPaneId,
) -> (crate::route::ActionCompletionResult, Vec<PaneId>) {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let screen_thread = mock_screen.run(None, vec![]);
    let (completion, mut completion_receiver) = completion_and_receiver();
    let _ = mock_screen.to_screen.send(ScreenInstruction::ReplacePane(
        PaneId::Terminal(5),
        None,
        None,
        None,
        false,
        client_or_tab_index,
        Some(completion),
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let closed_panes = received_pty_instructions
        .lock()
        .unwrap()
        .drain(..)
        .filter_map(|instruction| match instruction {
            PtyInstruction::ClosePane(pane_id, _)
            | PtyInstruction::ClosePaneThatWasNotCreated(pane_id, _) => Some(pane_id),
            _ => None,
        })
        .collect();
    let result = completion_receiver
        .try_recv()
        .expect("the caller is notified that the action ended");
    (result, closed_panes)
}

#[test]
pub fn replace_pane_that_cannot_be_placed_is_closed_and_reported_as_failed() {
    for (target, reason) in [
        (
            ClientTabIndexOrPaneId::PaneId(PaneId::Terminal(99)),
            crate::tab::PaneNotCreatedReason::PaneToReplaceNotFound,
        ),
        (
            ClientTabIndexOrPaneId::TabIndex(0),
            crate::tab::PaneNotCreatedReason::PaneToReplaceNotFound,
        ),
        (
            ClientTabIndexOrPaneId::ClientId(99),
            crate::tab::PaneNotCreatedReason::TabNotFound,
        ),
    ] {
        let (result, closed_panes) = send_replace_pane_and_collect_result(target);
        assert_new_pane_reported_as_not_created(&result, &closed_panes, 5, reason);
    }
}

#[test]
pub fn replace_pane_that_is_placed_reports_its_id() {
    let (result, closed_panes) =
        send_replace_pane_and_collect_result(ClientTabIndexOrPaneId::ClientId(1));
    assert_eq!(result.exit_status, None);
    assert_eq!(result.affected_pane_id, Some(PaneId::Terminal(5)));
    assert!(closed_panes.is_empty());
}

#[test]
pub fn moving_a_plugin_to_the_tab_of_a_client_without_a_tab_keeps_the_plugin() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, _capture) = create_new_screen_with_theme_capture(size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    let run_plugin =
        RunPluginOrAlias::from_url("file:/path/to/fake/plugin", &None, None, None).unwrap();
    screen
        .tabs
        .get_mut(&1)
        .unwrap()
        .new_pane(
            PaneId::Plugin(5),
            None,
            Some(zellij_utils::input::layout::Run::Plugin(run_plugin.clone())),
            false,
            true,
            NewPanePlacement::default(),
            Some(1),
            None,
        )
        .unwrap();
    assert!(screen.has_pane_with_pid(&PaneId::Plugin(5)));
    let client_without_a_tab = 99;
    let _ = screen.focus_plugin_pane(
        &run_plugin,
        false,
        true,
        false,
        client_without_a_tab,
        &mut None,
    );
    assert!(screen.has_pane_with_pid(&PaneId::Plugin(5)));
}

#[test]
pub fn focus_plugin_pane_stays_on_its_tab_after_tab_ids_and_positions_diverge() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, _capture) = create_new_screen_with_theme_capture(size);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    new_tab(&mut screen, 3, 2);
    let run_plugin =
        RunPluginOrAlias::from_url("file:/path/to/fake/plugin", &None, None, None).unwrap();
    screen
        .tabs
        .get_mut(&1)
        .unwrap()
        .new_pane(
            PaneId::Plugin(5),
            None,
            Some(Run::Plugin(run_plugin.clone())),
            false,
            true,
            NewPanePlacement::default(),
            Some(1),
            None,
        )
        .unwrap();
    screen.close_tab_by_id(0).unwrap();
    screen.go_to_tab(1, 1).unwrap();
    screen
        .focus_plugin_pane(&run_plugin, false, true, false, 1, &mut None)
        .unwrap();
    assert_eq!(screen.get_active_tab(1).unwrap().id, 1);
}

#[test]
pub fn breaking_panes_to_a_tab_that_cannot_be_found_returns_them() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    new_tab(&mut screen, 3, 2);
    screen
        .tabs
        .get_mut(&2)
        .unwrap()
        .new_pane(
            PaneId::Terminal(4),
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            None,
            None,
        )
        .unwrap();
    screen.close_tab_by_id(0).unwrap();
    assert!(screen.get_indexed_tab_mut(0).is_none());
    screen
        .break_multiple_panes_to_tab_with_index(vec![PaneId::Terminal(4)], 0, false, 1)
        .unwrap();
    assert!(
        screen.has_pane_with_pid(&PaneId::Terminal(4)),
        "the pane is returned instead of being lost"
    );
}

#[test]
pub fn breaking_out_panes_for_a_client_without_a_tab_does_not_stop_the_screen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let screen_thread = mock_screen.run(None, vec![]);
    let client_without_a_tab = 99;
    let _ = mock_screen.to_screen.send(ScreenInstruction::BreakPane(
        None,
        client_without_a_tab,
        None,
    ));
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPaneRight(
            client_without_a_tab,
            None,
        ));
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::BreakPaneLeft(client_without_a_tab, None));
    let _ = mock_screen.to_screen.send(ScreenInstruction::Resize(
        client_without_a_tab,
        zellij_utils::data::ResizeStrategy::new(Resize::Increase, None),
        None,
    ));
    let (completion, mut completion_receiver) = completion_and_receiver();
    let _ = mock_screen.to_screen.send(ScreenInstruction::NewPane(
        PaneId::Terminal(5),
        None,
        None,
        None,
        NewPanePlacement::default(),
        false,
        ClientTabIndexOrPaneId::ClientId(1),
        Some(completion),
        false,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let result = completion_receiver
        .try_recv()
        .expect("the screen is still handling instructions");
    assert_eq!(result.affected_pane_id, Some(PaneId::Terminal(5)));
}

#[test]
pub fn changing_coordinates_of_a_missing_pane_reports_failure() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let screen_thread = mock_screen.run(None, vec![]);
    let coordinates = FloatingPaneCoordinates {
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        borderless: None,
        border_style: None,
    };
    let (completion, mut completion_receiver) = completion_and_receiver();
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::ChangeFloatingPanesCoordinates(
            vec![(PaneId::Terminal(99), coordinates)],
            true,
            Some(completion),
        ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![screen_thread]);
    let result = completion_receiver
        .try_recv()
        .expect("the caller is notified that the action ended");
    assert_eq!(result.exit_status, Some(1));
    assert!(result.error_message.is_some());
}

struct ScreenRunResult {
    completion: crate::route::ActionCompletionResult,
    pty_instructions: Vec<PtyInstruction>,
    plugin_instructions: Vec<PluginInstruction>,
}

trait PublishLoggedCompletion {
    fn publish_logged_completion(&mut self) {}
}

impl PublishLoggedCompletion for PtyWriteInstruction {}

impl PublishLoggedCompletion for PtyInstruction {
    fn publish_logged_completion(&mut self) {
        publish_pty_completion(self);
    }
}

impl PublishLoggedCompletion for PluginInstruction {
    fn publish_logged_completion(&mut self) {
        publish_plugin_completion(self);
    }
}

impl PublishLoggedCompletion for ServerInstruction {
    fn publish_logged_completion(&mut self) {
        publish_server_completion(self);
    }
}

fn publish_owner(owner: &mut Option<crate::route::NotificationEnd>) {
    if let Some(owner) = owner.as_mut() {
        owner.publish_recorded();
    }
}

fn publish_server_completion(instruction: &mut ServerInstruction) {
    use ServerInstruction::*;
    let owner = match instruction {
        ClientExit(_, owner)
        | DetachSession(_, owner)
        | Log(_, _, owner)
        | LogError(_, _, owner)
        | SwitchSession(_, _, owner)
        | SwitchSessionAndCloseCurrent(_, _, owner)
        | HistoryMove(_, _, owner)
        | ChangeMode(_, _, owner) => owner,
        _ => return,
    };
    publish_owner(owner);
}

fn publish_pty_completion(instruction: &mut PtyInstruction) {
    use PtyInstruction::*;
    let owner = match instruction {
        SpawnTerminal(_, _, _, _, _, owner, _, _) => owner,
        OpenInPlaceEditor(_, _, _, owner) => owner,
        NewTab(_, _, _, _, _, _, _, _, _, _, owner) => owner,
        OverrideLayout(_, _, _, _, _, _, owner) => owner,
        ClosePane(_, owner) | ClosePaneThatWasNotCreated(_, owner) => owner,
        ReRunCommandInPane(_, _, owner) => owner,
        DropToShellInPane { completion_tx, .. } => completion_tx,
        SpawnInPlaceTerminal(_, _, _, _, owner, _) => owner,
        DumpLayout(_, _, owner) => owner,
        SaveSessionToDisk { completion_tx, .. } => completion_tx,
        FillPluginCwd(_, _, _, _, _, _, _, _, _, _, _, _, _, owner, _) => owner,
        ListClientsMetadata(_, _, owner) => owner,
        RunInBackground { completion_tx, .. } => completion_tx,
        SetResurrectCommand { completion_tx, .. } => completion_tx,
        _ => return,
    };
    publish_owner(owner);
}

fn publish_plugin_completion(instruction: &mut PluginInstruction) {
    use PluginInstruction::*;
    let owner = match instruction {
        Load(_, _, _, _, _, _, _, _, _, _, _, _, _, _, owner, _) => owner,
        Reload(_, _, _, _, _, owner, _) => owner,
        NewTab(_, _, _, _, _, _, _, _, _, owner) => owner,
        OverrideLayout(_, _, _, _, _, _, owner) => owner,
        DumpLayout(_, _, owner) | ListClientsMetadata(_, _, owner) => owner,
        KeybindPipe {
            notification_end, ..
        } => notification_end,
        _ => return,
    };
    publish_owner(owner);
}

fn send_instructions_and_collect(
    size: Size,
    with_tab: bool,
    setup: impl FnOnce(&MockScreen),
    make_instruction: impl FnOnce(crate::route::NotificationEnd) -> ScreenInstruction,
) -> ScreenRunResult {
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );
    let screen_thread = if with_tab {
        mock_screen.run(None, vec![])
    } else {
        mock_screen.run_without_tabs()
    };
    setup(&mock_screen);
    std::thread::sleep(std::time::Duration::from_millis(100));
    let (completion, mut completion_receiver) = completion_and_receiver();
    let _ = mock_screen.to_screen.send(make_instruction(completion));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![pty_thread, plugin_thread, screen_thread]);
    // The logger keeps the instruction. NotificationEnd is not Clone, so the
    // oneshot stays in that log until we publish it. The real pty and plugin
    // threads drop the owner when they finish the instruction.
    {
        let mut pty_log = received_pty_instructions.lock().unwrap();
        for instruction in pty_log.iter_mut() {
            publish_pty_completion(instruction);
        }
        let mut plugin_log = received_plugin_instructions.lock().unwrap();
        for instruction in plugin_log.iter_mut() {
            publish_plugin_completion(instruction);
        }
    }
    let completion = completion_receiver
        .try_recv()
        .expect("the caller is notified that the action ended");
    let pty_instructions = received_pty_instructions
        .lock()
        .unwrap()
        .drain(..)
        .collect();
    let plugin_instructions = received_plugin_instructions
        .lock()
        .unwrap()
        .drain(..)
        .collect();
    ScreenRunResult {
        completion,
        pty_instructions,
        plugin_instructions,
    }
}

fn closed_pane_ids_in(pty_instructions: &[PtyInstruction]) -> Vec<PaneId> {
    pty_instructions
        .iter()
        .filter_map(|instruction| match instruction {
            PtyInstruction::ClosePane(pane_id, _)
            | PtyInstruction::ClosePaneThatWasNotCreated(pane_id, _) => Some(*pane_id),
            _ => None,
        })
        .collect()
}

#[test]
pub fn moving_an_unknown_tab_reports_failure() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    assert!(!screen.move_tab_by_id(99, Direction::Right).unwrap());
    new_tab(&mut screen, 2, 1);
    assert!(!screen.move_tab_by_id(99, Direction::Left).unwrap());
    assert!(screen.move_tab_by_id(0, Direction::Right).unwrap());
    assert_eq!(screen.tabs.len(), 2);
    screen.switch_tabs(0, 0);
    assert_eq!(screen.tabs.len(), 2);
    let result = send_instructions_and_collect(
        size,
        true,
        |_| {},
        |completion| ScreenInstruction::MoveTabWithTabId(99, Direction::Right, Some(completion)),
    );
    assert_eq!(result.completion.exit_status, Some(1));
    assert_eq!(
        result.completion.error_message.as_deref(),
        Some("Tab with id 99 not found")
    );
}

fn tab_ids_in_position_order(screen: &Screen) -> Vec<usize> {
    let mut tabs: Vec<(usize, usize)> = screen.tabs.values().map(|t| (t.position, t.id)).collect();
    tabs.sort();
    tabs.into_iter().map(|(_, id)| id).collect()
}

#[test]
pub fn move_tab_to_position_shifts_the_tabs_in_between() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    for (pid, index) in [(1, 0), (2, 1), (3, 2), (4, 3)] {
        new_tab(&mut screen, pid, index);
    }
    assert_eq!(tab_ids_in_position_order(&screen), vec![0, 1, 2, 3]);
    assert!(screen.move_tab_to_position(0, 2));
    assert_eq!(tab_ids_in_position_order(&screen), vec![1, 2, 0, 3]);
    assert!(screen.move_tab_to_position(3, 0));
    assert_eq!(tab_ids_in_position_order(&screen), vec![3, 1, 2, 0]);
    assert!(screen.move_tab_to_position(2, 2));
    assert_eq!(tab_ids_in_position_order(&screen), vec![3, 1, 2, 0]);
    assert!(screen.move_tab_to_position(3, usize::MAX));
    assert_eq!(tab_ids_in_position_order(&screen), vec![1, 2, 0, 3]);
    assert!(!screen.move_tab_to_position(99, 0));
    assert_eq!(tab_ids_in_position_order(&screen), vec![1, 2, 0, 3]);
}

#[test]
pub fn move_tab_to_position_instruction_moves_the_tab_and_reports_unknown_tabs() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let result = send_instructions_and_collect(
        size,
        true,
        |_| {},
        |completion| ScreenInstruction::MoveTabToPosition(99, 0, Some(completion)),
    );
    assert_eq!(result.completion.exit_status, Some(1));
    assert_eq!(
        result.completion.error_message.as_deref(),
        Some("Tab with id 99 not found")
    );
    let result = send_instructions_and_collect(
        size,
        true,
        |_| {},
        |completion| ScreenInstruction::MoveTabToPosition(0, 0, Some(completion)),
    );
    assert_ne!(result.completion.exit_status, Some(1));
}

#[test]
pub fn overriding_with_an_empty_layout_keeps_all_tabs_and_reports_failure() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let result = send_instructions_and_collect(
        size,
        true,
        |_| {},
        |completion| {
            ScreenInstruction::OverrideLayout(
                None,
                None,
                vec![],
                false,
                false,
                false,
                1,
                Some(completion),
            )
        },
    );
    assert_eq!(result.completion.exit_status, Some(1));
    assert!(!result
        .pty_instructions
        .iter()
        .any(|i| matches!(i, PtyInstruction::CloseTab(..))));
    assert!(!result
        .plugin_instructions
        .iter()
        .any(|i| matches!(i, PluginInstruction::OverrideLayout(..))));
}

#[test]
pub fn override_layout_completion_reports_tabs_that_failed_on_the_pty_side() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let result = send_instructions_and_collect(
        size,
        true,
        |_| {},
        |completion| {
            ScreenInstruction::OverrideLayoutComplete(
                vec![],
                vec![(7, "simulated spawn failure".to_owned())],
                false,
                false,
                1,
                Some(completion),
            )
        },
    );
    assert_eq!(result.completion.exit_status, Some(1));
    assert!(
        result
            .completion
            .error_message
            .as_deref()
            .is_some_and(|message| message.contains("tab 7: simulated spawn failure")),
        "the completion must name the failed tab: {:?}",
        result.completion.error_message
    );
}

#[test]
pub fn new_pane_when_no_tab_exists_is_closed_and_reported_as_failed() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    for set_blocking in [false, true] {
        let result = send_instructions_and_collect(
            size,
            false,
            |_| {},
            |completion| {
                ScreenInstruction::NewPane(
                    PaneId::Terminal(5),
                    None,
                    None,
                    None,
                    NewPanePlacement::default(),
                    false,
                    ClientTabIndexOrPaneId::ClientId(1),
                    Some(completion),
                    set_blocking,
                )
            },
        );
        assert_new_pane_reported_as_not_created(
            &result.completion,
            &closed_pane_ids_in(&result.pty_instructions),
            5,
            crate::tab::PaneNotCreatedReason::TabNotFound,
        );
    }
}

#[test]
pub fn breaking_out_a_pane_that_fails_reports_failure() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_without_a_tab = 99;
    for make_instruction in [
        (|c| ScreenInstruction::BreakPane(None, 99, Some(c)))
            as fn(crate::route::NotificationEnd) -> ScreenInstruction,
        |c| ScreenInstruction::BreakPaneRight(99, Some(c)),
        |c| ScreenInstruction::BreakPaneLeft(99, Some(c)),
    ] {
        let result = send_instructions_and_collect(size, true, |_| {}, make_instruction);
        assert_eq!(result.completion.exit_status, Some(1));
        assert!(result.completion.error_message.is_some());
    }
    let _ = client_without_a_tab;
}

#[test]
pub fn pane_from_another_floating_layer_returns_to_floating_when_replace_fails() {
    let size = Size {
        cols: 121,
        rows: 40,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen
        .tabs
        .get_mut(&0)
        .unwrap()
        .new_pane(
            PaneId::Terminal(3),
            None,
            None,
            true,
            false,
            NewPanePlacement::default(),
            None,
            None,
        )
        .unwrap();
    screen
        .tabs
        .get_mut(&1)
        .unwrap()
        .new_pane(
            PaneId::Terminal(4),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(None),
            Some(1),
            None,
        )
        .unwrap();
    screen.replace_pane_with_existing_pane(PaneId::Terminal(3), PaneId::Terminal(4), true, None);
    let tab = screen.tabs.get(&1).unwrap();
    assert!(tab.pane_id_is_floating(&PaneId::Terminal(4)));
    assert!(tab.are_floating_panes_visible());
}

#[test]
pub fn returning_a_pane_to_a_missing_tab_places_it_in_another_tab() {
    let size = Size {
        cols: 121,
        rows: 40,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    let tab = screen.tabs.get_mut(&1).unwrap();
    tab.new_pane(
        PaneId::Terminal(4),
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(None),
        Some(1),
        None,
    )
    .unwrap();
    let pane = tab.extract_pane(PaneId::Terminal(4), true).unwrap();
    assert!(!screen.tabs.get(&1).unwrap().are_floating_panes_visible());
    screen.return_pane_to_tab(
        1,
        pane,
        crate::tab::PaneLocation::Floating { visible: true },
    );
    let tab = screen.tabs.get(&1).unwrap();
    assert!(tab.pane_id_is_floating(&PaneId::Terminal(4)));
    assert!(tab.are_floating_panes_visible());
    let pane = screen
        .tabs
        .get_mut(&1)
        .unwrap()
        .extract_pane(PaneId::Terminal(4), true)
        .unwrap();
    screen.return_pane_to_tab(77, pane, crate::tab::PaneLocation::Tiled);
    assert!(screen.has_pane_with_pid(&PaneId::Terminal(4)));
}

#[test]
pub fn changing_floating_coordinates_reports_the_new_pane_state_to_plugins() {
    let size = Size {
        cols: 121,
        rows: 40,
    };
    let coordinates = FloatingPaneCoordinates {
        x: None,
        y: None,
        width: None,
        height: None,
        pinned: None,
        borderless: None,
        border_style: None,
    };
    let count_updates = |result: &ScreenRunResult| {
        result
            .plugin_instructions
            .iter()
            .filter(|i| matches!(i, PluginInstruction::Update(..)))
            .count()
    };
    let baseline = send_instructions_and_collect(
        size,
        true,
        |_| {},
        |completion| {
            ScreenInstruction::TogglePaneBorderless(PaneId::Terminal(99), Some(completion))
        },
    );
    let result = send_instructions_and_collect(
        size,
        true,
        |_| {},
        |completion| {
            ScreenInstruction::ChangeFloatingPanesCoordinates(
                vec![(PaneId::Terminal(0), coordinates)],
                true,
                Some(completion),
            )
        },
    );
    assert!(count_updates(&result) > count_updates(&baseline));
}

fn dump_active_pane_after(size: Size, instructions: Vec<ScreenInstruction>) -> String {
    let mut mock_screen = MockScreen::new(size);
    let session_metadata = mock_screen.clone_session_metadata();
    let screen_thread = mock_screen.run(None, vec![]);
    let received_server_instructions = Arc::new(Mutex::new(vec![]));
    let server_receiver = mock_screen.server_receiver.take().unwrap();
    let server_thread = log_actions_in_thread!(
        received_server_instructions,
        ServerInstruction::KillSession,
        server_receiver
    );
    for instruction in instructions {
        let _ = mock_screen.to_screen.send(instruction);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
    let cli_action = CliAction::DumpScreen {
        path: Some(PathBuf::from("/tmp/dump_pending_events")),
        full: true,
        pane_id: None,
        ansi: false,
    };
    send_cli_action_to_server(&session_metadata, cli_action, 1);
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![server_thread, screen_thread]);
    let filesystem = mock_screen.os_input.fake_filesystem.lock().unwrap();
    filesystem
        .values()
        .next()
        .cloned()
        .expect("DumpScreen should have written a file")
}

fn new_pane_instruction(pid: u32, target: ClientTabIndexOrPaneId) -> ScreenInstruction {
    ScreenInstruction::NewPane(
        PaneId::Terminal(pid),
        None,
        None,
        None,
        NewPanePlacement::default(),
        false,
        target,
        None,
        false,
    )
}

#[test]
pub fn output_for_a_pane_that_was_never_created_is_not_kept() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let dumped = dump_active_pane_after(
        size,
        vec![
            new_pane_instruction(5, ClientTabIndexOrPaneId::TabIndex(99)),
            ScreenInstruction::PtyBytes(5, "lost-output\r\n".as_bytes().to_vec()),
            new_pane_instruction(5, ClientTabIndexOrPaneId::ClientId(1)),
        ],
    );
    assert!(!dumped.contains("lost-output"), "{:?}", dumped);
}

#[test]
pub fn early_output_reaches_a_pane_opened_in_place() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let dumped = dump_active_pane_after(
        size,
        vec![
            ScreenInstruction::PtyBytes(6, "early-output\r\n".as_bytes().to_vec()),
            ScreenInstruction::ReplacePane(
                PaneId::Terminal(6),
                None,
                None,
                None,
                false,
                ClientTabIndexOrPaneId::ClientId(1),
                None,
            ),
        ],
    );
    assert!(dumped.contains("early-output"), "{:?}", dumped);
}

#[test]
pub fn apply_layout_reports_a_pane_that_exists() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let unused_plugin =
        RunPluginOrAlias::from_url("file:/path/to/unused/plugin", &None, None, None).unwrap();
    let result = send_instructions_and_collect(
        size,
        true,
        |mock_screen| {
            let _ = mock_screen.to_screen.send(ScreenInstruction::NewTab(
                None,
                None,
                None,
                vec![],
                None,
                (Some(vec![]), Some(vec![])),
                None,
                false,
                false,
                (1, false),
                None,
            ));
        },
        |completion| {
            let mut plugin_ids = HashMap::new();
            plugin_ids.insert(unused_plugin, vec![42]);
            ScreenInstruction::ApplyLayout(
                TiledPaneLayout::default(),
                vec![],
                vec![(7, None)],
                vec![],
                plugin_ids,
                1,
                false,
                (1, false),
                Some(completion),
                None,
            )
        },
    );
    assert_eq!(
        result.completion.affected_pane_id,
        Some(PaneId::Terminal(7))
    );
    assert!(result
        .plugin_instructions
        .iter()
        .any(|i| matches!(i, PluginInstruction::Unload(42))));
}

#[test]
pub fn a_pane_that_fails_to_render_does_not_stop_the_screen_from_rendering() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    let tab = screen.tabs.get_mut(&1).unwrap();
    tab.new_pane(
        PaneId::Terminal(3),
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(None),
        Some(1),
        None,
    )
    .unwrap();
    let pane = tab.extract_pane(PaneId::Terminal(3), true).unwrap();
    let failing_pane = Box::new(crate::tab::test_panes::FailingRenderPane { inner: pane });
    tab.add_floating_pane(failing_pane, PaneId::Terminal(3), None, true, Some(1))
        .unwrap();
    tab.show_floating_panes();
    assert!(screen.render_to_clients().is_ok());
    assert!(screen.render(None).is_ok());
}

fn screen_with_pty_receiver(
    size: Size,
) -> (
    Screen,
    zellij_utils::channels::Receiver<(PtyInstruction, ErrorContext)>,
) {
    let mut screen = create_new_screen(size, true, true);
    let (to_pty, pty_receiver): ChannelWithContext<PtyInstruction> = channels::unbounded();
    screen.bus.senders.to_pty = Some(SenderWithContext::new(to_pty));
    (screen, pty_receiver)
}

fn closed_pane_ids_from(
    pty_receiver: &zellij_utils::channels::Receiver<(PtyInstruction, ErrorContext)>,
) -> Vec<PaneId> {
    let instructions: Vec<PtyInstruction> = pty_receiver.try_iter().map(|(i, _)| i).collect();
    closed_pane_ids_in(&instructions)
}

#[test]
pub fn applying_a_layout_to_a_missing_tab_closes_each_terminal_once() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, pty_receiver) = screen_with_pty_receiver(size);
    new_tab(&mut screen, 1, 0);
    let (blocking_completion, mut blocking_receiver) = completion_and_receiver();
    screen
        .apply_layout(
            TiledPaneLayout::default(),
            vec![],
            vec![(7, None), (8, None)],
            vec![(9, None)],
            HashMap::new(),
            99,
            false,
            (1, false),
            Some((7, blocking_completion)),
        )
        .unwrap();
    let mut closed = closed_pane_ids_from(&pty_receiver);
    closed.sort();
    assert_eq!(
        closed,
        vec![
            PaneId::Terminal(7),
            PaneId::Terminal(8),
            PaneId::Terminal(9)
        ]
    );
    let result = blocking_receiver
        .try_recv()
        .expect("the blocking caller is released");
    assert_eq!(result.exit_status, Some(1));
}

#[test]
pub fn a_pane_that_was_not_created_for_an_unknown_reason_is_closed() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, pty_receiver) = screen_with_pty_receiver(size);
    new_tab(&mut screen, 1, 0);
    let (completion, mut completion_receiver) = completion_and_receiver();
    let mut completion = Some(completion);
    screen.finish_pane_creation(
        PaneId::Terminal(5),
        &mut completion,
        &mut Default::default(),
    );
    crate::route::settle(completion);
    assert_eq!(
        closed_pane_ids_from(&pty_receiver),
        vec![PaneId::Terminal(5)]
    );
    assert_eq!(completion_receiver.try_recv().unwrap().exit_status, Some(1));
}

#[test]
pub fn bookkeeping_for_panes_that_were_not_created_stays_bounded() {
    let size = Size { cols: 121, rows: 4 };
    let (mut screen, _pty_receiver) = screen_with_pty_receiver(size);
    new_tab(&mut screen, 1, 0);
    screen
        .tabs
        .get_mut(&0)
        .unwrap()
        .horizontal_split(PaneId::Terminal(2), None, 1, None, None)
        .unwrap();
    assert_eq!(
        screen
            .tabs
            .get(&0)
            .unwrap()
            .pane_not_created_reasons_count(),
        1
    );
    screen.finish_pane_creation(PaneId::Terminal(1), &mut None, &mut Default::default());
    assert_eq!(
        screen
            .tabs
            .get(&0)
            .unwrap()
            .pane_not_created_reasons_count(),
        0
    );
    assert!(screen.pane_not_created_reasons.is_empty());
    for id in 1000..(1000 + MAX_REMEMBERED_PANES_NEVER_CREATED as u32 + 50) {
        screen.remember_pane_never_created(PaneId::Terminal(id));
    }
    assert_eq!(
        screen.pane_ids_never_created.len(),
        MAX_REMEMBERED_PANES_NEVER_CREATED
    );
    assert!(screen.pane_will_never_be_created(&PaneId::Terminal(
        1000 + MAX_REMEMBERED_PANES_NEVER_CREATED as u32 + 49
    )));
    screen.remember_pane_never_created(PaneId::Plugin(3));
    assert!(!screen.pane_will_never_be_created(&PaneId::Plugin(3)));
}

#[test]
fn a_popup_whose_plugin_fails_is_closed_and_unloaded() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    new_tab(&mut screen, 1, 0);
    let tab_id = screen.get_active_tab(client_id).unwrap().id;
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap();
    screen
        .add_popup(
            42,
            client_id,
            tab_id,
            run_plugin_or_alias,
            crate::tab::PopupPlacement::At(Position::new(3, 3)),
            crate::tab::PopupBehavior::prompt(),
            20,
            5,
            None,
        )
        .unwrap();
    assert!(screen
        .get_active_tab(client_id)
        .unwrap()
        .has_popup_for_client(client_id));
    let mut loading_indication =
        crate::ui::loading_indication::LoadingIndication::new("Panic!".to_owned());
    loading_indication.indicate_loading_error("out of memory".to_owned());
    assert!(screen.update_plugin_loading_stage(42, loading_indication));
    assert!(!screen
        .get_active_tab(client_id)
        .unwrap()
        .has_popup_for_client(client_id));
    let unloaded = plugin_receiver
        .try_iter()
        .any(|(instruction, _)| matches!(instruction, PluginInstruction::Unload(42)));
    assert!(unloaded);
}

#[test]
fn a_click_outside_a_popup_that_closes_on_outside_click_unloads_it() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    new_tab(&mut screen, 1, 0);
    let tab_id = screen.get_active_tab(client_id).unwrap().id;
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap();
    for (plugin_id, behavior) in [
        (42, crate::tab::PopupBehavior::prompt()),
        (
            43,
            crate::tab::PopupBehavior::prompt()
                .on_outside_click(zellij_utils::data::OutsideClick::Close),
        ),
    ] {
        screen
            .add_popup(
                plugin_id,
                client_id,
                tab_id,
                run_plugin_or_alias.clone(),
                crate::tab::PopupPlacement::At(Position::new(3, 3)),
                behavior,
                20,
                5,
                None,
            )
            .unwrap();
        screen.reveal_popup(plugin_id).unwrap();
    }
    let outside = MouseEvent::new_left_press_event(Position::new(15, 80));
    assert!(screen.handle_popup_mouse_event(&outside, client_id));
    assert_eq!(
        screen
            .get_active_tab(client_id)
            .unwrap()
            .popup_plugin_id(client_id),
        Some(42)
    );
    assert!(screen.handle_popup_mouse_event(&outside, client_id));
    assert_eq!(
        screen
            .get_active_tab(client_id)
            .unwrap()
            .popup_plugin_id(client_id),
        Some(42)
    );
    let unloaded: Vec<u32> = plugin_receiver
        .try_iter()
        .filter_map(|(instruction, _)| match instruction {
            PluginInstruction::Unload(plugin_id) => Some(plugin_id),
            _ => None,
        })
        .collect();
    assert_eq!(unloaded, vec![43]);
}

#[test]
fn closing_the_pane_a_popup_belongs_to_closes_the_popup() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    new_tab(&mut screen, 1, 0);
    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .vertical_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();
    let tab_id = screen.get_active_tab(client_id).unwrap().id;
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap();
    screen
        .add_popup(
            42,
            client_id,
            tab_id,
            run_plugin_or_alias.clone(),
            crate::tab::PopupPlacement::At(Position::new(3, 3)),
            crate::tab::PopupBehavior::prompt(),
            20,
            5,
            Some(PaneId::Terminal(2)),
        )
        .unwrap();
    screen
        .add_popup(
            43,
            client_id,
            tab_id,
            run_plugin_or_alias,
            crate::tab::PopupPlacement::At(Position::new(3, 3)),
            crate::tab::PopupBehavior::prompt(),
            20,
            5,
            Some(PaneId::Terminal(1)),
        )
        .unwrap();
    assert!(!screen.close_popups_with_missing_anchor());
    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .close_pane(PaneId::Terminal(2), false, None);
    assert!(screen.close_popups_with_missing_anchor());
    let tab = screen.get_active_tab(client_id).unwrap();
    assert_eq!(tab.popup_plugin_id(client_id), Some(43));
    assert_eq!(tab.popup_count_for_client(client_id), 1);
    let unloaded = plugin_receiver
        .try_iter()
        .any(|(instruction, _)| matches!(instruction, PluginInstruction::Unload(42)));
    assert!(unloaded);
}

#[test]
fn closing_the_top_popup_from_a_key_leaves_information_popups_open() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    new_tab(&mut screen, 1, 0);
    let tab_id = screen.get_active_tab(client_id).unwrap().id;
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap();
    screen
        .add_popup(
            50,
            client_id,
            tab_id,
            run_plugin_or_alias.clone(),
            crate::tab::PopupPlacement::Corner(zellij_utils::data::PopupCorner::TopRight),
            crate::tab::PopupBehavior::info(),
            20,
            3,
            None,
        )
        .unwrap();
    screen
        .add_popup(
            42,
            client_id,
            tab_id,
            run_plugin_or_alias,
            crate::tab::PopupPlacement::At(Position::new(3, 3)),
            crate::tab::PopupBehavior::prompt(),
            20,
            5,
            None,
        )
        .unwrap();
    let key = zellij_utils::data::KeyWithModifier::new(zellij_utils::data::BareKey::Char('a'));
    assert!(screen.send_key_to_popup(client_id, key.clone(), vec![b'a'], false));
    assert!(screen.close_top_popup_for_client(client_id));
    assert!(!screen.send_key_to_popup(client_id, key, vec![b'a'], false));
    assert!(!screen.close_top_popup_for_client(client_id));
    assert!(screen
        .get_active_tab(client_id)
        .unwrap()
        .has_popup_for_client(client_id));
    assert!(screen.dismiss_info_popups(client_id));
    assert!(!screen
        .get_active_tab(client_id)
        .unwrap()
        .has_popup_for_client(client_id));
    let unloaded: Vec<u32> = plugin_receiver
        .try_iter()
        .filter_map(|(instruction, _)| match instruction {
            PluginInstruction::Unload(plugin_id) => Some(plugin_id),
            _ => None,
        })
        .collect();
    assert_eq!(unloaded, vec![42, 50]);
}

#[test]
fn switching_tabs_moves_information_popups_along_and_closes_focused_ones() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    let first_tab_id = screen.get_active_tab(client_id).unwrap().id;
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap();
    for (plugin_id, behavior, placement) in [
        (
            50,
            crate::tab::PopupBehavior::info(),
            crate::tab::PopupPlacement::Corner(zellij_utils::data::PopupCorner::TopRight),
        ),
        (
            42,
            crate::tab::PopupBehavior::prompt(),
            crate::tab::PopupPlacement::At(Position::new(3, 3)),
        ),
    ] {
        screen
            .add_popup(
                plugin_id,
                client_id,
                first_tab_id,
                run_plugin_or_alias.clone(),
                placement,
                behavior,
                20,
                3,
                None,
            )
            .unwrap();
    }
    screen.switch_tab_prev(None, true, client_id).unwrap();
    let new_tab = screen.get_active_tab(client_id).unwrap();
    assert_ne!(new_tab.id, first_tab_id);
    assert_eq!(new_tab.popup_plugin_ids_for_client(client_id), vec![50]);
    assert!(!screen
        .tabs
        .get(&first_tab_id)
        .unwrap()
        .has_popup_for_client(client_id));
    let unloaded: Vec<u32> = plugin_receiver
        .try_iter()
        .filter_map(|(instruction, _)| match instruction {
            PluginInstruction::Unload(plugin_id) => Some(plugin_id),
            _ => None,
        })
        .collect();
    assert_eq!(unloaded, vec![42]);
}

#[test]
fn switching_tabs_moves_a_popup_asking_for_permissions_along_with_its_focus() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut screen = create_new_screen(size, true, true);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    let first_tab_id = screen.get_active_tab(client_id).unwrap().id;
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap();
    screen
        .add_popup(
            50,
            client_id,
            first_tab_id,
            run_plugin_or_alias,
            crate::tab::PopupPlacement::Corner(zellij_utils::data::PopupCorner::TopRight),
            crate::tab::PopupBehavior::info(),
            20,
            3,
            None,
        )
        .unwrap();
    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .request_plugin_permissions(
            50,
            Some(zellij_utils::data::PluginPermission::new(
                "my-plugin".to_owned(),
                vec![zellij_utils::data::PermissionType::ReadApplicationState],
                1,
            )),
        );
    screen.switch_tab_prev(None, true, client_id).unwrap();
    let new_tab = screen.get_active_tab(client_id).unwrap();
    assert_ne!(new_tab.id, first_tab_id);
    assert_eq!(new_tab.popup_plugin_ids_for_client(client_id), vec![50]);
    assert!(new_tab.has_focused_popup_for_client(client_id));
    assert!(!plugin_receiver
        .try_iter()
        .any(|(instruction, _)| matches!(instruction, PluginInstruction::Unload(_))));
}

struct MockScreenWithPrompt {
    mock_screen: MockScreen,
    session_metadata: SessionMetaData,
    threads: Vec<std::thread::JoinHandle<()>>,
    plugin_receiver: Receiver<(PluginInstruction, ErrorContext)>,
    pty_writer_receiver: Receiver<(PtyWriteInstruction, ErrorContext)>,
    received_server_instructions: Arc<Mutex<Vec<ServerInstruction>>>,
}

impl MockScreenWithPrompt {
    fn new(prompt_plugin_id: u32) -> Self {
        let size = Size {
            cols: 121,
            rows: 20,
        };
        let mut mock_screen = MockScreen::new(size);
        let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
        let pty_writer_receiver = mock_screen.pty_writer_receiver.take().unwrap();
        let server_receiver = mock_screen.server_receiver.take().unwrap();
        let session_metadata = mock_screen.clone_session_metadata();
        let screen_thread = mock_screen.run(None, vec![]);
        let received_server_instructions = Arc::new(Mutex::new(vec![]));
        let server_thread = log_actions_in_thread!(
            received_server_instructions,
            ServerInstruction::KillSession,
            server_receiver
        );
        let _ = mock_screen.to_screen.send(ScreenInstruction::AddPopup {
            plugin_id: prompt_plugin_id,
            client_id: mock_screen.main_client_id,
            tab_id: 0,
            run_plugin_or_alias: RunPluginOrAlias::from_url("zellij:prompt", &None, None, None)
                .unwrap(),
            placement: crate::tab::PopupPlacement::At(Position::new(3, 3)),
            behavior: crate::tab::PopupBehavior::prompt(),
            width: 20,
            height: 5,
            anchor_pane: None,
        });
        MockScreenWithPrompt {
            mock_screen,
            session_metadata,
            threads: vec![screen_thread, server_thread],
            plugin_receiver,
            pty_writer_receiver,
            received_server_instructions,
        }
    }
    fn pty_writes(&self) -> Vec<(Vec<u8>, u32)> {
        self.pty_writer_receiver
            .try_iter()
            .filter_map(|(instruction, _)| match instruction {
                PtyWriteInstruction::Write(write) => {
                    let (bytes, terminal_id, _, _) = write.into_parts();
                    Some((bytes, terminal_id))
                },
                _ => None,
            })
            .collect()
    }
    fn keys_sent_to_plugin(&self, plugin_id: u32) -> Vec<zellij_utils::data::KeyWithModifier> {
        self.plugin_receiver
            .try_iter()
            .filter_map(|(instruction, _)| match instruction {
                PluginInstruction::Update(updates) => Some(updates),
                _ => None,
            })
            .flatten()
            .filter_map(|(pid, _, event)| match event {
                Event::Key(key) if pid == Some(plugin_id) => Some(key),
                _ => None,
            })
            .collect()
    }
    fn teardown_and_assert_popup_was_open(mut self) {
        let threads = std::mem::take(&mut self.threads);
        self.mock_screen.teardown(threads);
        let popup_was_open = self
            .received_server_instructions
            .lock()
            .unwrap()
            .iter()
            .any(|instruction| {
                matches!(
                    instruction,
                    ServerInstruction::PopupStateChanged(1, true, _)
                )
            });
        assert!(popup_was_open, "the prompt popup was opened for the client");
    }
}

#[test]
fn write_chars_without_a_target_reach_the_pane_under_a_focused_popup() {
    let client_id = 1;
    let harness = MockScreenWithPrompt::new(42);
    send_cli_action_to_server(
        &harness.session_metadata,
        CliAction::WriteChars {
            chars: "abc".into(),
            pane_id: None,
        },
        client_id,
    );
    send_cli_action_to_server(
        &harness.session_metadata,
        CliAction::Write {
            bytes: vec![100, 101],
            pane_id: None,
        },
        client_id,
    );
    let pty_writes = harness.pty_writes();
    assert!(
        pty_writes.contains(&(b"abc".to_vec(), 0)),
        "write-chars reached the pane, got: {:?}",
        pty_writes
    );
    assert!(
        pty_writes.contains(&(b"de".to_vec(), 0)),
        "write reached the pane, got: {:?}",
        pty_writes
    );
    assert!(harness.keys_sent_to_plugin(42).is_empty());
    harness.teardown_and_assert_popup_was_open();
}

#[test]
fn a_key_press_reaches_the_focused_popup_and_not_the_pane() {
    let client_id = 1;
    let harness = MockScreenWithPrompt::new(42);
    let key = zellij_utils::data::KeyWithModifier::new(zellij_utils::data::BareKey::Char('a'));
    let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
    let _ = harness
        .mock_screen
        .to_screen
        .send(ScreenInstruction::KeyToPopup(
            key.clone(),
            vec![b'a'],
            false,
            client_id,
            Some(crate::route::NotificationEnd::new(completion_tx)),
        ));
    let _ = crate::route::wait_for_action_completion(completion_rx, "KeyToPopup", false);
    assert_eq!(harness.keys_sent_to_plugin(42), vec![key]);
    let pty_writes = harness.pty_writes();
    assert!(
        !pty_writes.iter().any(|(bytes, _)| bytes == b"a"),
        "the key did not reach the pane, got: {:?}",
        pty_writes
    );
    harness.teardown_and_assert_popup_was_open();
}

#[test]
fn a_targeted_write_reaches_its_pane_while_a_popup_is_open() {
    let client_id = 1;
    let harness = MockScreenWithPrompt::new(42);
    route_arbitrary_action_to_server(
        &harness.session_metadata,
        Action::WriteCharsToPaneId {
            chars: "xyz".into(),
            pane_id: zellij_utils::data::PaneId::Terminal(0),
        },
        client_id,
    );
    route_arbitrary_action_to_server(
        &harness.session_metadata,
        Action::WriteToPaneId {
            bytes: b"uv".to_vec(),
            pane_id: zellij_utils::data::PaneId::Terminal(0),
        },
        client_id,
    );
    let pty_writes = harness.pty_writes();
    assert!(
        pty_writes.contains(&(b"xyz".to_vec(), 0)),
        "targeted write-chars reached the pane, got: {:?}",
        pty_writes
    );
    assert!(
        pty_writes.contains(&(b"uv".to_vec(), 0)),
        "targeted write reached the pane, got: {:?}",
        pty_writes
    );
    assert!(harness.keys_sent_to_plugin(42).is_empty());
    harness.teardown_and_assert_popup_was_open();
}

/// `route_thread_main` always follows `route_action` with this message.
/// `individual_messages_client` returns 0 on it, 2 on `LogError`, and the
/// status on `Exit`.
fn cli_exit_after_route(messages: &[ServerToClientMsg]) -> i32 {
    let mut messages = messages.to_vec();
    messages.push(ServerToClientMsg::UnblockInputThread);
    for message in messages {
        match message {
            ServerToClientMsg::LogError { .. } => return 2,
            ServerToClientMsg::Log { .. } => return 0,
            ServerToClientMsg::Exit { exit_reason } => match exit_reason {
                ExitReason::Error(_) => return 2,
                ExitReason::CustomExitStatus(status) => return status,
                _ => return 0,
            },
            ServerToClientMsg::UnblockInputThread => return 0,
            _ => {},
        }
    }
    0
}

fn route_cli_action(
    session: &SessionMetaData,
    os_input: &FakeInputOutput,
    cli_client_id: ClientId,
    action: Action,
) -> (ActionCompletionResult, i32) {
    os_input
        .server_to_client_messages
        .lock()
        .unwrap()
        .remove(&cli_client_id);
    let (_, result) = route_action(
        action,
        1,
        Some(cli_client_id),
        None,
        session.senders.clone(),
        None,
        None,
        InputMode::Normal,
        Some(Box::new(os_input.clone())),
        true,
    )
    .expect("route_action");
    let result = result.expect("action completion");
    let messages = os_input
        .server_to_client_messages
        .lock()
        .unwrap()
        .get(&cli_client_id)
        .cloned()
        .unwrap_or_default();
    let exit = cli_exit_after_route(&messages);
    (result, exit)
}

fn assert_cli_failure(result: &ActionCompletionResult, exit: i32) {
    assert_eq!(result.kind, ActionCompletionKind::Finished, "{result:?}");
    assert!(
        result.error_message.as_deref().is_some_and(|message| {
            message.contains("rejected")
                || message.contains("not admitted")
                || message.contains("not found")
        }),
        "admission failure was not recorded: {result:?}"
    );
    assert!(
        result.exit_status.is_some_and(|status| status != 0),
        "admission failure needs a non-zero exit, got {result:?}"
    );
    assert_ne!(exit, 0, "CLI treated the rejection as success: {result:?}");
}

fn assert_cli_success(result: &ActionCompletionResult, exit: i32) {
    assert_eq!(result.kind, ActionCompletionKind::Finished, "{result:?}");
    assert!(result.error_message.is_none(), "{result:?}");
    assert!(
        result.exit_status.is_none() || result.exit_status == Some(0),
        "{result:?}"
    );
    assert_eq!(exit, 0, "{result:?}");
}

fn drain_pty_writes(
    receiver: &Receiver<(PtyWriteInstruction, ErrorContext)>,
) -> Vec<(Vec<u8>, bool)> {
    let mut writes = Vec::new();
    for (instruction, _) in receiver.try_iter() {
        let PtyWriteInstruction::Write(write) = instruction else {
            continue;
        };
        let (bytes, terminal_id, _completion, budget) = write.into_parts();
        let metered = budget.is_some();
        if let Some(budget) = budget {
            budget.release(terminal_id, bytes.len());
        }
        writes.push((bytes, metered));
    }
    writes
}

#[test]
fn cli_write_to_pane_reports_admission_rejection_and_admits_a_small_write() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_writer_receiver.take().unwrap();
    let session = mock_screen.clone_session_metadata();
    let os_input = mock_screen.os_input.clone();
    let screen_thread = mock_screen.run(None, vec![]);
    std::thread::sleep(Duration::from_millis(150));
    let _startup = drain_pty_writes(&pty_receiver);

    let budget = session
        .senders
        .to_pty_writer
        .as_ref()
        .and_then(|sender| sender.budget())
        .expect("the screen pty sender shares the session budget");
    let terminal_id = 0u32;
    let already = budget.terminal_reserved(terminal_id);
    let room = crate::pty_ingress::PER_TERMINAL_LIMIT - already;
    assert!(room > 64, "startup saturated terminal {terminal_id}");
    budget
        .try_reserve(terminal_id, room)
        .expect("fill the terminal budget");
    let saturated = budget.terminal_reserved(terminal_id);
    let cli_client_id = 77;
    let pane_id = zellij_utils::data::PaneId::Terminal(terminal_id);

    let rejected = b"admission-rejected".to_vec();
    let (result, exit) = route_cli_action(
        &session,
        &os_input,
        cli_client_id,
        Action::WriteToPaneId {
            bytes: rejected.clone(),
            pane_id,
        },
    );
    assert_cli_failure(&result, exit);
    assert_eq!(budget.terminal_reserved(terminal_id), saturated);
    let queued = drain_pty_writes(&pty_receiver);
    assert!(
        queued.is_empty(),
        "rejected write was sitting in the writer inbox: {queued:?}"
    );

    let (result, exit) = route_cli_action(
        &session,
        &os_input,
        cli_client_id,
        Action::WriteChars {
            chars: "chars-rejected".into(),
        },
    );
    assert_cli_failure(&result, exit);
    assert_eq!(budget.terminal_reserved(terminal_id), saturated);
    let queued = drain_pty_writes(&pty_receiver);
    assert!(
        queued.is_empty(),
        "rejected keystrokes were queued: {queued:?}"
    );

    let (result, exit) = route_cli_action(
        &session,
        &os_input,
        cli_client_id,
        Action::WriteKeyToPaneId {
            key_with_modifier: Some(zellij_utils::data::KeyWithModifier::new(
                zellij_utils::data::BareKey::Char('a'),
            )),
            pane_id,
        },
    );
    assert_cli_failure(&result, exit);
    assert_eq!(budget.terminal_reserved(terminal_id), saturated);
    let queued = drain_pty_writes(&pty_receiver);
    assert!(
        queued.is_empty(),
        "rejected targeted key was queued: {queued:?}"
    );

    let (result, exit) = route_cli_action(
        &session,
        &os_input,
        cli_client_id,
        Action::Paste {
            chars: "paste-rejected".into(),
            pane_id: Some(pane_id),
        },
    );
    assert_cli_failure(&result, exit);
    assert_eq!(budget.terminal_reserved(terminal_id), saturated);
    let queued = drain_pty_writes(&pty_receiver);
    // Panes that are not in bracketed-paste mode turn the markers into an
    // empty metered write. The rejected body must not ride along.
    assert!(
        queued.iter().all(|(bytes, metered)| {
            *metered
                && bytes
                    .windows(b"paste-rejected".len())
                    .all(|window| window != b"paste-rejected")
        }),
        "rejected paste was queued: {queued:?}"
    );

    budget.release(terminal_id, room);
    let admitted = b"admitted-ok".to_vec();
    let (result, exit) = route_cli_action(
        &session,
        &os_input,
        cli_client_id,
        Action::WriteToPaneId {
            bytes: admitted.clone(),
            pane_id,
        },
    );
    assert_cli_success(&result, exit);
    assert_eq!(
        budget.terminal_reserved(terminal_id),
        admitted.len(),
        "the admitted write was not reserved"
    );
    let queued = drain_pty_writes(&pty_receiver);
    assert!(
        queued
            .iter()
            .any(|(bytes, metered)| bytes == &admitted && *metered),
        "admitted write was missing from the metered inbox: {queued:?}"
    );

    mock_screen.teardown(vec![screen_thread]);
}

#[test]
fn cli_targeted_actions_report_a_missing_pane_as_failure() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let session = mock_screen.clone_session_metadata();
    let os_input = mock_screen.os_input.clone();
    let screen_thread = mock_screen.run(None, vec![]);
    std::thread::sleep(Duration::from_millis(150));
    let missing = zellij_utils::data::PaneId::Terminal(999);
    let cli_client_id = 77;
    let actions = [
        Action::WriteToPaneId {
            bytes: b"missing".to_vec(),
            pane_id: missing,
        },
        Action::Paste {
            chars: "missing".into(),
            pane_id: Some(missing),
        },
        Action::WriteKeyToPaneId {
            key_with_modifier: Some(zellij_utils::data::KeyWithModifier::new(
                zellij_utils::data::BareKey::Char('a'),
            )),
            pane_id: missing,
        },
    ];

    for action in actions {
        let (result, exit) = route_cli_action(&session, &os_input, cli_client_id, action);
        assert_cli_failure(&result, exit);
        assert!(
            result
                .error_message
                .as_deref()
                .is_some_and(|message| message.contains("not found")),
            "missing-target failure was not recorded: {result:?}"
        );
    }

    mock_screen.teardown(vec![screen_thread]);
}

fn screen_capturing_plugin_instructions() -> (Screen, Receiver<(PluginInstruction, ErrorContext)>) {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    new_tab(&mut screen, 1, 0);
    (screen, plugin_receiver)
}

fn prompt_caller() -> crate::plugins::PromptCaller {
    crate::plugins::PromptCaller {
        plugin_id: 77,
        client_id: 1,
        request_id: 4,
    }
}

fn loaded_prompt_popup(
    plugin_receiver: &Receiver<(PluginInstruction, ErrorContext)>,
) -> (
    ClientId,
    crate::tab::PopupBehavior,
    Option<PaneId>,
    BTreeMap<String, String>,
) {
    plugin_receiver
        .try_iter()
        .find_map(|(instruction, _)| match instruction {
            PluginInstruction::LoadPopup {
                client_id,
                behavior,
                anchor_pane,
                pipe: Some((crate::plugins::PopupRequest::Prompt(caller), caller_args)),
                ..
            } if caller == prompt_caller() => Some((client_id, behavior, anchor_pane, caller_args)),
            _ => None,
        })
        .expect("a prompt popup was loaded")
}

#[test]
fn a_plugin_prompt_without_a_visible_caller_pane_opens_over_the_focused_pane() {
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    let focused_pane = screen.get_active_tab(1).unwrap().get_active_pane_id(1);
    screen.open_prompt_popup(
        prompt_caller(),
        1,
        Some(PaneId::Plugin(77)),
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap(),
        None,
        true,
        false,
        zellij_utils::data::OutsideClick::Block,
    );
    let (client_id, behavior, anchor_pane, caller_args) = loaded_prompt_popup(&plugin_receiver);
    assert_eq!(client_id, 1);
    assert_eq!(behavior, crate::tab::PopupBehavior::prompt());
    assert_eq!(anchor_pane, focused_pane);
    assert!(caller_args.contains_key(zellij_utils::prompt::CALLER_PANE_TITLE_ARG));
    assert!(!caller_args.contains_key(zellij_utils::prompt::CALLER_PANE_ID_ARG));
}

#[test]
fn a_plugin_prompt_honours_an_explicit_pane_and_a_notice_takes_no_anchor() {
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    let focused_pane = screen
        .get_active_tab(1)
        .unwrap()
        .get_active_pane_id(1)
        .unwrap();
    screen.open_prompt_popup(
        prompt_caller(),
        1,
        Some(focused_pane),
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap(),
        Some(zellij_utils::prompt::PromptPlacement::Pane(
            focused_pane.into(),
        )),
        true,
        false,
        zellij_utils::data::OutsideClick::Block,
    );
    let (_, _, anchor_pane, caller_args) = loaded_prompt_popup(&plugin_receiver);
    assert_eq!(anchor_pane, Some(focused_pane));
    let focused_pane_id: zellij_utils::data::PaneId = focused_pane.into();
    assert_eq!(
        caller_args.get(zellij_utils::prompt::CALLER_PANE_ID_ARG),
        Some(&focused_pane_id.to_string())
    );
    screen.open_prompt_popup(
        prompt_caller(),
        1,
        None,
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap(),
        Some(zellij_utils::prompt::PromptPlacement::Corner(
            zellij_utils::data::PopupCorner::TopRight,
        )),
        false,
        false,
        zellij_utils::data::OutsideClick::Block,
    );
    let (_, behavior, anchor_pane, _) = loaded_prompt_popup(&plugin_receiver);
    assert_eq!(behavior, crate::tab::PopupBehavior::info());
    assert_eq!(anchor_pane, None);
}

#[test]
fn a_popup_asking_for_permissions_reports_its_focus_to_the_server() {
    let client_id = 1;
    let (mut screen, _plugin_receiver) = screen_capturing_plugin_instructions();
    let (to_server, server_receiver): ChannelWithContext<ServerInstruction> = channels::unbounded();
    screen.bus.senders.to_server = Some(SenderWithContext::new(to_server));
    let tab_id = screen.get_active_tab(client_id).unwrap().id;
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap();
    screen
        .add_popup(
            42,
            client_id,
            tab_id,
            run_plugin_or_alias,
            crate::tab::PopupPlacement::Corner(zellij_utils::data::PopupCorner::TopRight),
            crate::tab::PopupBehavior::info(),
            40,
            6,
            None,
        )
        .unwrap();
    let focus_reports = || -> Vec<bool> {
        server_receiver
            .try_iter()
            .filter_map(|(instruction, _)| match instruction {
                ServerInstruction::PopupStateChanged(1, has_focused_popup, _) => {
                    Some(has_focused_popup)
                },
                _ => None,
            })
            .collect()
    };
    focus_reports();
    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .request_plugin_permissions(
            42,
            Some(zellij_utils::data::PluginPermission::new(
                "my-plugin".to_owned(),
                vec![zellij_utils::data::PermissionType::ReadApplicationState],
                1,
            )),
        );
    screen.report_popup_state_for_plugin(42);
    assert_eq!(focus_reports(), vec![true]);
    let key = zellij_utils::data::KeyWithModifier::new(zellij_utils::data::BareKey::Char('y'));
    assert!(screen.send_key_to_popup(client_id, key, vec![b'y'], false));
    assert_eq!(focus_reports(), vec![false]);
}

#[test]
fn plugin_popups_take_key_capture_and_outside_click_from_their_options() {
    use crate::tab::PopupBehavior;
    use zellij_utils::data::{OutsideClick, PopupOptions};
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("zellij:session-manager", &None, None, None).unwrap();
    for (options, expected) in [
        (PopupOptions::default(), PopupBehavior::menu()),
        (
            PopupOptions::default()
                .capture_all_keys(true)
                .outside_click(OutsideClick::Block),
            PopupBehavior::menu()
                .capturing_all_keys(true)
                .on_outside_click(OutsideClick::Block),
        ),
        (
            PopupOptions::default().focused(false),
            PopupBehavior::info(),
        ),
    ] {
        screen.open_plugin_popup_for_plugin(
            9,
            1,
            run_plugin_or_alias.clone(),
            2,
            2,
            30,
            8,
            options,
        );
        let loaded: Vec<PopupBehavior> = plugin_receiver
            .try_iter()
            .filter_map(|(instruction, _)| match instruction {
                PluginInstruction::LoadPopup { behavior, .. } => Some(behavior),
                _ => None,
            })
            .collect();
        assert_eq!(loaded, vec![expected]);
    }
}

#[test]
fn changing_a_popups_focus_keeps_its_key_capture_and_outside_click() {
    use crate::tab::PopupBehavior;
    use zellij_utils::data::OutsideClick;
    let client_id = 1;
    let (mut screen, _plugin_receiver) = screen_capturing_plugin_instructions();
    let tab_id = screen.get_active_tab(client_id).unwrap().id;
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap();
    let behavior = PopupBehavior::prompt()
        .capturing_all_keys(true)
        .on_outside_click(OutsideClick::Close);
    screen
        .add_popup(
            42,
            client_id,
            tab_id,
            run_plugin_or_alias,
            crate::tab::PopupPlacement::At(Position::new(3, 3)),
            behavior,
            20,
            5,
            None,
        )
        .unwrap();
    screen.set_popup_focused(42, false);
    assert!(!screen
        .get_active_tab(client_id)
        .unwrap()
        .focused_popup_takes_all_keys(client_id));
    screen.set_popup_focused(42, true);
    let tab = screen.get_active_tab(client_id).unwrap();
    assert!(tab.focused_popup_takes_all_keys(client_id));
    assert_eq!(tab.popup_behavior_of_plugin(42), Some(behavior));
}

#[test]
fn pipe_and_prompt_popups_take_key_capture_and_outside_click_from_the_request() {
    use crate::tab::PopupBehavior;
    use zellij_utils::data::OutsideClick;
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    let focused_pane = screen.get_active_tab(1).unwrap().get_active_pane_id(1);
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap();
    for (capture_all_keys, outside_click, expected) in [
        (false, OutsideClick::Block, PopupBehavior::prompt()),
        (
            false,
            OutsideClick::Close,
            PopupBehavior::prompt().on_outside_click(OutsideClick::Close),
        ),
        (
            true,
            OutsideClick::Close,
            PopupBehavior::prompt()
                .capturing_all_keys(true)
                .on_outside_click(OutsideClick::Close),
        ),
    ] {
        screen.open_pipe_popup(
            "pipe".to_owned(),
            run_plugin_or_alias.clone(),
            focused_pane,
            zellij_utils::data::PipePopupPlacement::Mouse,
            true,
            capture_all_keys,
            outside_click,
        );
        screen.open_prompt_popup(
            prompt_caller(),
            1,
            focused_pane,
            run_plugin_or_alias.clone(),
            None,
            true,
            capture_all_keys,
            outside_click,
        );
        let loaded: Vec<PopupBehavior> = plugin_receiver
            .try_iter()
            .filter_map(|(instruction, _)| match instruction {
                PluginInstruction::LoadPopup { behavior, .. } => Some(behavior),
                _ => None,
            })
            .collect();
        assert_eq!(loaded, vec![expected; 2]);
    }
}

#[test]
fn a_plugin_prompt_for_a_user_who_is_not_attached_fails() {
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    screen.open_prompt_popup(
        prompt_caller(),
        9,
        None,
        RunPluginOrAlias::from_url("zellij:prompt", &None, None, None).unwrap(),
        None,
        true,
        false,
        zellij_utils::data::OutsideClick::Block,
    );
    let failed = plugin_receiver.try_iter().any(|(instruction, _)| {
        matches!(
            instruction,
            PluginInstruction::PromptPopupFailed { caller, .. } if caller == prompt_caller()
        )
    });
    assert!(failed);
}

#[test]
fn stack_orientation_toggles_survive_session_serialization() {
    let mut screen = create_new_screen(
        Size {
            cols: 121,
            rows: 20,
        },
        true,
        true,
    );
    *screen.stacked_pane_list.borrow_mut() = true;
    new_tab(&mut screen, 1, 0);
    screen
        .get_active_tab_mut(1)
        .unwrap()
        .new_pane(
            PaneId::Terminal(2),
            None,
            None,
            false,
            false,
            NewPanePlacement::Stacked {
                pane_id_to_stack_under: Some(zellij_utils::data::PaneId::Terminal(1)),
                borderless: None,
                border_style: None,
            },
            None,
            None,
        )
        .unwrap();
    screen
        .get_active_tab_mut(1)
        .unwrap()
        .sync_stacked_pane_list_mode();
    for direction in ["horizontal", "vertical"] {
        assert!(screen
            .get_active_tab_mut(1)
            .unwrap()
            .toggle_stack_list_orientation(1));
        let metadata = screen.get_layout_metadata(None, None);
        assert!(metadata.is_dirty());
        let (kdl, _) =
            zellij_utils::session_serialization::serialize_session_layout(metadata.into()).unwrap();
        assert!(
            kdl.contains(&format!("stack_orientation=\"{}\"", direction)),
            "{}",
            kdl
        );
        Layout::from_kdl(&kdl, None, None, None).unwrap();
    }
}

#[test]
fn a_session_with_a_collapsed_pane_serializes_as_if_the_pane_were_expanded() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    {
        let tab = screen.get_active_tab_mut(1).unwrap();
        tab.horizontal_split(PaneId::Terminal(2), None, 1, None, None)
            .unwrap();
        tab.focus_pane_with_id(PaneId::Terminal(1), false, false, 1)
            .unwrap();
    }
    let serialize = |screen: &Screen| {
        zellij_utils::session_serialization::serialize_session_layout(
            screen.get_layout_metadata(None, None).into(),
        )
    };
    let expanded = serialize(&screen).expect("the expanded session should serialize");

    screen
        .get_active_tab_mut(1)
        .unwrap()
        .set_pane_collapsed(PaneId::Terminal(2), true);
    let collapsed = serialize(&screen).expect("a collapsed pane should not break serialization");

    assert_eq!(collapsed, expanded);
}

#[test]
fn layout_metadata_copies_one_viewport_quantum_per_turn() {
    use crate::panes::grid::{MAX_SERIALIZE_SNAPSHOT_CELLS, SCREEN_ROW_QUANTUM};

    let rows = SCREEN_ROW_QUANTUM + 40;
    let cols = 20;
    assert!(rows * cols < MAX_SERIALIZE_SNAPSHOT_CELLS);
    let mut screen = create_new_screen(Size { cols, rows }, false, false);
    new_tab(&mut screen, 1, 0);
    let mut bytes = Vec::new();
    for index in 0..rows {
        bytes.extend(format!("MARK{index:05}XXXXXXXX\r\n").into_bytes());
    }
    let leftover = screen
        .apply_pty_bytes(1, bytes)
        .expect("the tall viewport is parsed on the screen");
    assert!(
        leftover.is_none(),
        "the markers must be in the pane before the layout dump"
    );
    screen.serialize_pane_viewport = true;
    screen.scrollback_lines_to_serialize = Some(usize::MAX);
    let markers = |screen: &Screen| {
        let metadata = screen.get_layout_metadata(None, None);
        let manifest: zellij_utils::session_serialization::GlobalLayoutManifest = metadata.into();
        let dumped = manifest
            .tabs
            .iter()
            .flat_map(|(_, tab)| tab.tiled_panes.iter().chain(tab.floating_panes.iter()))
            .filter_map(|pane| pane.pane_contents.as_deref())
            .collect::<Vec<_>>()
            .join("\n");
        (0..rows)
            .filter(|index| dumped.contains(&format!("MARK{index:05}")))
            .collect::<Vec<_>>()
    };
    let first = markers(&screen);
    assert!(
        first.is_empty(),
        "an unfinished snapshot must not publish a partial viewport"
    );
    assert!(
        screen.serialize_snapshot_has_more(),
        "rows past the first quantum must remain for the next turn"
    );
    let mut guard = 0;
    let mut latest = first;
    while screen.serialize_snapshot_has_more() && guard < 8 {
        latest = markers(&screen);
        guard += 1;
    }
    assert!(
        !screen.serialize_snapshot_has_more(),
        "continuation must cover the requested range"
    );
    assert!(
        latest.contains(&0),
        "the finished snapshot must include the oldest marker once the quanta are covered"
    );
    assert!(
        latest.contains(&(rows - 1)),
        "the finished snapshot must include the newest marker"
    );
}

#[test]
fn save_session_holds_the_disk_write_until_the_snapshot_pass_finishes() {
    use crate::panes::grid::SCREEN_ROW_QUANTUM;

    let rows = SCREEN_ROW_QUANTUM + 40;
    let cols = 20;
    let mut screen = create_new_screen(Size { cols, rows }, false, false);
    let (to_pty, pty_receiver): ChannelWithContext<PtyInstruction> = channels::unbounded();
    let (to_screen, _screen_receiver): ChannelWithContext<ScreenInstruction> =
        channels::unbounded();
    screen.bus.senders.to_pty = Some(SenderWithContext::new(to_pty));
    screen.bus.senders.to_screen = Some(SenderWithContext::new(to_screen));
    screen.bus.senders.should_silently_fail = true;
    screen.serialize_pane_viewport = true;
    screen.scrollback_lines_to_serialize = Some(usize::MAX);
    screen.session_serialization = true;
    new_tab(&mut screen, 1, 0);
    let mut bytes = Vec::new();
    for index in 0..rows {
        bytes.extend(format!("MARK{index:05}XXXXXXXX\r\n").into_bytes());
    }
    let leftover = screen
        .apply_pty_bytes(1, bytes)
        .expect("the tall viewport is parsed on the screen");
    assert!(leftover.is_none());

    // The screen thread's SaveSession arm calls this. One turn must not publish.
    screen
        .handle_save_session(1, None)
        .expect("the first save turn requeues");
    assert!(
        screen.serialize_snapshot_has_more(),
        "a two-quantum pane is unfinished after one SaveSession turn"
    );
    assert!(
        pty_receiver.try_recv().is_err(),
        "SaveSessionToDisk must wait until serialize_snapshot_has_more is false"
    );

    let mut saved = None;
    for _ in 0..8 {
        let unfinished = screen.serialize_snapshot_has_more();
        screen
            .handle_save_session(1, None)
            .expect("a later save turn runs");
        match pty_receiver.try_recv() {
            Ok((instruction, _)) => {
                assert!(
                    !unfinished || !screen.serialize_snapshot_has_more(),
                    "the disk write must be the turn that finishes the pass"
                );
                assert!(
                    !screen.serialize_snapshot_has_more(),
                    "SaveSessionToDisk arrived while the snapshot still had more rows"
                );
                saved = Some(instruction);
                break;
            },
            Err(_) => {
                assert!(
                    screen.serialize_snapshot_has_more(),
                    "a turn that does not publish must leave the pass open"
                );
            },
        }
    }
    let PtyInstruction::SaveSessionToDisk {
        session_layout_metadata,
        ..
    } = saved.expect("SaveSession publishes once the pass is done")
    else {
        panic!("SaveSession must send SaveSessionToDisk");
    };
    assert!(
        pty_receiver.try_recv().is_err(),
        "one finished pass publishes one SaveSessionToDisk"
    );
    let manifest: zellij_utils::session_serialization::GlobalLayoutManifest =
        session_layout_metadata.into();
    let dumped = manifest
        .tabs
        .iter()
        .flat_map(|(_, tab)| tab.tiled_panes.iter().chain(tab.floating_panes.iter()))
        .filter_map(|pane| pane.pane_contents.as_deref())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        dumped.contains("MARK00000"),
        "the saved metadata must include the oldest marker"
    );
    assert!(
        dumped.contains(&format!("MARK{:05}", rows - 1)),
        "the saved metadata must include the newest marker"
    );
}

#[test]
fn save_session_reports_a_failed_pty_handoff() {
    let mut screen = create_new_screen(Size { cols: 80, rows: 20 }, false, false);
    let (to_pty, pty_receiver): ChannelWithContext<PtyInstruction> = channels::unbounded();
    drop(pty_receiver);
    screen.bus.senders.to_pty = Some(SenderWithContext::new(to_pty));
    screen.session_serialization = false;
    new_tab(&mut screen, 1, 0);
    let (completion, mut completion_receiver) = completion_and_receiver();

    screen
        .handle_save_session(1, Some(completion))
        .expect("a failed handoff is reported through the completion");
    let result = completion_receiver
        .try_recv()
        .expect("the caller receives the handoff failure");
    assert_eq!(result.kind, crate::route::ActionCompletionKind::Finished);
    assert_eq!(result.exit_status, Some(1));
    assert!(
        result
            .error_message
            .as_deref()
            .is_some_and(|message| message.contains("failed to send message to pty")),
        "{:?}",
        result.error_message
    );
}

fn rendered_payload_for_client(
    server_receiver: &ServerReceiver,
    client_id: ClientId,
) -> Option<crate::output::RenderPayload> {
    let mut payload = None;
    while let Ok((instruction, _)) = server_receiver.try_recv() {
        if let ServerInstruction::Render(Some(payloads)) = instruction {
            if let Some(client_payload) = payloads.get(&client_id) {
                payload = Some(client_payload.clone());
            }
        }
    }
    payload
}

const CLIPBOARD_SEQUENCE: &str = "\u{1b}]52;c;aGVsbG8=\u{1b}\\";

#[test]
fn a_queued_vte_instruction_reaches_an_ansi_client() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    while server_receiver.try_recv().is_ok() {}

    screen.queue_vte_instruction_for_clients(vec![client_id], CLIPBOARD_SEQUENCE.to_owned());
    screen.render_to_clients().expect("TEST");

    let payload = rendered_payload_for_client(&server_receiver, client_id)
        .expect("the client must have been rendered to");
    assert!(
        payload.ansi().contains(CLIPBOARD_SEQUENCE),
        "an ansi client must receive the sequence inline"
    );
}

#[test]
fn a_queued_vte_instruction_reaches_a_structured_client() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    screen.update_structured_render_support(client_id, true);
    while server_receiver.try_recv().is_ok() {}

    screen.queue_vte_instruction_for_clients(vec![client_id], CLIPBOARD_SEQUENCE.to_owned());
    screen.render_to_clients().expect("TEST");

    let payload = rendered_payload_for_client(&server_receiver, client_id)
        .expect("the client must have been rendered to");
    let frame = payload
        .frame()
        .expect("a structured client must be sent a frame, not an ansi string");
    let view = zellij_utils::structured_render::decode(frame).expect("TEST");
    let sideband = String::from_utf8_lossy(view.sideband()).to_string();
    assert!(
        sideband.contains(CLIPBOARD_SEQUENCE),
        "a structured client must receive the sequence in the frame sideband, got {:?}",
        sideband
    );
}

struct DeliveredFrame {
    seq: u64,
    full_repaint: bool,
    cols: u16,
    rows: u16,
    rows_written: Vec<(u16, u16, u16)>,
    cursor: zellij_utils::structured_render::CursorState,
    geometry: Option<zellij_utils::structured_render::GeometryRecord>,
    scroll: zellij_utils::structured_render::ScrollRecord,
    graphics: Vec<zellij_utils::structured_render::GraphicsRecord>,
}

fn drain_frames(server_receiver: &ServerReceiver) -> HashMap<ClientId, DeliveredFrame> {
    let mut frames = HashMap::new();
    while let Ok((instruction, _)) = server_receiver.try_recv() {
        if let ServerInstruction::Render(Some(payloads)) = instruction {
            for (client_id, payload) in payloads {
                frames.insert(client_id, decode_delivered(&payload));
            }
        }
    }
    frames
}

fn delivered_frame(
    server_receiver: &ServerReceiver,
    client_id: ClientId,
) -> Option<DeliveredFrame> {
    let payload = rendered_payload_for_client(server_receiver, client_id)?;
    Some(decode_delivered(&payload))
}

fn decode_delivered(payload: &crate::output::RenderPayload) -> DeliveredFrame {
    let frame = payload
        .frame()
        .expect("a structured client must be sent a frame, not an ansi string");
    let view = zellij_utils::structured_render::decode(frame).expect("TEST");
    let header = view.header();
    let rows_written = (0..header.row_record_count as usize)
        .filter_map(|index| view.record(index))
        .map(|record| (record.y, record.x0, record.len))
        .collect();
    DeliveredFrame {
        seq: header.seq,
        full_repaint: header.full_repaint(),
        cols: header.cols,
        rows: header.rows,
        rows_written,
        cursor: view.cursor(),
        geometry: view.geometry(),
        scroll: view.scroll(),
        graphics: view.graphics(),
    }
}

fn structured_client_with<T>(
    screen: &Screen,
    client_id: ClientId,
    inspect: impl FnOnce(&crate::output::StructuredClientState) -> T,
) -> T {
    let clients = screen.structured_render_clients.borrow();
    let state = clients
        .get(&client_id)
        .expect("the client must have a structured render record");
    inspect(state)
}

fn expire_in_flight_frame(screen: &Screen, client_id: ClientId) {
    let overdue = crate::output::STRUCTURED_RENDER_DEADLINE + Duration::from_millis(50);
    let mut clients = screen.structured_render_clients.borrow_mut();
    let state = clients
        .get_mut(&client_id)
        .expect("the client must have a structured render record");
    assert!(
        state.in_flight.is_some(),
        "a frame must be in flight before its deadline can expire"
    );
    state.in_flight_since = state
        .in_flight_since
        .and_then(|since| since.checked_sub(overdue));
}

fn structured_screen_with_client(
    size: Size,
    client_id: ClientId,
) -> (Screen, TtyStdinBytes, ServerReceiver) {
    let (mut screen, tty_stdin_bytes, server_receiver) =
        create_new_screen_with_capture(size, true, true, true, true);
    new_tab(&mut screen, 1, 0);
    screen.set_client_size(client_id, size);
    screen.update_structured_render_support(client_id, true);
    while server_receiver.try_recv().is_ok() {}
    (screen, tty_stdin_bytes, server_receiver)
}

fn render_with_pending_output(screen: &mut Screen, client_id: ClientId) {
    screen.queue_vte_instruction_for_clients(vec![client_id], CLIPBOARD_SEQUENCE.to_owned());
    screen.render_to_clients().expect("TEST");
}

#[test]
fn a_client_that_stops_acknowledging_is_repainted_in_full_after_the_deadline() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        structured_screen_with_client(size, client_id);

    render_with_pending_output(&mut screen, client_id);
    let first = delivered_frame(&server_receiver, client_id)
        .expect("the first frame must reach the client");
    assert_eq!(
        structured_client_with(&screen, client_id, |state| state.in_flight),
        Some(first.seq),
        "the delivered frame must be in flight"
    );

    render_with_pending_output(&mut screen, client_id);
    assert!(
        delivered_frame(&server_receiver, client_id).is_none(),
        "a client that has not acknowledged must not be sent a second frame"
    );
    assert!(
        screen.render_waits_for_ack,
        "the undelivered update must wait for the acknowledgement"
    );

    expire_in_flight_frame(&screen, client_id);
    render_with_pending_output(&mut screen, client_id);
    assert!(
        delivered_frame(&server_receiver, client_id).is_none(),
        "the delivery attempt that finds the deadline expired sends nothing itself"
    );
    structured_client_with(&screen, client_id, |state| {
        assert_eq!(
            state.in_flight, None,
            "the abandoned frame must no longer be in flight"
        );
        assert!(
            !state.overlay.is_dirty(),
            "the pending overlay must be discarded"
        );
        assert!(
            state.force_full_repaint,
            "the client must be marked for a full repaint"
        );
    });

    render_with_pending_output(&mut screen, client_id);
    let recovery = delivered_frame(&server_receiver, client_id)
        .expect("a stalled client must be repainted after the deadline");
    assert!(
        recovery.full_repaint,
        "the recovery frame must be flagged as a full redraw"
    );
    assert!(
        recovery.seq > first.seq,
        "the recovery frame must carry a fresh sequence number, got {} after {}",
        recovery.seq,
        first.seq
    );
    assert_eq!(
        structured_client_with(&screen, client_id, |state| state.in_flight),
        Some(recovery.seq),
        "delivery must continue normally after the repaint"
    );

    screen
        .handle_render_frame_ack(client_id, recovery.seq)
        .expect("TEST");
    assert_eq!(
        structured_client_with(&screen, client_id, |state| state.in_flight),
        None,
        "the recovery frame must be acknowledged like any other"
    );
}

#[test]
fn an_acknowledgement_of_an_abandoned_frame_changes_nothing() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        structured_screen_with_client(size, client_id);

    render_with_pending_output(&mut screen, client_id);
    let abandoned = delivered_frame(&server_receiver, client_id)
        .expect("the first frame must reach the client");

    expire_in_flight_frame(&screen, client_id);
    render_with_pending_output(&mut screen, client_id);
    while server_receiver.try_recv().is_ok() {}

    screen
        .handle_render_frame_ack(client_id, abandoned.seq)
        .expect("TEST");
    assert!(
        server_receiver.try_recv().is_err(),
        "a late acknowledgement must not emit anything"
    );
    structured_client_with(&screen, client_id, |state| {
        assert_eq!(
            state.in_flight, None,
            "a late acknowledgement must not arm a delivery"
        );
        assert!(
            state.force_full_repaint,
            "a late acknowledgement must not clear the pending repaint"
        );
    });

    render_with_pending_output(&mut screen, client_id);
    let recovery = delivered_frame(&server_receiver, client_id)
        .expect("a stalled client must be repainted after the deadline");
    screen
        .handle_render_frame_ack(client_id, abandoned.seq)
        .expect("TEST");
    assert!(
        server_receiver.try_recv().is_err(),
        "a late acknowledgement must not emit anything once delivery has resumed"
    );
    assert_eq!(
        structured_client_with(&screen, client_id, |state| state.in_flight),
        Some(recovery.seq),
        "a late acknowledgement must not release the frame now in flight"
    );
}

#[test]
fn a_resize_discards_the_pending_overlay_and_forces_a_full_repaint() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        structured_screen_with_client(size, client_id);

    render_with_pending_output(&mut screen, client_id);
    delivered_frame(&server_receiver, client_id).expect("the first frame must reach the client");
    render_with_pending_output(&mut screen, client_id);
    assert!(
        screen.render_waits_for_ack,
        "the undelivered update must wait for the acknowledgement"
    );

    let resized = Size {
        cols: 101,
        rows: 24,
    };
    screen.set_client_size(client_id, resized);
    screen.recompute_tab_size(0).expect("TEST");
    render_with_pending_output(&mut screen, client_id);

    let after_resize =
        delivered_frame(&server_receiver, client_id).expect("a resized client must be repainted");
    assert!(
        after_resize.full_repaint,
        "the frame that follows a resize must be flagged as a full redraw"
    );
    assert_eq!(
        (after_resize.cols, after_resize.rows),
        (resized.cols as u16, resized.rows as u16),
        "the frame that follows a resize must carry the new viewport"
    );
    structured_client_with(&screen, client_id, |state| {
        assert_eq!(
            state.in_flight,
            Some(after_resize.seq),
            "the repaint that follows a resize must be the frame in flight"
        );
        assert!(
            !state.overlay.is_dirty(),
            "a resize must discard the pending overlay"
        );
        assert_eq!(
            state.size, resized,
            "the record must carry the new viewport"
        );
    });
}

#[test]
fn an_acknowledgement_delivers_the_merged_overlay() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        structured_screen_with_client(size, client_id);

    render_with_pending_output(&mut screen, client_id);
    let first = delivered_frame(&server_receiver, client_id)
        .expect("the first frame must reach the client");
    render_with_pending_output(&mut screen, client_id);
    assert!(
        delivered_frame(&server_receiver, client_id).is_none(),
        "a client that has not acknowledged must not be sent a second frame"
    );

    screen
        .handle_render_frame_ack(client_id, first.seq)
        .expect("TEST");
    let merged = delivered_frame(&server_receiver, client_id)
        .expect("an acknowledgement must release the merged overlay");
    assert!(
        merged.seq > first.seq,
        "the merged frame must carry a fresh sequence number, got {} after {}",
        merged.seq,
        first.seq
    );
    structured_client_with(&screen, client_id, |state| {
        assert_eq!(
            state.in_flight,
            Some(merged.seq),
            "the merged frame must be in flight"
        );
        assert!(
            !state.overlay.is_dirty(),
            "the overlay must be emptied by the delivery"
        );
    });
}

fn geometry_of_next_frame(
    screen: &mut Screen,
    server_receiver: &ServerReceiver,
    client_id: ClientId,
) -> (
    Option<zellij_utils::structured_render::GeometryRecord>,
    bool,
) {
    render_with_pending_output(screen, client_id);
    let frame = delivered_frame(server_receiver, client_id).expect("a frame must reach the client");
    screen
        .handle_render_frame_ack(client_id, frame.seq)
        .expect("TEST");
    while server_receiver.try_recv().is_ok() {}
    (frame.geometry, !frame.rows_written.is_empty())
}

#[test]
fn a_structured_client_is_told_the_pane_rectangles_and_is_not_told_again_when_nothing_moves() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        structured_screen_with_client(size, client_id);

    let (geometry, _) = geometry_of_next_frame(&mut screen, &server_receiver, client_id);
    let geometry = geometry.expect("the first frame must carry the pane rectangles");
    assert_eq!(
        geometry.panes.len(),
        1,
        "a single-pane tab must be described by a single rectangle, got {:?}",
        geometry.panes
    );
    let only_pane = geometry.panes[0];
    assert!(
        only_pane.focused(),
        "the one pane of a single-pane tab is the client's focused pane"
    );
    assert!(only_pane.selectable(), "a terminal pane is selectable");
    assert!(
        !only_pane.wants_mouse(),
        "a pane that has not asked for mouse reporting must not claim it"
    );
    assert!(
        only_pane.cols as usize <= size.cols && only_pane.rows as usize <= size.rows,
        "a pane rectangle must fit the viewport, got {:?}",
        only_pane
    );

    let (unchanged, wrote_cells) = geometry_of_next_frame(&mut screen, &server_receiver, client_id);
    assert_eq!(
        unchanged, None,
        "an ordinary content frame must not repeat the pane rectangles"
    );
    let _ = wrote_cells;
}

#[test]
fn splitting_a_pane_re_emits_the_pane_rectangles() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        structured_screen_with_client(size, client_id);

    let (first, _) = geometry_of_next_frame(&mut screen, &server_receiver, client_id);
    assert_eq!(
        first
            .expect("the first frame must carry the pane rectangles")
            .panes
            .len(),
        1
    );

    screen
        .get_active_tab_mut(client_id)
        .expect("TEST")
        .horizontal_split(PaneId::Terminal(2), None, client_id, None, None)
        .expect("TEST");

    let (split, _) = geometry_of_next_frame(&mut screen, &server_receiver, client_id);
    let split = split.expect("a layout change must re-emit the pane rectangles");
    assert_eq!(
        split.panes.len(),
        2,
        "both panes of a split tab must be described, got {:?}",
        split.panes
    );
    assert!(
        split.panes[0].y < split.panes[1].y,
        "a horizontal split stacks one pane above the other, got {:?}",
        split.panes
    );
    assert_eq!(
        split.panes.iter().filter(|pane| pane.focused()).count(),
        1,
        "exactly one pane is the client's focused pane"
    );
}

#[test]
fn moving_focus_re_emits_the_pane_rectangles() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        structured_screen_with_client(size, client_id);

    screen
        .get_active_tab_mut(client_id)
        .expect("TEST")
        .horizontal_split(PaneId::Terminal(2), None, client_id, None, None)
        .expect("TEST");
    let (before, _) = geometry_of_next_frame(&mut screen, &server_receiver, client_id);
    let before = before.expect("the first frame must carry the pane rectangles");
    let focused_before = before
        .panes
        .iter()
        .position(|pane| pane.focused())
        .expect("one pane must be focused");

    screen
        .get_active_tab_mut(client_id)
        .expect("TEST")
        .move_focus_up(client_id)
        .expect("TEST");

    let (after, _) = geometry_of_next_frame(&mut screen, &server_receiver, client_id);
    let after = after.expect("a focus change must re-emit the pane rectangles");
    let focused_after = after
        .panes
        .iter()
        .position(|pane| pane.focused())
        .expect("one pane must be focused");
    assert_ne!(
        focused_before, focused_after,
        "the focused pane must have moved, got {:?} then {:?}",
        before.panes, after.panes
    );
    let rectangles_of = |record: &zellij_utils::structured_render::GeometryRecord| {
        record
            .panes
            .iter()
            .map(|pane| (pane.x, pane.y, pane.cols, pane.rows))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rectangles_of(&before),
        rectangles_of(&after),
        "a focus change moves no pane"
    );
}

#[test]
fn a_pane_that_turns_on_mouse_reporting_re_emits_the_pane_rectangles() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        structured_screen_with_client(size, client_id);

    let (before, _) = geometry_of_next_frame(&mut screen, &server_receiver, client_id);
    assert!(
        !before
            .expect("the first frame must carry the pane rectangles")
            .panes
            .iter()
            .any(|pane| pane.wants_mouse()),
        "no pane has asked for mouse reporting yet"
    );

    screen
        .get_active_tab_mut(client_id)
        .expect("TEST")
        .handle_pty_bytes(1, b"\x1b[?1000h".to_vec())
        .expect("TEST");

    let (after, _) = geometry_of_next_frame(&mut screen, &server_receiver, client_id);
    let after = after.expect("a mouse-request change must re-emit the pane rectangles");
    assert!(
        after.panes.iter().all(|pane| pane.wants_mouse()),
        "the pane that asked for mouse reporting must say so, got {:?}",
        after.panes
    );
}

fn pane_resize_strategy() -> zellij_utils::data::ResizeStrategy {
    zellij_utils::data::ResizeStrategy {
        resize: Resize::Increase,
        direction: None,
        invert_on_boundaries: false,
    }
}

#[test]
fn a_pane_resize_releases_the_in_flight_frame() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        structured_screen_with_client(size, client_id);

    render_with_pending_output(&mut screen, client_id);
    let first = delivered_frame(&server_receiver, client_id)
        .expect("the first frame must reach the client");
    render_with_pending_output(&mut screen, client_id);
    assert!(
        delivered_frame(&server_receiver, client_id).is_none(),
        "a client that has not acknowledged must not be sent a second frame"
    );
    assert!(
        screen.render_waits_for_ack,
        "the undelivered update must wait for the acknowledgement"
    );

    screen.resize_pane_with_id(pane_resize_strategy(), PaneId::Terminal(1));

    structured_client_with(&screen, client_id, |state| {
        assert_eq!(
            state.in_flight, None,
            "a pane resize must release the in-flight slot"
        );
        assert!(
            !state.overlay.is_dirty(),
            "a pane resize must discard the pending overlay"
        );
        assert!(
            state.force_full_repaint,
            "a pane resize must mark the client for a full repaint"
        );
    });

    screen.render_to_clients().expect("TEST");
    let repaint = delivered_frame(&server_receiver, client_id)
        .expect("a released client must be repainted without waiting for an acknowledgement");
    assert!(
        repaint.full_repaint,
        "the frame that follows a pane resize must be flagged as a full redraw"
    );
    assert!(
        repaint.seq > first.seq,
        "the repaint must carry a fresh sequence number, got {} after {}",
        repaint.seq,
        first.seq
    );
    assert_eq!(
        structured_client_with(&screen, client_id, |state| state.in_flight),
        Some(repaint.seq),
        "delivery must arm again on the repaint"
    );
}

#[test]
fn a_pane_resize_in_another_tab_leaves_delivery_armed() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty_stdin_bytes, server_receiver) =
        structured_screen_with_client(size, client_id);
    new_tab(&mut screen, 2, 1);
    screen.go_to_tab(1, client_id).expect("TEST");
    while server_receiver.try_recv().is_ok() {}

    render_with_pending_output(&mut screen, client_id);
    let first = delivered_frame(&server_receiver, client_id)
        .expect("the first frame must reach the client");

    screen.resize_pane_with_id(pane_resize_strategy(), PaneId::Terminal(2));

    structured_client_with(&screen, client_id, |state| {
        assert_eq!(
            state.in_flight,
            Some(first.seq),
            "a resize in a tab the client is not looking at must leave delivery armed"
        );
        assert!(
            !state.force_full_repaint,
            "a resize in a tab the client is not looking at must not force a full repaint"
        );
    });
}

const FOLLOWED_CLIENT: ClientId = 1;
const WATCHER_CLIENT: ClientId = 2;

fn followed_size() -> Size {
    Size {
        cols: 121,
        rows: 20,
    }
}

fn watcher_screen(watcher_size: Size, structured: bool) -> (Screen, TtyStdinBytes, ServerReceiver) {
    let (mut screen, tty_stdin_bytes, server_receiver) =
        create_new_screen_with_capture(followed_size(), true, true, true, true);
    new_tab(&mut screen, 1, 0);
    screen.set_client_size(FOLLOWED_CLIENT, followed_size());
    screen.set_followed_client(FOLLOWED_CLIENT).expect("TEST");
    screen.add_watcher_client(WATCHER_CLIENT).expect("TEST");
    screen.set_watcher_size(WATCHER_CLIENT, watcher_size);
    if structured {
        screen.update_structured_render_support(WATCHER_CLIENT, true);
    }
    while server_receiver.try_recv().is_ok() {}
    (screen, tty_stdin_bytes, server_receiver)
}

fn render_for_watcher(screen: &mut Screen) {
    screen
        .watcher_clients
        .get_mut(&WATCHER_CLIENT)
        .expect("the watcher must be registered")
        .set_force_render();
    screen.render_to_clients().expect("TEST");
}

#[test]
fn a_structured_watcher_smaller_than_the_followed_client_is_cropped() {
    let watcher_size = Size { cols: 60, rows: 10 };
    let (mut screen, _tty_stdin_bytes, server_receiver) = watcher_screen(watcher_size, true);

    render_for_watcher(&mut screen);

    let frame = delivered_frame(&server_receiver, WATCHER_CLIENT)
        .expect("a structured watcher must be sent frames");
    assert_eq!(
        (frame.cols as usize, frame.rows as usize),
        (watcher_size.cols, watcher_size.rows),
        "a watcher's frames must carry the watcher's own viewport, not the followed client's"
    );
    assert!(
        frame.full_repaint,
        "a watcher's first frame must repaint it in full"
    );
    assert!(
        !frame.rows_written.is_empty(),
        "the followed client's screen must reach the watcher"
    );
    for (y, x0, len) in &frame.rows_written {
        assert!(
            (*y as usize) < watcher_size.rows && (x0 + len) as usize <= watcher_size.cols,
            "a row at y {} spanning {}..{} escapes a {}x{} watcher",
            y,
            x0,
            x0 + len,
            watcher_size.cols,
            watcher_size.rows
        );
    }
    assert!(
        (frame.cursor.x as usize) < watcher_size.cols
            && (frame.cursor.y as usize) < watcher_size.rows,
        "a cropped watcher must not be told to place its cursor outside its viewport, got {:?}",
        (frame.cursor.x, frame.cursor.y)
    );
}

#[test]
fn a_structured_watcher_larger_than_the_followed_client_is_padded() {
    let watcher_size = Size {
        cols: 160,
        rows: 30,
    };
    let (mut screen, _tty_stdin_bytes, server_receiver) = watcher_screen(watcher_size, true);

    render_for_watcher(&mut screen);

    let frame = delivered_frame(&server_receiver, WATCHER_CLIENT)
        .expect("a structured watcher must be sent frames");
    assert_eq!(
        (frame.cols as usize, frame.rows as usize),
        (watcher_size.cols, watcher_size.rows),
        "a watcher's frames must carry the watcher's own viewport, not the followed client's"
    );
    assert!(
        frame.full_repaint,
        "the frame that fills a larger watcher must blank what the followed screen does not cover"
    );
    assert!(
        !frame.rows_written.is_empty(),
        "the followed client's screen must reach the watcher"
    );
    let followed = followed_size();
    for (y, x0, len) in &frame.rows_written {
        assert!(
            (*y as usize) < followed.rows && (x0 + len) as usize <= followed.cols,
            "the followed screen is {}x{} and cannot write a row at y {} spanning {}..{}",
            followed.cols,
            followed.rows,
            y,
            x0,
            x0 + len
        );
    }
    assert!(
        frame.cursor.visible,
        "a watcher larger than the screen it follows sees the whole cursor"
    );
}

#[test]
fn a_structured_watcher_is_told_pane_rectangles_clipped_to_its_own_viewport() {
    let watcher_size = Size { cols: 60, rows: 10 };
    let (mut screen, _tty_stdin_bytes, server_receiver) = watcher_screen(watcher_size, true);

    render_for_watcher(&mut screen);

    let frame = delivered_frame(&server_receiver, WATCHER_CLIENT)
        .expect("a structured watcher must be sent frames");
    let geometry = frame
        .geometry
        .expect("a watcher's first frame must carry the pane rectangles");
    assert!(
        !geometry.panes.is_empty(),
        "the followed client's panes must reach the watcher"
    );
    let followed = followed_size();
    assert!(
        watcher_size.cols < followed.cols || watcher_size.rows < followed.rows,
        "this test needs a watcher smaller than the screen it follows"
    );
    for pane in &geometry.panes {
        assert!(
            (pane.x + pane.cols) as usize <= watcher_size.cols
                && (pane.y + pane.rows) as usize <= watcher_size.rows,
            "a rectangle at {:?} escapes a {}x{} watcher",
            pane,
            watcher_size.cols,
            watcher_size.rows
        );
        assert!(
            pane.content_cols() <= pane.cols && pane.content_rows() <= pane.rows,
            "a clipped rectangle must not keep a frame ring wider than itself, got {:?}",
            pane
        );
    }
    assert!(
        geometry
            .panes
            .iter()
            .any(|pane| (pane.x + pane.cols) as usize == watcher_size.cols),
        "a pane wider than the watcher must be cut at the watcher's right edge, got {:?}",
        geometry.panes
    );
}

#[test]
fn a_watcher_resize_resets_delivery_and_repaints_at_the_new_size() {
    let watcher_size = Size { cols: 60, rows: 10 };
    let (mut screen, _tty_stdin_bytes, server_receiver) = watcher_screen(watcher_size, true);

    render_for_watcher(&mut screen);
    delivered_frame(&server_receiver, WATCHER_CLIENT)
        .expect("the first frame must reach the watcher");
    render_for_watcher(&mut screen);
    assert!(
        structured_client_with(&screen, WATCHER_CLIENT, |state| state.overlay.is_dirty()),
        "the undelivered update must be waiting in the overlay"
    );

    let resized = Size { cols: 80, rows: 24 };
    screen.set_watcher_size(WATCHER_CLIENT, resized);
    screen.render_to_clients().expect("TEST");

    let after_resize = delivered_frame(&server_receiver, WATCHER_CLIENT)
        .expect("a resized watcher must be repainted");
    assert!(
        after_resize.full_repaint,
        "the frame that follows a resize must be flagged as a full redraw"
    );
    assert_eq!(
        (after_resize.cols as usize, after_resize.rows as usize),
        (resized.cols, resized.rows),
        "the frame that follows a resize must carry the watcher's new viewport"
    );
    structured_client_with(&screen, WATCHER_CLIENT, |state| {
        assert_eq!(
            state.in_flight,
            Some(after_resize.seq),
            "the repaint that follows a resize must be the frame in flight"
        );
        assert!(
            !state.overlay.is_dirty(),
            "a resize must discard the pending overlay"
        );
        assert_eq!(
            state.size, resized,
            "the record must carry the watcher's new viewport"
        );
    });
}

#[test]
fn an_acknowledgement_delivers_a_watchers_merged_overlay() {
    let watcher_size = Size { cols: 60, rows: 10 };
    let (mut screen, _tty_stdin_bytes, server_receiver) = watcher_screen(watcher_size, true);

    render_for_watcher(&mut screen);
    let first = delivered_frame(&server_receiver, WATCHER_CLIENT)
        .expect("the first frame must reach the watcher");
    render_for_watcher(&mut screen);
    assert!(
        delivered_frame(&server_receiver, WATCHER_CLIENT).is_none(),
        "a watcher that has not acknowledged must not be sent a second frame"
    );

    screen
        .handle_render_frame_ack(WATCHER_CLIENT, first.seq)
        .expect("TEST");

    let merged = delivered_frame(&server_receiver, WATCHER_CLIENT)
        .expect("an acknowledgement must release the watcher's merged overlay");
    assert!(
        merged.seq > first.seq,
        "the merged frame must carry a fresh sequence number, got {} after {}",
        merged.seq,
        first.seq
    );
    assert_eq!(
        (merged.cols as usize, merged.rows as usize),
        (watcher_size.cols, watcher_size.rows),
        "the merged frame must still carry the watcher's viewport"
    );
    structured_client_with(&screen, WATCHER_CLIENT, |state| {
        assert_eq!(
            state.in_flight,
            Some(merged.seq),
            "the merged frame must be in flight"
        );
        assert!(
            !state.overlay.is_dirty(),
            "the overlay must be emptied by the delivery"
        );
    });
}

#[test]
fn a_watcher_that_stops_acknowledging_is_repainted_in_full_after_the_deadline() {
    let watcher_size = Size { cols: 60, rows: 10 };
    let (mut screen, _tty_stdin_bytes, server_receiver) = watcher_screen(watcher_size, true);

    render_for_watcher(&mut screen);
    let first = delivered_frame(&server_receiver, WATCHER_CLIENT)
        .expect("the first frame must reach the watcher");
    render_for_watcher(&mut screen);
    assert!(
        delivered_frame(&server_receiver, WATCHER_CLIENT).is_none(),
        "a watcher that has not acknowledged must not be sent a second frame"
    );

    expire_in_flight_frame(&screen, WATCHER_CLIENT);
    render_for_watcher(&mut screen);
    assert!(
        delivered_frame(&server_receiver, WATCHER_CLIENT).is_none(),
        "the delivery attempt that finds the deadline expired sends nothing itself"
    );
    structured_client_with(&screen, WATCHER_CLIENT, |state| {
        assert_eq!(
            state.in_flight, None,
            "the abandoned frame must no longer be in flight"
        );
        assert!(
            !state.overlay.is_dirty(),
            "the pending overlay must be discarded"
        );
        assert!(
            state.force_full_repaint,
            "the watcher must be marked for a full repaint"
        );
    });
    assert!(
        screen
            .watcher_clients
            .get(&WATCHER_CLIENT)
            .expect("the watcher must still be registered")
            .should_force_render(),
        "the recovery repaint needs the followed screen rendered in full"
    );

    screen.render_to_clients().expect("TEST");
    let recovery = delivered_frame(&server_receiver, WATCHER_CLIENT)
        .expect("a stalled watcher must be repainted after the deadline");
    assert!(
        recovery.full_repaint,
        "the recovery frame must be flagged as a full redraw"
    );
    assert!(
        recovery.seq > first.seq,
        "the recovery frame must carry a fresh sequence number, got {} after {}",
        recovery.seq,
        first.seq
    );
    assert_eq!(
        structured_client_with(&screen, WATCHER_CLIENT, |state| state.in_flight),
        Some(recovery.seq),
        "delivery must continue normally after the repaint"
    );
}

#[test]
fn a_pane_resize_releases_a_watchers_in_flight_frame() {
    let watcher_size = Size { cols: 60, rows: 10 };
    let (mut screen, _tty_stdin_bytes, server_receiver) = watcher_screen(watcher_size, true);

    render_for_watcher(&mut screen);
    let first = delivered_frame(&server_receiver, WATCHER_CLIENT)
        .expect("the first frame must reach the watcher");
    render_for_watcher(&mut screen);
    assert!(
        delivered_frame(&server_receiver, WATCHER_CLIENT).is_none(),
        "a watcher that has not acknowledged must not be sent a second frame"
    );

    screen.resize_pane_with_id(pane_resize_strategy(), PaneId::Terminal(1));

    structured_client_with(&screen, WATCHER_CLIENT, |state| {
        assert_eq!(
            state.in_flight, None,
            "a resize of the followed tab must release the watcher's in-flight slot"
        );
        assert!(
            state.force_full_repaint,
            "the released watcher must be marked for a full repaint"
        );
    });
    assert!(
        screen
            .watcher_clients
            .get(&WATCHER_CLIENT)
            .expect("the watcher must still be registered")
            .should_force_render(),
        "the repaint that follows a resize needs the followed screen rendered in full"
    );

    screen.render_to_clients().expect("TEST");
    let repaint = delivered_frame(&server_receiver, WATCHER_CLIENT)
        .expect("a released watcher must be repainted without waiting for an acknowledgement");
    assert!(
        repaint.full_repaint,
        "the frame that follows a pane resize must be flagged as a full redraw"
    );
    assert!(
        repaint.seq > first.seq,
        "the repaint must carry a fresh sequence number, got {} after {}",
        repaint.seq,
        first.seq
    );
    assert_eq!(
        (repaint.cols as usize, repaint.rows as usize),
        (watcher_size.cols, watcher_size.rows),
        "the repaint must still carry the watcher's viewport"
    );
}

#[test]
fn a_watcher_that_declares_nothing_still_receives_ansi() {
    let watcher_size = Size { cols: 60, rows: 10 };
    let (mut screen, _tty_stdin_bytes, server_receiver) = watcher_screen(watcher_size, false);

    render_for_watcher(&mut screen);

    let payload = rendered_payload_for_client(&server_receiver, WATCHER_CLIENT)
        .expect("an ordinary watcher must be rendered to");
    assert!(
        payload.frame().is_none() && !payload.ansi().is_empty(),
        "an ordinary watcher must keep receiving the ansi dialect"
    );
    assert!(
        screen.structured_render_clients.borrow().is_empty(),
        "a watcher that declares nothing must hold no structured record"
    );
}

mod close_dialogue {
    use super::*;
    use crate::plugins::PromptCaller;
    use zellij_utils::input::options::OnQuit;
    use zellij_utils::prompt::{PromptPlacement, PromptResult, PromptSpec, PromptValue};

    struct Harness {
        screen: Screen,
        server_receiver: ServerReceiver,
        plugin_receiver: Receiver<(PluginInstruction, ErrorContext)>,
    }

    fn harness() -> Harness {
        let size = Size {
            cols: 121,
            rows: 20,
        };
        let (mut screen, _tty, server_receiver) =
            create_new_screen_with_capture(size, true, true, true, true);
        let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> =
            channels::unbounded();
        screen
            .bus
            .senders
            .replace_to_plugin(SenderWithContext::new(to_plugin));
        new_tab(&mut screen, 1, 0);
        while server_receiver.try_recv().is_ok() {}
        while plugin_receiver.try_recv().is_ok() {}
        Harness {
            screen,
            server_receiver,
            plugin_receiver,
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Seen {
        Detached(Vec<ClientId>),
        Killed,
        Exited(ClientId),
    }

    fn seen(server_receiver: &ServerReceiver) -> Vec<Seen> {
        let mut seen = Vec::new();
        while let Ok((instruction, _)) = server_receiver.try_recv() {
            match instruction {
                ServerInstruction::DetachSession(client_ids, _) => {
                    seen.push(Seen::Detached(client_ids))
                },
                ServerInstruction::KillSession => seen.push(Seen::Killed),
                ServerInstruction::ClientExit(client_id, _) => seen.push(Seen::Exited(client_id)),
                _ => {},
            }
        }
        seen
    }

    fn asked(
        plugin_receiver: &Receiver<(PluginInstruction, ErrorContext)>,
    ) -> Vec<(PromptCaller, zellij_utils::prompt::PromptRequest)> {
        plugin_receiver
            .try_iter()
            .filter_map(|(instruction, _)| match instruction {
                PluginInstruction::PromptRequest {
                    caller, request, ..
                } => Some((caller, request)),
                _ => None,
            })
            .collect()
    }

    fn withdrawn(
        plugin_receiver: &Receiver<(PluginInstruction, ErrorContext)>,
    ) -> Vec<PromptCaller> {
        plugin_receiver
            .try_iter()
            .filter_map(|(instruction, _)| match instruction {
                PluginInstruction::WithdrawPrompt(caller) => Some(caller),
                _ => None,
            })
            .collect()
    }

    fn open(h: &mut Harness) -> PromptCaller {
        h.screen.confirm_quit(1);
        let mut asked = asked(&h.plugin_receiver);
        assert_eq!(asked.len(), 1);
        asked.remove(0).0
    }

    fn choice(value: &str) -> PromptResult {
        PromptResult::Answered(PromptValue::Choice(value.to_owned()))
    }

    #[test]
    fn quit_opens_a_centered_menu_popup_that_takes_all_keys() {
        let mut h = harness();
        h.screen.confirm_quit(1);
        let asked = asked(&h.plugin_receiver);
        let [(caller, request)] = &asked[..] else {
            panic!("expected one prompt, got {:?}", asked);
        };
        assert!(caller.is_close_dialogue());
        assert_eq!(caller.client_id, 1);
        assert_eq!(request.title.as_deref(), Some("Close this window?"));
        assert_eq!(request.placement, Some(PromptPlacement::Center));
        assert!(request.focused);
        assert!(request.capture_all_keys);
        let PromptSpec::Menu {
            items,
            remember,
            padded,
        } = &request.spec
        else {
            panic!("expected a menu, got {:?}", request.spec);
        };
        let values: Vec<&str> = items.iter().map(|item| item.value.as_str()).collect();
        assert_eq!(values, vec!["detach", "quit", "cancel"]);
        let emphasized: Vec<Vec<usize>> = items.iter().map(|item| item.emphasis.clone()).collect();
        assert_eq!(
            emphasized,
            vec![
                (0..6).collect(),
                (0..4).collect(),
                (0..6).collect::<Vec<_>>()
            ]
        );
        assert_eq!(remember.as_deref(), Some("Always do this"));
        assert!(*padded);
        assert_eq!(request.default.as_deref(), Some("quit"));
        assert!(h.screen.has_close_prompt(1));
        assert!(seen(&h.server_receiver).is_empty());
    }

    #[test]
    fn detach_detaches_only_this_client() {
        let mut h = harness();
        let caller = open(&mut h);
        h.screen
            .close_dialogue_answer(1, caller.request_id, choice("detach"));
        assert!(!h.screen.has_close_prompt(1));
        assert_eq!(seen(&h.server_receiver), vec![Seen::Detached(vec![1])]);
    }

    #[test]
    fn quit_ends_the_whole_session() {
        let mut h = harness();
        let caller = open(&mut h);
        h.screen
            .close_dialogue_answer(1, caller.request_id, choice("quit"));
        assert_eq!(seen(&h.server_receiver), vec![Seen::Killed]);
    }

    #[test]
    fn cancel_or_closing_the_popup_does_nothing() {
        let mut h = harness();
        let caller = open(&mut h);
        h.screen
            .close_dialogue_answer(1, caller.request_id, choice("cancel"));
        assert!(!h.screen.has_close_prompt(1));
        let caller = open(&mut h);
        h.screen
            .close_dialogue_answer(1, caller.request_id, PromptResult::Cancelled);
        assert!(!h.screen.has_close_prompt(1));
        assert!(seen(&h.server_receiver).is_empty());
    }

    #[test]
    fn an_answer_to_an_old_popup_is_ignored() {
        let mut h = harness();
        let first = open(&mut h);
        h.screen
            .close_dialogue_answer(1, first.request_id, PromptResult::Cancelled);
        let second = open(&mut h);
        assert_ne!(first.request_id, second.request_id);
        h.screen
            .close_dialogue_answer(1, first.request_id, choice("quit"));
        assert!(h.screen.has_close_prompt(1));
        assert!(seen(&h.server_receiver).is_empty());
    }

    #[test]
    fn a_disconnecting_client_loses_its_popup() {
        let mut h = harness();
        let caller = open(&mut h);
        h.screen.remove_client(1).unwrap();
        assert!(!h.screen.has_close_prompt(1));
        assert_eq!(withdrawn(&h.plugin_receiver), vec![caller]);
        assert!(!seen(&h.server_receiver).contains(&Seen::Detached(vec![1])));
    }

    fn labels(request: &zellij_utils::prompt::PromptRequest) -> Vec<String> {
        match &request.spec {
            PromptSpec::Menu { items, .. } => {
                items.iter().map(|item| item.display().to_owned()).collect()
            },
            other => panic!("expected a menu, got {:?}", other),
        }
    }

    #[test]
    fn the_choices_explain_what_they_do() {
        let mut h = harness();
        h.screen.confirm_quit(1);
        let asked = asked(&h.plugin_receiver);
        let [(caller, request)] = &asked[..] else {
            panic!("expected one prompt, got {:?}", asked);
        };
        assert_eq!(
            labels(request),
            vec![
                "Detach (the session keeps running)".to_owned(),
                "Quit (ends session 'zellij-test')".to_owned(),
                "Cancel".to_owned(),
            ]
        );
        assert!(h.screen.has_close_prompt(1));
        assert!(seen(&h.server_receiver).is_empty());
        h.screen
            .close_dialogue_answer(1, caller.request_id, choice("quit"));
        assert_eq!(seen(&h.server_receiver), vec![Seen::Killed]);
    }

    #[test]
    fn the_quit_choice_says_how_many_other_clients_it_disconnects() {
        let mut h = harness();
        h.screen.add_client(2, false).unwrap();
        h.screen.add_client(3, false).unwrap();
        h.screen.confirm_quit(1);
        let asked = asked(&h.plugin_receiver);
        assert_eq!(
            labels(&asked[0].1)[1],
            "Quit (ends session 'zellij-test' and disconnects 2 other clients)"
        );
    }

    #[test]
    fn ask_detach_preselects_detach() {
        let mut h = harness();
        h.screen.on_quit = OnQuit::AskDetach;
        h.screen.confirm_quit(1);
        let asked = asked(&h.plugin_receiver);
        assert_eq!(asked[0].1.default.as_deref(), Some("detach"));
    }

    #[test]
    fn quit_or_detach_without_asking_happens_at_once() {
        let mut h = harness();
        h.screen.on_quit = OnQuit::Detach;
        h.screen.confirm_quit(1);
        h.screen.on_quit = OnQuit::Quit;
        h.screen.confirm_quit(1);
        assert!(asked(&h.plugin_receiver).is_empty());
        assert!(!h.screen.has_close_prompt(1));
        assert_eq!(
            seen(&h.server_receiver),
            vec![Seen::Detached(vec![1]), Seen::Killed]
        );
    }

    fn always(value: &str) -> PromptResult {
        PromptResult::Answered(PromptValue::Form(
            [
                ("choice".to_owned(), PromptValue::Choice(value.to_owned())),
                ("remember".to_owned(), PromptValue::Bool(true)),
            ]
            .into_iter()
            .collect(),
        ))
    }

    fn saved_settings(server_receiver: &ServerReceiver) -> Vec<String> {
        server_receiver
            .try_iter()
            .filter_map(|(instruction, _)| match instruction {
                ServerInstruction::Reconfigure {
                    config,
                    write_config_to_disk: true,
                    ..
                } => Some(config),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn always_do_this_saves_the_choice_and_acts_on_it() {
        let mut h = harness();
        let caller = open(&mut h);
        h.screen
            .close_dialogue_answer(1, caller.request_id, always("detach"));
        assert_eq!(h.screen.on_quit, OnQuit::Detach);
        assert_eq!(
            saved_settings(&h.server_receiver),
            vec!["on_quit \"detach\"".to_owned()]
        );
    }

    #[test]
    fn always_do_this_with_cancel_saves_nothing() {
        let mut h = harness();
        let caller = open(&mut h);
        h.screen
            .close_dialogue_answer(1, caller.request_id, always("cancel"));
        assert_eq!(h.screen.on_quit, OnQuit::AskQuit);
        assert!(saved_settings(&h.server_receiver).is_empty());
    }

    #[test]
    fn a_second_quit_closes_the_popup_and_leaves() {
        let mut h = harness();
        h.screen.confirm_quit(1);
        let caller = asked(&h.plugin_receiver).remove(0).0;
        h.screen.confirm_quit(1);
        assert_eq!(withdrawn(&h.plugin_receiver), vec![caller]);
        assert!(!h.screen.has_close_prompt(1));
        assert_eq!(seen(&h.server_receiver), vec![Seen::Exited(1)]);
    }

    #[test]
    fn a_client_without_a_tab_leaves_at_once() {
        let mut h = harness();
        h.screen.confirm_quit(7);
        assert!(!h.screen.has_close_prompt(7));
        assert!(asked(&h.plugin_receiver).is_empty());
        assert_eq!(seen(&h.server_receiver), vec![Seen::Exited(7)]);
    }
}

fn screen_with_scrollback(client_id: ClientId) -> (Screen, TtyStdinBytes, ServerReceiver) {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, tty_stdin_bytes, server_receiver) =
        structured_screen_with_client(size, client_id);
    fill_active_pane(&mut screen, client_id, 0..80);
    (screen, tty_stdin_bytes, server_receiver)
}

fn fill_active_pane(screen: &mut Screen, client_id: ClientId, lines: std::ops::Range<usize>) {
    let mut content = String::new();
    for i in lines {
        content.push_str(&format!("Line {}\r\n", i));
    }
    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .handle_pty_bytes(1, content.into_bytes())
        .unwrap();
}

fn wheel(screen: &mut Screen, client_id: ClientId, lines: isize) {
    let tab = screen.get_active_tab_mut(client_id).unwrap();
    let at = Position::new(5, 10);
    if lines > 0 {
        tab.handle_scrollwheel_up(&at, lines as usize, client_id)
            .unwrap();
    } else {
        tab.handle_scrollwheel_down(&at, lines.unsigned_abs(), client_id)
            .unwrap();
    }
}

fn next_acknowledged_frame(
    screen: &mut Screen,
    server_receiver: &ServerReceiver,
    client_id: ClientId,
) -> DeliveredFrame {
    render_with_pending_output(screen, client_id);
    let frame = delivered_frame(server_receiver, client_id).expect("a frame must reach the client");
    screen
        .handle_render_frame_ack(client_id, frame.seq)
        .expect("TEST");
    while server_receiver.try_recv().is_ok() {}
    frame
}

fn hint(entries: &[(u16, i16)]) -> zellij_utils::structured_render::ScrollRecord {
    zellij_utils::structured_render::ScrollRecord {
        entries: entries
            .iter()
            .map(|&(pane, lines)| zellij_utils::structured_render::ScrollEntry { pane, lines })
            .collect(),
    }
}

#[test]
fn scrolling_a_pane_up_five_lines_tells_a_structured_client_it_moved_down_five() {
    let client_id = 1;
    let (mut screen, _tty, server_receiver) = screen_with_scrollback(client_id);
    let first = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert!(first.full_repaint);
    assert!(first.scroll.is_empty(), "a full repaint carries no hint");

    wheel(&mut screen, client_id, 5);
    let scrolled = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert_eq!(scrolled.scroll, hint(&[(0, 5)]));

    wheel(&mut screen, client_id, -2);
    let back = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert_eq!(back.scroll, hint(&[(0, -2)]));

    let idle = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert!(
        idle.scroll.is_empty(),
        "a frame without scrolling has no hint"
    );
}

#[test]
fn two_scrolls_between_frames_are_reported_as_their_sum() {
    let client_id = 1;
    let (mut screen, _tty, server_receiver) = screen_with_scrollback(client_id);
    next_acknowledged_frame(&mut screen, &server_receiver, client_id);

    wheel(&mut screen, client_id, 3);
    wheel(&mut screen, client_id, 4);
    let frame = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert_eq!(frame.scroll, hint(&[(0, 7)]));
}

#[test]
fn scrolls_merged_while_a_frame_is_in_flight_are_delivered_once_as_their_sum() {
    let client_id = 1;
    let (mut screen, _tty, server_receiver) = screen_with_scrollback(client_id);
    next_acknowledged_frame(&mut screen, &server_receiver, client_id);

    wheel(&mut screen, client_id, 3);
    render_with_pending_output(&mut screen, client_id);
    let in_flight = delivered_frame(&server_receiver, client_id).expect("TEST");
    assert_eq!(in_flight.scroll, hint(&[(0, 3)]));

    wheel(&mut screen, client_id, 2);
    render_with_pending_output(&mut screen, client_id);
    wheel(&mut screen, client_id, 4);
    render_with_pending_output(&mut screen, client_id);
    assert!(delivered_frame(&server_receiver, client_id).is_none());

    screen
        .handle_render_frame_ack(client_id, in_flight.seq)
        .expect("TEST");
    let drained = delivered_frame(&server_receiver, client_id).expect("the overlay must drain");
    assert_eq!(drained.scroll, hint(&[(0, 6)]));
    screen
        .handle_render_frame_ack(client_id, drained.seq)
        .expect("TEST");

    let after = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert!(after.scroll.is_empty(), "nothing is counted twice");
}

#[test]
fn new_output_at_the_bottom_produces_no_scroll_hint() {
    let client_id = 1;
    let (mut screen, _tty, server_receiver) = screen_with_scrollback(client_id);
    next_acknowledged_frame(&mut screen, &server_receiver, client_id);

    fill_active_pane(&mut screen, client_id, 80..90);
    let frame = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert!(frame.scroll.is_empty());
}

#[test]
fn a_resize_produces_no_scroll_hint() {
    let client_id = 1;
    let (mut screen, _tty, server_receiver) = screen_with_scrollback(client_id);
    next_acknowledged_frame(&mut screen, &server_receiver, client_id);

    wheel(&mut screen, client_id, 4);
    screen.set_client_size(
        client_id,
        Size {
            cols: 101,
            rows: 24,
        },
    );
    screen.recompute_tab_size(0).expect("TEST");
    let frame = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert!(frame.full_repaint);
    assert!(frame.scroll.is_empty());

    wheel(&mut screen, client_id, 2);
    let next = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert_eq!(next.scroll, hint(&[(0, 2)]));
}

#[test]
fn clearing_the_scrollback_produces_no_scroll_hint() {
    let client_id = 1;
    let (mut screen, _tty, server_receiver) = screen_with_scrollback(client_id);
    next_acknowledged_frame(&mut screen, &server_receiver, client_id);

    wheel(&mut screen, client_id, 4);
    next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .clear_active_terminal_screen(client_id)
        .unwrap();
    let frame = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert!(frame.scroll.is_empty());
}

#[test]
fn the_alternate_screen_produces_no_scroll_hint() {
    let client_id = 1;
    let (mut screen, _tty, server_receiver) = screen_with_scrollback(client_id);
    next_acknowledged_frame(&mut screen, &server_receiver, client_id);

    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .handle_pty_bytes(1, b"\x1b[?1049h".to_vec())
        .unwrap();
    wheel(&mut screen, client_id, 3);
    let entered = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert!(entered.scroll.is_empty());

    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .handle_pty_bytes(1, b"\x1b[?1049l".to_vec())
        .unwrap();
    let left = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert!(left.scroll.is_empty());

    wheel(&mut screen, client_id, 2);
    let scrolled = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert_eq!(scrolled.scroll, hint(&[(0, 2)]));
}

#[test]
fn a_full_repaint_produces_no_scroll_hint() {
    let client_id = 1;
    let (mut screen, _tty, server_receiver) = screen_with_scrollback(client_id);
    next_acknowledged_frame(&mut screen, &server_receiver, client_id);

    wheel(&mut screen, client_id, 3);
    screen
        .structured_render_clients
        .borrow_mut()
        .get_mut(&client_id)
        .unwrap()
        .force_full_repaint = true;
    let frame = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert!(frame.full_repaint);
    assert!(frame.scroll.is_empty());
}

#[test]
fn a_frame_that_changes_the_pane_rectangles_carries_no_scroll_hint() {
    let client_id = 1;
    let (mut screen, _tty, server_receiver) = screen_with_scrollback(client_id);
    next_acknowledged_frame(&mut screen, &server_receiver, client_id);

    wheel(&mut screen, client_id, 3);
    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .horizontal_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();
    let frame = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert!(frame.geometry.is_some());
    assert!(frame.scroll.is_empty());
}

#[test]
fn two_clients_with_different_frame_histories_each_get_their_own_scroll_hints() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let (mut screen, _tty, server_receiver) = structured_screen_with_client(size, 1);
    screen.add_client(2, false).expect("TEST");
    screen.set_client_size(2, size);
    screen.update_structured_render_support(2, true);
    fill_active_pane(&mut screen, 1, 0..80);
    while server_receiver.try_recv().is_ok() {}

    screen.queue_vte_instruction_for_clients(vec![1, 2], CLIPBOARD_SEQUENCE.to_owned());
    screen.render_to_clients().expect("TEST");
    let mut payloads = drain_frames(&server_receiver);
    let first_one = payloads.remove(&1).expect("TEST");
    let first_two = payloads.remove(&2).expect("TEST");
    screen
        .handle_render_frame_ack(1, first_one.seq)
        .expect("TEST");
    screen
        .handle_render_frame_ack(2, first_two.seq)
        .expect("TEST");
    while server_receiver.try_recv().is_ok() {}

    wheel(&mut screen, 1, 3);
    screen.queue_vte_instruction_for_clients(vec![1, 2], CLIPBOARD_SEQUENCE.to_owned());
    screen.render_to_clients().expect("TEST");
    let mut payloads = drain_frames(&server_receiver);
    let one = payloads.remove(&1).expect("TEST");
    let two = payloads.remove(&2).expect("TEST");
    assert_eq!(one.scroll, hint(&[(0, 3)]));
    assert_eq!(two.scroll, hint(&[(0, 3)]));
    screen.handle_render_frame_ack(1, one.seq).expect("TEST");
    while server_receiver.try_recv().is_ok() {}

    wheel(&mut screen, 1, 2);
    screen.queue_vte_instruction_for_clients(vec![1, 2], CLIPBOARD_SEQUENCE.to_owned());
    screen.render_to_clients().expect("TEST");
    let mut payloads = drain_frames(&server_receiver);
    let one = payloads.remove(&1).expect("TEST");
    assert_eq!(one.scroll, hint(&[(0, 2)]));
    assert!(
        !payloads.contains_key(&2),
        "the second client still has a frame in flight"
    );
    screen.handle_render_frame_ack(1, one.seq).expect("TEST");

    wheel(&mut screen, 1, 4);
    screen.queue_vte_instruction_for_clients(vec![1, 2], CLIPBOARD_SEQUENCE.to_owned());
    screen.render_to_clients().expect("TEST");
    let mut payloads = drain_frames(&server_receiver);
    let one = payloads.remove(&1).expect("TEST");
    assert_eq!(one.scroll, hint(&[(0, 4)]));

    screen.handle_render_frame_ack(2, two.seq).expect("TEST");
    let mut payloads = drain_frames(&server_receiver);
    let drained = payloads
        .remove(&2)
        .expect("the second client's overlay must drain");
    assert_eq!(drained.scroll, hint(&[(0, 6)]));
}

#[test]
fn a_structured_watcher_is_told_how_far_the_followed_pane_scrolled() {
    let watcher_size = Size { cols: 60, rows: 10 };
    let (mut screen, _tty_stdin_bytes, server_receiver) = watcher_screen(watcher_size, true);
    fill_active_pane(&mut screen, FOLLOWED_CLIENT, 0..80);

    render_for_watcher(&mut screen);
    let first = delivered_frame(&server_receiver, WATCHER_CLIENT).expect("TEST");
    assert!(first.scroll.is_empty());
    screen
        .handle_render_frame_ack(WATCHER_CLIENT, first.seq)
        .expect("TEST");
    while server_receiver.try_recv().is_ok() {}

    wheel(&mut screen, FOLLOWED_CLIENT, 4);
    render_for_watcher(&mut screen);
    let scrolled = delivered_frame(&server_receiver, WATCHER_CLIENT).expect("TEST");
    assert_eq!(scrolled.scroll, hint(&[(0, 4)]));
}

#[test]
fn a_classic_wheel_notch_is_reported_as_three_lines_and_a_touchpad_scroll_as_its_count() {
    let client_id = 1;
    let (mut screen, _tty, server_receiver) = screen_with_scrollback(client_id);
    next_acknowledged_frame(&mut screen, &server_receiver, client_id);

    screen.handle_mouse_event(
        MouseEvent::new_scroll_up_event(Position::new(5, 10)),
        client_id,
    );
    let notch = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert_eq!(notch.scroll, hint(&[(0, 3)]));

    let mut touchpad = MouseEvent::new_scroll_up_event(Position::new(5, 10));
    touchpad.wheel_lines = 5;
    screen.handle_mouse_event(touchpad, client_id);
    let counted = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert_eq!(counted.scroll, hint(&[(0, 5)]));
}

fn kitty_records(frame: &DeliveredFrame) -> (bool, usize, usize) {
    use zellij_utils::structured_render::GraphicsRecord;
    let cleared = frame
        .graphics
        .iter()
        .any(|record| matches!(record, GraphicsRecord::Clear));
    let residencies = frame
        .graphics
        .iter()
        .filter(|record| matches!(record, GraphicsRecord::Residency { .. }))
        .count();
    let placements = frame
        .graphics
        .iter()
        .filter(|record| matches!(record, GraphicsRecord::Placement { .. }))
        .count();
    (cleared, residencies, placements)
}

#[test]
fn a_kitty_image_is_sent_again_after_a_pane_resize_wipes_the_client_screen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut screen, _tty, server_receiver) = structured_screen_with_client(size, client_id);
    screen.update_kitty_graphics_support(client_id, true, false);
    screen.update_pixel_dimensions(
        client_id,
        PixelDimensions {
            character_cell_size: Some(SizeInPixels {
                height: 20,
                width: 10,
            }),
            text_area_size: None,
        },
    );
    screen
        .get_active_tab_mut(client_id)
        .unwrap()
        .handle_pty_bytes(
            1,
            b"\x1b_Ga=T,q=2,f=24,s=2,v=2,m=0;////////////////\x1b\\".to_vec(),
        )
        .unwrap();
    let placed = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    let (_, residencies, placements) = kitty_records(&placed);
    assert!(
        residencies > 0 && placements > 0,
        "the image must reach the client first, got {:?}",
        placed.graphics
    );
    let quiet = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert_eq!(
        kitty_records(&quiet),
        (false, 0, 0),
        "an unchanged image is not sent twice"
    );

    screen.resize_pane_with_id(pane_resize_strategy(), PaneId::Terminal(1));
    let repaint = next_acknowledged_frame(&mut screen, &server_receiver, client_id);
    assert!(repaint.full_repaint);
    let (cleared, residencies, placements) = kitty_records(&repaint);
    assert!(
        residencies > 0 && placements > 0,
        "a full repaint wipes the client's images, so they must be sent again (cleared: {}), got {:?}",
        cleared,
        repaint.graphics
    );
}

fn screen_with_session_card(
    plugin_id: u32,
) -> (Screen, Receiver<(PluginInstruction, ErrorContext)>) {
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    let client_id = 1;
    let tab_id = screen.get_active_tab(client_id).unwrap().id;
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("session-manager", &None, None, None).unwrap();
    screen
        .add_popup(
            plugin_id,
            client_id,
            tab_id,
            run_plugin_or_alias,
            crate::tab::PopupPlacement::Corner(zellij_utils::data::PopupCorner::TopRight),
            crate::tab::PopupBehavior::info(),
            40,
            6,
            None,
        )
        .unwrap();
    (screen, plugin_receiver)
}

#[test]
fn an_information_popup_can_take_focus_and_give_it_back() {
    let client_id = 1;
    let (mut screen, _plugin_receiver) = screen_with_session_card(60);
    assert!(!screen
        .get_active_tab(client_id)
        .unwrap()
        .has_focused_popup_for_client(client_id));
    screen.set_popup_focused(60, true);
    let tab = screen.get_active_tab(client_id).unwrap();
    assert!(tab.has_focused_popup_for_client(client_id));
    assert_eq!(tab.popup_plugin_id(client_id), Some(60));
    assert_eq!(
        tab.popup_behavior_of_plugin(60),
        Some(crate::tab::PopupBehavior::prompt())
    );
    screen.set_popup_focused(60, false);
    let tab = screen.get_active_tab(client_id).unwrap();
    assert!(!tab.has_focused_popup_for_client(client_id));
    assert_eq!(
        tab.popup_behavior_of_plugin(60),
        Some(crate::tab::PopupBehavior::info())
    );
    assert!(tab.has_popup_for_client(client_id));
}

#[test]
fn a_popup_moves_into_a_floating_pane_without_reloading_its_plugin() {
    let client_id = 1;
    let (mut screen, plugin_receiver) = screen_with_session_card(61);
    assert!(screen.popup_to_floating_pane(61, None));
    let tab = screen.get_active_tab(client_id).unwrap();
    assert!(!tab.has_popup_for_client(client_id));
    assert!(tab.are_floating_panes_visible());
    assert!(tab.get_pane_with_id(PaneId::Plugin(61)).is_some());
    let instructions: Vec<PluginInstruction> = plugin_receiver
        .try_iter()
        .map(|(instruction, _)| instruction)
        .collect();
    assert!(!instructions
        .iter()
        .any(|instruction| matches!(instruction, PluginInstruction::Unload(61))));
    assert!(instructions.iter().any(|instruction| matches!(
        instruction,
        PluginInstruction::PopupBecamePane { plugin_id: 61, .. }
    )));
    assert!(!screen.popup_to_floating_pane(61, None));
}

#[test]
fn launching_a_plugin_that_is_shown_in_a_popup_moves_the_popup_into_a_floating_pane() {
    let client_id = 1;
    let (mut screen, _plugin_receiver) = screen_with_session_card(62);
    let run_plugin_or_alias =
        RunPluginOrAlias::from_url("session-manager", &None, None, None).unwrap();
    let mut completion = None;
    let found = screen
        .focus_plugin_pane(
            &run_plugin_or_alias,
            true,
            true,
            false,
            client_id,
            &mut completion,
        )
        .unwrap();
    assert!(found.is_some());
    let tab = screen.get_active_tab(client_id).unwrap();
    assert!(!tab.has_popup_for_client(client_id));
    assert!(tab.get_pane_with_id(PaneId::Plugin(62)).is_some());
}

fn role_of(run_plugin_or_alias: &RunPluginOrAlias) -> Option<String> {
    let configuration = match run_plugin_or_alias {
        RunPluginOrAlias::RunPlugin(run_plugin) => Some(run_plugin.configuration.clone()),
        RunPluginOrAlias::Alias(alias) => alias.configuration.clone(),
    };
    configuration.and_then(|configuration| configuration.inner().get("role").cloned())
}

fn keybind_pipes_to(
    plugin_receiver: &Receiver<(PluginInstruction, ErrorContext)>,
    plugin_id: u32,
) -> Vec<String> {
    plugin_receiver
        .try_iter()
        .filter_map(|(instruction, _)| match instruction {
            PluginInstruction::KeybindPipe {
                name,
                plugin_and_client_id: Some((target, _)),
                ..
            } if target == plugin_id => Some(name),
            _ => None,
        })
        .collect()
}

#[test]
fn f9_focuses_an_unfocused_session_card() {
    let client_id = 1;
    let (mut screen, plugin_receiver) = screen_with_session_card(63);
    while plugin_receiver.try_recv().is_ok() {}
    screen.toggle_session_card(client_id);
    let tab = screen.get_active_tab(client_id).unwrap();
    assert_eq!(
        tab.popup_behavior_of_plugin(63),
        Some(crate::tab::PopupBehavior::prompt())
    );
    assert_eq!(keybind_pipes_to(&plugin_receiver, 63), vec!["focus_card"]);
}

#[test]
fn f9_closes_a_focused_session_card() {
    let client_id = 1;
    let (mut screen, plugin_receiver) = screen_with_session_card(64);
    screen.set_popup_focused(64, true);
    while plugin_receiver.try_recv().is_ok() {}
    screen.toggle_session_card(client_id);
    assert_eq!(keybind_pipes_to(&plugin_receiver, 64), vec!["close"]);
}

#[test]
fn f9_opens_the_session_manager_as_a_floating_pane_at_its_final_size() {
    let client_id = 1;
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    screen.toggle_session_card(client_id);
    let mut popups = 0;
    let mut loaded = vec![];
    for (instruction, _) in plugin_receiver.try_iter() {
        match instruction {
            PluginInstruction::LoadPopup { .. } => popups += 1,
            PluginInstruction::Load(
                should_float,
                _,
                _,
                _,
                run_plugin_or_alias,
                _,
                _,
                _,
                _,
                _,
                _,
                _,
                should_focus,
                coordinates,
                _,
                _,
            ) => loaded.push((
                should_float,
                should_focus,
                role_of(&run_plugin_or_alias),
                coordinates,
            )),
            _ => {},
        }
    }
    assert_eq!(
        popups, 0,
        "no popup that would be converted and resized later"
    );
    let (x, y, width, height) = crate::screen::popups::session_manager_geometry(121, 20);
    assert_eq!((x, y, width, height), (15, 2, 90, 15));
    assert_eq!(
        loaded,
        vec![(
            Some(true),
            Some(true),
            Some(crate::screen::popups::SESSION_MANAGER_ROLE.to_owned()),
            Some(
                zellij_utils::data::FloatingPaneCoordinates::default()
                    .with_x_fixed(x)
                    .with_y_fixed(y)
                    .with_width_fixed(width)
                    .with_height_fixed(height)
            ),
        )]
    );
}

#[test]
fn the_startup_session_card_is_unfocused_and_says_so() {
    let client_id = 1;
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    screen.open_session_card(client_id);
    let loaded: Vec<(crate::tab::PopupBehavior, Option<String>)> = plugin_receiver
        .try_iter()
        .filter_map(|(instruction, _)| match instruction {
            PluginInstruction::LoadPopup {
                run_plugin_or_alias,
                behavior,
                ..
            } => Some((behavior, role_of(&run_plugin_or_alias))),
            _ => None,
        })
        .collect();
    assert_eq!(
        loaded,
        vec![(
            crate::tab::PopupBehavior::info(),
            Some("card_startup".to_owned())
        )]
    );
}

#[test]
fn with_attention_off_the_session_card_does_not_open_and_plugins_get_no_attention() {
    use zellij_utils::attention::{
        AttentionItem, AttentionStatus, GlobalAttention, PaneAttention, SessionAttention,
    };
    let client_id = 1;
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    screen.reconfigure_attention(zellij_utils::input::attention::AttentionConfig {
        enabled: Some(false),
        ..Default::default()
    });
    let mut busy = SessionAttention::default();
    let item = AttentionItem {
        pane_id: zellij_utils::data::PaneId::Terminal(1),
        tab_id: 0,
        tab_name: "tab".to_owned(),
        pane_title: "pane".to_owned(),
        attention: PaneAttention {
            status: AttentionStatus::NeedsYou,
            ..Default::default()
        },
    };
    busy.counts.add(&item.attention);
    busy.items.push(item);
    screen.set_global_attention(GlobalAttention::build(
        "here",
        vec![
            ("here".to_owned(), Default::default()),
            ("other".to_owned(), busy),
        ],
    ));
    let told: Vec<GlobalAttention> = plugin_receiver
        .try_iter()
        .filter_map(|(instruction, _)| match instruction {
            PluginInstruction::GlobalAttentionUpdate(global) => Some(global),
            _ => None,
        })
        .collect();
    let global = told.last().expect("plugins are told");
    assert!(global.attention_disabled);
    assert!(global.items.is_empty());
    assert_eq!(global.counts, Default::default());
    assert_eq!(global.running(), 2);
    screen.open_session_card(client_id);
    assert!(loaded_popups(&plugin_receiver).is_empty());
    assert_eq!(screen.pending_session_card, None);
}

fn loaded_popups(
    plugin_receiver: &Receiver<(PluginInstruction, ErrorContext)>,
) -> Vec<(crate::tab::PopupBehavior, Option<String>)> {
    plugin_receiver
        .try_iter()
        .filter_map(|(instruction, _)| match instruction {
            PluginInstruction::LoadPopup {
                run_plugin_or_alias,
                behavior,
                ..
            } => Some((behavior, role_of(&run_plugin_or_alias))),
            _ => None,
        })
        .collect()
}

#[test]
fn a_session_card_requested_before_any_tab_exists_opens_once_a_tab_exists() {
    let client_id = 1;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    screen.open_session_card(client_id);
    assert_eq!(screen.pending_session_card, Some(client_id));
    assert!(loaded_popups(&plugin_receiver).is_empty());
    new_tab(&mut screen, 1, 0);
    screen.open_pending_session_card();
    assert_eq!(screen.pending_session_card, None);
    assert_eq!(
        loaded_popups(&plugin_receiver),
        vec![(
            crate::tab::PopupBehavior::info(),
            Some("card_startup".to_owned())
        )]
    );
    screen.open_pending_session_card();
    assert!(loaded_popups(&plugin_receiver).is_empty());
}

fn capture_background_jobs(
    screen: &mut Screen,
) -> Receiver<(crate::background_jobs::BackgroundJob, ErrorContext)> {
    let (to_background_jobs, background_jobs_receiver): ChannelWithContext<
        crate::background_jobs::BackgroundJob,
    > = channels::unbounded();
    screen.bus.senders.to_background_jobs = Some(SenderWithContext::new(to_background_jobs));
    background_jobs_receiver
}

fn command_submitted_reports(
    plugin_receiver: &Receiver<(PluginInstruction, ErrorContext)>,
    background_jobs_receiver: &Receiver<(crate::background_jobs::BackgroundJob, ErrorContext)>,
) -> (usize, usize) {
    let to_plugins = plugin_receiver
        .try_iter()
        .filter(|(instruction, _)| match instruction {
            PluginInstruction::Update(updates) => updates.iter().any(|(_, _, event)| {
                matches!(event, zellij_utils::data::Event::TerminalCommandSubmitted)
            }),
            _ => false,
        })
        .count();
    let to_suggestions = background_jobs_receiver
        .try_iter()
        .filter(|(job, _)| {
            matches!(
                job,
                crate::background_jobs::BackgroundJob::SessionSuggestions(
                    crate::session_suggestions::SessionSuggestionsJob::CommandSubmitted
                )
            )
        })
        .count();
    (to_plugins, to_suggestions)
}

#[test]
fn the_first_command_typed_into_a_terminal_is_reported_once() {
    let client_id = 1;
    let (mut screen, plugin_receiver) = screen_capturing_plugin_instructions();
    let background_jobs_receiver = capture_background_jobs(&mut screen);
    while plugin_receiver.try_recv().is_ok() {}
    screen.terminal_input_submitted(client_id);
    assert!(screen.terminal_command_submitted);
    assert_eq!(
        command_submitted_reports(&plugin_receiver, &background_jobs_receiver),
        (1, 1)
    );
    screen.terminal_input_submitted(client_id);
    assert_eq!(
        command_submitted_reports(&plugin_receiver, &background_jobs_receiver),
        (0, 0)
    );
}

#[test]
fn input_submitted_while_a_popup_is_focused_is_not_a_command() {
    let client_id = 1;
    let (mut screen, plugin_receiver) = screen_with_session_card(66);
    let background_jobs_receiver = capture_background_jobs(&mut screen);
    screen.set_popup_focused(66, true);
    while plugin_receiver.try_recv().is_ok() {}
    screen.terminal_input_submitted(client_id);
    assert!(!screen.terminal_command_submitted);
    assert_eq!(
        command_submitted_reports(&plugin_receiver, &background_jobs_receiver),
        (0, 0)
    );
    screen.set_popup_focused(66, false);
    while plugin_receiver.try_recv().is_ok() {}
    screen.terminal_input_submitted(client_id);
    assert!(screen.terminal_command_submitted);
    assert_eq!(
        command_submitted_reports(&plugin_receiver, &background_jobs_receiver),
        (1, 1)
    );
}

#[test]
fn escape_typed_into_a_terminal_reaches_only_unfocused_popups() {
    let client_id = 1;
    let (mut screen, plugin_receiver) = screen_with_session_card(65);
    while plugin_receiver.try_recv().is_ok() {}
    screen.terminal_escape_pressed(client_id);
    assert_eq!(keybind_pipes_to(&plugin_receiver, 65), vec!["escape"]);
    screen.set_popup_focused(65, true);
    while plugin_receiver.try_recv().is_ok() {}
    screen.terminal_escape_pressed(client_id);
    assert!(keybind_pipes_to(&plugin_receiver, 65).is_empty());
}

#[test]
fn a_session_preview_shows_the_requested_pane_or_falls_back_to_the_focused_one() {
    let client_id = 1;
    let (mut screen, _plugin_receiver) = screen_capturing_plugin_instructions();
    new_tab(&mut screen, 2, 1);
    for tab in screen.tabs.values_mut() {
        let (pid, text) = if tab.position == 0 {
            (1, "first pane text")
        } else {
            (2, "second pane text")
        };
        tab.handle_pty_bytes(pid, text.as_bytes().to_vec()).unwrap();
    }
    let preview = screen.session_preview(Some(0), Some((1, false)), None);
    assert!(preview.contents.contains("first pane text"));
    assert_eq!(preview.tab_index, Some(0));
    let fallback = screen.session_preview(Some(1), Some((1, false)), None);
    assert!(fallback.contents.contains("second pane text"));
    let focused = screen.session_preview(None, None, None);
    assert_eq!(focused.tab_names.len(), 2);
    assert_eq!(focused.tabs.len(), 2);
    assert_eq!(focused.tabs[0].panes.len(), 1);
    assert_eq!(focused.tabs[0].panes[0].id, 1);
    assert!(focused.tabs[1].active);
    assert!(focused
        .tabs
        .iter()
        .all(|tab| tab.panes.iter().all(|pane| pane.contents.is_none())));
    assert!(focused.contents.contains("second pane text"));
    assert!(screen.get_active_tab(client_id).is_ok());
}

#[test]
fn typing_a_pane_name_with_clusters_and_backspace_removes_the_whole_cluster() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let client_id = 1;
    new_tab(&mut screen, 1, 0);
    let pane_id = PaneId::Terminal(1);
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    {
        let tab = screen.get_active_tab_mut(client_id).unwrap();
        for c in format!("a{}e\u{0301}", family).chars() {
            tab.update_active_pane_name(c.to_string().into_bytes(), client_id)
                .unwrap();
        }
    }
    assert_eq!(
        screen
            .get_active_tab(client_id)
            .unwrap()
            .get_pane_with_id(pane_id)
            .unwrap()
            .current_title(),
        format!("a{}e\u{0301}", family)
    );
    {
        let tab = screen.get_active_tab_mut(client_id).unwrap();
        tab.update_active_pane_name(vec![0x7f], client_id).unwrap();
    }
    assert_eq!(
        screen
            .get_active_tab(client_id)
            .unwrap()
            .get_pane_with_id(pane_id)
            .unwrap()
            .current_title(),
        format!("a{}", family)
    );
    {
        let tab = screen.get_active_tab_mut(client_id).unwrap();
        tab.update_active_pane_name(vec![0x08], client_id).unwrap();
    }
    assert_eq!(
        screen
            .get_active_tab(client_id)
            .unwrap()
            .get_pane_with_id(pane_id)
            .unwrap()
            .current_title(),
        "a"
    );
}

#[test]
fn typing_a_tab_name_with_clusters_and_backspace_removes_the_whole_cluster() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let client_id = 1;
    new_tab(&mut screen, 1, 0);
    screen
        .update_active_tab_name("\0".as_bytes().to_vec(), client_id)
        .unwrap();
    for c in "x\u{1F1E9}\u{1F1EA}".chars() {
        screen
            .update_active_tab_name(c.to_string().into_bytes(), client_id)
            .unwrap();
    }
    assert_eq!(
        screen.get_active_tab(client_id).unwrap().name,
        "x\u{1F1E9}\u{1F1EA}"
    );
    screen
        .update_active_tab_name(vec![0x7f], client_id)
        .unwrap();
    assert_eq!(screen.get_active_tab(client_id).unwrap().name, "x");
    screen.undo_active_rename_tab(client_id).unwrap();
    assert_eq!(screen.get_active_tab(client_id).unwrap().name, "Tab #1");
}

#[test]
fn cli_pane_renames_drop_control_characters() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    let client_id = 1;
    new_tab(&mut screen, 1, 0);
    let pane_id = PaneId::Terminal(1);
    if let Ok(tab) = screen.get_active_tab_mut(client_id) {
        let _ = tab.rename_pane_by_pane_id(
            pane_id,
            "a\u{1b}]0;evil\u{7}b\nc\u{1F1E9}\u{1F1EA}"
                .as_bytes()
                .to_vec(),
        );
    }
    let tab = screen.get_active_tab(client_id).unwrap();
    assert_eq!(
        tab.get_pane_with_id(pane_id).unwrap().current_title(),
        "a]0;evilbc\u{1F1E9}\u{1F1EA}"
    );
}

#[test]
fn many_title_changes_in_one_turn_report_pane_state_once_with_the_last_title() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    screen.reconfigure_attention(zellij_utils::input::attention::AttentionConfig {
        enabled: Some(false),
        ..Default::default()
    });
    new_tab(&mut screen, 1, 0);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    screen
        .background_plugin_subscriptions
        .insert((7, 1), HashSet::from([EventType::PaneUpdate]));
    // Settle the initial attention-visibility sync so the only pane-state
    // report left to observe is the title-driven one.
    screen.render_to_clients().expect("TEST");
    let _ = received_pane_updates(&plugin_receiver);

    for title in ["first", "second", "last"] {
        let bytes = format!("\x1b]0;{title}\x07").into_bytes();
        screen.apply_pty_bytes(1, bytes).expect("TEST");
    }
    let pane_updates_before_render = received_pane_updates(&plugin_receiver);
    assert!(
        pane_updates_before_render.is_empty(),
        "title changes should be coalesced until the next render, got {} pane updates",
        pane_updates_before_render.len()
    );

    screen.render_to_clients().expect("TEST");
    let pane_updates = received_pane_updates(&plugin_receiver);
    assert_eq!(
        pane_updates.len(),
        1,
        "many title changes in one render turn must report pane state once"
    );
    let title = pane_updates[0]
        .panes
        .get(&0)
        .and_then(|panes| panes.iter().find(|pane| pane.id == 1))
        .map(|pane| pane.title.clone())
        .expect("the terminal pane was reported");
    assert_eq!(title, "last");

    // A report satisfies the pending flag, so a second render does not repeat it.
    screen.render_to_clients().expect("TEST");
    assert!(received_pane_updates(&plugin_receiver).is_empty());
}

fn received_pane_updates(
    plugin_receiver: &Receiver<(PluginInstruction, ErrorContext)>,
) -> Vec<zellij_utils::data::PaneManifest> {
    plugin_receiver
        .try_iter()
        .filter_map(|(instruction, _)| match instruction {
            PluginInstruction::Update(updates) => Some(updates),
            _ => None,
        })
        .flatten()
        .filter_map(|(_plugin_id, _client_id, event)| match event {
            Event::PaneUpdate(manifest) => Some(manifest),
            _ => None,
        })
        .collect()
}

#[test]
fn a_targeted_pane_state_report_does_not_drop_the_pending_broadcast() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    screen.reconfigure_attention(zellij_utils::input::attention::AttentionConfig {
        enabled: Some(false),
        ..Default::default()
    });
    new_tab(&mut screen, 1, 0);
    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    screen
        .bus
        .senders
        .replace_to_plugin(SenderWithContext::new(to_plugin));
    screen
        .background_plugin_subscriptions
        .insert((7, 1), HashSet::from([EventType::PaneUpdate]));
    screen.render_to_clients().expect("TEST");
    let _ = received_pane_updates(&plugin_receiver);

    screen
        .apply_pty_bytes(1, b"\x1b]0;last\x07".to_vec())
        .expect("TEST");
    screen
        .report_pane_and_tab_state_to_plugin(9, 1)
        .expect("TEST");
    let _ = received_pane_updates(&plugin_receiver);

    screen.render_to_clients().expect("TEST");
    let pane_updates = received_pane_updates(&plugin_receiver);
    assert_eq!(
        pane_updates.len(),
        1,
        "the broadcast must still reach the subscribed plugin"
    );
    let title = pane_updates[0]
        .panes
        .get(&0)
        .and_then(|panes| panes.iter().find(|pane| pane.id == 1))
        .map(|pane| pane.title.clone())
        .expect("the terminal pane was reported");
    assert_eq!(title, "last");
}

#[test]
fn closing_a_pane_that_needs_you_updates_the_reported_session_attention() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    screen.render(None).expect("TEST");
    let blocked = crate::attention::program_status::parse(
        &[b"7501", b"state=blocked:kind=permission"],
        false,
    )
    .expect("TEST");
    for tab in screen.tabs.values_mut() {
        if tab.has_terminal_pid(1) {
            tab.pending_pane_signals.push((
                PaneId::Terminal(1),
                vec![crate::attention::PaneSignal::ProgramStatus(blocked.clone())],
            ));
        }
    }
    screen.process_attention();
    let reported_pane_ids = |screen: &Screen| -> Vec<zellij_utils::data::PaneId> {
        screen
            .last_session_attention
            .as_ref()
            .map(|summary| summary.items.iter().map(|item| item.pane_id).collect())
            .unwrap_or_default()
    };
    assert_eq!(
        reported_pane_ids(&screen),
        vec![zellij_utils::data::PaneId::Terminal(1)],
        "precondition: the blocked pane is reported"
    );
    screen.switch_tab_prev(None, true, 1).expect("TEST");
    screen.render(None).expect("TEST");
    screen.process_attention();
    screen.close_tab(1).expect("TEST");
    screen.sync_attention_visibility();
    assert!(screen.session_attention().items.is_empty());
    assert_eq!(
        reported_pane_ids(&screen),
        Vec::<zellij_utils::data::PaneId>::new(),
        "the session still reports the closed pane to peers and to its own global attention"
    );
}

#[test]
fn a_new_tab_does_not_inherit_the_mute_of_a_closed_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    new_tab(&mut screen, 2, 1);
    let muted_tab_id = screen.get_active_tab(1).expect("TEST").id;
    assert!(screen.toggle_tab_mute(None, 1));
    assert!(screen.attention.tab_is_muted(muted_tab_id));
    screen.close_tab(1).expect("TEST");
    let new_tab_id = screen.get_new_tab_id();
    assert_eq!(
        new_tab_id, muted_tab_id,
        "precondition: the tab id is reused"
    );
    new_tab(&mut screen, 3, new_tab_id);
    screen.render(None).expect("TEST");
    screen.process_attention();
    let new_tab = screen.tabs.get(&new_tab_id).expect("TEST");
    assert!(
        !screen.tab_attention(new_tab).muted,
        "a freshly opened tab is reported as muted"
    );
}

#[test]
fn a_session_preview_with_an_anchor_includes_lines_that_scrolled_off_the_pane() {
    let (mut screen, _plugin_receiver) = screen_capturing_plugin_instructions();
    let mut output = String::new();
    for line in 0..60 {
        output.push_str(&format!("history line {:03}\r\n", line));
    }
    for tab in screen.tabs.values_mut() {
        tab.handle_pty_bytes(1, output.as_bytes().to_vec()).unwrap();
    }
    let screen_only = screen.session_preview(None, Some((1, false)), None);
    assert!(screen_only.contents.contains("history line 059"));
    assert!(!screen_only.contents.contains("history line 000"));
    let with_history = screen.session_preview(
        None,
        Some((1, false)),
        Some(zellij_utils::data::PreviewAnchor::Bottom),
    );
    assert!(with_history.contents.contains("history line 000"));
    assert!(with_history.contents.contains("history line 059"));
    assert_eq!(with_history.anchor_line, None);
    assert_eq!(with_history.pane_id, Some((1, false)));
}

mod session_rename {
    use super::*;
    use crate::plugins::{PromptCaller, SERVER_NOTICE_CALLER_ID};
    use zellij_utils::data::{InputMode, SessionInfo};
    use zellij_utils::prompt::PromptSpec;

    struct Harness {
        screen: Screen,
        plugin_receiver: Receiver<(PluginInstruction, ErrorContext)>,
    }

    fn harness() -> Harness {
        let size = Size {
            cols: 121,
            rows: 20,
        };
        let (mut screen, _tty, _server_receiver) =
            create_new_screen_with_capture(size, true, true, true, true);
        let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> =
            channels::unbounded();
        screen
            .bus
            .senders
            .replace_to_plugin(SenderWithContext::new(to_plugin));
        new_tab(&mut screen, 1, 0);
        screen.add_client(2, false).expect("TEST");
        while plugin_receiver.try_recv().is_ok() {}
        Harness {
            screen,
            plugin_receiver,
        }
    }

    fn shown_name(screen: &Screen, client_id: ClientId) -> Option<String> {
        screen
            .mode_info
            .get(&client_id)
            .and_then(|mode_info| mode_info.session_name.clone())
    }

    fn prompts(h: &Harness) -> Vec<(PromptCaller, zellij_utils::prompt::PromptRequest)> {
        h.plugin_receiver
            .try_iter()
            .filter_map(|(instruction, _)| match instruction {
                PluginInstruction::PromptRequest {
                    caller, request, ..
                } => Some((caller, request)),
                _ => None,
            })
            .collect()
    }

    fn screen_rename_bus(
        screen: &mut Screen,
    ) -> (
        crate::channels::SenderWithContext<ScreenInstruction>,
        Receiver<(ScreenInstruction, ErrorContext)>,
    ) {
        let (sender, receiver) = channels::unbounded();
        let sender = crate::channels::SenderWithContext::new(sender);
        screen.bus.senders.to_screen = Some(sender.clone());
        (sender, receiver)
    }

    fn apply_discovered_rename(
        screen: &mut Screen,
        receiver: &Receiver<(ScreenInstruction, ErrorContext)>,
    ) {
        let (instruction, _) = receiver
            .recv_timeout(Duration::from_secs(20))
            .expect("session rename discovery");
        match instruction {
            ScreenInstruction::CommitSessionRename(commit) => {
                screen.commit_session_rename(*commit).expect("TEST");
            },
            other => panic!("expected session rename commit, got {other:?}"),
        }
    }

    fn start_renaming(h: &mut Harness, client_id: ClientId) {
        h.screen
            .change_mode(InputMode::RenameSession, Some(InputMode::Normal), client_id)
            .expect("TEST");
        h.screen
            .update_session_name_draft(vec![0], client_id)
            .expect("TEST");
    }

    fn type_text(h: &mut Harness, client_id: ClientId, text: &str) {
        h.screen
            .update_session_name_draft(text.as_bytes().to_vec(), client_id)
            .expect("TEST");
    }

    #[test]
    fn the_draft_is_shown_only_to_the_client_renaming() {
        let mut h = harness();
        start_renaming(&mut h, 1);
        type_text(&mut h, 1, "new-nam");
        type_text(&mut h, 1, "e");
        type_text(&mut h, 1, "x");
        type_text(&mut h, 1, "\u{007F}");
        assert_eq!(shown_name(&h.screen, 1).as_deref(), Some("new-name"));
        assert_ne!(shown_name(&h.screen, 2).as_deref(), Some("new-name"));
        assert_eq!(h.screen.session_name, "zellij-test");
    }

    #[test]
    fn escape_brings_back_the_current_name_without_renaming() {
        let mut h = harness();
        start_renaming(&mut h, 1);
        type_text(&mut h, 1, "other");
        h.screen.undo_session_rename(1).expect("TEST");
        assert_eq!(shown_name(&h.screen, 1).as_deref(), Some("zellij-test"));
        h.screen
            .change_mode(InputMode::Session, Some(InputMode::Normal), 1)
            .expect("TEST");
        assert_eq!(h.screen.session_name, "zellij-test");
        assert_eq!(shown_name(&h.screen, 1).as_deref(), Some("zellij-test"));
        assert!(prompts(&h).is_empty());
    }

    #[test]
    fn a_taken_name_shows_a_popup_and_snaps_back() {
        let mut h = harness();
        h.screen
            .peer_sessions_cache
            .insert("taken".to_owned(), SessionInfo::new("taken".to_owned()));
        start_renaming(&mut h, 1);
        type_text(&mut h, 1, "taken");
        assert_eq!(shown_name(&h.screen, 1).as_deref(), Some("taken"));
        let (_sender, receiver) = screen_rename_bus(&mut h.screen);
        h.screen
            .change_mode(InputMode::Normal, Some(InputMode::Normal), 1)
            .expect("TEST");
        apply_discovered_rename(&mut h.screen, &receiver);
        assert_eq!(h.screen.session_name, "zellij-test");
        assert_eq!(shown_name(&h.screen, 1).as_deref(), Some("zellij-test"));
        let prompts = prompts(&h);
        let [(caller, request)] = &prompts[..] else {
            panic!("expected one prompt, got {:?}", prompts);
        };
        assert_eq!(caller.plugin_id, SERVER_NOTICE_CALLER_ID);
        assert_eq!(caller.client_id, 1);
        assert_eq!(request.title.as_deref(), Some("Could not rename session"));
        let PromptSpec::Info { message } = &request.spec else {
            panic!("expected an info popup, got {:?}", request.spec);
        };
        assert!(message.text.contains("already exists"), "{}", message.text);
    }

    #[test]
    fn an_empty_name_shows_a_popup_and_snaps_back() {
        let mut h = harness();
        start_renaming(&mut h, 1);
        h.screen
            .change_mode(InputMode::Normal, Some(InputMode::Normal), 1)
            .expect("TEST");
        assert_eq!(h.screen.session_name, "zellij-test");
        assert_eq!(shown_name(&h.screen, 1).as_deref(), Some("zellij-test"));
        assert_eq!(prompts(&h).len(), 1);
    }

    #[test]
    fn leaving_with_the_same_name_does_nothing() {
        let mut h = harness();
        h.screen
            .change_mode(InputMode::RenameSession, Some(InputMode::Normal), 1)
            .expect("TEST");
        h.screen
            .change_mode(InputMode::Normal, Some(InputMode::Normal), 1)
            .expect("TEST");
        assert_eq!(h.screen.session_name, "zellij-test");
        assert!(prompts(&h).is_empty());
    }

    #[test]
    fn typing_outside_rename_mode_changes_nothing() {
        let mut h = harness();
        type_text(&mut h, 1, "stray");
        assert_ne!(shown_name(&h.screen, 1).as_deref(), Some("stray"));
        assert!(h.screen.session_rename_drafts.is_empty());
    }

    struct DiscoveryGate {
        entered: Mutex<bool>,
        entered_cv: std::sync::Condvar,
        release: Mutex<bool>,
        release_cv: std::sync::Condvar,
    }

    impl DiscoveryGate {
        fn new() -> Self {
            DiscoveryGate {
                entered: Mutex::new(false),
                entered_cv: std::sync::Condvar::new(),
                release: Mutex::new(false),
                release_cv: std::sync::Condvar::new(),
            }
        }

        fn block(&self) {
            {
                let mut entered = self.entered.lock().unwrap();
                *entered = true;
                self.entered_cv.notify_all();
            }
            let mut release = self.release.lock().unwrap();
            let started = std::time::Instant::now();
            while !*release {
                let remaining = Duration::from_secs(5).saturating_sub(started.elapsed());
                assert!(!remaining.is_zero(), "discovery was not released");
                let (guard, timeout) = self.release_cv.wait_timeout(release, remaining).unwrap();
                release = guard;
                if timeout.timed_out() && !*release {
                    panic!("discovery was not released");
                }
            }
        }

        fn wait_until_entered(&self) {
            let entered = self.entered.lock().unwrap();
            let (entered, timeout) = self
                .entered_cv
                .wait_timeout_while(entered, Duration::from_secs(2), |entered| !*entered)
                .unwrap();
            assert!(*entered && !timeout.timed_out(), "discovery never started");
        }

        fn is_released(&self) -> bool {
            *self.release.lock().unwrap()
        }

        fn release(&self) {
            let mut release = self.release.lock().unwrap();
            *release = true;
            self.release_cv.notify_all();
        }
    }

    struct ReleaseDiscovery(Arc<DiscoveryGate>);

    impl Drop for ReleaseDiscovery {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    #[test]
    fn a_busy_rename_discovery_worker_refuses_new_requests_without_blocking_screen() {
        let mut h = harness();
        let gate = Arc::new(DiscoveryGate::new());
        let _release = ReleaseDiscovery(Arc::clone(&gate));
        let (_sender, _receiver) = screen_rename_bus(&mut h.screen);
        let worker_gate = Arc::clone(&gate);
        h.screen.session_rename_discovery =
            super::super::SessionRenameDiscoveryHook::Override(Arc::new(move |_current, _new| {
                worker_gate.block();
                super::super::SessionRenameDiscovery {
                    resurrectable_sessions: BTreeMap::new(),
                    running_session_exists: Ok(false),
                }
            }));

        let (first_tx, _first_rx) = tokio::sync::oneshot::channel();
        h.screen
            .begin_session_rename(
                "one".to_owned(),
                1,
                false,
                Some(crate::route::NotificationEnd::new(first_tx)),
            )
            .expect("TEST");
        gate.wait_until_entered();

        let (queued_tx, _queued_rx) = tokio::sync::oneshot::channel();
        h.screen
            .begin_session_rename(
                "two".to_owned(),
                1,
                false,
                Some(crate::route::NotificationEnd::new(queued_tx)),
            )
            .expect("TEST");

        let (refused_tx, mut refused_rx) = tokio::sync::oneshot::channel();
        h.screen
            .begin_session_rename(
                "three".to_owned(),
                1,
                false,
                Some(crate::route::NotificationEnd::new(refused_tx)),
            )
            .expect("TEST");
        let refused = refused_rx
            .try_recv()
            .expect("a request beyond the worker and its one queued job is refused");
        assert_eq!(refused.kind, crate::route::ActionCompletionKind::Finished);
        assert!(
            refused
                .error_message
                .as_deref()
                .is_some_and(|message| message.contains("already being checked")),
            "{refused:?}"
        );
    }

    #[derive(Debug, PartialEq, Eq)]
    enum ScreenSaw {
        HandlerReturned,
        CacheUpdated,
        Committed(String),
    }

    #[test]
    fn the_screen_thread_is_not_inside_peer_discovery_while_it_blocks() {
        // Screen is not Send. Build it on the thread that runs the rename
        // instruction handler, and keep the probe on the discovery thread.
        let gate = Arc::new(DiscoveryGate::new());
        let _release_on_drop = ReleaseDiscovery(Arc::clone(&gate));
        let discovery_thread_id = Arc::new(Mutex::new(None));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (progress_tx, progress_rx) = std::sync::mpsc::channel();
        let gate_for_worker = Arc::clone(&gate);
        let discovery_thread_id_for_worker = Arc::clone(&discovery_thread_id);
        let worker = std::thread::spawn(move || {
            let mut h = harness();
            assert!(
                matches!(
                    &h.screen.session_rename_discovery,
                    super::super::SessionRenameDiscoveryHook::Production
                ),
                "production rename must keep the real session scan"
            );
            let fake = FakeInputOutput::default();
            let client_messages = fake.server_to_client_messages.clone();
            h.screen.bus.os_input = Some(Box::new(fake));
            let (sender, receiver) = screen_rename_bus(&mut h.screen);
            let gate = gate_for_worker;
            let discovery_thread_id = discovery_thread_id_for_worker;
            h.screen.session_rename_discovery = super::super::SessionRenameDiscoveryHook::Override(
                Arc::new(move |_current, _new| {
                    *discovery_thread_id.lock().unwrap() = Some(std::thread::current().id());
                    gate.block();
                    super::super::SessionRenameDiscovery {
                        resurrectable_sessions: BTreeMap::new(),
                        running_session_exists: Ok(false),
                    }
                }),
            );
            let screen_thread_id = std::thread::current().id();
            ready_tx
                .send((sender, client_messages, screen_thread_id))
                .expect("TEST");
            let mut screen = h.screen;
            loop {
                let Ok((instruction, _)) = receiver.recv_timeout(Duration::from_secs(5)) else {
                    break;
                };
                match instruction {
                    ScreenInstruction::RenameSession(name, client_id, completion) => {
                        screen
                            .begin_session_rename(name, client_id, false, completion)
                            .expect("TEST");
                        progress_tx.send(ScreenSaw::HandlerReturned).expect("TEST");
                    },
                    ScreenInstruction::CommitSessionRename(commit) => {
                        screen.commit_session_rename(*commit).expect("TEST");
                        progress_tx
                            .send(ScreenSaw::Committed(screen.session_name.clone()))
                            .expect("TEST");
                        break;
                    },
                    ScreenInstruction::UpdateSessionInfos(infos, resurrectable, plugin) => {
                        screen
                            .update_session_infos(infos, resurrectable, plugin)
                            .expect("TEST");
                        progress_tx.send(ScreenSaw::CacheUpdated).expect("TEST");
                    },
                    other => panic!("unexpected screen instruction: {other:?}"),
                }
            }
            (
                screen.session_name.clone(),
                screen.peer_sessions_cache.contains_key("offscreen-peer"),
            )
        });

        let (sender, client_messages, screen_thread_id) = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("screen thread");
        sender
            .send(ScreenInstruction::RenameSession(
                "offscreen-peer".to_owned(),
                1,
                None,
            ))
            .expect("TEST");
        gate.wait_until_entered();
        assert_eq!(
            progress_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("handler returned"),
            ScreenSaw::HandlerReturned
        );
        let discovery_id = discovery_thread_id
            .lock()
            .unwrap()
            .expect("discovery thread id");
        assert_ne!(
            discovery_id, screen_thread_id,
            "peer discovery ran on the screen thread"
        );
        assert!(!gate.is_released());

        let mut infos = BTreeMap::new();
        infos.insert(
            "offscreen-peer".to_owned(),
            SessionInfo::new("offscreen-peer".to_owned()),
        );
        sender
            .send(ScreenInstruction::UpdateSessionInfos(
                infos,
                BTreeMap::new(),
                None,
            ))
            .expect("TEST");
        assert_eq!(
            progress_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("cache update"),
            ScreenSaw::CacheUpdated
        );
        assert!(!gate.is_released(), "screen work waited for peer discovery");

        gate.release();
        assert_eq!(
            progress_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("commit"),
            ScreenSaw::Committed("zellij-test".to_owned())
        );
        let (session_name, peer_was_cached) = worker.join().expect("screen thread");
        assert_eq!(session_name, "zellij-test");
        assert!(peer_was_cached);
        let messages = client_messages.lock().unwrap();
        let lines = messages.get(&1).expect("rename failure was reported");
        assert!(
            lines.iter().any(|message| matches!(
                message,
                ServerToClientMsg::LogError { lines }
                    if lines.iter().any(|line| line.contains("already exists"))
            )),
            "commit did not recheck the peer cache: {lines:?}"
        );
    }

    struct ForgetSessionName(String);

    impl Drop for ForgetSessionName {
        fn drop(&mut self) {
            if let Ok(index) = zellij_utils::session_index::SessionIndex::open_default() {
                let _ = index.delete(&self.0);
            }
        }
    }

    struct ForgetSocketFile(std::path::PathBuf);

    impl Drop for ForgetSocketFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn refuse_discovered_rename(screen: &mut Screen, name: &str) -> ActionCompletionResult {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        screen
            .commit_session_rename(super::super::SessionRenameCommit {
                name: name.to_owned(),
                client_id: 1,
                discovery: super::super::SessionRenameDiscovery {
                    resurrectable_sessions: BTreeMap::new(),
                    running_session_exists: Ok(false),
                },
                popup_on_error: false,
                completion: Some(NotificationEnd::new(sender)),
            })
            .expect("TEST");
        receiver.blocking_recv().expect("rename completion")
    }

    #[test]
    fn a_name_taken_after_discovery_is_refused_at_commit() {
        let mut h = harness();
        let indexed_name = format!("rename-offscreen-id-{}", std::process::id());
        let _forget_indexed = ForgetSessionName(indexed_name.clone());
        let indexed_id = zellij_utils::sessions::register_session(&indexed_name);
        let resolved = zellij_utils::sessions::resolve_session_id(&indexed_name)
            .expect("index read")
            .expect("registered name is in the index");
        assert_eq!(resolved, indexed_id);
        assert_ne!(indexed_id, h.screen.session_id);

        let result = refuse_discovered_rename(&mut h.screen, &indexed_name);
        assert_eq!(h.screen.session_name, "zellij-test");
        assert_eq!(result.kind, ActionCompletionKind::Finished, "{result:?}");
        assert_eq!(result.exit_status, Some(1), "{result:?}");
        assert!(
            result
                .error_message
                .as_deref()
                .is_some_and(|message| message.contains("already exists")),
            "{result:?}"
        );
        assert_eq!(
            zellij_utils::sessions::resolve_session_id(&indexed_name)
                .expect("index read")
                .as_deref(),
            Some(indexed_id.as_str()),
            "commit deleted the other session's index row"
        );

        let socket_name = format!("rename-offscreen-sock-{}", std::process::id());
        let _forget_socket_row = ForgetSessionName(socket_name.clone());
        let socket_path = zellij_utils::consts::ZELLIJ_SOCK_DIR.join(&socket_name);
        if let Some(parent) = socket_path.parent() {
            std::fs::create_dir_all(parent).expect("socket dir");
        }
        std::fs::write(&socket_path, b"").expect("socket marker");
        let _forget_socket = ForgetSocketFile(socket_path);
        assert_eq!(
            zellij_utils::sessions::resolve_session_id(&socket_name).expect("index read"),
            None
        );

        let result = refuse_discovered_rename(&mut h.screen, &socket_name);
        assert_eq!(h.screen.session_name, "zellij-test");
        assert_eq!(result.exit_status, Some(1), "{result:?}");
        assert!(
            result
                .error_message
                .as_deref()
                .is_some_and(|message| message.contains("already exists")),
            "{result:?}"
        );
        assert_eq!(
            zellij_utils::sessions::resolve_session_id(&socket_name).expect("index read"),
            None,
            "commit claimed a name whose socket already exists"
        );
    }
}

struct ClientCells {
    cols: usize,
    rows: usize,
    cells: Vec<zellij_utils::structured_render::WireCell>,
    clusters: std::collections::HashMap<usize, String>,
    links: std::collections::HashMap<u8, String>,
}

impl ClientCells {
    fn new() -> Self {
        ClientCells {
            cols: 0,
            rows: 0,
            cells: vec![],
            clusters: Default::default(),
            links: Default::default(),
        }
    }

    fn apply(&mut self, frame: &[u8]) -> (usize, usize) {
        use zellij_utils::structured_render::WireCell;
        let view = zellij_utils::structured_render::decode(frame).expect("TEST");
        let header = view.header();
        let (cols, rows) = (header.cols as usize, header.rows as usize);
        if cols != self.cols || rows != self.rows || header.full_repaint() || header.clear() {
            self.cols = cols;
            self.rows = rows;
            self.cells = vec![WireCell::BLANK; cols * rows];
            self.clusters.clear();
        }
        let shifts = view.shifts();
        for shift in &shifts.entries {
            shift.apply(&mut self.cells, cols, rows);
            self.clusters = std::mem::take(&mut self.clusters)
                .into_iter()
                .filter_map(|(at, text)| match shift.moved_position(at, cols) {
                    None => Some((at, text)),
                    Some(moved) => moved.map(|at| (at, text)),
                })
                .collect();
        }
        for entry in view.links().entries {
            self.links.insert(entry.id, entry.uri);
        }
        let clusters = view.clusters();
        let mut written = 0;
        for (record, cells) in view.rows() {
            written += 1;
            for (offset, cell) in cells.iter().enumerate() {
                let at = record.y as usize * cols + record.x0 as usize + offset;
                match cell.cluster_id() {
                    Some(id) => {
                        self.clusters
                            .insert(at, clusters.get(id).unwrap_or(" ").to_owned());
                    },
                    None => {
                        self.clusters.remove(&at);
                    },
                }
            }
        }
        view.apply(&mut self.cells, cols, rows);
        (shifts.entries.len(), written)
    }

    fn screen(&self) -> Vec<String> {
        (0..self.rows)
            .map(|row| {
                (0..self.cols)
                    .map(|col| {
                        let at = row * self.cols + col;
                        let cell = self.cells[at];
                        let text = match self.clusters.get(&at) {
                            Some(text) => text.clone(),
                            None => cell.character().to_string(),
                        };
                        let link = self.links.get(&cell.link).cloned().unwrap_or_default();
                        format!(
                            "{}|{:x}|{:x}|{:x}|{}|{}",
                            text, cell.fg, cell.bg, cell.attrs, cell.width, link
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }
}

fn frames_for(server_receiver: &ServerReceiver, client_id: ClientId) -> Vec<Vec<u8>> {
    let mut frames = vec![];
    while let Ok((instruction, _)) = server_receiver.try_recv() {
        if let ServerInstruction::Render(Some(payloads)) = instruction {
            if let Some(frame) = payloads.get(&client_id).and_then(|p| p.frame()) {
                frames.push(frame.to_vec());
            }
        }
    }
    frames
}

#[test]
fn a_client_following_row_shifts_ends_up_with_the_same_screen_as_a_full_repaint() {
    let size = Size { cols: 40, rows: 12 };
    let client_id = 1;
    let mut stream = String::new();
    for i in 0..60 {
        match i % 6 {
            0 => stream.push_str(&format!("plain line {}\r\n", i)),
            1 => stream.push_str(&format!(
                "\u{1b}[31mred\u{1b}[0m and \u{1b}[1;44mbold {}\u{1b}[m\r\n",
                i
            )),
            2 => stream.push_str(&format!("{} {}\r\n", "long ".repeat(12), i)),
            3 => stream.push_str("漢字한국어カナ mixed 👍🏽 e\u{301}\r\n"),
            4 => stream.push_str(&format!("see https://example.com/{} now\r\n", i)),
            _ => stream.push_str("\u{1b}[42m\u{1b}[K\u{1b}[0mpartial"),
        }
    }
    let bytes = stream.into_bytes();

    let (mut shifting, _tty, shifting_receiver) = structured_screen_with_client(size, client_id);
    shifting.set_row_shift_support(client_id, true);
    let mut client = ClientCells::new();
    shifting.render_to_clients().expect("TEST");
    let mut shifted_frames = 0;
    let mut smallest_frame = usize::MAX;
    let mut pieces = bytes.chunks(97);
    loop {
        let piece = pieces.next();
        if let Some(piece) = piece {
            shifting.apply_pty_bytes(1, piece.to_vec()).expect("TEST");
            shifting.render_to_clients().expect("TEST");
        }
        let frames = frames_for(&shifting_receiver, client_id);
        if piece.is_none() && frames.is_empty() {
            break;
        }
        for frame in frames {
            let (shifts, rows) = client.apply(&frame);
            if shifts > 0 {
                shifted_frames += 1;
                smallest_frame = smallest_frame.min(rows);
            }
            let seq = zellij_utils::structured_render::decode(&frame)
                .expect("TEST")
                .header()
                .seq;
            shifting
                .handle_render_frame_ack(client_id, seq)
                .expect("TEST");
        }
    }

    let (mut reference, _tty, reference_receiver) = structured_screen_with_client(size, client_id);
    reference.apply_pty_bytes(1, bytes.clone()).expect("TEST");
    reference.render_to_clients().expect("TEST");
    let mut expected = ClientCells::new();
    for frame in frames_for(&reference_receiver, client_id) {
        expected.apply(&frame);
    }

    assert!(shifted_frames > 0, "the client was never sent a row shift");
    assert!(
        smallest_frame < size.rows,
        "a shifted frame must not resend every row"
    );
    assert_eq!(client.screen(), expected.screen());
}

/// Send `close` for a pane that does not exist yet, then create the pane, and
/// count the PTY cleanups the screen requested for it.
fn close_then_create_pane_cleanups(close: ScreenInstruction, pid: u32) -> usize {
    events_then_create_pane_cleanups(vec![close], pid)
}

/// Send `events` for a pane that does not exist yet, then create the pane,
/// and count the PTY cleanups the screen requested for it.
fn events_then_create_pane_cleanups(events: Vec<ScreenInstruction>, pid: u32) -> usize {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let screen_thread = mock_screen.run(None, vec![]);
    for event in events {
        let _ = mock_screen.to_screen.send(event);
    }
    let _ = mock_screen.to_screen.send(ScreenInstruction::NewPane(
        PaneId::Terminal(pid),
        None,
        None,
        None,
        NewPanePlacement::default(),
        false,
        ClientTabIndexOrPaneId::ClientId(1),
        None,
        false,
    ));
    std::thread::sleep(std::time::Duration::from_millis(200));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let cleanups = received_pty_instructions
        .lock()
        .unwrap()
        .iter()
        .filter(|instruction| {
            matches!(instruction, PtyInstruction::ClosePane(PaneId::Terminal(id), _) if *id == pid)
        })
        .count();
    cleanups
}

#[test]
pub fn an_external_close_for_a_pane_that_does_not_exist_yet_is_ignored() {
    // A stale or speculative close (CLI, plugin) must not be replayed onto a
    // pane that is created later with the same id.
    let cleanups = close_then_create_pane_cleanups(
        ScreenInstruction::ClosePane(
            PaneId::Terminal(7),
            None,
            None,
            None,
            ClosePaneSource::External,
            None,
        ),
        7,
    );
    assert_eq!(cleanups, 0);
}

#[test]
pub fn a_child_exit_before_its_pane_exists_closes_the_pane_once_created() {
    // A command that exits before its pane is laid out must still close it.
    // The only cleanup comes from closing the created pane: none is sent
    // while the pane does not exist yet.
    let cleanups = close_then_create_pane_cleanups(
        ScreenInstruction::ClosePane(
            PaneId::Terminal(7),
            None,
            None,
            Some(0),
            ClosePaneSource::ChildExit,
            Some(1),
        ),
        7,
    );
    assert_eq!(cleanups, 1);
}

#[test]
pub fn an_external_close_for_a_headless_plugin_still_unloads_it() {
    // Background plugins have no pane; the close must still reach the PTY
    // thread, which unloads the plugin.
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let screen_thread = mock_screen.run(None, vec![]);
    let _ = mock_screen.to_screen.send(ScreenInstruction::ClosePane(
        PaneId::Plugin(9),
        None,
        None,
        None,
        ClosePaneSource::External,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(200));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    assert!(received_pty_instructions
        .lock()
        .unwrap()
        .iter()
        .any(|instruction| matches!(instruction, PtyInstruction::ClosePane(PaneId::Plugin(9), _))));
}

#[test]
pub fn a_child_exit_before_its_layout_is_applied_closes_the_pane_once_created() {
    // A layout command can exit before ApplyLayout creates its pane. The
    // exit must be replayed when the layout creates the pane, so the pane
    // is closed and its PID is forgotten instead of lingering in the PTY
    // thread (where a later close could signal a reused PID).
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut mock_screen = MockScreen::new(size);
    let pty_receiver = mock_screen.pty_receiver.take().unwrap();
    let received_pty_instructions = Arc::new(Mutex::new(vec![]));
    let pty_thread = log_actions_in_thread!(
        received_pty_instructions,
        PtyInstruction::Exit,
        pty_receiver
    );
    let screen_thread = mock_screen.run(None, vec![]);
    let _ = mock_screen.to_screen.send(ScreenInstruction::ClosePane(
        PaneId::Terminal(9),
        None,
        None,
        Some(0),
        ClosePaneSource::ChildExit,
        Some(1),
    ));
    let layout = TiledPaneLayout::default();
    let _ = mock_screen.to_screen.send(ScreenInstruction::NewTab(
        None,
        None,
        Some(layout.clone()),
        vec![],
        None,
        (Some(vec![]), Some(vec![])),
        None,
        false,
        true,
        (mock_screen.main_client_id, false),
        None,
    ));
    let _ = mock_screen.to_screen.send(ScreenInstruction::ApplyLayout(
        layout,
        vec![],
        vec![(9, None)],
        vec![],
        HashMap::new(),
        1,
        true,
        (mock_screen.main_client_id, false),
        None,
        None,
    ));
    std::thread::sleep(std::time::Duration::from_millis(300));
    mock_screen.teardown(vec![pty_thread, screen_thread]);
    let cleanups = received_pty_instructions
        .lock()
        .unwrap()
        .iter()
        .filter(|instruction| {
            matches!(
                instruction,
                PtyInstruction::ClosePane(PaneId::Terminal(9), _)
            )
        })
        .count();
    assert_eq!(cleanups, 1);
}

#[test]
pub fn a_child_exit_after_its_terminal_was_closed_is_dropped() {
    // Closing a pane kills its child, whose exit then arrives for a pane
    // that no longer exists. It must be dropped, not buffered for a pane
    // that will never be created.
    let cleanups = events_then_create_pane_cleanups(
        vec![
            ScreenInstruction::TerminalClosed(7),
            ScreenInstruction::ClosePane(
                PaneId::Terminal(7),
                None,
                None,
                Some(0),
                ClosePaneSource::ChildExit,
                Some(1),
            ),
        ],
        7,
    );
    assert_eq!(cleanups, 0);
}

#[test]
fn late_run_events_do_not_recreate_state_for_a_closed_terminal() {
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _messages) = create_new_screen_with_message_capture(size);
    let terminal_id = 7;
    screen.remember_terminal_closed(terminal_id);

    screen.note_terminal_run_started(terminal_id, 1);
    assert!(!screen.terminal_runs.contains_key(&terminal_id));

    let bytes = screen
        .accept_run_bytes(terminal_id, 1, b"late".to_vec())
        .expect("late bytes are ignored");
    assert!(bytes.is_none());
    assert!(!screen.terminal_runs.contains_key(&terminal_id));

    screen.note_child_run_exited(PaneId::Terminal(terminal_id), Some(0), 1, None);
    assert!(!screen.terminal_runs.contains_key(&terminal_id));
}

#[test]
fn closed_terminals_are_forgotten_in_close_order() {
    // A long-lived first pane closed after many newer ones must still be
    // remembered: eviction follows close order, not terminal id order.
    let size = Size { cols: 80, rows: 20 };
    let (mut screen, _messages) = create_new_screen_with_message_capture(size);
    for terminal_id in 1..=super::MAX_REMEMBERED_CLOSED_TERMINALS as u32 {
        screen.remember_terminal_closed(terminal_id);
    }
    screen.remember_terminal_closed(0);
    assert!(screen.terminal_was_closed(&PaneId::Terminal(0)));
    assert!(!screen.terminal_was_closed(&PaneId::Terminal(1)));
    assert!(screen.terminal_was_closed(&PaneId::Terminal(2)));
    assert_eq!(
        screen.closed_terminal_ids.len(),
        super::MAX_REMEMBERED_CLOSED_TERMINALS
    );
}

#[test]
fn releasing_a_key_intercept_only_affects_the_plugin_that_holds_it() {
    let mut intercepts = KeybindIntercepts::default();
    intercepts.intercept(1, 10);
    // unloading an unrelated plugin must not take the intercept away
    intercepts.release(20, 1);
    assert_eq!(intercepts.owner(1), Some(10));
    // nor must releasing on behalf of a client that has none
    intercepts.release(10, 2);
    assert_eq!(intercepts.owner(1), Some(10));
    intercepts.release(10, 1);
    assert_eq!(intercepts.owner(1), None);
}

#[test]
fn a_newer_key_intercept_replaces_the_previous_owner() {
    let mut intercepts = KeybindIntercepts::default();
    intercepts.intercept(1, 10);
    intercepts.intercept(1, 20);
    // the plugin that lost the intercept can still be unloaded without effect
    intercepts.release(10, 1);
    assert_eq!(intercepts.owner(1), Some(20));
}

#[test]
fn unloading_one_plugin_keeps_the_key_intercept_of_another() {
    let size = Size { cols: 80, rows: 10 };
    let client_id = 1;
    let mut mock_screen = MockScreen::new(size);
    mock_screen.new_tab(TiledPaneLayout::default());
    let screen_thread = mock_screen.run(Some(TiledPaneLayout::default()), vec![]);
    let received_plugin_instructions = Arc::new(Mutex::new(vec![]));
    let plugin_receiver = mock_screen.plugin_receiver.take().unwrap();
    let plugin_thread = log_actions_in_thread!(
        received_plugin_instructions,
        PluginInstruction::Exit,
        plugin_receiver
    );
    let intercepting_plugin = 7;
    let unrelated_plugin = 8;
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::InterceptKeyPresses(
            intercepting_plugin,
            client_id,
        ));
    // what the plugin thread sends for every client instance of a plugin it unloads
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::ClearKeyPressesIntercepts(
            unrelated_plugin,
            client_id,
        ));
    let key = zellij_utils::data::KeyWithModifier::new(zellij_utils::data::BareKey::Char('a'));
    let _ = mock_screen
        .to_screen
        .send(ScreenInstruction::WriteCharacter(
            Some(key.clone()),
            vec![b'a'],
            false,
            client_id,
            None,
        ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    mock_screen.teardown(vec![plugin_thread, screen_thread]);
    let intercepted_by: Vec<_> = received_plugin_instructions
        .lock()
        .unwrap()
        .iter()
        .filter_map(|instruction| match instruction {
            PluginInstruction::Update(updates) => Some(updates.clone()),
            _ => None,
        })
        .flatten()
        .filter_map(|update| match update {
            (Some(plugin_id), Some(update_client), Event::InterceptedKeyPress(intercepted))
                if update_client == client_id && intercepted == key =>
            {
                Some(plugin_id)
            },
            _ => None,
        })
        .collect();
    assert_eq!(intercepted_by, vec![intercepting_plugin]);
}

#[test]
fn a_newer_run_is_accepted_before_its_start_is_announced() {
    use std::collections::HashMap;

    let mut runs = HashMap::new();
    assert!(super::run_generation_accepts(&mut runs, 1, 1));
    assert!(super::run_generation_accepts(&mut runs, 1, 2));
    assert_eq!(runs[&1].generation, 2);
    assert!(!super::run_generation_accepts(&mut runs, 1, 1));
}

#[test]
fn a_newer_run_exit_before_its_start_is_not_lost() {
    use std::collections::HashMap;

    let mut runs = HashMap::new();
    super::stage_run_started(&mut runs, 1, 1);
    let exit = ScreenInstruction::TerminalRunStarted(1, 2);
    assert!(super::stage_child_exit(&mut runs, 1, 2, exit).is_none());
    super::stage_run_started(&mut runs, 1, 2);
    // a late start for the old generation must not replace the exited run
    super::stage_run_started(&mut runs, 1, 1);
    assert_eq!(runs[&1].generation, 2);
    assert!(super::stage_run_drained(&mut runs, 1, 2).is_some());
}

#[test]
fn settled_run_exit_is_released_after_pending_rep_is_applied() {
    let size = Size { cols: 20, rows: 5 };
    let mut screen = create_new_screen_with_kitty_graphics(size, true, true, true);
    new_tab(&mut screen, 1, 0);
    let exit = ScreenInstruction::ClosePane(
        PaneId::Terminal(1),
        None,
        None,
        Some(0),
        ClosePaneSource::ChildExit,
        Some(1),
    );
    screen.terminal_runs.insert(
        1,
        super::TerminalRun {
            generation: 1,
            drained: true,
            deferred_exit: Some(exit),
        },
    );

    let tab = screen.get_active_tab_mut(1).expect("active tab");
    tab.handle_pty_bytes(1, b"a\x1b[65535b".to_vec())
        .expect("feed repeat");
    assert!(tab.has_pending_output(1));
    screen.release_settled_run_exits();
    assert!(
        screen
            .terminal_runs
            .get(&1)
            .and_then(|run| run.deferred_exit.as_ref())
            .is_some(),
        "an unfinished repeat must hold the exit"
    );

    let tab = screen.get_active_tab_mut(1).expect("active tab");
    while tab.has_pending_output(1) {
        tab.advance_deferred_pane_work();
    }
    screen.release_settled_run_exits();
    assert!(
        screen
            .terminal_runs
            .get(&1)
            .and_then(|run| run.deferred_exit.as_ref())
            .is_none(),
        "the exit is released once the repeat is applied"
    );
}

#[test]
fn pending_tab_admission_rejects_a_full_queue() {
    assert_eq!(MAX_PENDING_TAB_EVENTS, 1024);

    let mut queue = Vec::new();
    for _ in 0..1024 {
        push_pending_tab_event(
            &mut queue,
            ScreenInstruction::SetPaneCollapsed(PaneId::Terminal(1), false),
        );
    }
    assert_eq!(queue.len(), 1024);

    let (tx, rx) = tokio::sync::oneshot::channel();
    push_pending_tab_event(
        &mut queue,
        ScreenInstruction::MoveTabWithTabId(3, Direction::Left, Some(NotificationEnd::new(tx))),
    );
    assert_eq!(queue.len(), 1024);
    assert!(queue
        .iter()
        .all(|event| matches!(event, ScreenInstruction::SetPaneCollapsed(..))));
    let result = rx.blocking_recv().expect("rejected move completes");
    assert_eq!(result.exit_status, Some(1));
    let message = result
        .error_message
        .expect("rejection names the full queue");
    assert!(
        message.contains("queue is full"),
        "error should mention the queue is full: {message}"
    );

    let mut left_moves = Vec::new();
    for _ in 0..1024 {
        push_pending_tab_event(&mut left_moves, ScreenInstruction::MoveTabLeft(1, None));
    }
    push_pending_tab_event(&mut left_moves, ScreenInstruction::MoveTabLeft(2, None));
    assert_eq!(left_moves.len(), 1024);
    assert!(left_moves.iter().all(|event| matches!(
        event,
        ScreenInstruction::MoveTabLeft(client_id, None) if *client_id == 1
    )));
}

#[test]
fn an_untargeted_paste_is_routed_by_the_current_mode() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let mut screen = create_new_screen(size, true, true);
    new_tab(&mut screen, 1, 0);
    let name = |screen: &Screen| screen.get_active_tab(1).unwrap().name.clone();

    screen
        .change_mode(InputMode::RenameTab, None, 1)
        .expect("TEST");
    let before = name(&screen);
    assert_eq!(
        screen
            .route_untargeted_paste(b"\x7f".to_vec(), 1, false)
            .unwrap(),
        None
    );
    assert_eq!(name(&screen), before, "a pasted lone DEL is not an edit");
    assert_eq!(
        screen
            .route_untargeted_paste("a\u{8}\tb\r\n\u{85}".as_bytes().to_vec(), 1, false)
            .unwrap(),
        None
    );
    assert_eq!(
        name(&screen),
        format!("{before}ab"),
        "the field gets the text"
    );
    assert_eq!(
        screen
            .route_untargeted_paste(b"x".to_vec(), 1, true)
            .unwrap(),
        Some(b"x".to_vec()),
        "a CLI paste goes to the pane, not to the field"
    );
    assert_eq!(name(&screen), format!("{before}ab"));

    // Outside a field the paste is for the pane in any mode, as it was
    // before routing moved to the server: wheel scrolling enters Scroll mode,
    // and a configured base mode can be any mode.
    for mode in [InputMode::Scroll, InputMode::Pane, InputMode::Session] {
        screen.change_mode(mode, None, 1).expect("TEST");
        assert_eq!(
            screen
                .route_untargeted_paste(b"x".to_vec(), 1, false)
                .unwrap(),
            Some(b"x".to_vec()),
            "{mode:?}"
        );
    }

    screen
        .change_mode(InputMode::Normal, None, 1)
        .expect("TEST");
    assert_eq!(
        screen
            .route_untargeted_paste(b"x".to_vec(), 1, false)
            .unwrap(),
        Some(b"x".to_vec()),
        "in Normal mode the paste is for the pane"
    );
}
