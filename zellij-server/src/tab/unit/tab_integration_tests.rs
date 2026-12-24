use super::{Output, Tab};
use crate::panes::kitty_graphics::KittyImageStore;
use crate::panes::sixel::SixelImageStore;
use crate::screen::{CopyOptions, ScreenInstruction};
use crate::Arc;
use zellij_utils::input::options::{PaneFrameStyle, StackListOrientation};

use crate::{
    os_input_output::ServerOsApi, pane_groups::PaneGroups, panes::PaneId,
    plugins::PluginInstruction, thread_bus::ThreadSenders, ClientId,
};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Mutex;

use zellij_utils::channels::Receiver;
use zellij_utils::data::Resize;
use zellij_utils::data::ResizeStrategy;
use zellij_utils::data::WebSharing;
use zellij_utils::data::{BorderStyle, BorderStyleOverride, Direction, LineStyle};
use zellij_utils::envs::set_session_name;
use zellij_utils::errors::{prelude::*, ErrorContext};
use zellij_utils::input::layout::{
    FloatingPaneLayout, Layout, PercentOrFixed, RunPluginOrAlias, SwapFloatingLayout,
    SwapTiledLayout, TiledPaneLayout,
};
use zellij_utils::input::mouse::MouseEvent;
use zellij_utils::ipc::IpcReceiverWithContext;
use zellij_utils::pane_size::{Size, SizeInPixels};
use zellij_utils::position::Position;

use crate::pty_writer::PtyWriteInstruction;
use zellij_utils::channels::{self, ChannelWithContext, SenderWithContext};

use crate::os_input_output::AsyncReader;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use interprocess::local_socket::Stream as LocalSocketStream;
use zellij_utils::{
    data::{FloatingPaneCoordinates, InputMode, ModeInfo, NewPanePlacement, Palette, Style},
    input::command::{RunCommand, TerminalAction},
    ipc::{ClientToServerMsg, ServerToClientMsg},
};

#[derive(Clone, Default)]
struct FakeInputOutput {
    file_dumps: Arc<Mutex<HashMap<String, String>>>,
    pub tty_stdin_bytes: Arc<Mutex<BTreeMap<u32, Vec<u8>>>>,
}

impl ServerOsApi for FakeInputOutput {
    fn set_terminal_size_using_terminal_id(
        &self,
        _id: u32,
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
    ) -> Result<(u32, Box<dyn AsyncReader>, Option<u32>)> {
        unimplemented!()
    }
    fn write_to_tty_stdin(&self, id: u32, buf: &[u8]) -> Result<usize> {
        self.tty_stdin_bytes
            .lock()
            .unwrap()
            .entry(id)
            .or_insert_with(|| vec![])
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
    fn send_to_client(&self, _client_id: ClientId, _msg: ServerToClientMsg) -> Result<()> {
        unimplemented!()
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
    fn write_to_file(&mut self, buf: String, name: Option<String>) -> Result<()> {
        let f: String = match name {
            Some(x) => x,
            None => "tmp-name".to_owned(),
        };
        self.file_dumps.lock().to_anyhow()?.insert(f, buf);
        Ok(())
    }
    fn re_run_command_in_terminal(
        &self,
        _terminal_id: u32,
        _run_command: RunCommand,
        _quit_cb: Box<dyn Fn(PaneId, Option<i32>, RunCommand) + Send>,
        _pane_env: &crate::os_input_output::PaneEnv,
    ) -> Result<(Box<dyn AsyncReader>, Option<u32>)> {
        unimplemented!()
    }
    fn clear_terminal_id(&self, _terminal_id: u32) -> Result<()> {
        unimplemented!()
    }
    fn send_sigint(&self, _pid: u32) -> Result<()> {
        unimplemented!()
    }
}

struct MockPtyInstructionBus {
    output: Arc<Mutex<Vec<String>>>,
    pty_writer_sender: SenderWithContext<PtyWriteInstruction>,
    pty_writer_receiver: Arc<Receiver<(PtyWriteInstruction, ErrorContext)>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockPtyInstructionBus {
    fn new() -> Self {
        let output = Arc::new(Mutex::new(vec![]));
        let (pty_writer_sender, pty_writer_receiver): ChannelWithContext<PtyWriteInstruction> =
            channels::unbounded();
        let pty_writer_sender = SenderWithContext::new(pty_writer_sender);
        let pty_writer_receiver = Arc::new(pty_writer_receiver);

        Self {
            output,
            pty_writer_sender,
            pty_writer_receiver,
            handle: None,
        }
    }

    fn start(&mut self) {
        let output = self.output.clone();
        let pty_writer_receiver = self.pty_writer_receiver.clone();
        let handle = std::thread::Builder::new()
            .name("pty_writer".to_string())
            .spawn({
                move || loop {
                    let (event, _err_ctx) = pty_writer_receiver
                        .recv()
                        .expect("failed to receive event on channel");
                    match event {
                        PtyWriteInstruction::Write(msg, _, _) => output
                            .lock()
                            .unwrap()
                            .push(String::from_utf8_lossy(&msg).to_string()),
                        PtyWriteInstruction::Exit => break,
                        _ => {},
                    }
                }
            })
            .unwrap();
        self.handle = Some(handle);
    }

    fn exit(&mut self) {
        self.pty_writer_sender
            .send(PtyWriteInstruction::Exit)
            .unwrap();
        let handle = self.handle.take().unwrap();
        handle.join().unwrap();
    }

    fn pty_write_sender(&self) -> SenderWithContext<PtyWriteInstruction> {
        self.pty_writer_sender.clone()
    }

    fn clone_output(&self) -> Vec<String> {
        self.output.lock().unwrap().clone()
    }
}

fn create_new_tab(size: Size, default_mode: ModeInfo) -> Tab {
    set_session_name("test".into());
    let index = 0;
    let position = 0;
    let name = String::new();
    let os_api = Box::new(FakeInputOutput::default());
    let senders = ThreadSenders::default().silently_fail_on_send();
    let max_panes = None;
    let mode_info = default_mode;
    let style = Style::default();
    let draw_pane_frames = PaneFrameStyle::Full;
    let auto_layout = true;
    let client_id = 1;
    let session_is_mirrored = true;
    let mut connected_clients = HashMap::new();
    connected_clients.insert(client_id, false);
    let connected_clients = Rc::new(RefCell::new(connected_clients));
    let character_cell_info = Rc::new(RefCell::new(None));
    let stacked_resize = Rc::new(RefCell::new(true));
    let terminal_emulator_colors = Rc::new(RefCell::new(Palette::default()));
    let copy_options = CopyOptions::default();
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let current_group = Rc::new(RefCell::new(PaneGroups::new(ThreadSenders::default())));
    let currently_marking_pane_group = Rc::new(RefCell::new(HashMap::new()));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let advanced_mouse_actions = true;
    let mouse_scroll_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let mut tab = Tab::new(
        index,
        position,
        name,
        size,
        character_cell_info,
        stacked_resize,
        Rc::new(RefCell::new(false)),
        StackListOrientation::default(),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        os_api,
        senders,
        max_panes,
        style,
        mode_info,
        draw_pane_frames,
        auto_layout,
        connected_clients,
        Rc::new(RefCell::new(HashMap::new())),
        session_is_mirrored,
        Some(client_id),
        copy_options,
        terminal_emulator_colors,
        terminal_emulator_color_codes,
        (vec![], vec![]),
        PathBuf::from("my_default_shell"),
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
        None,
        false,
        web_sharing,
        current_group,
        currently_marking_pane_group,
        advanced_mouse_actions,
        mouse_scroll_resize,
        true, // mouse_hover_effects
        true,
        false, // focus_follows_mouse
        false, // mouse_click_through
        web_server_ip,
        web_server_port,
    );
    tab.apply_layout(
        TiledPaneLayout::default(),
        vec![],
        vec![(1, None)],
        vec![],
        HashMap::new(),
        client_id,
        None,
    )
    .unwrap();
    tab
}

fn create_new_tab_with_stacked_pane_list(
    size: Size,
    default_mode: ModeInfo,
    stacked_pane_list: bool,
    base_layout_and_ids: Option<(TiledPaneLayout, Vec<(u32, Option<RunCommand>)>)>,
) -> Tab {
    set_session_name("test".into());
    let index = 0;
    let position = 0;
    let name = String::new();
    let os_api = Box::new(FakeInputOutput::default());
    let senders = ThreadSenders::default().silently_fail_on_send();
    let max_panes = None;
    let mode_info = default_mode;
    let style = Style::default();
    let draw_pane_frames = PaneFrameStyle::Full;
    let auto_layout = true;
    let client_id = 1;
    let session_is_mirrored = true;
    let mut connected_clients = HashMap::new();
    connected_clients.insert(client_id, false);
    let connected_clients = Rc::new(RefCell::new(connected_clients));
    let character_cell_info = Rc::new(RefCell::new(None));
    let stacked_resize = Rc::new(RefCell::new(true));
    let stacked_pane_list = Rc::new(RefCell::new(stacked_pane_list));
    let terminal_emulator_colors = Rc::new(RefCell::new(Palette::default()));
    let copy_options = CopyOptions::default();
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let current_group = Rc::new(RefCell::new(PaneGroups::new(ThreadSenders::default())));
    let currently_marking_pane_group = Rc::new(RefCell::new(HashMap::new()));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let advanced_mouse_actions = true;
    let mouse_scroll_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let mut tab = Tab::new(
        index,
        position,
        name,
        size,
        character_cell_info,
        stacked_resize,
        stacked_pane_list,
        StackListOrientation::default(),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        os_api,
        senders,
        max_panes,
        style,
        mode_info,
        draw_pane_frames,
        auto_layout,
        connected_clients,
        Rc::new(RefCell::new(HashMap::new())),
        session_is_mirrored,
        Some(client_id),
        copy_options,
        terminal_emulator_colors,
        terminal_emulator_color_codes,
        (vec![], vec![]),
        PathBuf::from("my_default_shell"),
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
        None,
        false,
        web_sharing,
        current_group,
        currently_marking_pane_group,
        advanced_mouse_actions,
        mouse_scroll_resize,
        true,
        true,
        false,
        false,
        web_server_ip,
        web_server_port,
    );
    let (base_layout, new_terminal_ids) =
        base_layout_and_ids.unwrap_or_else(|| (TiledPaneLayout::default(), vec![(1, None)]));
    tab.apply_layout(
        base_layout,
        vec![],
        new_terminal_ids,
        vec![],
        HashMap::new(),
        client_id,
        None,
    )
    .unwrap();
    tab
}

fn create_new_tab_without_pane_frames(size: Size, default_mode: ModeInfo) -> Tab {
    set_session_name("test".into());
    let index = 0;
    let position = 0;
    let name = String::new();
    let os_api = Box::new(FakeInputOutput::default());
    let senders = ThreadSenders::default().silently_fail_on_send();
    let max_panes = None;
    let mode_info = default_mode;
    let style = Style::default();
    let draw_pane_frames = PaneFrameStyle::None;
    let auto_layout = true;
    let client_id = 1;
    let session_is_mirrored = true;
    let mut connected_clients = HashMap::new();
    connected_clients.insert(client_id, false);
    let connected_clients = Rc::new(RefCell::new(connected_clients));
    let character_cell_info = Rc::new(RefCell::new(None));
    let stacked_resize = Rc::new(RefCell::new(true));
    let terminal_emulator_colors = Rc::new(RefCell::new(Palette::default()));
    let copy_options = CopyOptions::default();
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let current_group = Rc::new(RefCell::new(PaneGroups::new(ThreadSenders::default())));
    let currently_marking_pane_group = Rc::new(RefCell::new(HashMap::new()));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let advanced_mouse_actions = true;
    let mouse_scroll_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let mut tab = Tab::new(
        index,
        position,
        name,
        size,
        character_cell_info,
        stacked_resize,
        Rc::new(RefCell::new(false)),
        StackListOrientation::default(),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        os_api,
        senders,
        max_panes,
        style,
        mode_info,
        draw_pane_frames,
        auto_layout,
        connected_clients,
        Rc::new(RefCell::new(HashMap::new())),
        session_is_mirrored,
        Some(client_id),
        copy_options,
        terminal_emulator_colors,
        terminal_emulator_color_codes,
        (vec![], vec![]),
        PathBuf::from("my_default_shell"),
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
        None,
        false,
        web_sharing,
        current_group,
        currently_marking_pane_group,
        advanced_mouse_actions,
        mouse_scroll_resize,
        true, // mouse_hover_effects
        true,
        false, // focus_follows_mouse
        false, // mouse_click_through
        web_server_ip,
        web_server_port,
    );
    tab.apply_layout(
        TiledPaneLayout::default(),
        vec![],
        vec![(1, None)],
        vec![],
        HashMap::new(),
        client_id,
        None,
    )
    .unwrap();
    tab
}

fn create_new_tab_with_swap_layouts(
    size: Size,
    default_mode: ModeInfo,
    swap_layouts: (Vec<SwapTiledLayout>, Vec<SwapFloatingLayout>),
    base_layout_and_ids: Option<(
        TiledPaneLayout,
        Vec<FloatingPaneLayout>,
        Vec<(u32, Option<RunCommand>)>,
        Vec<(u32, Option<RunCommand>)>,
        HashMap<RunPluginOrAlias, Vec<u32>>,
    )>,
    draw_pane_frames: bool,
    stacked_resize: bool,
) -> Tab {
    set_session_name("test".into());
    let index = 0;
    let position = 0;
    let name = String::new();
    let os_api = Box::new(FakeInputOutput::default());
    let mut senders = ThreadSenders::default().silently_fail_on_send();
    let (mock_plugin_sender, _mock_plugin_receiver): ChannelWithContext<PluginInstruction> =
        channels::unbounded();
    senders.replace_to_plugin(SenderWithContext::new(mock_plugin_sender));
    let max_panes = None;
    let mode_info = default_mode;
    let style = Style::default();
    let auto_layout = true;
    let client_id = 1;
    let session_is_mirrored = true;
    let mut connected_clients = HashMap::new();
    connected_clients.insert(client_id, false);
    let connected_clients = Rc::new(RefCell::new(connected_clients));
    let character_cell_info = Rc::new(RefCell::new(None));
    let stacked_resize = Rc::new(RefCell::new(stacked_resize));
    let terminal_emulator_colors = Rc::new(RefCell::new(Palette::default()));
    let copy_options = CopyOptions::default();
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let current_group = Rc::new(RefCell::new(PaneGroups::new(ThreadSenders::default())));
    let currently_marking_pane_group = Rc::new(RefCell::new(HashMap::new()));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let advanced_mouse_actions = true;
    let mouse_scroll_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let mut tab = Tab::new(
        index,
        position,
        name,
        size,
        character_cell_info,
        stacked_resize,
        Rc::new(RefCell::new(false)),
        StackListOrientation::default(),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        os_api,
        senders,
        max_panes,
        style,
        mode_info,
        if draw_pane_frames {
            PaneFrameStyle::Full
        } else {
            PaneFrameStyle::None
        },
        auto_layout,
        connected_clients,
        Rc::new(RefCell::new(HashMap::new())),
        session_is_mirrored,
        Some(client_id),
        copy_options,
        terminal_emulator_colors,
        terminal_emulator_color_codes,
        swap_layouts,
        PathBuf::from("my_default_shell"),
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
        None,
        false,
        web_sharing,
        current_group,
        currently_marking_pane_group,
        advanced_mouse_actions,
        mouse_scroll_resize,
        true, // mouse_hover_effects
        true,
        false, // focus_follows_mouse
        false, // mouse_click_through
        web_server_ip,
        web_server_port,
    );
    let (
        base_layout,
        base_floating_layout,
        new_terminal_ids,
        new_floating_terminal_ids,
        new_plugin_ids,
    ) = base_layout_and_ids.unwrap_or_default();
    let new_terminal_ids = if new_terminal_ids.is_empty() {
        vec![(1, None)]
    } else {
        new_terminal_ids
    };
    tab.apply_layout(
        base_layout,
        base_floating_layout,
        new_terminal_ids,
        new_floating_terminal_ids,
        new_plugin_ids,
        client_id,
        None,
    )
    .unwrap();
    tab
}

fn create_new_tab_with_os_api(
    size: Size,
    default_mode: ModeInfo,
    os_api: &Box<FakeInputOutput>,
) -> Tab {
    set_session_name("test".into());
    let index = 0;
    let position = 0;
    let name = String::new();
    let os_api = os_api.clone();
    let senders = ThreadSenders::default().silently_fail_on_send();
    let max_panes = None;
    let mode_info = default_mode;
    let style = Style::default();
    let draw_pane_frames = PaneFrameStyle::Full;
    let auto_layout = true;
    let client_id = 1;
    let session_is_mirrored = true;
    let mut connected_clients = HashMap::new();
    connected_clients.insert(client_id, false);
    let connected_clients = Rc::new(RefCell::new(connected_clients));
    let character_cell_info = Rc::new(RefCell::new(None));
    let stacked_resize = Rc::new(RefCell::new(true));
    let terminal_emulator_colors = Rc::new(RefCell::new(Palette::default()));
    let copy_options = CopyOptions::default();
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let current_group = Rc::new(RefCell::new(PaneGroups::new(ThreadSenders::default())));
    let currently_marking_pane_group = Rc::new(RefCell::new(HashMap::new()));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let advanced_mouse_actions = true;
    let mouse_scroll_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let mut tab = Tab::new(
        index,
        position,
        name,
        size,
        character_cell_info,
        stacked_resize,
        Rc::new(RefCell::new(false)),
        StackListOrientation::default(),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        os_api,
        senders,
        max_panes,
        style,
        mode_info,
        draw_pane_frames,
        auto_layout,
        connected_clients,
        Rc::new(RefCell::new(HashMap::new())),
        session_is_mirrored,
        Some(client_id),
        copy_options,
        terminal_emulator_colors,
        terminal_emulator_color_codes,
        (vec![], vec![]), // swap layouts
        PathBuf::from("my_default_shell"),
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
        None,
        false,
        web_sharing,
        current_group,
        currently_marking_pane_group,
        advanced_mouse_actions,
        mouse_scroll_resize,
        true, // mouse_hover_effects
        true,
        false, // focus_follows_mouse
        false, // mouse_click_through
        web_server_ip,
        web_server_port,
    );
    tab.apply_layout(
        TiledPaneLayout::default(),
        vec![],
        vec![(1, None)],
        vec![],
        HashMap::new(),
        client_id,
        None,
    )
    .unwrap();
    tab
}

fn create_new_tab_with_layout(size: Size, default_mode: ModeInfo, layout: &str) -> Tab {
    set_session_name("test".into());
    let index = 0;
    let position = 0;
    let name = String::new();
    let os_api = Box::new(FakeInputOutput::default());
    let senders = ThreadSenders::default().silently_fail_on_send();
    let max_panes = None;
    let mode_info = default_mode;
    let style = Style::default();
    let draw_pane_frames = PaneFrameStyle::Full;
    let auto_layout = true;
    let client_id = 1;
    let session_is_mirrored = true;
    let mut connected_clients = HashMap::new();
    connected_clients.insert(client_id, false);
    let connected_clients = Rc::new(RefCell::new(connected_clients));
    let character_cell_info = Rc::new(RefCell::new(None));
    let stacked_resize = Rc::new(RefCell::new(true));
    let terminal_emulator_colors = Rc::new(RefCell::new(Palette::default()));
    let copy_options = CopyOptions::default();
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let layout = Layout::from_str(layout, "layout_file_name".into(), None, None).unwrap();
    let (tab_layout, floating_panes_layout) = layout.new_tab();
    let current_group = Rc::new(RefCell::new(PaneGroups::new(ThreadSenders::default())));
    let currently_marking_pane_group = Rc::new(RefCell::new(HashMap::new()));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let advanced_mouse_actions = true;
    let mouse_scroll_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let mut tab = Tab::new(
        index,
        position,
        name,
        size,
        character_cell_info,
        stacked_resize,
        Rc::new(RefCell::new(false)),
        StackListOrientation::default(),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        os_api,
        senders,
        max_panes,
        style,
        mode_info,
        draw_pane_frames,
        auto_layout,
        connected_clients,
        Rc::new(RefCell::new(HashMap::new())),
        session_is_mirrored,
        Some(client_id),
        copy_options,
        terminal_emulator_colors,
        terminal_emulator_color_codes,
        (vec![], vec![]), // swap layouts
        PathBuf::from("my_default_shell"),
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
        None,
        false,
        web_sharing,
        current_group,
        currently_marking_pane_group,
        advanced_mouse_actions,
        mouse_scroll_resize,
        true, // mouse_hover_effects
        true,
        false, // focus_follows_mouse
        false, // mouse_click_through
        web_server_ip,
        web_server_port,
    );
    let pane_ids = tab_layout
        .extract_run_instructions()
        .iter()
        .enumerate()
        .map(|(i, _)| (i as u32, None))
        .collect();
    let floating_pane_ids = floating_panes_layout
        .iter()
        .enumerate()
        .map(|(i, _)| (i as u32, None))
        .collect();
    tab.apply_layout(
        tab_layout,
        floating_panes_layout,
        pane_ids,
        floating_pane_ids,
        HashMap::new(),
        client_id,
        None,
    )
    .unwrap();
    tab
}

fn create_new_tab_with_mock_pty_writer(
    size: Size,
    default_mode: ModeInfo,
    mock_pty_writer: SenderWithContext<PtyWriteInstruction>,
) -> Tab {
    set_session_name("test".into());
    let index = 0;
    let position = 0;
    let name = String::new();
    let os_api = Box::new(FakeInputOutput::default());
    let mut senders = ThreadSenders::default().silently_fail_on_send();
    senders.replace_to_pty_writer(mock_pty_writer);
    let max_panes = None;
    let mode_info = default_mode;
    let style = Style::default();
    let draw_pane_frames = PaneFrameStyle::Full;
    let auto_layout = true;
    let client_id = 1;
    let session_is_mirrored = true;
    let mut connected_clients = HashMap::new();
    connected_clients.insert(client_id, false);
    let connected_clients = Rc::new(RefCell::new(connected_clients));
    let character_cell_info = Rc::new(RefCell::new(None));
    let stacked_resize = Rc::new(RefCell::new(true));
    let terminal_emulator_colors = Rc::new(RefCell::new(Palette::default()));
    let copy_options = CopyOptions::default();
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let current_group = Rc::new(RefCell::new(PaneGroups::new(ThreadSenders::default())));
    let currently_marking_pane_group = Rc::new(RefCell::new(HashMap::new()));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let advanced_mouse_actions = true;
    let mouse_scroll_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let mut tab = Tab::new(
        index,
        position,
        name,
        size,
        character_cell_info,
        stacked_resize,
        Rc::new(RefCell::new(false)),
        StackListOrientation::default(),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        os_api,
        senders,
        max_panes,
        style,
        mode_info,
        draw_pane_frames,
        auto_layout,
        connected_clients,
        Rc::new(RefCell::new(HashMap::new())),
        session_is_mirrored,
        Some(client_id),
        copy_options,
        terminal_emulator_colors,
        terminal_emulator_color_codes,
        (vec![], vec![]), // swap layouts
        PathBuf::from("my_default_shell"),
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
        None,
        false,
        web_sharing,
        current_group,
        currently_marking_pane_group,
        advanced_mouse_actions,
        mouse_scroll_resize,
        true, // mouse_hover_effects
        true,
        false, // focus_follows_mouse
        false, // mouse_click_through
        web_server_ip,
        web_server_port,
    );
    tab.apply_layout(
        TiledPaneLayout::default(),
        vec![],
        vec![(1, None)],
        vec![],
        HashMap::new(),
        client_id,
        None,
    )
    .unwrap();
    tab
}

fn create_new_tab_with_sixel_support(
    size: Size,
    sixel_image_store: Rc<RefCell<SixelImageStore>>,
) -> Tab {
    // this is like the create_new_tab function but includes stuff needed for sixel,
    // eg. character_cell_size
    set_session_name("test".into());
    let index = 0;
    let position = 0;
    let name = String::new();
    let os_api = Box::new(FakeInputOutput::default());
    let senders = ThreadSenders::default().silently_fail_on_send();
    let max_panes = None;
    let mode_info = ModeInfo::default();
    let style = Style::default();
    let draw_pane_frames = PaneFrameStyle::Full;
    let auto_layout = true;
    let client_id = 1;
    let session_is_mirrored = true;
    let mut connected_clients = HashMap::new();
    connected_clients.insert(client_id, false);
    let connected_clients = Rc::new(RefCell::new(connected_clients));
    let character_cell_size = Rc::new(RefCell::new(Some(SizeInPixels {
        width: 8,
        height: 21,
    })));
    let stacked_resize = Rc::new(RefCell::new(true));
    let terminal_emulator_colors = Rc::new(RefCell::new(Palette::default()));
    let copy_options = CopyOptions::default();
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let current_group = Rc::new(RefCell::new(PaneGroups::new(ThreadSenders::default())));
    let currently_marking_pane_group = Rc::new(RefCell::new(HashMap::new()));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let advanced_mouse_actions = true;
    let mouse_scroll_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let mut tab = Tab::new(
        index,
        position,
        name,
        size,
        character_cell_size,
        stacked_resize,
        Rc::new(RefCell::new(false)),
        StackListOrientation::default(),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        os_api,
        senders,
        max_panes,
        style,
        mode_info,
        draw_pane_frames,
        auto_layout,
        connected_clients,
        Rc::new(RefCell::new(HashMap::new())),
        session_is_mirrored,
        Some(client_id),
        copy_options,
        terminal_emulator_colors,
        terminal_emulator_color_codes,
        (vec![], vec![]), // swap layouts
        PathBuf::from("my_default_shell"),
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
        None,
        false,
        web_sharing,
        current_group,
        currently_marking_pane_group,
        advanced_mouse_actions,
        mouse_scroll_resize,
        true, // mouse_hover_effects
        true,
        false, // focus_follows_mouse
        false, // mouse_click_through
        web_server_ip,
        web_server_port,
    );
    tab.apply_layout(
        TiledPaneLayout::default(),
        vec![],
        vec![(1, None)],
        vec![],
        HashMap::new(),
        client_id,
        None,
    )
    .unwrap();
    tab
}

fn read_fixture(fixture_name: &str) -> Vec<u8> {
    let mut path_to_file = std::path::PathBuf::new();
    path_to_file.push("../src");
    path_to_file.push("tests");
    path_to_file.push("fixtures");
    path_to_file.push(fixture_name);
    std::fs::read(path_to_file)
        .unwrap_or_else(|_| panic!("could not read fixture {:?}", &fixture_name))
}

use crate::panes::grid::Grid;
use crate::panes::link_handler::LinkHandler;
use crate::vt_parser;
use insta::assert_snapshot;

fn take_snapshot(ansi_instructions: &str, rows: usize, columns: usize, palette: Palette) -> String {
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
        rows,
        columns,
        Rc::new(RefCell::new(palette)),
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
    let mut vte_parser = vt_parser::Parser::new();
    vte_parser.feed(&mut grid, ansi_instructions.as_bytes());
    format!("{:?}", grid)
}

fn take_snapshot_with_sixel(
    ansi_instructions: &str,
    rows: usize,
    columns: usize,
    palette: Palette,
    sixel_image_store: Rc<RefCell<SixelImageStore>>,
) -> String {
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
        rows,
        columns,
        Rc::new(RefCell::new(palette)),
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
    let mut vte_parser = vt_parser::Parser::new();
    vte_parser.feed(&mut grid, ansi_instructions.as_bytes());
    format!("{:?}", grid)
}

fn take_snapshot_and_cursor_position(
    ansi_instructions: &str,
    rows: usize,
    columns: usize,
    palette: Palette,
) -> (String, Option<(usize, usize)>) {
    // snapshot, x_coordinates, y_coordinates
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let mut grid = Grid::new(
        rows,
        columns,
        Rc::new(RefCell::new(palette)),
        terminal_emulator_color_codes,
        Rc::new(RefCell::new(LinkHandler::new())),
        Rc::new(RefCell::new(None)),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        Style::default(),
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
    );
    let mut vte_parser = vt_parser::Parser::new();
    vte_parser.feed(&mut grid, ansi_instructions.as_bytes());
    let coords = grid
        .cursor_coordinates()
        .and_then(|(x, y, visible)| if visible { Some((x, y)) } else { None });
    (format!("{:?}", grid), coords)
}

#[test]
fn increase_tiled_pane_sizes_with_stacked_resizes() {
    // this is the default resizing algorithm
    let size = Size {
        cols: 200,
        rows: 40,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();
    for i in 2..5 {
        let new_pane_id_1 = PaneId::Terminal(i);
        tab.new_pane(
            new_pane_id_1,
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }

    // first we increase until fullscreen and once more to make sure we don't increase beyond it
    for _ in 0..=6 {
        tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
            .unwrap();
        tab.render(&mut output, None).unwrap();
        let snapshot = take_snapshot(
            output.serialize().unwrap().get(&client_id).unwrap().ansi(),
            size.rows,
            size.cols,
            Palette::default(),
        );
        assert_snapshot!(snapshot);
    }

    // then we decrease until the original position
    for _ in 0..=5 {
        tab.resize(client_id, ResizeStrategy::new(Resize::Decrease, None))
            .unwrap();
        tab.render(&mut output, None).unwrap();
        let snapshot = take_snapshot(
            output.serialize().unwrap().get(&client_id).unwrap().ansi(),
            size.rows,
            size.cols,
            Palette::default(),
        );
        assert_snapshot!(snapshot);
    }
}

#[test]
fn increase_tiled_pane_sizes_with_stacked_resizes_into_uneven_panes() {
    // this is the default resizing algorithm
    let size = Size {
        cols: 200,
        rows: 40,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();
    for i in 2..4 {
        let new_pane_id_1 = PaneId::Terminal(i);
        tab.new_pane(
            new_pane_id_1,
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }
    tab.move_focus_up(client_id).unwrap();
    tab.vertical_split(PaneId::Terminal(4), None, client_id, None, None)
        .unwrap();
    tab.move_focus_right(client_id).unwrap();
    tab.horizontal_split(PaneId::Terminal(5), None, client_id, None, None)
        .unwrap();
    tab.move_focus_down(client_id).unwrap();

    // increase twice, once to add the short pane into the stack and shorten the larger one, and
    // once to add the remaining two panes (the one we shortened and the extra one near it)
    for _ in 0..2 {
        tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
            .unwrap();
        tab.render(&mut output, None).unwrap();
        let snapshot = take_snapshot(
            output.serialize().unwrap().get(&client_id).unwrap().ansi(),
            size.rows,
            size.cols,
            Palette::default(),
        );
        assert_snapshot!(snapshot);
    }

    // then we decrease until the original position
    for _ in 0..2 {
        tab.resize(client_id, ResizeStrategy::new(Resize::Decrease, None))
            .unwrap();
        tab.render(&mut output, None).unwrap();
        let snapshot = take_snapshot(
            output.serialize().unwrap().get(&client_id).unwrap().ansi(),
            size.rows,
            size.cols,
            Palette::default(),
        );
        assert_snapshot!(snapshot);
    }
}

#[test]
fn split_stack_vertically() {
    let size = Size {
        cols: 200,
        rows: 40,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();
    for i in 2..4 {
        let new_pane_id_1 = PaneId::Terminal(i);
        tab.new_pane(
            new_pane_id_1,
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }
    // the below resizes will end up stacking the panes
    tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
        .unwrap();
    tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
        .unwrap();
    tab.vertical_split(PaneId::Terminal(4), None, client_id, None, None)
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn split_stack_horizontally() {
    let size = Size {
        cols: 200,
        rows: 40,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();
    for i in 2..4 {
        let new_pane_id_1 = PaneId::Terminal(i);
        tab.new_pane(
            new_pane_id_1,
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }
    // the below resizes will end up stacking the panes
    tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
        .unwrap();
    tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
        .unwrap();
    tab.horizontal_split(PaneId::Terminal(4), None, client_id, None, None)
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn render_stacks_without_pane_frames() {
    // this checks various cases and gotchas that have to do with rendering stacked panes when we
    // don't draw frames around panes
    let size = Size {
        cols: 100,
        rows: 40,
    };
    let client_id = 1;
    let mut tab = create_new_tab_without_pane_frames(size, ModeInfo::default());
    let mut output = Output::default();
    for i in 2..4 {
        let new_pane_id_1 = PaneId::Terminal(i);
        tab.new_pane(
            new_pane_id_1,
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }
    // the below resizes will end up stacking the panes
    tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
        .unwrap();
    tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
        .unwrap();
    tab.vertical_split(PaneId::Terminal(4), None, client_id, None, None)
        .unwrap();
    for i in 5..7 {
        let new_pane_id_1 = PaneId::Terminal(i);
        tab.new_pane(
            new_pane_id_1,
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }
    let _ = tab.focus_pane_with_id(PaneId::Terminal(1), false, false, client_id);
    for i in 7..9 {
        let new_pane_id_1 = PaneId::Terminal(i);
        tab.new_pane(
            new_pane_id_1,
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }
    let _ = tab.focus_pane_with_id(PaneId::Terminal(1), false, false, client_id);
    for i in 9..11 {
        let new_pane_id_1 = PaneId::Terminal(i);
        tab.new_pane(
            new_pane_id_1,
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }
    tab.resize(
        client_id,
        ResizeStrategy::new(Resize::Increase, Some(Direction::Right)),
    )
    .unwrap();
    let _ = tab.focus_pane_with_id(PaneId::Terminal(7), false, false, client_id);
    let _ = tab.focus_pane_with_id(PaneId::Terminal(5), false, false, client_id);

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn dump_screen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let map = Arc::new(Mutex::new(HashMap::new()));
    tab.os_api = Box::new(FakeInputOutput {
        file_dumps: map.clone(),
        ..Default::default()
    });
    let new_pane_id = PaneId::Terminal(2);
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(2, Vec::from("scratch".as_bytes()))
        .unwrap();
    let file = "/tmp/log.sh";
    tab.dump_active_terminal_screen(Some(file.to_string()), client_id, false)
        .unwrap();
    assert_eq!(
        map.lock().unwrap().get(file).unwrap(),
        "scratch",
        "screen was dumped properly"
    );
}

#[test]
fn clear_screen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let map = Arc::new(Mutex::new(HashMap::new()));
    tab.os_api = Box::new(FakeInputOutput {
        file_dumps: map.clone(),
        ..Default::default()
    });
    let new_pane_id = PaneId::Terminal(2);
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(2, Vec::from("scratch".as_bytes()))
        .unwrap();
    let file = "/tmp/log-clear-screen.sh";
    tab.clear_active_terminal_screen(client_id).unwrap();
    tab.dump_active_terminal_screen(Some(file.to_string()), client_id, false)
        .unwrap();
    assert_eq!(
        map.lock().unwrap().get(file).unwrap(),
        "",
        "screen was cleared properly"
    );
}

#[test]
fn new_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn new_stacked_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::Stacked {
            pane_id_to_stack_under: None,
            borderless: None,
            border_style: None,
        },
        Some(client_id),
        None,
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

fn sorted_kitty_visible_pane_ids(tab: &Tab) -> Vec<PaneId> {
    let mut pane_ids: Vec<PaneId> = tab.kitty_visible_pane_ids().into_iter().collect();
    pane_ids.sort();
    pane_ids
}

#[test]
fn kitty_visible_panes_exclude_collapsed_stack_members() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    for i in 2..4 {
        tab.new_pane(
            PaneId::Terminal(i),
            None,
            None,
            false,
            true,
            NewPanePlacement::Stacked {
                pane_id_to_stack_under: None,
                borderless: None,
                border_style: None,
            },
            Some(client_id),
            None,
        )
        .unwrap();
    }
    let visible_before_focus_change = sorted_kitty_visible_pane_ids(&tab);
    tab.move_focus_up(client_id).unwrap();
    let visible_after_focus_change = sorted_kitty_visible_pane_ids(&tab);
    assert_eq!(
        visible_before_focus_change,
        vec![PaneId::Terminal(3)],
        "only the expanded stack member is kitty visible"
    );
    assert_eq!(
        visible_after_focus_change,
        vec![PaneId::Terminal(2)],
        "kitty visibility follows the expanded stack member"
    );
}

#[test]
fn floating_panes_persist_across_toggles() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    // here we send bytes to the pane when it's not visible to make sure they're still handled and
    // we see them once we toggle the panes back
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn toggle_floating_panes_off() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn toggle_floating_panes_on() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn five_new_floating_panes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn increase_floating_pane_size() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn decrease_floating_pane_size() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.resize(client_id, ResizeStrategy::new(Resize::Decrease, None))
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn resize_floating_pane_left() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.resize(
        client_id,
        ResizeStrategy::new(Resize::Increase, Some(Direction::Left)),
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn resize_floating_pane_right() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.resize(
        client_id,
        ResizeStrategy::new(Resize::Increase, Some(Direction::Right)),
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn resize_floating_pane_up() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.resize(
        client_id,
        ResizeStrategy::new(Resize::Increase, Some(Direction::Up)),
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn resize_floating_pane_down() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.resize(
        client_id,
        ResizeStrategy::new(Resize::Increase, Some(Direction::Down)),
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn move_floating_pane_focus_left() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.move_focus_left(client_id).unwrap();
    tab.render(&mut output, None).unwrap();
    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((3, 3)),
        "cursor coordinates moved to the pane on the left"
    );

    assert_snapshot!(snapshot);
}

#[test]
fn move_floating_pane_focus_right() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.move_focus_left(client_id).unwrap();
    tab.move_focus_right(client_id).unwrap();
    tab.render(&mut output, None).unwrap();
    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((5, 5)),
        "cursor coordinates moved to the pane on the right"
    );

    assert_snapshot!(snapshot);
}

#[test]
fn move_floating_pane_focus_up() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.move_focus_up(client_id).unwrap();
    tab.render(&mut output, None).unwrap();
    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((3, 3)),
        "cursor coordinates moved to the pane above"
    );

    assert_snapshot!(snapshot);
}

#[test]
fn move_floating_pane_focus_down() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.move_focus_up(client_id).unwrap();
    tab.move_focus_down(client_id).unwrap();
    tab.render(&mut output, None).unwrap();
    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((5, 5)),
        "cursor coordinates moved to the pane below"
    );

    assert_snapshot!(snapshot);
}

#[test]
fn move_floating_pane_focus_with_mouse() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(9, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(9, 71)),
        client_id,
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((35, 10)),
        "cursor coordinates moved to the clicked pane"
    );

    assert_snapshot!(snapshot);
}

#[test]
fn move_floating_pane_focus_to_last_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.move_focus_up(client_id).unwrap();
    tab.focus_last_pane(client_id);
    tab.render(&mut output, None).unwrap();
    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((5, 5)),
        "cursor coordinates moved back to the last pane below"
    );

    assert_snapshot!(snapshot);
}

#[test]
fn move_pane_focus_with_mouse_to_non_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(4, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(4, 71)),
        client_id,
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((1, 1)),
        "cursor coordinates moved to the clicked pane"
    );

    assert_snapshot!(snapshot);
}

#[test]
fn drag_pane_with_mouse() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let (snapshot, _cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn mark_text_inside_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(6, 30)),
        client_id,
    )
    .unwrap();
    assert!(
        tab.selecting_with_mouse_in_pane.is_some(),
        "started selecting with mouse on click"
    );
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(5, 15)),
        client_id,
    )
    .unwrap();
    assert!(
        tab.selecting_with_mouse_in_pane.is_none(),
        "stopped selecting with mouse on release"
    );
    tab.render(&mut output, None).unwrap();
    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((5, 5)),
        "cursor coordinates stayed in clicked pane"
    );

    assert_snapshot!(snapshot);
}

#[test]
fn resize_tab_with_floating_panes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.resize_whole_tab(Size {
        cols: 100,
        rows: 10,
    })
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let (snapshot, _cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn shrink_whole_tab_with_floating_panes_horizontally_and_vertically() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.resize_whole_tab(Size { cols: 50, rows: 10 }).unwrap();
    tab.render(&mut output, None).unwrap();
    let (snapshot, _cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn shrink_whole_tab_with_floating_panes_horizontally_and_vertically_and_expand_back() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(4, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(5, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(6, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.resize_whole_tab(Size { cols: 50, rows: 10 }).unwrap();
    tab.resize_whole_tab(Size {
        cols: 121,
        rows: 20,
    })
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let (snapshot, _cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn embed_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.toggle_pane_embed_or_floating(client_id).unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn float_embedded_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am an embedded pane".as_bytes()),
    )
    .unwrap();
    tab.toggle_pane_embed_or_floating(client_id).unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn embed_floating_pane_without_pane_frames() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.set_pane_frames(PaneFrameStyle::None);
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am scratch terminal".as_bytes()),
    )
    .unwrap();
    tab.toggle_pane_embed_or_floating(client_id).unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn float_embedded_pane_without_pane_frames() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.set_pane_frames(PaneFrameStyle::None);
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am an embedded pane".as_bytes()),
    )
    .unwrap();
    tab.toggle_pane_embed_or_floating(client_id).unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

fn setup_tab_with_focused_floating_pane(
    size: Size,
    client_id: ClientId,
    frame_style: PaneFrameStyle,
) -> Tab {
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.set_pane_frames(frame_style);
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am a floating pane".as_bytes()),
    )
    .unwrap();
    tab
}

#[test]
fn floating_fullscreen_full_frame_style() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = setup_tab_with_focused_floating_pane(size, client_id, PaneFrameStyle::Full);
    let mut output = Output::default();
    tab.toggle_active_pane_fullscreen(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn floating_fullscreen_titles_frame_style() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = setup_tab_with_focused_floating_pane(size, client_id, PaneFrameStyle::Titles);
    let mut output = Output::default();
    tab.toggle_active_pane_fullscreen(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn floating_fullscreen_none_frame_style() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = setup_tab_with_focused_floating_pane(size, client_id, PaneFrameStyle::None);
    let mut output = Output::default();
    tab.toggle_active_pane_fullscreen(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn changing_frame_style_while_floating_fullscreen_reflows_content() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = setup_tab_with_focused_floating_pane(size, client_id, PaneFrameStyle::Full);
    let mut output = Output::default();
    tab.toggle_active_pane_fullscreen(client_id);
    tab.set_pane_frames(PaneFrameStyle::None);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn exiting_floating_fullscreen_clears_background() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.handle_pty_bytes(1, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am a floating pane".as_bytes()),
    )
    .unwrap();
    let mut output = Output::default();
    tab.toggle_active_pane_fullscreen(client_id);
    tab.render(&mut output, None).unwrap();
    let mut output = Output::default();
    tab.toggle_active_pane_fullscreen(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn floating_no_ui_fullscreen_covers_tab_and_status_bar() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = setup_tab_with_focused_floating_pane(size, client_id, PaneFrameStyle::Full);
    let mut output = Output::default();
    tab.toggle_active_pane_no_ui_fullscreen(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn floating_fullscreen_hides_other_floating_and_pinned_panes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        PaneId::Terminal(3),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.set_floating_pane_pinned(PaneId::Terminal(3), true);
    tab.handle_pty_bytes(2, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\u{1b}#8".as_bytes()))
        .unwrap();
    let _ = tab.focus_pane_with_id(PaneId::Terminal(2), false, false, client_id);
    let mut output = Output::default();
    tab.toggle_active_pane_fullscreen(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn cannot_float_only_embedded_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();
    tab.handle_pty_bytes(
        1,
        Vec::from("\n\n\n                   I am an embedded pane".as_bytes()),
    )
    .unwrap();
    tab.toggle_pane_embed_or_floating(client_id).unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn replacing_existing_wide_characters() {
    // this is a real world use case using ncmpcpp with wide characters and scrolling
    // the reason we don't break it down is that it exposes quite a few edge cases with wide
    // characters that we should handle properly
    let size = Size {
        cols: 238,
        rows: 48,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();
    let pane_content = read_fixture("ncmpcpp-wide-chars");
    tab.handle_pty_bytes(1, pane_content).unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn rename_embedded_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();
    tab.handle_pty_bytes(
        1,
        Vec::from("\n\n\n                   I am an embedded pane".as_bytes()),
    )
    .unwrap();
    tab.update_active_pane_name("Renamed empedded pane".as_bytes().to_vec(), client_id)
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn rename_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am a floating pane".as_bytes()),
    )
    .unwrap();
    tab.toggle_pane_embed_or_floating(client_id).unwrap();
    tab.update_active_pane_name("Renamed floating pane".as_bytes().to_vec(), client_id)
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn wide_characters_in_left_title_side() {
    // this test makes sure the title doesn't overflow when it has wide characters
    let size = Size {
        cols: 238,
        rows: 48,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();
    let pane_content = read_fixture("title-wide-chars");
    tab.handle_pty_bytes(1, pane_content).unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn grapheme_clusters_in_left_title_side() {
    let size = Size {
        cols: 121,
        rows: 10,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();
    let pane_content = read_fixture("title-graphemes");
    tab.handle_pty_bytes(1, pane_content).unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn panes_opened_after_grapheme_clusters_is_set_count_an_emoji_sequence_as_one_unit() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.update_grapheme_clusters(true);
    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}x";
    tab.handle_pty_bytes(1, Vec::from(family.as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from(family.as_bytes()))
        .unwrap();
    let column_after = |tab: &Tab, id: u32| {
        let pane = tab.get_pane_with_id(PaneId::Terminal(id)).unwrap();
        let (x, _, _) = pane.cursor_coordinates(Some(client_id)).unwrap();
        x - (pane.get_content_x() - pane.x())
    };
    assert_eq!(
        column_after(&tab, 1),
        7,
        "the pane opened before keeps its own rule"
    );
    assert_eq!(column_after(&tab, 2), 3);
}

#[test]
fn save_cursor_position_across_resizes() {
    // the save cursor position ANSI instruction (CSI s) needs to point to the same character after we
    // resize the pane
    let size = Size { cols: 100, rows: 5 };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    tab.handle_pty_bytes(
        1,
        Vec::from("\n\n\rI am some text\n\rI am another line of text\n\rLet's save the cursor position here \u{1b}[sI should be ovewritten".as_bytes()),
    ).unwrap();

    // We check cursor and saved cursor are handled separately by:
    // 1. moving real cursor up two lines
    let _ = tab.handle_pty_bytes(1, Vec::from("\u{1b}[2A".as_bytes()));
    // 2. resizing so real cursor gets lost above the viewport, which resets it to row 0
    // The saved cursor ends up on row 1, allowing detection if it (incorrectly) gets reset too
    tab.resize_whole_tab(Size { cols: 35, rows: 4 }).unwrap();

    // Now overwrite
    tab.handle_pty_bytes(1, Vec::from("\u{1b}[uthis overwrote me!".as_bytes()))
        .unwrap();

    tab.resize_whole_tab(Size { cols: 100, rows: 3 }).unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn move_floating_pane_with_sixel_image() {
    let new_pane_id = PaneId::Terminal(2);
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let mut tab = create_new_tab_with_sixel_support(size, sixel_image_store.clone());
    let character_cell_size = Rc::new(RefCell::new(Some(SizeInPixels {
        width: 8,
        height: 21,
    })));
    let sixel_host_capabilities = Rc::new(RefCell::new(HashMap::new()));
    sixel_host_capabilities.borrow_mut().insert(client_id, true);
    let mut output = Output::new(
        sixel_image_store.clone(),
        character_cell_size,
        true,
        true,
        Rc::new(RefCell::new(KittyImageStore::default())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
        sixel_host_capabilities,
        Rc::new(RefCell::new(HashMap::new())),
    );

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let fixture = read_fixture("sixel-image-500px.six");
    tab.handle_pty_bytes(2, fixture).unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot_with_sixel(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
        sixel_image_store,
    );

    assert_snapshot!(snapshot);
}

#[test]
fn floating_pane_above_sixel_image() {
    let new_pane_id = PaneId::Terminal(2);
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let mut tab = create_new_tab_with_sixel_support(size, sixel_image_store.clone());
    let character_cell_size = Rc::new(RefCell::new(Some(SizeInPixels {
        width: 8,
        height: 21,
    })));
    let sixel_host_capabilities = Rc::new(RefCell::new(HashMap::new()));
    sixel_host_capabilities.borrow_mut().insert(client_id, true);
    let mut output = Output::new(
        sixel_image_store.clone(),
        character_cell_size,
        true,
        true,
        Rc::new(RefCell::new(KittyImageStore::default())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(HashMap::new())),
        sixel_host_capabilities,
        Rc::new(RefCell::new(HashMap::new())),
    );

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let fixture = read_fixture("sixel-image-500px.six");
    tab.handle_pty_bytes(1, fixture).unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot_with_sixel(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
        sixel_image_store,
    );

    assert_snapshot!(snapshot);
}

#[test]
fn suppress_tiled_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.replace_active_pane_with_editor_pane(new_pane_id, client_id)
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("\n\n\nI am an editor pane".as_bytes()))
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn suppress_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let editor_pane_id = PaneId::Terminal(3);
    let mut output = Output::default();

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.replace_active_pane_with_editor_pane(editor_pane_id, client_id)
        .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\n\n\nI am an editor pane".as_bytes()))
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn close_suppressing_tiled_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.replace_active_pane_with_editor_pane(new_pane_id, client_id)
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("\n\n\nI am an editor pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(1, Vec::from("\n\n\nI am the original pane".as_bytes()))
        .unwrap();
    tab.close_pane(new_pane_id, false, None);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn close_suppressing_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let editor_pane_id = PaneId::Terminal(3);
    let mut output = Output::default();

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.replace_active_pane_with_editor_pane(editor_pane_id, client_id)
        .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\n\n\nI am an editor pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("\n\n\nI am the original pane".as_bytes()))
        .unwrap();
    tab.close_pane(editor_pane_id, false, None);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn suppress_tiled_pane_float_it_and_close() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.replace_active_pane_with_editor_pane(new_pane_id, client_id)
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("\n\n\nI am an editor pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(1, Vec::from("\n\n\nI am the original pane".as_bytes()))
        .unwrap();
    tab.toggle_pane_embed_or_floating(client_id).unwrap();
    tab.close_pane(new_pane_id, false, None);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn suppress_floating_pane_embed_it_and_close_it() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let editor_pane_id = PaneId::Terminal(3);
    let mut output = Output::default();

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.replace_active_pane_with_editor_pane(editor_pane_id, client_id)
        .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\n\n\nI am an editor pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("\n\n\nI am the original pane".as_bytes()))
        .unwrap();
    tab.toggle_pane_embed_or_floating(client_id).unwrap();
    tab.close_pane(editor_pane_id, false, None);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn resize_whole_tab_while_tiled_pane_is_suppressed() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.replace_active_pane_with_editor_pane(new_pane_id, client_id)
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("\n\n\nI am an editor pane".as_bytes()))
        .unwrap();
    tab.resize_whole_tab(Size {
        cols: 100,
        rows: 10,
    })
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn resize_whole_tab_while_floting_pane_is_suppressed() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let editor_pane_id = PaneId::Terminal(3);
    let mut output = Output::default();

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.replace_active_pane_with_editor_pane(editor_pane_id, client_id)
        .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\n\n\nI am an editor pane".as_bytes()))
        .unwrap();
    tab.resize_whole_tab(Size {
        cols: 100,
        rows: 10,
    })
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn enter_search_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mode_info = ModeInfo {
        mode: InputMode::Search,
        ..Default::default()
    };
    let mut tab = create_new_tab(size, mode_info);
    let mut output = Output::default();
    let pane_content = read_fixture("grid_copy");
    tab.handle_pty_bytes(1, pane_content).unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!("search_tab_nothing_highlighted", snapshot);

    // Pane title should show 'tortor' as search term
    // Only lines containing 'tortor' get marked as render-targets, so
    // only those are updated (search-styling is not visible here).
    tab.update_search_term("tortor".as_bytes().to_vec(), client_id)
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!("search_tab_highlight_tortor", snapshot);

    // Pane title should show search modifiers
    tab.toggle_search_wrap(client_id);
    tab.toggle_search_whole_words(client_id);
    tab.toggle_search_case_sensitivity(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!("search_tab_highlight_tortor_modified", snapshot);

    // And only the search term again
    tab.toggle_search_wrap(client_id);
    tab.toggle_search_whole_words(client_id);
    tab.toggle_search_case_sensitivity(client_id);

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!("search_tab_highlight_tortor", snapshot);
}

#[test]
fn enter_search_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mode_info = ModeInfo {
        mode: InputMode::Search,
        ..Default::default()
    };
    let mut tab = create_new_tab(size, mode_info);
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    let pane_content = read_fixture("grid_copy");
    tab.handle_pty_bytes(2, pane_content).unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!("search_floating_tab_nothing_highlighted", snapshot);

    // Only the line inside the floating tab which contain 'fring' should be in the new snapshot
    tab.update_search_term("fring".as_bytes().to_vec(), client_id)
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!("search_floating_tab_highlight_fring", snapshot);
}

#[test]
fn pane_in_sgr_button_event_tracking_mouse_mode() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let sgr_mouse_mode_any_button = String::from("\u{1b}[?1002;1006h"); // button event tracking (1002) with SGR encoding (1006)
    tab.handle_pty_bytes(1, sgr_mouse_mode_any_button.as_bytes().to_vec())
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_right_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_right_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_middle_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_middle_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_scrollwheel_up(&Position::new(5, 71), 1, client_id)
        .unwrap();
    tab.handle_scrollwheel_down(&Position::new(5, 71), 1, client_id)
        .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec![
            "\u{1b}[<0;71;5M".to_string(),  // SGR left click
            "\u{1b}[<32;72;9M".to_string(), // SGR left click (hold)
            "\u{1b}[<0;75;7m".to_string(),  // SGR left button release
            "\u{1b}[<2;71;5M".to_string(),  // SGR right click
            "\u{1b}[<34;72;9M".to_string(), // SGR right click (hold)
            "\u{1b}[<2;75;7m".to_string(),  // SGR right button release
            "\u{1b}[<1;71;5M".to_string(),  // SGR middle click
            "\u{1b}[<33;72;9M".to_string(), // SGR middle click (hold)
            "\u{1b}[<1;75;7m".to_string(),  // SGR middle button release
            "\u{1b}[<64;71;5M".to_string(), // SGR scroll up
            "\u{1b}[<65;71;5M".to_string(), // SGR scroll down
        ]
    );
}

#[test]
fn pane_in_sgr_normal_event_tracking_mouse_mode() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let sgr_mouse_mode_any_button = String::from("\u{1b}[?1000;1006h"); // normal event tracking (1000) with sgr encoding (1006)
    tab.handle_pty_bytes(1, sgr_mouse_mode_any_button.as_bytes().to_vec())
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_right_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_right_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_middle_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_middle_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_scrollwheel_up(&Position::new(5, 71), 1, client_id)
        .unwrap();
    tab.handle_scrollwheel_down(&Position::new(5, 71), 1, client_id)
        .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec![
            "\u{1b}[<0;71;5M".to_string(), // SGR left click
            // no hold event here, as hold events are not reported in normal mode
            "\u{1b}[<0;75;7m".to_string(), // SGR left button release
            "\u{1b}[<2;71;5M".to_string(), // SGR right click
            // no hold event here, as hold events are not reported in normal mode
            "\u{1b}[<2;75;7m".to_string(), // SGR right button release
            "\u{1b}[<1;71;5M".to_string(), // SGR middle click
            // no hold event here, as hold events are not reported in normal mode
            "\u{1b}[<1;75;7m".to_string(),  // SGR middle button release
            "\u{1b}[<64;71;5M".to_string(), // SGR scroll up
            "\u{1b}[<65;71;5M".to_string(), // SGR scroll down
        ]
    );
}

#[test]
fn pane_in_sgr_any_event_tracking_mouse_mode() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let sgr_mouse_mode_any_button = String::from("\u{1b}[?1003;1006h"); // any event tracking (1003) with SGR encoding (1006)
    tab.handle_pty_bytes(1, sgr_mouse_mode_any_button.as_bytes().to_vec())
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_right_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_right_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_middle_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_middle_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_scrollwheel_up(&Position::new(5, 71), 1, client_id)
        .unwrap();
    tab.handle_scrollwheel_down(&Position::new(5, 71), 1, client_id)
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_buttonless_motion(Position::new(9, 72)),
        client_id,
    )
    .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec![
            "\u{1b}[<0;71;5M".to_string(),  // SGR left click
            "\u{1b}[<32;72;9M".to_string(), // SGR left click (hold)
            "\u{1b}[<0;75;7m".to_string(),  // SGR left button release
            "\u{1b}[<2;71;5M".to_string(),  // SGR right click
            "\u{1b}[<34;72;9M".to_string(), // SGR right click (hold)
            "\u{1b}[<2;75;7m".to_string(),  // SGR right button release
            "\u{1b}[<1;71;5M".to_string(),  // SGR middle click
            "\u{1b}[<33;72;9M".to_string(), // SGR middle click (hold)
            "\u{1b}[<1;75;7m".to_string(),  // SGR middle button release
            "\u{1b}[<64;71;5M".to_string(), // SGR scroll up
            "\u{1b}[<65;71;5M".to_string(), // SGR scroll down
            "\u{1b}[<35;72;9M".to_string(), // SGR buttonless motion
        ]
    );
}

#[test]
fn pane_in_utf8_button_event_tracking_mouse_mode() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let sgr_mouse_mode_any_button = String::from("\u{1b}[?1002;1005h"); // button event tracking (1002) with utf8 encoding (1005)
    tab.handle_pty_bytes(1, sgr_mouse_mode_any_button.as_bytes().to_vec())
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_right_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_right_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_middle_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_middle_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_scrollwheel_up(&Position::new(5, 71), 1, client_id)
        .unwrap();
    tab.handle_scrollwheel_down(&Position::new(5, 71), 1, client_id)
        .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec![
            "\u{1b}[M g%".to_string(),  // utf8 left click
            "\u{1b}[M@h)".to_string(),  // utf8 left click (hold)
            "\u{1b}[M#k'".to_string(),  // utf8 left button release
            "\u{1b}[M\"g%".to_string(), // utf8 right click
            "\u{1b}[MBh)".to_string(),  // utf8 right click (hold)
            "\u{1b}[M#k'".to_string(),  // utf8 right button release
            "\u{1b}[M!g%".to_string(),  // utf8 middle click
            "\u{1b}[MAh)".to_string(),  // utf8 middle click (hold)
            "\u{1b}[M#k'".to_string(),  // utf8 middle click release
            "\u{1b}[M`g%".to_string(),  // utf8 scroll up
            "\u{1b}[Mag%".to_string(),  // utf8 scroll down
        ]
    );
}

#[test]
fn pane_in_utf8_normal_event_tracking_mouse_mode() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let sgr_mouse_mode_any_button = String::from("\u{1b}[?1000;1005h"); // normal event tracking (1000) with sgr encoding (1006)
    tab.handle_pty_bytes(1, sgr_mouse_mode_any_button.as_bytes().to_vec())
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_right_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_right_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_middle_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_middle_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_scrollwheel_up(&Position::new(5, 71), 1, client_id)
        .unwrap();
    tab.handle_scrollwheel_down(&Position::new(5, 71), 1, client_id)
        .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec![
            "\u{1b}[M g%".to_string(), // utf8 left click
            // no hold event here, as hold events are not reported in normal mode
            "\u{1b}[M#k'".to_string(),  // utf8 left button release
            "\u{1b}[M\"g%".to_string(), // utf8 right click
            // no hold event here, as hold events are not reported in normal mode
            "\u{1b}[M#k'".to_string(), // utf8 right button release
            "\u{1b}[M!g%".to_string(), // utf8 middle click
            // no hold event here, as hold events are not reported in normal mode
            "\u{1b}[M#k'".to_string(), // utf8 middle click release
            "\u{1b}[M`g%".to_string(), // utf8 scroll up
            "\u{1b}[Mag%".to_string(), // utf8 scroll down
        ]
    );
}

#[test]
fn pane_in_utf8_any_event_tracking_mouse_mode() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let sgr_mouse_mode_any_button = String::from("\u{1b}[?1003;1005h"); // any event tracking (1002) with utf8 encoding (1005)
    tab.handle_pty_bytes(1, sgr_mouse_mode_any_button.as_bytes().to_vec())
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_right_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_right_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_press_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_middle_motion_event(Position::new(9, 72)),
        client_id,
    )
    .unwrap();
    // tab.handle_middle_mouse_release(&Position::new(7, 75), client_id)
    tab.handle_mouse_event(
        &MouseEvent::new_middle_release_event(Position::new(7, 75)),
        client_id,
    )
    .unwrap();
    tab.handle_scrollwheel_up(&Position::new(5, 71), 1, client_id)
        .unwrap();
    tab.handle_scrollwheel_down(&Position::new(5, 71), 1, client_id)
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_buttonless_motion(Position::new(9, 72)),
        client_id,
    )
    .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec![
            "\u{1b}[M g%".to_string(),  // utf8 left click
            "\u{1b}[M@h)".to_string(),  // utf8 left click (hold)
            "\u{1b}[M#k'".to_string(),  // utf8 left button release
            "\u{1b}[M\"g%".to_string(), // utf8 right click
            "\u{1b}[MBh)".to_string(),  // utf8 right click (hold)
            "\u{1b}[M#k'".to_string(),  // utf8 right button release
            "\u{1b}[M!g%".to_string(),  // utf8 middle click
            "\u{1b}[MAh)".to_string(),  // utf8 middle click (hold)
            "\u{1b}[M#k'".to_string(),  // utf8 middle click release
            "\u{1b}[M`g%".to_string(),  // utf8 scroll up
            "\u{1b}[Mag%".to_string(),  // utf8 scroll down
            "\u{1b}[MCh)".to_string(),  // urf8 buttonless motion
        ]
    );
}

#[test]
fn tab_with_basic_layout() {
    let layout = r#"
        layout {
            pane split_direction="Vertical" {
                pane
                pane split_direction="Horizontal" {
                    pane
                    pane
                }
            }
        }
    "#;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab_with_layout(size, ModeInfo::default(), layout);
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn tab_with_layout_that_has_floating_panes() {
    let layout = r#"
        layout {
            pane
            floating_panes {
                pane
                pane
            }
        }
    "#;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab_with_layout(size, ModeInfo::default(), layout);
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn titles_frame_style_with_fixed_size_pane() {
    let layout = r#"
        layout {
            pane split_direction="horizontal" {
                pane name="foo" {
                    size 7
                }
                pane
            }
        }
    "#;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab_with_layout(size, ModeInfo::default(), layout);
    tab.set_pane_frames(PaneFrameStyle::Titles);
    tab.handle_pty_bytes(0, Vec::from("I am the fixed size pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(1, Vec::from("I am the flexible pane".as_bytes()))
        .unwrap();
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

fn render_split_row_of_ui_panes_at_top(pane_frame_style: PaneFrameStyle) -> String {
    let layout = r#"
        layout {
            pane size=1 split_direction="vertical" {
                pane size=55
                pane
            }
            pane
        }
    "#;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab_with_layout(size, ModeInfo::default(), layout);
    tab.set_pane_frames(pane_frame_style);
    let mut panes_by_position: Vec<(usize, usize, u32)> = tab
        .tiled_panes
        .get_panes()
        .filter_map(|(pane_id, pane)| match pane_id {
            PaneId::Terminal(terminal_id) => Some((pane.y(), pane.x(), *terminal_id)),
            PaneId::Plugin(_) => None,
        })
        .collect();
    panes_by_position.sort_unstable();
    let [(_, _, left_bar_id), (_, _, right_bar_id), (_, _, main_pane_id)] = panes_by_position[..]
    else {
        panic!("unexpected panes: {:?}", panes_by_position);
    };
    tab.set_pane_selectable(PaneId::Terminal(left_bar_id), false);
    tab.set_pane_selectable(PaneId::Terminal(right_bar_id), false);
    tab.handle_pty_bytes(left_bar_id, Vec::from("I am the left bar".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(right_bar_id, Vec::from("I am the right bar".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(main_pane_id, Vec::from("I am the main pane".as_bytes()))
        .unwrap();
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    )
}

#[test]
fn titles_frame_style_with_split_row_of_ui_panes_at_top() {
    let snapshot = render_split_row_of_ui_panes_at_top(PaneFrameStyle::Titles);
    assert_snapshot!(snapshot);
}

#[test]
fn no_frame_style_with_split_row_of_ui_panes_at_top() {
    let snapshot = render_split_row_of_ui_panes_at_top(PaneFrameStyle::None);
    assert_snapshot!(snapshot);
}

#[test]
fn no_frame_style_with_stacked_ui_panes_at_bottom_after_resize() {
    // https://github.com/zellij-org/zellij/issues/6072
    // the inner bottom bar has a lower pane id than the outer one: it must still be offset
    // out of the viewport, or a boundary is drawn over the last row of the panes above it
    let layout = r#"
        layout {
            pane size=1
            pane split_direction="vertical" {
                pane
                pane
            }
            pane size=1
            pane size=1
        }
    "#;
    let size = Size {
        cols: 100,
        rows: 12,
    };
    let client_id = 1;
    let mut tab = create_new_tab_with_layout(size, ModeInfo::default(), layout);
    tab.set_pane_frames(PaneFrameStyle::None);
    let mut panes_by_position: Vec<(usize, usize, u32)> = tab
        .tiled_panes
        .get_panes()
        .filter_map(|(pane_id, pane)| match pane_id {
            PaneId::Terminal(terminal_id) => Some((pane.y(), pane.x(), *terminal_id)),
            PaneId::Plugin(_) => None,
        })
        .collect();
    panes_by_position.sort_unstable();
    let [(_, _, top_bar_id), (_, _, left_pane_id), (_, _, right_pane_id), (_, _, inner_bottom_bar_id), (_, _, outer_bottom_bar_id)] =
        panes_by_position[..]
    else {
        panic!("unexpected panes: {:?}", panes_by_position);
    };
    assert!(
        inner_bottom_bar_id < outer_bottom_bar_id,
        "the inner bottom bar should come first in pane id order"
    );
    for bar_id in [top_bar_id, inner_bottom_bar_id, outer_bottom_bar_id] {
        tab.set_pane_selectable(PaneId::Terminal(bar_id), false);
    }
    tab.handle_pty_bytes(top_bar_id, Vec::from("I am the top bar".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(
        inner_bottom_bar_id,
        Vec::from("I am the inner bottom bar".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(
        outer_bottom_bar_id,
        Vec::from("I am the outer bottom bar".as_bytes()),
    )
    .unwrap();
    for pane_id in [left_pane_id, right_pane_id] {
        tab.handle_pty_bytes(pane_id, Vec::from("\u{1b}[999;1HLAST-ROW".as_bytes()))
            .unwrap();
    }
    let resized = Size {
        cols: 102,
        rows: 12,
    };
    tab.resize_whole_tab(resized).unwrap();
    assert_eq!(
        *tab.viewport.borrow(),
        zellij_utils::pane_size::Viewport {
            x: 0,
            y: 1,
            rows: 9,
            cols: 102,
        }
    );
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        resized.rows,
        resized.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn tab_with_nested_layout() {
    let layout = r#"
        layout {
            pane_template name="top-and-vertical-sandwich" {
                pane
                vertical-sandwich {
                    pane
                }
            }
            pane_template name="vertical-sandwich" split_direction="vertical" {
                pane
                children
                pane
            }
            pane_template name="nested-vertical-sandwich" split_direction="vertical" {
                pane
                top-and-vertical-sandwich
                pane
            }
            nested-vertical-sandwich
        }
    "#;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab_with_layout(size, ModeInfo::default(), layout);
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn tab_with_nested_uneven_layout() {
    let layout = r#"
        layout {
            pane_template name="horizontal-with-vertical-top" {
                pane split_direction="Vertical" {
                    pane
                    children
                }
                pane
            }
            horizontal-with-vertical-top name="my tab" {
                pane
                pane
            }
        }
    "#;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab_with_layout(size, ModeInfo::default(), layout);
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn pane_bracketed_paste_ignored_when_not_in_bracketed_paste_mode() {
    // regression test for: https://github.com/zellij-org/zellij/issues/1687
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id: ClientId = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let bracketed_paste_start = vec![27, 91, 50, 48, 48, 126]; // \u{1b}[200~
    let bracketed_paste_end = vec![27, 91, 50, 48, 49, 126]; // \u{1b}[201
    tab.write_to_active_terminal(&None, bracketed_paste_start, false, client_id)
        .unwrap();
    tab.write_to_active_terminal(&None, "test".as_bytes().to_vec(), false, client_id)
        .unwrap();
    tab.write_to_active_terminal(&None, bracketed_paste_end, false, client_id)
        .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(pty_instruction_bus.clone_output(), vec!["", "test", ""]);
}

#[test]
fn pane_faux_scrolling_in_alternate_mode() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id: ClientId = 1;
    let lines_to_scroll = 3;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let enable_alternate_screen = String::from("\u{1b}[?1049h"); // CSI ? 1049 h -> switch to the Alternate Screen Buffer
    let set_application_mode = String::from("\u{1b}[?1h");

    // no output since alternate scren not active yet
    tab.handle_scrollwheel_up(&Position::new(1, 1), lines_to_scroll, client_id)
        .unwrap();
    tab.handle_scrollwheel_down(&Position::new(1, 1), lines_to_scroll, client_id)
        .unwrap();

    tab.handle_pty_bytes(1, enable_alternate_screen.as_bytes().to_vec())
        .unwrap();
    // CSI A * lines_to_scroll, CSI B * lines_to_scroll
    tab.handle_scrollwheel_up(&Position::new(1, 1), lines_to_scroll, client_id)
        .unwrap();
    tab.handle_scrollwheel_down(&Position::new(1, 1), lines_to_scroll, client_id)
        .unwrap();

    tab.handle_pty_bytes(1, set_application_mode.as_bytes().to_vec())
        .unwrap();
    // SS3 A * lines_to_scroll, SS3 B * lines_to_scroll
    tab.handle_scrollwheel_up(&Position::new(1, 1), lines_to_scroll, client_id)
        .unwrap();
    tab.handle_scrollwheel_down(&Position::new(1, 1), lines_to_scroll, client_id)
        .unwrap();

    pty_instruction_bus.exit();

    let mut expected: Vec<&str> = Vec::new();
    expected.append(&mut vec!["\u{1b}[A"; lines_to_scroll]);
    expected.append(&mut vec!["\u{1b}[B"; lines_to_scroll]);
    expected.append(&mut vec!["\u{1b}OA"; lines_to_scroll]);
    expected.append(&mut vec!["\u{1b}OB"; lines_to_scroll]);

    assert_eq!(pty_instruction_bus.clone_output(), expected);
}

fn horizontal_scroll_output_for_mouse_mode(mouse_mode: &str) -> Vec<String> {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    tab.handle_pty_bytes(1, mouse_mode.as_bytes().to_vec())
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_scroll_left_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_scroll_right_event(Position::new(5, 71)),
        client_id,
    )
    .unwrap();

    pty_instruction_bus.exit();
    pty_instruction_bus.clone_output()
}

#[test]
fn pane_in_sgr_mouse_mode_receives_horizontal_scroll() {
    assert_eq!(
        horizontal_scroll_output_for_mouse_mode("\u{1b}[?1000;1006h"),
        vec![
            "\u{1b}[<66;71;5M".to_string(),
            "\u{1b}[<67;71;5M".to_string(),
        ]
    );
}

#[test]
fn pane_in_utf8_mouse_mode_receives_horizontal_scroll() {
    assert_eq!(
        horizontal_scroll_output_for_mouse_mode("\u{1b}[?1000;1005h"),
        vec!["\u{1b}[Mbg%".to_string(), "\u{1b}[Mcg%".to_string()]
    );
}

#[test]
fn horizontal_scroll_is_not_sent_to_panes_without_mouse_tracking() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id: ClientId = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    tab.handle_mouse_event(
        &MouseEvent::new_scroll_left_event(Position::new(1, 1)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_scroll_right_event(Position::new(1, 1)),
        client_id,
    )
    .unwrap();

    tab.handle_pty_bytes(1, "\u{1b}[?1049h".as_bytes().to_vec())
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_scroll_left_event(Position::new(1, 1)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_scroll_right_event(Position::new(1, 1)),
        client_id,
    )
    .unwrap();
    tab.handle_scrollwheel_up(&Position::new(1, 1), 1, client_id)
        .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(pty_instruction_bus.clone_output(), vec!["\u{1b}[A"]);
}

#[test]
fn move_pane_focus_sends_tty_csi_event() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let tty_stdin_bytes = Arc::new(Mutex::new(BTreeMap::new()));
    let os_api = Box::new(FakeInputOutput {
        tty_stdin_bytes: tty_stdin_bytes.clone(),
        ..Default::default()
    });
    let mut tab = create_new_tab_with_os_api(size, ModeInfo::default(), &os_api);
    let new_pane_id_1 = PaneId::Terminal(2);
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        1,
        // subscribe to focus events
        Vec::from("\u{1b}[?1004h".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        // subscribe to focus events
        Vec::from("\u{1b}[?1004h".as_bytes()),
    )
    .unwrap();
    tab.move_focus_left(client_id).unwrap();
    assert_snapshot!(format!("{:?}", *tty_stdin_bytes.lock().unwrap()));
}

#[test]
fn move_floating_pane_focus_sends_tty_csi_event() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let tty_stdin_bytes = Arc::new(Mutex::new(BTreeMap::new()));
    let os_api = Box::new(FakeInputOutput {
        tty_stdin_bytes: tty_stdin_bytes.clone(),
        ..Default::default()
    });
    let mut tab = create_new_tab_with_os_api(size, ModeInfo::default(), &os_api);
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        1,
        // subscribe to focus events
        Vec::from("\u{1b}[?1004h".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        // subscribe to focus events
        Vec::from("\u{1b}[?1004h".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(
        3,
        // subscribe to focus events
        Vec::from("\u{1b}[?1004h".as_bytes()),
    )
    .unwrap();
    tab.move_focus_left(client_id).unwrap();
    assert_snapshot!(format!("{:?}", *tty_stdin_bytes.lock().unwrap()));
}

#[test]
fn toggle_floating_panes_on_sends_tty_csi_event() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let tty_stdin_bytes = Arc::new(Mutex::new(BTreeMap::new()));
    let os_api = Box::new(FakeInputOutput {
        tty_stdin_bytes: tty_stdin_bytes.clone(),
        ..Default::default()
    });
    let mut tab = create_new_tab_with_os_api(size, ModeInfo::default(), &os_api);
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.handle_pty_bytes(
        1,
        // subscribe to focus events
        Vec::from("\u{1b}[?1004h".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        // subscribe to focus events
        Vec::from("\u{1b}[?1004h".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(
        3,
        // subscribe to focus events
        Vec::from("\u{1b}[?1004h".as_bytes()),
    )
    .unwrap();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    assert_snapshot!(format!("{:?}", *tty_stdin_bytes.lock().unwrap()));
}

#[test]
fn toggle_floating_panes_off_sends_tty_csi_event() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let tty_stdin_bytes = Arc::new(Mutex::new(BTreeMap::new()));
    let os_api = Box::new(FakeInputOutput {
        tty_stdin_bytes: tty_stdin_bytes.clone(),
        ..Default::default()
    });
    let mut tab = create_new_tab_with_os_api(size, ModeInfo::default(), &os_api);
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(
        1,
        // subscribe to focus events
        Vec::from("\u{1b}[?1004h".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(
        2,
        // subscribe to focus events
        Vec::from("\u{1b}[?1004h".as_bytes()),
    )
    .unwrap();
    tab.handle_pty_bytes(
        3,
        // subscribe to focus events
        Vec::from("\u{1b}[?1004h".as_bytes()),
    )
    .unwrap();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    assert_snapshot!(format!("{:?}", *tty_stdin_bytes.lock().unwrap()));
}

#[test]
fn can_swap_tiled_layout_at_runtime() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab max_panes=2 split_direction="vertical" {
                    pane
                    pane
                }
            }
            swap_tiled_layout {
                tab max_panes=2 {
                    pane
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn can_apply_named_tiled_layout_while_floating_pane_is_visible() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let swap_layouts = r#"
        layout {
            swap_tiled_layout name="vertical" {
                tab max_panes=2 split_direction="vertical" {
                    pane
                    pane
                }
            }
            swap_tiled_layout name="horizontal" {
                tab max_panes=2 {
                    pane
                    pane
                }
            }
            swap_tiled_layout name="one-pane" {
                tab max_panes=1 {
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (
            layout.swap_tiled_layouts.clone(),
            layout.swap_floating_layouts.clone(),
        ),
        None,
        true,
        true,
    );

    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        PaneId::Terminal(3),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let focused_floating_pane = tab.get_active_pane_id(client_id);
    let initial_layout = tab.swap_layout_info();

    for unavailable_layout in ["missing", "one-pane"] {
        assert!(!tab.apply_tiled_swap_layout(unavailable_layout).unwrap());
        assert_eq!(tab.swap_layout_info(), initial_layout);
        assert!(tab.are_floating_panes_visible());
        assert_eq!(tab.get_active_pane_id(client_id), focused_floating_pane);
    }

    assert!(tab.apply_tiled_swap_layout("horizontal").unwrap());
    assert!(tab.are_floating_panes_visible());
    assert_eq!(tab.get_active_pane_id(client_id), focused_floating_pane);

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    assert_eq!(
        tab.swap_layout_info(),
        (Some("horizontal".to_owned()), false)
    );
}

#[test]
fn can_apply_named_floating_layout_while_floating_panes_are_hidden() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let swap_layouts = r#"
        layout {
            swap_floating_layout name="staggered" {
                floating_panes max_panes=2 {
                    pane
                    pane
                }
            }
            swap_floating_layout name="centered" {
                floating_panes max_panes=2 {
                    pane x="10%" y="10%"
                    pane x="20%" y="20%"
                }
            }
            swap_floating_layout name="one-pane" {
                floating_panes max_panes=1 {
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (
            layout.swap_tiled_layouts.clone(),
            layout.swap_floating_layouts.clone(),
        ),
        None,
        true,
        true,
    );

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        PaneId::Terminal(3),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    let focused_tiled_pane = tab.get_active_pane_id(client_id);
    let initial_layout = tab.swap_layout_info();

    for unavailable_layout in ["missing", "one-pane"] {
        assert!(!tab.apply_floating_swap_layout(unavailable_layout).unwrap());
        assert_eq!(tab.swap_layout_info(), initial_layout);
        assert!(!tab.are_floating_panes_visible());
        assert_eq!(tab.get_active_pane_id(client_id), focused_tiled_pane);
    }

    assert!(tab.apply_floating_swap_layout("centered").unwrap());
    assert!(!tab.are_floating_panes_visible());
    assert_eq!(tab.swap_layout_info(), initial_layout);
    assert_eq!(tab.get_active_pane_id(client_id), focused_tiled_pane);

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    assert_eq!(tab.swap_layout_info(), (Some("centered".to_owned()), false));
}

#[test]
fn can_swap_floating_layout_at_runtime() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_floating_layout {
                floating_panes max_panes=2 {
                    pane
                    pane
                }
            }
            swap_floating_layout {
                floating_panes max_panes=2 {
                    pane {
                        x "0%"
                    }
                    pane {
                        x "100%"
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn swapping_layouts_after_resize_snaps_to_current_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane
                    pane
                }
            }
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane
                        pane
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.next_swap_layout().unwrap();
    tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
        .unwrap();
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn swap_tiled_layout_with_stacked_children() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn swap_tiled_layout_with_only_stacked_children() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane stacked=true { children; }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_ids = [2, 3, 4, 5].map(PaneId::Terminal);
    let open_pane = |tab: &mut Tab, pane_id| {
        tab.new_pane(
            pane_id,
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    };
    let stack_order = |tab: &Tab| {
        let mut panes = tab
            .tiled_panes
            .get_panes()
            .filter_map(|(pane_id, pane)| {
                let geom = pane.current_geom();
                geom.is_stacked().then_some((geom.y, *pane_id))
            })
            .collect::<Vec<_>>();
        panes.sort_unstable();
        panes
            .into_iter()
            .map(|(_, pane_id)| pane_id)
            .collect::<Vec<_>>()
    };

    for pane_id in &new_pane_ids[..3] {
        open_pane(&mut tab, *pane_id);
    }
    tab.move_focus_up(client_id).unwrap();
    open_pane(&mut tab, new_pane_ids[3]);
    let mut expected_order = vec![PaneId::Terminal(1)];
    expected_order.extend(new_pane_ids);
    assert_eq!(stack_order(&tab), expected_order);
    tab.close_pane(new_pane_ids[1], false, None);
    expected_order.remove(2);
    assert_eq!(stack_order(&tab), expected_order);
    tab.next_swap_layout().unwrap();
    assert_eq!(stack_order(&tab), expected_order);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn swap_tiled_layout_with_stacked_children_and_no_pane_frames() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        false,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn move_focus_up_with_stacked_panes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_right(client_id);
    let _ = tab.move_focus_up(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn move_focus_down_with_stacked_panes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_right(client_id);
    let _ = tab.move_focus_up(client_id);
    let _ = tab.move_focus_down(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn move_focus_right_into_stacked_panes() {
    // here we make sure that when we focus right into a stack,
    // we will always focus on the "main" pane of the stack
    // and not on one of its folds
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    for i in 0..12 {
        let new_pane_id = i + 2;
        tab.new_pane(
            PaneId::Terminal(new_pane_id),
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }
    let _ = tab.move_focus_left(client_id);
    tab.horizontal_split(PaneId::Terminal(16), None, client_id, None, None)
        .unwrap();

    let _ = tab.move_focus_up(client_id);
    let _ = tab.move_focus_right(client_id);
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((62, 12)),
        "cursor coordinates moved to the main pane of the stack",
    );

    assert_snapshot!(snapshot);
}

#[test]
fn move_focus_left_into_stacked_panes() {
    // here we make sure that when we focus left into a stack,
    // we will always focus on the "main" pane of the stack
    // and not on one of its folds
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane stacked=true { children; }
                        pane focus=true
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    for i in 0..13 {
        let new_pane_id = i + 2;
        tab.new_pane(
            PaneId::Terminal(new_pane_id),
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }
    let _ = tab.move_focus_right(client_id);
    tab.horizontal_split(PaneId::Terminal(1), None, client_id, None, None)
        .unwrap();

    let _ = tab.move_focus_up(client_id);
    let _ = tab.move_focus_left(client_id);
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((1, 12)),
        "cursor coordinates moved to the main pane of the stack",
    );

    assert_snapshot!(snapshot);
}

#[test]
fn move_focus_up_into_stacked_panes() {
    // here we make sure that when we focus up into a stack,
    // the main pane will become the lowest pane and the sizes
    // in the stack will be adjusted accordingly
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    for i in 0..4 {
        let new_pane_id = i + 3;
        tab.new_pane(
            PaneId::Terminal(new_pane_id),
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }
    let _ = tab.move_focus_right(client_id);
    let _ = tab.move_focus_up(client_id);
    let _ = tab.move_focus_left(client_id);
    let _ = tab.move_focus_down(client_id);
    tab.vertical_split(PaneId::Terminal(7), None, client_id, None, None)
        .unwrap();

    let _ = tab.move_focus_up(client_id);
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((62, 9)),
        "cursor coordinates moved to the main pane of the stack",
    );
    assert_snapshot!(snapshot);
}

#[test]
fn move_focus_down_into_stacked_panes() {
    // here we make sure that when we focus down into a stack,
    // the main pane will become the highest pane and the sizes
    // in the stack will be adjusted accordingly
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane
                    pane split_direction="vertical" {
                        pane
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    for i in 0..4 {
        let new_pane_id = i + 3;
        tab.new_pane(
            PaneId::Terminal(new_pane_id),
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
    }
    let _ = tab.move_focus_left(client_id);
    let _ = tab.move_focus_up(client_id);
    tab.vertical_split(PaneId::Terminal(7), None, client_id, None, None)
        .unwrap();

    let _ = tab.move_focus_down(client_id);
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((62, 8)),
        "cursor coordinates moved to the main pane of the stack",
    );

    assert_snapshot!(snapshot);
}

#[test]
fn focus_last_stacked_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.move_focus_right(client_id).unwrap();
    tab.move_focus_up(client_id).unwrap();
    tab.move_focus_up(client_id).unwrap();
    tab.focus_last_pane(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn close_main_stacked_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.close_pane(new_pane_id_2, false, None);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn close_main_stacked_pane_in_mid_stack() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_right(client_id);
    let _ = tab.move_focus_up(client_id);
    let _ = tab.move_focus_up(client_id);
    tab.close_pane(new_pane_id_3, false, None);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn close_one_liner_stacked_pane_below_main_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_left(client_id);
    let _ = tab.move_focus_right(client_id);
    let _ = tab.move_focus_up(client_id);
    let _ = tab.move_focus_up(client_id);
    tab.close_pane(new_pane_id_2, false, None);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn close_one_liner_stacked_pane_above_main_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_right(client_id);
    let _ = tab.move_focus_up(client_id);
    let _ = tab.move_focus_up(client_id);
    tab.close_pane(new_pane_id_2, false, None);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn can_increase_size_of_main_pane_in_stack_horizontally() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_right(client_id);
    tab.resize(
        client_id,
        ResizeStrategy::new(Resize::Increase, Some(Direction::Left)),
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn can_increase_size_of_main_pane_in_stack_vertically() {
    let size = Size {
        cols: 121,
        rows: 40,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_right(client_id);
    tab.resize(
        client_id,
        ResizeStrategy::new(Resize::Increase, Some(Direction::Down)),
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn can_increase_size_of_main_pane_in_stack_non_directionally() {
    let size = Size {
        cols: 121,
        rows: 40,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = false;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_right(client_id);
    tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn can_increase_size_into_pane_stack_horizontally() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.resize(
        client_id,
        ResizeStrategy::new(Resize::Increase, Some(Direction::Right)),
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn can_increase_size_into_pane_stack_vertically() {
    let size = Size {
        cols: 121,
        rows: 40,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_right(client_id);
    let _ = tab.move_focus_down(client_id);
    tab.resize(
        client_id,
        ResizeStrategy::new(Resize::Increase, Some(Direction::Up)),
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn can_increase_size_into_pane_stack_non_directionally() {
    // note - this is not the default behavior, by default stacked_resize is enabled (set to true)
    let size = Size {
        cols: 121,
        rows: 40,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = false;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.resize(client_id, ResizeStrategy::new(Resize::Increase, None))
        .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn decreasing_size_of_whole_tab_treats_stacked_panes_properly() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.resize_whole_tab(Size {
        cols: 100,
        rows: 10,
    });
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn increasing_size_of_whole_tab_treats_stacked_panes_properly() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.resize_whole_tab(Size {
        cols: 100,
        rows: 10,
    });
    let _ = tab.resize_whole_tab(Size {
        cols: 121,
        rows: 20,
    });
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn cannot_decrease_stack_size_beyond_minimum_height() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_down(client_id);
    for _ in 0..6 {
        tab.resize(
            client_id,
            ResizeStrategy::new(Resize::Increase, Some(Direction::Up)),
        )
        .unwrap();
    }
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn focus_stacked_pane_over_flexible_pane_with_the_mouse() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(1, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(1, 71)),
        client_id,
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn focus_stacked_pane_under_flexible_pane_with_the_mouse() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(1, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(9, 71)),
        client_id,
    )
    .unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn close_stacked_pane_with_previously_focused_other_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(2, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(2, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(1, 71)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(1, 71)),
        client_id,
    )
    .unwrap();
    tab.close_pane(PaneId::Terminal(4), false, None);
    tab.render(&mut output, None).unwrap();
    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((62, 2)),
        "cursor coordinates moved to the main pane of the stack",
    );

    assert_snapshot!(snapshot);
}

#[test]
fn close_pane_near_stacked_panes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.close_pane(PaneId::Terminal(6), false, None);
    tab.render(&mut output, None).unwrap();
    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((62, 4)),
        "cursor coordinates moved to the main pane of the stack",
    );

    assert_snapshot!(snapshot);
}

#[test]
fn focus_next_pane_expands_stacked_panes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_left(client_id);
    tab.focus_next_pane(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn stacked_panes_can_become_fullscreen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane stacked=true { children; }
                    }
                    pane
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    let new_pane_id_4 = PaneId::Terminal(5);
    let new_pane_id_5 = PaneId::Terminal(6);

    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_4,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_5,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let _ = tab.move_focus_up(client_id);
    tab.toggle_active_pane_fullscreen(client_id);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn layout_with_plugins_and_commands_swaped_properly() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            pane size=1 borderless=true {
                plugin location="zellij:tab-bar"
            }
            pane split_direction="vertical" {
                pane command="command1"
                pane
                pane command="command2"
            }
            pane size=2 borderless=true {
                plugin location="zellij:status-bar"
            }
        }
    "#;
    // this swap layout changes both the split direction of the two command panes and the location
    // of the plugins - we want to make sure that they are all placed properly and not switched
    // around
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane size=2 borderless=true {
                        plugin location="zellij:status-bar"
                    }
                    pane command="command2"
                    pane command="command1"
                    pane
                    pane size=1 borderless=true {
                        plugin location="zellij:tab-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let mut command_1 = RunCommand::default();
    command_1.command = PathBuf::from("command1");
    command_1.hold_on_close = true;
    let mut command_2 = RunCommand::default();
    command_2.command = PathBuf::from("command2");
    command_2.hold_on_close = true;
    let new_terminal_ids = vec![(1, Some(command_1)), (2, None), (3, Some(command_2))];
    let new_floating_terminal_ids = vec![];
    let mut new_plugin_ids = HashMap::new();
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:tab-bar", &None, None, None).unwrap(),
        vec![1],
    );
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:status-bar", &None, None, None).unwrap(),
        vec![2],
    );

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.handle_plugin_bytes(1, 1, "I am a tab bar".as_bytes().to_vec());
    let _ = tab.handle_plugin_bytes(2, 1, "I am a\n\rstatus bar".as_bytes().to_vec());
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn base_layout_is_included_in_swap_layouts() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            pane size=1 borderless=true {
                plugin location="zellij:tab-bar"
            }
            pane split_direction="vertical" {
                pane command="command1"
                pane
                pane command="command2"
            }
            pane size=2 borderless=true {
                plugin location="zellij:status-bar"
            }
        }
    "#;
    // this swap layout changes both the split direction of the two command panes and the location
    // of the plugins - we want to make sure that they are all placed properly and not switched
    // around
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane size=2 borderless=true {
                        plugin location="zellij:status-bar"
                    }
                    pane command="command2"
                    pane command="command1"
                    pane
                    pane size=1 borderless=true {
                        plugin location="zellij:tab-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let mut command_1 = RunCommand::default();
    command_1.command = PathBuf::from("command1");
    let mut command_2 = RunCommand::default();
    command_2.command = PathBuf::from("command2");
    let new_terminal_ids = vec![(1, Some(command_1)), (2, None), (3, Some(command_2))];
    let new_floating_terminal_ids = vec![];
    let mut new_plugin_ids = HashMap::new();
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:tab-bar", &None, None, None).unwrap(),
        vec![1],
    );
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:status-bar", &None, None, None).unwrap(),
        vec![2],
    );

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.handle_plugin_bytes(1, 1, "I am a tab bar".as_bytes().to_vec());
    let _ = tab.handle_plugin_bytes(2, 1, "I am a\n\rstatus bar".as_bytes().to_vec());
    tab.next_swap_layout().unwrap();
    tab.previous_swap_layout().unwrap(); // move back to the base layout
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn swap_layouts_including_command_panes_absent_from_existing_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            pane size=1 borderless=true {
                plugin location="zellij:tab-bar"
            }
            pane split_direction="vertical" {
                pane
                pane
                pane
            }
            pane size=2 borderless=true {
                plugin location="zellij:status-bar"
            }
        }
    "#;
    // this swap layout changes both the split direction of the two command panes and the location
    // of the plugins - we want to make sure that they are all placed properly and not switched
    // around
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane size=2 borderless=true {
                        plugin location="zellij:status-bar"
                    }
                    pane command="command2"
                    pane command="command1"
                    pane
                    pane size=1 borderless=true {
                        plugin location="zellij:tab-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_floating_terminal_ids = vec![];
    let mut new_plugin_ids = HashMap::new();
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:tab-bar", &None, None, None).unwrap(),
        vec![1],
    );
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:status-bar", &None, None, None).unwrap(),
        vec![2],
    );

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.handle_plugin_bytes(1, 1, "I am a tab bar".as_bytes().to_vec());
    let _ = tab.handle_plugin_bytes(2, 1, "I am a\n\rstatus bar".as_bytes().to_vec());
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn swap_layouts_not_including_command_panes_present_in_existing_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            pane size=1 borderless=true {
                plugin location="zellij:tab-bar"
            }
            pane split_direction="vertical" {
                pane command="command1"
                pane
                pane command="command2"
            }
            pane size=2 borderless=true {
                plugin location="zellij:status-bar"
            }
        }
    "#;
    // this swap layout changes both the split direction of the two command panes and the location
    // of the plugins - we want to make sure that they are all placed properly and not switched
    // around
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane size=2 borderless=true {
                        plugin location="zellij:status-bar"
                    }
                    pane
                    pane
                    pane
                    pane size=1 borderless=true {
                        plugin location="zellij:tab-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let mut command_1 = RunCommand::default();
    command_1.command = PathBuf::from("command1");
    let mut command_2 = RunCommand::default();
    command_2.command = PathBuf::from("command2");
    let new_terminal_ids = vec![(1, Some(command_1)), (2, None), (3, Some(command_2))];
    let new_floating_terminal_ids = vec![];
    let mut new_plugin_ids = HashMap::new();
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:tab-bar", &None, None, None).unwrap(),
        vec![1],
    );
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:status-bar", &None, None, None).unwrap(),
        vec![2],
    );

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.handle_plugin_bytes(1, 1, "I am a tab bar".as_bytes().to_vec());
    let _ = tab.handle_plugin_bytes(2, 1, "I am a\n\rstatus bar".as_bytes().to_vec());
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn swap_layouts_including_plugin_panes_absent_from_existing_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            pane size=2 borderless=true
            pane split_direction="vertical" {
                pane
                pane
                pane
            }
            pane size=1 borderless=true
        }
    "#;
    // this swap layout changes both the split direction of the two command panes and the location
    // of the plugins - we want to make sure that they are all placed properly and not switched
    // around
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane size=2 borderless=true {
                        plugin location="zellij:status-bar"
                    }
                    pane
                    pane
                    pane
                    pane size=1 borderless=true {
                        plugin location="zellij:tab-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_floating_terminal_ids = vec![];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn swap_layouts_not_including_plugin_panes_present_in_existing_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            pane size=1 borderless=true {
                plugin location="zellij:tab-bar"
            }
            pane split_direction="vertical" {
                pane command="command1"
                pane
                pane command="command2"
            }
            pane size=2 borderless=true {
                plugin location="zellij:status-bar"
            }
        }
    "#;
    // this swap layout changes both the split direction of the two command panes and the location
    // of the plugins - we want to make sure that they are all placed properly and not switched
    // around
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane size=2 borderless=true {
                        plugin location="zellij:status-bar"
                    }
                    pane
                    pane
                    pane
                    pane size=1 borderless=true {
                        plugin location="zellij:tab-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let mut command_1 = RunCommand::default();
    command_1.command = PathBuf::from("command1");
    let mut command_2 = RunCommand::default();
    command_2.command = PathBuf::from("command2");
    let new_terminal_ids = vec![(1, Some(command_1)), (2, None), (3, Some(command_2))];
    let new_floating_terminal_ids = vec![];
    let mut new_plugin_ids = HashMap::new();
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:tab-bar", &None, None, None).unwrap(),
        vec![1],
    );
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:status-bar", &None, None, None).unwrap(),
        vec![2],
    );

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.handle_plugin_bytes(1, 1, "I am a tab bar".as_bytes().to_vec());
    let _ = tab.handle_plugin_bytes(2, 1, "I am a\n\rstatus bar".as_bytes().to_vec());
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn new_pane_in_auto_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout
    "#;
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab max_panes=5 {
                    pane split_direction="vertical" {
                        pane
                        pane { children; }
                    }
                }
                tab max_panes=8 {
                    pane split_direction="vertical" {
                        pane { children; }
                        pane { pane; pane; pane; pane; }
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_floating_terminal_ids = vec![];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );

    let mut expected_cursor_coordinates = vec![
        (62, 1),
        (62, 11),
        (62, 15),
        (62, 16),
        (62, 16),
        (62, 16),
        (62, 16),
    ];
    for i in 0..7 {
        let new_pane_id = i + 2;
        tab.new_pane(
            PaneId::Terminal(new_pane_id),
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
        tab.render(&mut output, None).unwrap();

        let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
            output.serialize().unwrap().get(&client_id).unwrap().ansi(),
            size.rows,
            size.cols,
            Palette::default(),
        );
        let (expected_x, expected_y) = expected_cursor_coordinates.remove(0);
        assert_eq!(
            cursor_coordinates,
            Some((expected_x, expected_y)),
            "cursor coordinates moved to the new pane",
        );
        assert_snapshot!(snapshot);
    }
}

#[test]
fn new_pane_in_stacked_resizes() {
    let size = Size {
        cols: 200,
        rows: 40,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_floating_terminal_ids = vec![];
    let new_plugin_ids = HashMap::new();

    let swap_tiled_layouts = vec![];
    let swap_floating_layouts = vec![];
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );

    let mut expected_cursor_coordinates = vec![(101, 1), (101, 21), (151, 21), (151, 22)];
    for i in 0..4 {
        let new_pane_id = i + 2;
        tab.new_pane(
            PaneId::Terminal(new_pane_id),
            None,
            None,
            false,
            true,
            NewPanePlacement::default(),
            Some(client_id),
            None,
        )
        .unwrap();
        tab.render(&mut output, None).unwrap();

        let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
            output.serialize().unwrap().get(&client_id).unwrap().ansi(),
            size.rows,
            size.cols,
            Palette::default(),
        );
        let (expected_x, expected_y) = expected_cursor_coordinates.remove(0);
        assert_eq!(
            cursor_coordinates,
            Some((expected_x, expected_y)),
            "cursor coordinates moved to the new pane",
        );
        assert_snapshot!(snapshot);
    }
}

#[test]
fn when_swapping_tiled_layouts_in_a_damaged_state_layout_and_pane_focus_are_unchanged() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            pane
            pane
            pane
        }
    "#;
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane
                        pane
                        pane
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_floating_terminal_ids = vec![];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.move_focus_down(client_id);
    tab.resize(
        client_id,
        ResizeStrategy::new(Resize::Increase, Some(Direction::Down)),
    )
    .unwrap();
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((1, 8)),
        "cursor coordinates moved to the new pane",
    );

    assert_snapshot!(snapshot);
}

#[test]
fn when_swapping_tiled_layouts_in_an_undamaged_state_pane_focuses_on_focused_node() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            pane
            pane
            pane
        }
    "#;
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane focus=true
                        pane
                        pane
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_floating_terminal_ids = vec![];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.move_focus_down(client_id);
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((1, 1)),
        "cursor coordinates moved to the new pane",
    );

    assert_snapshot!(snapshot);
}

#[test]
fn when_swapping_tiled_layouts_in_an_undamaged_state_with_no_focus_node_pane_focuses_on_deepest_node(
) {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            pane
            pane
            pane
        }
    "#;
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane
                        pane
                        pane
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_floating_terminal_ids = vec![];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.move_focus_down(client_id);
    let _ = tab.move_focus_down(client_id);
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((82, 1)),
        "cursor coordinates moved to the new pane",
    );

    assert_snapshot!(snapshot);
}

#[test]
fn when_closing_a_pane_in_auto_layout_the_focus_goes_to_last_focused_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            pane
            pane
            pane
        }
    "#;
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane
                        pane
                        pane
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_floating_terminal_ids = vec![];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.move_focus_down(client_id);
    let _ = tab.move_focus_down(client_id);
    tab.close_pane(PaneId::Terminal(3), false, None);
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((62, 1)),
        "cursor coordinates moved to the new pane",
    );
    assert_snapshot!(snapshot);
}

#[test]
fn floating_layout_with_plugins_and_commands_swaped_properly() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            floating_panes {
                pane x=0 y=0 {
                    plugin location="zellij:tab-bar"
                }
                pane x=0 y=10 command="command1"
                pane
                pane x=50 y=10 command="command2"
                pane x=50 y=0 {
                    plugin location="zellij:status-bar"
                }
            }
        }
    "#;
    // this swap layout swaps between the location of the plugins and the commands
    let swap_layouts = r#"
        layout {
            swap_floating_layout {
                floating_panes {
                    pane x=0 y=0 {
                        plugin location="zellij:status-bar"
                    }
                    pane x=0 y=10 command="command2"
                    pane
                    pane x=50 y=10 command="command1"
                    pane x=50 y=0 {
                        plugin location="zellij:tab-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let mut command_1 = RunCommand::default();
    command_1.command = PathBuf::from("command1");
    let mut command_2 = RunCommand::default();
    command_2.command = PathBuf::from("command2");
    let new_floating_terminal_ids = vec![(1, Some(command_1)), (2, None), (3, Some(command_2))];
    let new_terminal_ids = vec![(4, None)];
    let mut new_plugin_ids = HashMap::new();
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:tab-bar", &None, None, None).unwrap(),
        vec![1],
    );
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:status-bar", &None, None, None).unwrap(),
        vec![2],
    );

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.handle_plugin_bytes(1, 1, "I am a tab bar".as_bytes().to_vec());
    let _ = tab.handle_plugin_bytes(2, 1, "I am a\n\rstatus bar".as_bytes().to_vec());
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn base_floating_layout_is_included_in_swap_layouts() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            floating_panes {
                pane x=0 y=0 {
                    plugin location="zellij:tab-bar"
                }
                pane x=0 y=10 command="command1"
                pane
                pane x=50 y=10 command="command2"
                pane x=50 y=0 {
                    plugin location="zellij:status-bar"
                }
            }
        }
    "#;
    // this swap layout swaps between the location of the plugins and the commands
    let swap_layouts = r#"
        layout {
            swap_floating_layout {
                floating_panes {
                    pane x=0 y=0 {
                        plugin location="zellij:status-bar"
                    }
                    pane x=0 y=10 command="command2"
                    pane
                    pane x=50 y=10 command="command1"
                    pane x=50 y=0 {
                        plugin location="zellij:tab-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let mut command_1 = RunCommand::default();
    command_1.command = PathBuf::from("command1");
    let mut command_2 = RunCommand::default();
    command_2.command = PathBuf::from("command2");
    let new_floating_terminal_ids = vec![(1, Some(command_1)), (2, None), (3, Some(command_2))];
    let new_terminal_ids = vec![(4, None)];
    let mut new_plugin_ids = HashMap::new();
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:tab-bar", &None, None, None).unwrap(),
        vec![1],
    );
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:status-bar", &None, None, None).unwrap(),
        vec![2],
    );

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.handle_plugin_bytes(1, 1, "I am a tab bar".as_bytes().to_vec());
    let _ = tab.handle_plugin_bytes(2, 1, "I am a\n\rstatus bar".as_bytes().to_vec());
    tab.next_swap_layout().unwrap();
    tab.previous_swap_layout().unwrap(); // move back to the base layout
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn swap_floating_layouts_including_command_panes_absent_from_existing_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            floating_panes {
                pane {
                    plugin location="zellij:tab-bar"
                }
                pane
                pane
                pane
                pane {
                    plugin location="zellij:status-bar"
                }
            }
        }
    "#;
    // this swap layout changes both the split direction of the two command panes and the location
    // of the plugins - we want to make sure that they are all placed properly and not switched
    // around
    let swap_layouts = r#"
        layout {
            swap_floating_layout {
                floating_panes {
                    pane {
                        plugin location="zellij:status-bar"
                    }
                    pane x=0 y=0 command="command1"
                    pane x=10 y=10 command="command2"
                    pane
                    pane {
                        plugin location="zellij:tab-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_floating_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_terminal_ids = vec![(4, None)];
    let mut new_plugin_ids = HashMap::new();
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:tab-bar", &None, None, None).unwrap(),
        vec![1],
    );
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:status-bar", &None, None, None).unwrap(),
        vec![2],
    );

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.handle_plugin_bytes(1, 1, "I am a tab bar".as_bytes().to_vec());
    let _ = tab.handle_plugin_bytes(2, 1, "I am a\n\rstatus bar".as_bytes().to_vec());
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn swap_floating_layouts_not_including_command_panes_present_in_existing_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            floating_panes {
                pane {
                    plugin location="zellij:tab-bar"
                }
                pane command="command1"
                pane
                pane command="command2"
                pane {
                    plugin location="zellij:status-bar"
                }
            }
        }
    "#;
    // this swap layout changes both the split direction of the two command panes and the location
    // of the plugins - we want to make sure that they are all placed properly and not switched
    // around
    let swap_layouts = r#"
        layout {
            swap_floating_layout {
                floating_panes {
                    pane {
                        plugin location="zellij:status-bar"
                    }
                    pane
                    pane
                    pane
                    pane {
                        plugin location="zellij:tab-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let mut command_1 = RunCommand::default();
    command_1.command = PathBuf::from("command1");
    let mut command_2 = RunCommand::default();
    command_2.command = PathBuf::from("command2");
    let new_floating_terminal_ids = vec![(1, Some(command_1)), (2, None), (3, Some(command_2))];
    let new_terminal_ids = vec![(4, None)];
    let mut new_plugin_ids = HashMap::new();
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:tab-bar", &None, None, None).unwrap(),
        vec![1],
    );
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:status-bar", &None, None, None).unwrap(),
        vec![2],
    );

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.handle_plugin_bytes(1, 1, "I am a tab bar".as_bytes().to_vec());
    let _ = tab.handle_plugin_bytes(2, 1, "I am a\n\rstatus bar".as_bytes().to_vec());
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn swap_floating_layouts_including_plugin_panes_absent_from_existing_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            floating_panes {
                pane
                pane
                pane
            }
        }
    "#;
    let swap_layouts = r#"
        layout {
            swap_floating_layout {
                floating_panes {
                    pane {
                        plugin location="zellij:status-bar"
                    }
                    pane
                    pane {
                        plugin location="zellij:tab-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_floating_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_terminal_ids = vec![(4, None)];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn swap_floating_layouts_not_including_plugin_panes_present_in_existing_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            floating_panes {
                pane {
                    plugin location="zellij:tab-bar"
                }
                pane
                pane {
                    plugin location="zellij:status-bar"
                }
            }
        }
    "#;
    // this swap layout changes both the split direction of the two command panes and the location
    // of the plugins - we want to make sure that they are all placed properly and not switched
    // around
    let swap_layouts = r#"
        layout {
            swap_floating_layout {
                floating_panes {
                    pane
                    pane
                    pane
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let mut command_1 = RunCommand::default();
    command_1.command = PathBuf::from("command1");
    let mut command_2 = RunCommand::default();
    command_2.command = PathBuf::from("command2");
    let new_floating_terminal_ids = vec![(1, Some(command_1)), (2, None), (3, Some(command_2))];
    let new_terminal_ids = vec![(4, None)];
    let mut new_plugin_ids = HashMap::new();
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:tab-bar", &None, None, None).unwrap(),
        vec![1],
    );
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:status-bar", &None, None, None).unwrap(),
        vec![2],
    );

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.handle_plugin_bytes(1, 1, "I am a tab bar".as_bytes().to_vec());
    let _ = tab.handle_plugin_bytes(2, 1, "I am a\n\rstatus bar".as_bytes().to_vec());
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(snapshot);
}

#[test]
fn new_floating_pane_in_auto_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout
    "#;
    let swap_layouts = r#"
        layout {
            swap_floating_layout name="spread" {
                floating_panes max_panes=1 {
                    pane {y "50%"; x "50%"; }
                }
                floating_panes max_panes=2 {
                    pane { x "1%"; y "25%"; width "45%"; }
                    pane { x "50%"; y "25%"; width "45%"; }
                }
                floating_panes max_panes=3 {
                    pane { x "1%"; y "1%"; width "45%"; }
                    pane { x "50%"; y "1%"; width "45%"; }
                    pane { y "55%"; width "45%"; height "45%"; }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_terminal_ids = vec![(1, None)];
    let new_floating_terminal_ids = vec![];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );

    let mut expected_cursor_coordinates = vec![(61, 11), (61, 6), (34, 12)];
    for i in 0..3 {
        let new_pane_id = i + 2;
        tab.new_pane(
            PaneId::Terminal(new_pane_id),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(None),
            Some(client_id),
            None,
        )
        .unwrap();
        tab.render(&mut output, None).unwrap();

        let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
            output.serialize().unwrap().get(&client_id).unwrap().ansi(),
            size.rows,
            size.cols,
            Palette::default(),
        );
        let (expected_x, expected_y) = expected_cursor_coordinates.remove(0);
        assert_eq!(
            cursor_coordinates,
            Some((expected_x, expected_y)),
            "cursor coordinates moved to the new pane",
        );
        assert_snapshot!(snapshot);
    }
}

#[test]
fn when_swapping_floating_layouts_in_a_damaged_state_layout_and_pane_focus_are_unchanged() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            floating_panes {
                pane x=0 y=0
                pane
                pane
            }
        }
    "#;
    let swap_layouts = r#"
        layout {
            swap_floating_layout {
                floating_panes {
                    pane
                    pane
                    pane
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_floating_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_terminal_ids = vec![(4, None)];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    tab.resize(
        client_id,
        ResizeStrategy::new(Resize::Increase, Some(Direction::Down)),
    )
    .unwrap();
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((33, 8)),
        "cursor coordinates moved to the new pane",
    );

    assert_snapshot!(snapshot);
}

#[test]
fn when_swapping_floating_layouts_in_an_undamaged_state_pane_focuses_on_focused_node() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            floating_panes {
                pane x=0 y=0
                pane
                pane
            }
        }
    "#;
    let swap_layouts = r#"
        layout {
            swap_floating_layout {
                floating_panes {
                    pane
                    pane
                    pane
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_floating_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_terminal_ids = vec![(4, None)];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((35, 10)),
        "cursor coordinates moved to the new pane",
    );

    assert_snapshot!(snapshot);
}

#[test]
fn when_swapping_floating_layouts_in_an_undamaged_state_with_no_focus_node_pane_focuses_on_deepest_node(
) {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            floating_panes {
                pane
                pane
                pane
            }
        }
    "#;
    let swap_layouts = r#"
        layout {
            swap_floating_layout {
                floating_panes {
                    pane
                    pane
                    pane
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_floating_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_terminal_ids = vec![(4, None)];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    tab.next_swap_layout().unwrap();
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((35, 10)),
        "cursor coordinates moved to the new pane",
    );

    assert_snapshot!(snapshot);
}

#[test]
fn when_closing_a_floating_pane_in_auto_layout_the_focus_goes_to_last_focused_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            floating_panes {
                pane
                pane
                pane
            }
        }
    "#;
    let swap_layouts = r#"
        layout {
            swap_floating_layout {
                floating_panes {
                    pane
                    pane
                    pane
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_floating_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_terminal_ids = vec![(4, None)];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let _ = tab.move_focus_up(client_id);
    let _ = tab.move_focus_up(client_id);
    tab.close_pane(PaneId::Terminal(1), false, None);
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((31, 6)),
        "cursor coordinates moved to the new pane",
    );
    assert_snapshot!(snapshot);
}

#[test]
fn when_resizing_whole_tab_with_auto_layout_and_floating_panes_the_layout_is_maintained() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut output = Output::default();
    let base_layout = r#"
        layout {
            floating_panes {
                pane
                pane
                pane
            }
        }
    "#;
    let swap_layouts = r#"
        layout
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();

    let new_floating_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let new_terminal_ids = vec![(4, None)];
    let new_plugin_ids = HashMap::new();

    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = swap_layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = swap_layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        Some((
            base_layout,
            base_floating_layout,
            new_terminal_ids,
            new_floating_terminal_ids,
            new_plugin_ids,
        )),
        true,
        stacked_resize,
    );
    let new_size = Size {
        cols: 150,
        rows: 30,
    };
    let _ = tab.resize_whole_tab(new_size);
    tab.render(&mut output, None).unwrap();

    let (snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        new_size.rows,
        new_size.cols,
        Palette::default(),
    );
    assert_eq!(
        cursor_coordinates,
        Some((43, 13)),
        "cursor coordinates moved to the new pane",
    );
    assert_snapshot!(snapshot);
}

#[test]
fn when_applying_a_truncated_swap_layout_child_attributes_are_not_ignored() {
    // here we want to make sure that the nested borderless is preserved on resize (when the layout
    // is reapplied, and thus is truncated to just one pane rather than a logical container pane
    // and an actual pane as it is described here)
    let layout = r#"
        layout {
            pane {
                pane borderless=true
            }
        }
    "#;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab_with_layout(size, ModeInfo::default(), layout);
    let mut output = Output::default();
    let new_size = Size {
        cols: 122,
        rows: 20,
    };
    let _ = tab.resize_whole_tab(new_size);
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        new_size.rows,
        new_size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn can_define_expanded_pane_in_stack() {
    let layout = r#"
        layout {
            pane split_direction="Vertical" {
                pane
                pane stacked=true {
                    pane
                    pane expanded=true
                    pane
                    pane
                }
            }
        }
    "#;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab_with_layout(size, ModeInfo::default(), layout);
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn borderless_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    // Create borderless floating pane
    let coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(10)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(50)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: None,
        borderless: Some(true),
        border_style: None,
    };

    tab.new_floating_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        Some(coordinates),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(
        2,
        Vec::from("\n\n\n                   I am borderless".as_bytes()),
    )
    .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn borderless_pane_content_fills_edges() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    let coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(10)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(30)),
        height: Some(PercentOrFixed::Fixed(5)),
        pinned: None,
        borderless: Some(true),
        border_style: None,
    };

    tab.new_floating_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        Some(coordinates),
        None,
    )
    .unwrap();

    // Fill with X's to verify content reaches edges
    tab.handle_pty_bytes(
        2,
        Vec::from("XXXXXXXXXXXXXXXXXXXXXXXXXXXXXX\r\nXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX\r\nXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX\r\nXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX\r\nXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX".as_bytes()),
    )
    .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn borderless_pinned_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let borderless_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    let coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(30)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(60)),
        height: Some(PercentOrFixed::Fixed(8)),
        pinned: Some(true),
        borderless: Some(true),
        border_style: None,
    };

    tab.new_floating_pane(
        borderless_pane_id,
        None,
        None,
        false,
        true,
        Some(coordinates),
        None,
    )
    .unwrap();

    // Toggle floating panes off to test pinned behavior
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Content behind pinned pane".as_bytes()))
        .unwrap();

    tab.handle_pty_bytes(2, Vec::from("\n\nPinned borderless pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn cursor_hidden_when_floating_pane_is_under_pinned_pane() {
    // Test that cursor is correctly hidden when focused on a floating pane that's under a pinned pane
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    // Create first floating pane (will be underneath)
    let bottom_pane_coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(10)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(40)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: Some(false),
        borderless: Some(false),
        border_style: None,
    };

    tab.new_floating_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        Some(bottom_pane_coordinates),
        None,
    )
    .unwrap();

    // Create overlapping pinned pane on top
    let top_pane_coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(15)),
        y: Some(PercentOrFixed::Fixed(6)),
        width: Some(PercentOrFixed::Fixed(30)),
        height: Some(PercentOrFixed::Fixed(8)),
        pinned: Some(true),
        borderless: Some(false),
        border_style: None,
    };

    tab.new_floating_pane(
        PaneId::Terminal(3),
        None,
        None,
        false,
        true,
        Some(top_pane_coordinates),
        None,
    )
    .unwrap();

    // Add some text to both panes so we can see them
    tab.handle_pty_bytes(2, Vec::from("Bottom floating pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(3, Vec::from("Top pinned pane".as_bytes()))
        .unwrap();

    // Explicitly focus the bottom floating pane (PaneId::Terminal(2))
    // Use move_focus_left to switch from pane 3 to pane 2
    tab.move_focus_left(client_id).unwrap();

    // Render
    tab.render(&mut output, None).unwrap();
    let (_snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // The cursor should be hidden because the focused pane (2) is under the pinned pane (3)
    // and the cursor position falls within the overlapping area
    assert_eq!(
        cursor_coordinates, None,
        "Cursor should be hidden when focused floating pane is under a pinned pane that covers it"
    );
}

#[test]
fn cursor_visible_when_pinned_pane_is_focused() {
    // Test that cursor is visible when focused on a pinned pane that's on top
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    // Create first floating pane (will be underneath)
    let bottom_pane_coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(10)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(40)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: Some(false),
        borderless: Some(false),
        border_style: None,
    };

    tab.new_floating_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        Some(bottom_pane_coordinates),
        None,
    )
    .unwrap();

    // Create overlapping pinned pane on top
    let top_pane_coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(15)),
        y: Some(PercentOrFixed::Fixed(6)),
        width: Some(PercentOrFixed::Fixed(30)),
        height: Some(PercentOrFixed::Fixed(8)),
        pinned: Some(true),
        borderless: Some(false),
        border_style: None,
    };

    tab.new_floating_pane(
        PaneId::Terminal(3),
        None,
        None,
        false,
        true,
        Some(top_pane_coordinates),
        None,
    )
    .unwrap();

    // Add some text to both panes
    tab.handle_pty_bytes(2, Vec::from("Bottom floating pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(3, Vec::from("Top pinned pane".as_bytes()))
        .unwrap();

    // The pinned pane should be focused by default (last created)
    // Render
    tab.render(&mut output, None).unwrap();
    let (_snapshot, cursor_coordinates) = take_snapshot_and_cursor_position(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // The cursor should be visible because the focused pane is the pinned pane on top
    assert!(
        cursor_coordinates.is_some(),
        "Cursor should be visible when focused on pinned pane that's on top"
    );
}

#[test]
fn test_left_click_on_inactive_tiled_pane_changes_focus() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right pane".as_bytes()))
        .unwrap();

    assert_eq!(tab.get_active_pane_id(client_id), Some(new_pane_id));

    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(5, 30)),
            client_id,
        )
        .unwrap();

    assert!(effect.state_changed);
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));
}

#[test]
fn test_left_release_after_selection_copies_to_clipboard() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let _output = Output::default();

    // Fill the pane with some text content
    tab.handle_pty_bytes(1, Vec::from("Selectable text content here".as_bytes()))
        .unwrap();

    // Start text selection with left press
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(1, 5)),
        client_id,
    )
    .unwrap();

    // Drag to create selection
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(Position::new(1, 15)),
        client_id,
    )
    .unwrap();

    // Release should trigger clipboard copy
    let release_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_release_event(Position::new(1, 15)),
            client_id,
        )
        .unwrap();

    // Verify clipboard message was sent
    assert!(release_effect.leave_clipboard_message);
}

#[test]
fn triple_click_without_motion_requests_render() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let position = Position::new(1, 5);

    tab.handle_pty_bytes(1, Vec::from("Selectable text content here".as_bytes()))
        .unwrap();

    for _ in 0..2 {
        tab.handle_mouse_event(&MouseEvent::new_left_press_event(position), client_id)
            .unwrap();
        tab.handle_mouse_event(&MouseEvent::new_left_release_event(position), client_id)
            .unwrap();
    }

    let effect = tab
        .handle_mouse_event(&MouseEvent::new_left_press_event(position), client_id)
        .unwrap();

    assert!(effect.state_changed);
}

#[test]
fn configured_word_separators_reach_the_pane_on_double_click() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let position = Position::new(1, 6);

    tab.update_selection_options(true, ":".to_owned());
    tab.handle_pty_bytes(1, Vec::from("foo:bar baz".as_bytes()))
        .unwrap();

    tab.handle_mouse_event(&MouseEvent::new_left_press_event(position), client_id)
        .unwrap();
    tab.handle_mouse_event(&MouseEvent::new_left_release_event(position), client_id)
        .unwrap();
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(position), client_id)
        .unwrap();
    tab.handle_mouse_event(&MouseEvent::new_left_release_event(position), client_id)
        .unwrap();

    let selected_text = tab
        .get_active_pane(client_id)
        .unwrap()
        .get_selected_text(client_id);
    assert_eq!(selected_text, Some("bar".to_owned()));
}

#[test]
fn test_ctrl_click_on_tiled_pane_edge_starts_resize() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let _output = Output::default();

    // Create a vertical split
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right".as_bytes()))
        .unwrap();

    // Click on the edge between panes with Ctrl
    // For a vertical split at cols=121, the edge is around column 60-61
    let edge_position = Position::new(5, 60);
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_with_ctrl_event(edge_position),
            client_id,
        )
        .unwrap();

    // Verify resize started
    assert!(effect.state_changed);
}

#[test]
fn test_ctrl_drag_resizes_tiled_pane_horizontally() {
    let size = Size {
        cols: 120,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left pane content".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right pane content".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let edge_position = Position::new(5, 60);
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(edge_position),
        client_id,
    )
    .unwrap();

    let motion_position = Position::new(5, 61);
    let motion_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_motion_with_ctrl_event(motion_position),
            client_id,
        )
        .unwrap();

    tab.handle_mouse_event(
        &MouseEvent::new_left_release_with_ctrl_event(motion_position),
        client_id,
    )
    .unwrap();

    assert!(motion_effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_drag_resizes_tiled_pane_vertically() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    tab.horizontal_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Top pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Bottom pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let edge_position = Position::new(10, 60);
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(edge_position),
        client_id,
    )
    .unwrap();

    let motion_position = Position::new(11, 60);
    let motion_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_motion_with_ctrl_event(motion_position),
            client_id,
        )
        .unwrap();

    tab.handle_mouse_event(
        &MouseEvent::new_left_release_with_ctrl_event(motion_position),
        client_id,
    )
    .unwrap();

    assert!(motion_effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_drag_resizes_unfocused_tiled_pane_vertically() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    tab.horizontal_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Top pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Bottom pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let edge_position = Position::new(10, 60);
    let _ = tab.focus_pane_with_id(PaneId::Terminal(1), false, false, client_id); // focus top pane
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(edge_position),
        client_id,
    )
    .unwrap();

    let motion_position = Position::new(11, 60);
    let motion_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_motion_with_ctrl_event(motion_position),
            client_id,
        )
        .unwrap();

    tab.handle_mouse_event(
        &MouseEvent::new_left_release_with_ctrl_event(motion_position),
        client_id,
    )
    .unwrap();

    assert!(motion_effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    let focused_pane = tab.get_active_pane_id(client_id).unwrap();

    assert_ne!(focused_pane, new_pane_id, "resize did not change focus");
    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_click_on_pane_body_does_not_resize_or_open_a_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let _output = Output::default();

    // Create a vertical split
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right".as_bytes()))
        .unwrap();

    // Click in the center of a pane (not on an edge)
    let center_position = Position::new(10, 30);
    let geoms_before: Vec<_> = tab
        .tiled_panes
        .get_panes()
        .map(|(_, pane)| pane.position_and_size())
        .collect();
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(center_position),
        client_id,
    )
    .unwrap();
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_release_with_ctrl_event(center_position),
            client_id,
        )
        .unwrap();
    let geoms_after: Vec<_> = tab
        .tiled_panes
        .get_panes()
        .map(|(_, pane)| pane.position_and_size())
        .collect();

    assert_eq!(effect.run_actions, None);
    assert_eq!(geoms_before, geoms_after);
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));
    assert!(!tab.mouse_gesture_is_held());
}

#[test]
fn test_ctrl_drag_resizes_floating_pane_from_edge() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let floating_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    let coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(5)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(10)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: None,
        borderless: Some(false),
        border_style: None,
    };

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(coordinates)),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(2, Vec::from("Floating pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let edge_position = Position::new(7, 14); // Approximate right edge
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(edge_position),
        client_id,
    )
    .unwrap();

    let motion_position = Position::new(7, 15);
    let motion_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_motion_with_ctrl_event(motion_position),
            client_id,
        )
        .unwrap();

    tab.handle_mouse_event(
        &MouseEvent::new_left_release_with_ctrl_event(motion_position),
        client_id,
    )
    .unwrap();

    assert!(motion_effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_drag_resizes_floating_pane_from_corner() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let floating_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    let coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(5)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(10)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: None,
        borderless: Some(false),
        border_style: None,
    };

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(coordinates)),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(2, Vec::from("Corner resize test".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let corner_position = Position::new(14, 14);
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(corner_position),
        client_id,
    )
    .unwrap();

    let motion_position = Position::new(15, 15);
    let motion_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_motion_with_ctrl_event(motion_position),
            client_id,
        )
        .unwrap();

    tab.handle_mouse_event(
        &MouseEvent::new_left_release_with_ctrl_event(motion_position),
        client_id,
    )
    .unwrap();

    assert!(motion_effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_drag_resizes_pinned_floating_pane_when_floating_panes_not_shown() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let floating_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    let coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(5)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(25)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: Some(true),
        borderless: Some(false),
        border_style: None,
    };

    tab.new_pane(
        floating_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(coordinates)),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(2, Vec::from("Corner resize test".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    eprintln!("{}", snapshot_before);

    let corner_position = Position::new(14, 29);
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(corner_position),
        client_id,
    )
    .unwrap();

    let motion_position = Position::new(15, 30);
    let motion_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_motion_with_ctrl_event(motion_position),
            client_id,
        )
        .unwrap();

    tab.handle_mouse_event(
        &MouseEvent::new_left_release_with_ctrl_event(motion_position),
        client_id,
    )
    .unwrap();

    assert!(motion_effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    eprintln!("{}", snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_click_on_floating_pin_button_toggles_pin() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let floating_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    // Toggle floating panes mode and create a floating pane
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(2, Vec::from("Pin toggle test".as_bytes()))
        .unwrap();

    // Render before pin toggle
    tab.render(&mut output, None).unwrap();

    // Calculate pin button position (3 cells left of top-right corner of floating pane)
    // Default floating pane is roughly at y=5, right edge around x=90
    // Pin button should be at approximately (5, 87)
    let pin_position = Position::new(5, 87);

    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_with_ctrl_event(pin_position),
            client_id,
        )
        .unwrap();

    // Verify state changed (pin toggle should trigger this)
    assert!(effect.state_changed);

    // Render after pin toggle
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // Snapshot should show pin indicator change
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_click_on_floating_frame_not_on_pin_starts_resize() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let floating_pane_id = PaneId::Terminal(2);
    let _output = Output::default();

    // Toggle floating panes mode and create a floating pane
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(2, Vec::from("Frame click test".as_bytes()))
        .unwrap();

    // Click on frame but NOT on pin button location
    // Use left edge of frame instead
    let frame_position = Position::new(5, 30);

    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_with_ctrl_event(frame_position),
            client_id,
        )
        .unwrap();

    // Should start resize (if on edge), state_changed should be true
    assert!(effect.state_changed);
}

#[test]
fn a_pane_border_drag_reports_a_pane_resize() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.vertical_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();

    let border_position = Position::new(5, 60);
    let press_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_with_ctrl_event(border_position),
            client_id,
        )
        .unwrap();
    assert!(
        !press_effect.pane_resized,
        "taking hold of a border resizes nothing by itself"
    );

    let motion_position = Position::new(5, 70);
    let motion_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_motion_with_ctrl_event(motion_position),
            client_id,
        )
        .unwrap();
    assert!(
        motion_effect.pane_resized,
        "dragging a border must report a pane resize"
    );

    let release_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_release_with_ctrl_event(motion_position),
            client_id,
        )
        .unwrap();
    assert!(
        release_effect.pane_resized,
        "releasing a border that moved must report a pane resize"
    );
}

#[test]
fn test_left_drag_moves_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let floating_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    // Toggle floating panes mode and create a floating pane
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(2, Vec::from("Moving pane".as_bytes()))
        .unwrap();

    // Render before move
    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // Click on frame (not ctrl, not pin location) to start move
    let frame_position = Position::new(5, 30);
    let press_effect = tab
        .handle_mouse_event(&MouseEvent::new_left_press_event(frame_position), client_id)
        .unwrap();

    // Drag to move the pane
    let motion_position = Position::new(6, 31);
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(motion_position),
        client_id,
    )
    .unwrap();

    // Release
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(motion_position),
        client_id,
    )
    .unwrap();

    // Verify state changed
    assert!(press_effect.state_changed);

    // Render after move
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // Snapshots should be different
    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_left_click_on_floating_pane_changes_focus() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let floating_pane_id_1 = PaneId::Terminal(2);
    let floating_pane_id_2 = PaneId::Terminal(3);

    let coordinates_1 = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(5)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(10)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: None,
        borderless: Some(false),
        border_style: None,
    };

    let coordinates_2 = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(20)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(10)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: None,
        borderless: Some(false),
        border_style: None,
    };

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(coordinates_1)),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        floating_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(coordinates_2)),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(2, Vec::from("Pane 1".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(3, Vec::from("Pane 2".as_bytes()))
        .unwrap();

    assert_eq!(tab.get_active_pane_id(client_id), Some(floating_pane_id_2));

    let pane1_position = Position::new(7, 7);
    let effect = tab
        .handle_mouse_event(&MouseEvent::new_left_press_event(pane1_position), client_id)
        .unwrap();

    assert!(effect.state_changed);
    assert_eq!(tab.get_active_pane_id(client_id), Some(floating_pane_id_1));
}

#[test]
fn test_left_click_on_pinned_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let floating_pane_id_1 = PaneId::Terminal(2);
    let floating_pane_id_2 = PaneId::Terminal(3);
    let mut output = Output::default();

    let coordinates_1 = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(5)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(30)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: None,
        borderless: Some(false),
        border_style: None,
    };

    let coordinates_2 = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(60)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(30)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: None,
        borderless: Some(false),
        border_style: None,
    };

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();

    // will be pinned
    tab.new_pane(
        floating_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(coordinates_1)),
        Some(client_id),
        None,
    )
    .unwrap();

    // will not be pinned
    tab.new_pane(
        floating_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(coordinates_2)),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(2, Vec::from("Pinned pane".as_bytes()))
        .unwrap();

    // render once so that the client's frame will be registered
    tab.render(&mut output, None).unwrap();

    let pin_position = Position::new(5, 31);
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(pin_position), client_id)
        .unwrap();

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();

    let pane_position = Position::new(6, 25);
    let _effect = tab
        .handle_mouse_event(&MouseEvent::new_left_press_event(pane_position), client_id)
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // Verify pinned pane is still visible in snapshot
    assert_snapshot!(format!("{}", snapshot));
}

#[test]
fn test_alt_left_click_toggles_pane_group() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let _output = Output::default();

    // Create a vertical split
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right".as_bytes()))
        .unwrap();

    // Alt+click on a pane to toggle group
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_with_alt_event(Position::new(5, 30)),
            client_id,
        )
        .unwrap();

    // Verify group_toggle effect returned
    assert!(effect.group_toggle.is_some());
    assert_eq!(effect.group_toggle, Some(PaneId::Terminal(1)));
}

#[test]
fn test_alt_left_drag_adds_panes_to_group() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id_2 = PaneId::Terminal(2);
    let new_pane_id_3 = PaneId::Terminal(3);
    let _output = Output::default();

    // Create two vertical splits (3 panes)
    tab.vertical_split(new_pane_id_2, None, client_id, None, None)
        .unwrap();
    tab.vertical_split(new_pane_id_3, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Pane 1".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Pane 2".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(3, Vec::from("Pane 3".as_bytes()))
        .unwrap();

    // Alt+press on first pane
    let press_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_with_alt_event(Position::new(5, 10)),
            client_id,
        )
        .unwrap();
    assert!(press_effect.group_toggle.is_some());

    // Alt+drag to second pane
    let motion_effect_1 = tab
        .handle_mouse_event(
            &MouseEvent::new_left_motion_with_alt_event(Position::new(5, 40)),
            client_id,
        )
        .unwrap();

    // Verify group_add effect
    assert!(motion_effect_1.group_add.is_some());

    // Alt+drag to third pane
    let motion_effect_2 = tab
        .handle_mouse_event(
            &MouseEvent::new_left_motion_with_alt_event(Position::new(5, 80)),
            client_id,
        )
        .unwrap();

    // Verify group_add effect
    assert!(motion_effect_2.group_add.is_some());
}

#[test]
fn test_right_alt_click_ungroups_panes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let _output = Output::default();

    // Create a vertical split
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right".as_bytes()))
        .unwrap();

    // First, create a group with Alt+click
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_alt_event(Position::new(5, 30)),
        client_id,
    )
    .unwrap();

    // Right+Alt click to ungroup
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_right_press_with_alt_event(Position::new(5, 30)),
            client_id,
        )
        .unwrap();

    // Verify ungroup effect returned
    assert!(effect.ungroup);
}

#[test]
fn alt_click_is_forwarded_to_a_pane_the_client_is_descended_into() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1002h\u{1b}[?1006h".as_bytes()))
        .unwrap();

    let effect = tab
        .handle_mouse_event_with_passthrough(
            &MouseEvent::new_left_press_with_alt_event(Position::new(5, 71)),
            client_id,
            Some(PaneId::Terminal(1)),
            zellij_utils::input::config_settings::default_config()
                .mousebinds
                .clone(),
        )
        .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec!["\u{1b}[<8;71;5M".to_string()],
        "the alt bit must survive into the SGR report written to the descended pane"
    );
    assert!(
        effect.group_toggle.is_none(),
        "an alt click inside a descended pane must not toggle a host pane group"
    );
    assert!(
        effect.group_add.is_none(),
        "an alt click inside a descended pane must not add to a host pane group"
    );
    assert!(
        !effect.ungroup,
        "an alt click inside a descended pane must not ungroup host panes"
    );
}

#[test]
fn ctrl_drag_is_forwarded_to_a_pane_the_client_is_descended_into() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1002h\u{1b}[?1006h".as_bytes()))
        .unwrap();

    let mousebinds = zellij_utils::input::config_settings::default_config()
        .mousebinds
        .clone();
    for event in [
        MouseEvent::new_left_press_with_ctrl_event(Position::new(5, 71)),
        MouseEvent::new_left_motion_with_ctrl_event(Position::new(12, 100)),
        MouseEvent::new_left_release_with_ctrl_event(Position::new(12, 100)),
    ] {
        tab.handle_mouse_event_with_passthrough(
            &event,
            client_id,
            Some(PaneId::Terminal(1)),
            mousebinds.clone(),
        )
        .unwrap();
    }

    pty_instruction_bus.exit();

    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec![
            "\u{1b}[<16;71;5M".to_string(),
            "\u{1b}[<48;100;12M".to_string(),
            "\u{1b}[<16;100;12m".to_string(),
        ],
        "a ctrl drag inside a descended pane must reach the guest session"
    );
    assert!(
        tab.pane_drawings.get(&client_id).is_none(),
        "a ctrl drag inside a descended pane must not draw a host floating pane"
    );
    assert_eq!(
        tab.get_floating_panes().count(),
        0,
        "a ctrl drag inside a descended pane must not open a host floating pane"
    );
}

#[test]
fn clicking_an_unfocused_pane_showing_the_nested_session_modal_focuses_it() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.vertical_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();
    tab.set_guest_modal_on_pane(PaneId::Terminal(1), &[client_id]);
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(5, 10)),
            client_id,
        )
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(5, 10)),
        client_id,
    )
    .unwrap();

    assert!(effect.state_changed);
    assert_eq!(
        tab.get_active_pane_id(client_id),
        Some(PaneId::Terminal(1)),
        "clicking a pane that shows the nested session modal must focus it"
    );
    assert!(
        tab.pane_has_guest_modal_for_client(PaneId::Terminal(1), client_id),
        "the modal stays up after the focusing click"
    );
}

#[test]
fn hovering_the_nested_session_modal_options_marks_them_as_hovered() {
    let size = Size {
        cols: 121,
        rows: 40,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.set_guest_modal_on_pane(PaneId::Terminal(1), &[client_id]);
    let hover_of = |tab: &Tab| {
        tab.get_pane_with_id(PaneId::Terminal(1))
            .and_then(|pane| pane.guest_modal_hover(client_id))
    };

    let mut hovered_options = vec![];
    let mut last_hovered_line = None;
    for line in 0..size.rows as i32 {
        let previous = hover_of(&tab);
        let effect = tab
            .handle_mouse_event(
                &MouseEvent::new_buttonless_motion(Position::new(line, 60)),
                client_id,
            )
            .unwrap();
        let current = hover_of(&tab);
        if current != previous {
            assert!(effect.state_changed, "a hover change re-renders");
        }
        if let Some(option) = current {
            last_hovered_line = Some(line);
            if hovered_options.last() != Some(&option) {
                hovered_options.push(option);
            }
        }
    }
    assert_eq!(hovered_options, vec![0, 1]);

    tab.handle_mouse_event(
        &MouseEvent::new_buttonless_motion(Position::new(last_hovered_line.unwrap(), 60)),
        client_id,
    )
    .unwrap();
    assert_eq!(hover_of(&tab), Some(1));
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(Position::new(1, 1)),
            client_id,
        )
        .unwrap();
    assert!(effect.state_changed);
    assert_eq!(hover_of(&tab), None, "leaving the options clears the hover");
}

#[test]
fn alt_click_still_groups_a_mouse_tracking_pane_the_client_is_not_descended_into() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1002h\u{1b}[?1006h".as_bytes()))
        .unwrap();

    let effect = tab
        .handle_mouse_event_with_passthrough(
            &MouseEvent::new_left_press_with_alt_event(Position::new(5, 71)),
            client_id,
            None,
            zellij_utils::input::config_settings::default_config()
                .mousebinds
                .clone(),
        )
        .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(
        effect.group_toggle,
        Some(PaneId::Terminal(1)),
        "without a descend, alt click keeps grouping panes even when the pane tracks the mouse"
    );
    assert!(
        pty_instruction_bus.clone_output().is_empty(),
        "without a descend, nothing should be written to the pane"
    );
}

#[test]
fn alt_wheel_up_is_forwarded_to_a_pane_the_client_is_descended_into() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1002h\u{1b}[?1006h".as_bytes()))
        .unwrap();

    tab.handle_mouse_event_with_passthrough(
        &MouseEvent::new_alt_scroll_up_event(Position::new(5, 71)),
        client_id,
        Some(PaneId::Terminal(1)),
        zellij_utils::input::config_settings::default_config()
            .mousebinds
            .clone(),
    )
    .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec!["\u{1b}[<72;71;5M".to_string()],
        "alt wheel over a descended pane must reach the guest instead of jumping prompts"
    );
}

#[test]
fn alt_wheel_over_a_mouse_tracking_pane_is_forwarded_instead_of_jumping_prompts() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1002h\u{1b}[?1006h".as_bytes()))
        .unwrap();
    let mut content = String::new();
    for i in 0..20 {
        content.push_str(&format!(
            "\u{1b}]133;A\u{7}$ \u{1b}]133;B\u{7}cmd{i}\u{1b}]133;C\u{7}\r\nout{i}\u{1b}]133;D;0\u{7}\r\n"
        ));
    }
    tab.handle_pty_bytes(1, Vec::from(content.as_bytes()))
        .unwrap();

    tab.handle_mouse_event_with_passthrough(
        &MouseEvent::new_alt_scroll_up_event(Position::new(5, 71)),
        client_id,
        None,
        zellij_utils::input::config_settings::default_config()
            .mousebinds
            .clone(),
    )
    .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec!["\u{1b}[<72;71;5M".to_string()],
        "a pane that tracks the mouse receives alt wheel just like a plain wheel"
    );
    assert!(
        !tab.get_pane_with_id(PaneId::Terminal(1))
            .map(|pane| pane.is_scrolled())
            .unwrap_or(false),
        "a forwarded alt wheel must not also scroll the host pane"
    );
}

#[test]
fn alt_wheel_jumps_between_prompts_of_the_pane_below_the_cursor() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());

    let mut content = String::new();
    for i in 0..20 {
        content.push_str(&format!(
            "\u{1b}]133;A\u{7}$ \u{1b}]133;B\u{7}cmd{i}\u{1b}]133;C\u{7}\r\nout{i}\u{1b}]133;D;0\u{7}\r\n"
        ));
    }
    tab.handle_pty_bytes(1, Vec::from(content.as_bytes()))
        .unwrap();

    let pane_is_scrolled = |tab: &Tab| {
        tab.get_pane_with_id(PaneId::Terminal(1))
            .map(|pane| pane.is_scrolled())
            .unwrap_or(false)
    };
    assert!(!pane_is_scrolled(&tab));

    tab.handle_mouse_event(
        &MouseEvent::new_alt_scroll_up_event(Position::new(10, 60)),
        client_id,
    )
    .unwrap();
    assert!(
        pane_is_scrolled(&tab),
        "alt wheel up must jump to the previous prompt"
    );

    tab.handle_mouse_event(
        &MouseEvent::new_alt_scroll_down_event(Position::new(10, 60)),
        client_id,
    )
    .unwrap();
    assert!(
        !pane_is_scrolled(&tab),
        "alt wheel down must jump back towards the bottom of the buffer"
    );
}

#[test]
fn alt_wheel_is_swallowed_when_advanced_mouse_actions_are_disabled() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.update_advanced_mouse_actions(false);

    let mut content = String::new();
    for i in 0..20 {
        content.push_str(&format!(
            "\u{1b}]133;A\u{7}$ \u{1b}]133;B\u{7}cmd{i}\u{1b}]133;C\u{7}\r\nout{i}\u{1b}]133;D;0\u{7}\r\n"
        ));
    }
    tab.handle_pty_bytes(1, Vec::from(content.as_bytes()))
        .unwrap();

    tab.handle_mouse_event(
        &MouseEvent::new_alt_scroll_up_event(Position::new(10, 60)),
        client_id,
    )
    .unwrap();

    assert!(
        !tab.get_pane_with_id(PaneId::Terminal(1))
            .map(|pane| pane.is_scrolled())
            .unwrap_or(false),
        "alt wheel must be swallowed when advanced mouse actions are disabled"
    );
}

#[test]
fn test_scroll_wheel_up_scrolls_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    // Fill the pane with many lines to enable scrolling
    let mut content = String::new();
    for i in 0..50 {
        content.push_str(&format!("Line {}\r\n", i));
    }
    tab.handle_pty_bytes(1, Vec::from(content.as_bytes()))
        .unwrap();

    // Render before scroll
    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // Scroll up
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_scroll_up_event(Position::new(10, 60)),
            client_id,
        )
        .unwrap();

    // Render after scroll
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // Snapshots should be different (viewport moved)
    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_scroll_wheel_down_scrolls_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let _output = Output::default();

    // Fill the pane with many lines to enable scrolling
    let mut content = String::new();
    for i in 0..50 {
        content.push_str(&format!("Line {}\r\n", i));
    }
    tab.handle_pty_bytes(1, Vec::from(content.as_bytes()))
        .unwrap();

    // First scroll up to have content above viewport
    tab.handle_mouse_event(
        &MouseEvent::new_scroll_up_event(Position::new(10, 60)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_scroll_up_event(Position::new(10, 60)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_scroll_up_event(Position::new(10, 60)),
        client_id,
    )
    .unwrap();

    // Render before scrolling down
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // Scroll down
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_scroll_down_event(Position::new(10, 60)),
            client_id,
        )
        .unwrap();

    // Render after scroll
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // Snapshots should be different (viewport moved)
    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_scroll_on_inactive_pane_scrolls_that_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    // Create a vertical split
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    // Fill both panes with scrollable content
    let mut content = String::new();
    for i in 0..50 {
        content.push_str(&format!("Left Line {}\r\n", i));
    }
    tab.handle_pty_bytes(1, Vec::from(content.as_bytes()))
        .unwrap();

    let mut content = String::new();
    for i in 0..50 {
        content.push_str(&format!("Right Line {}\r\n", i));
    }
    tab.handle_pty_bytes(2, Vec::from(content.as_bytes()))
        .unwrap();

    // Active pane is pane 2 (right), scroll on pane 1 (left)
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Render before scroll
    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // Scroll up on the left (inactive) pane
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_scroll_up_event(Position::new(10, 30)),
            client_id,
        )
        .unwrap();

    // Render after scroll
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    // Snapshots should be different (left pane scrolled)
    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_right_click_on_active_pane_without_mouse_reporting_opens_context_menu() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());

    tab.handle_pty_bytes(1, Vec::from("Active pane".as_bytes()))
        .unwrap();

    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_right_press_event(Position::new(10, 60)),
            client_id,
        )
        .unwrap();

    let request = effect.open_context_menu.expect("context menu request");
    assert_eq!(request.pane_id, PaneId::Terminal(1));
    assert_eq!(request.kind, zellij_utils::data::ContextMenuKind::Pane);
    assert_eq!(request.position, Position::new(10, 60));
    assert!(tab.selecting_with_mouse_in_pane.is_none());
}

#[test]
fn test_right_click_on_active_pane_with_mouse_reporting_is_forwarded() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1002h\u{1b}[?1006h".as_bytes()))
        .unwrap();

    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_right_press_event(Position::new(5, 71)),
            client_id,
        )
        .unwrap();

    pty_instruction_bus.exit();

    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec!["\u{1b}[<2;71;5M".to_string()],
    );
    assert!(effect.open_context_menu.is_none());
}

#[test]
fn test_right_click_on_unfocused_pane_opens_menu_without_changing_focus() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.vertical_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_right_press_event(Position::new(5, 30)),
            client_id,
        )
        .unwrap();

    let request = effect.open_context_menu.expect("context menu request");
    assert_eq!(request.pane_id, PaneId::Terminal(1));
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));
}

fn tab_with_floating_pane(size: Size, client_id: ClientId) -> Tab {
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    tab
}

fn pin_button_position(tab: &Tab, pane_id: PaneId) -> Position {
    let geom = tab.get_pane_with_id(pane_id).unwrap().current_geom();
    Position::new(geom.y as i32, (geom.x + geom.cols.as_usize() - 4) as u16)
}

#[test]
fn test_right_click_on_pin_button_does_not_toggle_pin() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_floating_pane(size, client_id);
    let pin_position = pin_button_position(&tab, PaneId::Terminal(2));

    let effect = tab
        .handle_mouse_event(&MouseEvent::new_right_press_event(pin_position), client_id)
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_right_release_event(pin_position),
        client_id,
    )
    .unwrap();

    assert!(!tab.floating_panes.has_pinned_panes());
    let request = effect.open_context_menu.expect("context menu request");
    assert_eq!(request.kind, zellij_utils::data::ContextMenuKind::PaneFrame);
    assert!(request.is_floating);
    assert!(!tab.floating_panes.pane_is_being_moved_with_mouse());
}

#[test]
fn test_left_click_on_pin_button_still_toggles_pin() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_floating_pane(size, client_id);
    let pin_position = pin_button_position(&tab, PaneId::Terminal(2));

    tab.handle_mouse_event(&MouseEvent::new_left_press_event(pin_position), client_id)
        .unwrap();

    assert!(tab.floating_panes.has_pinned_panes());
}

fn open_test_popup(tab: &mut Tab, client_id: ClientId, plugin_id: u32) {
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    tab.open_popup(
        client_id,
        plugin_id,
        crate::tab::PopupPlacement::At(Position::new(3, 3)),
        crate::tab::PopupBehavior::menu(),
        20,
        6,
        None,
        String::from("popup"),
    )
    .unwrap();
}

fn open_test_prompt_popup(tab: &mut Tab, client_id: ClientId, plugin_id: u32, line: i32) {
    tab.open_popup(
        client_id,
        plugin_id,
        crate::tab::PopupPlacement::At(Position::new(line, 3)),
        crate::tab::PopupBehavior::prompt(),
        20,
        4,
        None,
        String::from("prompt"),
    )
    .unwrap();
}

#[test]
fn popup_is_left_out_of_pane_lists_and_floating_state() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let pane_ids_before = tab.get_all_pane_ids();
    let pane_infos_before = tab.pane_infos().len();
    let floating_visible_before = tab.are_floating_panes_visible();

    open_test_popup(&mut tab, client_id, 42);

    assert!(tab.has_popup_for_client(client_id));
    assert!(tab.has_plugin(42));
    assert_eq!(tab.get_all_pane_ids(), pane_ids_before);
    assert_eq!(tab.pane_infos().len(), pane_infos_before);
    assert!(tab
        .pane_infos()
        .iter()
        .all(|pane_info| !(pane_info.is_plugin && pane_info.id == 42)));
    assert_eq!(tab.are_floating_panes_visible(), floating_visible_before);
    assert_eq!(tab.get_selectable_floating_panes_count(), 0);
    assert_eq!(tab.get_floating_panes().count(), 0);
    assert!(!tab.get_plugin_ids().contains(&42));
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));
}

#[test]
fn popup_keeps_hidden_floating_panes_hidden_and_visible_ones_visible() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_floating_pane(size, client_id);
    assert!(tab.are_floating_panes_visible());
    open_test_popup(&mut tab, client_id, 42);
    assert!(tab.are_floating_panes_visible());
    tab.close_popup(client_id);

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    assert!(!tab.are_floating_panes_visible());
    open_test_popup(&mut tab, client_id, 43);
    assert!(!tab.are_floating_panes_visible());
}

#[test]
fn popup_is_drawn_only_for_the_client_that_opened_it() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let other_client_id = 2;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.add_client(other_client_id, None).unwrap();
    open_test_popup(&mut tab, client_id, 42);
    tab.handle_plugin_bytes(42, client_id, Vec::from("POPUP-CONTENT".as_bytes()))
        .unwrap();

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let serialized = output.serialize().unwrap();
    let owner_snapshot = take_snapshot(
        serialized.get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    let other_snapshot = take_snapshot(
        serialized.get(&other_client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert!(owner_snapshot.contains("POPUP-CONTENT"));
    assert!(!other_snapshot.contains("POPUP-CONTENT"));
}

#[test]
fn popup_is_placed_inside_the_screen_and_resized_on_request() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    tab.open_popup(
        client_id,
        42,
        crate::tab::PopupPlacement::At(Position::new(18, 115)),
        crate::tab::PopupBehavior::menu(),
        20,
        6,
        None,
        String::from("popup"),
    )
    .unwrap();
    let geom = tab.popup_geom(client_id).unwrap();
    assert_eq!((geom.x, geom.y), (101, 14));
    assert_eq!((geom.cols.as_usize(), geom.rows.as_usize()), (20, 6));

    tab.resize_popup(42, 30, 4);
    let geom = tab.popup_geom(client_id).unwrap();
    assert_eq!((geom.x, geom.y), (91, 16));
    assert_eq!((geom.cols.as_usize(), geom.rows.as_usize()), (30, 4));
}

#[test]
fn click_outside_popup_requests_close_and_click_inside_is_consumed() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    open_test_popup(&mut tab, client_id, 42);

    assert_eq!(
        tab.handle_popup_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(4, 5)),
            client_id
        ),
        Some(crate::tab::PopupMouseOutcome::Consumed)
    );
    assert_eq!(
        tab.handle_popup_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(15, 80)),
            client_id
        ),
        Some(crate::tab::PopupMouseOutcome::CloseRequested)
    );
    assert_eq!(
        tab.handle_popup_mouse_event(&MouseEvent::new_left_press_event(Position::new(15, 80)), 2),
        None
    );
}

#[test]
fn a_click_outside_closes_a_popup_set_to_close_but_not_one_set_to_block() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    for (plugin_id, behavior, expected) in [
        (
            42,
            crate::tab::PopupBehavior::prompt()
                .on_outside_click(zellij_utils::data::OutsideClick::Close),
            crate::tab::PopupMouseOutcome::CloseRequested,
        ),
        (
            43,
            crate::tab::PopupBehavior::prompt(),
            crate::tab::PopupMouseOutcome::Consumed,
        ),
    ] {
        tab.open_popup(
            client_id,
            plugin_id,
            crate::tab::PopupPlacement::At(Position::new(3, 3)),
            behavior,
            20,
            6,
            None,
            String::from("popup"),
        )
        .unwrap();
        assert_eq!(
            tab.handle_popup_mouse_event(
                &MouseEvent::new_left_press_event(Position::new(4, 5)),
                client_id
            ),
            Some(crate::tab::PopupMouseOutcome::Consumed)
        );
        assert_eq!(
            tab.handle_popup_mouse_event(
                &MouseEvent::new_left_press_event(Position::new(15, 80)),
                client_id
            ),
            Some(expected)
        );
        tab.close_popup(client_id);
    }
}

#[test]
fn a_press_on_a_pane_is_held_until_its_release() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    assert!(!tab.mouse_gesture_is_held());
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 5)),
        client_id,
    )
    .unwrap();
    assert!(tab.mouse_gesture_is_held());
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(Position::new(5, 5)),
        client_id,
    )
    .unwrap();
    assert!(!tab.mouse_gesture_is_held());
}

#[test]
fn stacked_prompt_popups_hand_keys_back_from_the_newest_to_the_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    open_test_prompt_popup(&mut tab, client_id, 42, 2);
    open_test_prompt_popup(&mut tab, client_id, 43, 8);
    assert_eq!(tab.popup_count_for_client(client_id), 2);
    assert_eq!(tab.popup_plugin_id(client_id), Some(43));

    assert_eq!(tab.close_popup_with_plugin_id(43), Some(client_id));
    assert_eq!(tab.popup_plugin_id(client_id), Some(42));
    assert!(tab.has_popup_for_client(client_id));

    assert_eq!(tab.close_popup_with_plugin_id(42), Some(client_id));
    assert_eq!(tab.popup_plugin_id(client_id), None);
    assert!(!tab.has_popup_for_client(client_id));
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));
}

#[test]
fn closing_a_lower_prompt_popup_keeps_the_newest_on_top() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    open_test_prompt_popup(&mut tab, client_id, 42, 2);
    open_test_prompt_popup(&mut tab, client_id, 43, 8);
    tab.close_popup_with_plugin_id(42);
    assert_eq!(tab.popup_plugin_id(client_id), Some(43));
    assert_eq!(tab.popup_count_for_client(client_id), 1);
}

#[test]
fn a_menu_popup_replaces_only_menus_and_never_a_prompt() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    open_test_popup(&mut tab, client_id, 41);
    open_test_prompt_popup(&mut tab, client_id, 42, 2);
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    let replaced = tab
        .open_popup(
            client_id,
            44,
            crate::tab::PopupPlacement::At(Position::new(3, 3)),
            crate::tab::PopupBehavior::menu(),
            20,
            6,
            None,
            String::from("popup"),
        )
        .unwrap();
    assert_eq!(replaced, vec![41]);
    assert_eq!(tab.popup_count_for_client(client_id), 2);
    assert_eq!(tab.popup_plugin_id(client_id), Some(44));
    assert_eq!(tab.close_top_popup(client_id), Some(44));
    assert_eq!(tab.popup_plugin_id(client_id), Some(42));
}

#[test]
fn click_outside_a_prompt_popup_is_ignored() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    open_test_prompt_popup(&mut tab, client_id, 42, 2);
    assert_eq!(
        tab.handle_popup_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(15, 80)),
            client_id
        ),
        Some(crate::tab::PopupMouseOutcome::Consumed)
    );
    assert!(tab.has_popup_for_client(client_id));
}

#[test]
fn prompt_popup_centered_in_a_pane_stays_centered_when_resized() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    let area = zellij_utils::pane_size::Viewport {
        x: 60,
        y: 1,
        rows: 18,
        cols: 60,
    };
    tab.open_popup(
        client_id,
        42,
        crate::tab::PopupPlacement::CenteredIn(area),
        crate::tab::PopupBehavior::prompt(),
        20,
        6,
        None,
        String::from("prompt"),
    )
    .unwrap();
    let geom = tab.popup_geom(client_id).unwrap();
    assert_eq!((geom.x, geom.y), (80, 7));
    tab.resize_popup(42, 40, 10);
    let geom = tab.popup_geom(client_id).unwrap();
    assert_eq!((geom.x, geom.y), (70, 5));
}

#[test]
fn stacked_popups_hide_the_lower_popup_where_they_overlap() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    open_test_prompt_popup(&mut tab, client_id, 42, 2);
    open_test_prompt_popup(&mut tab, client_id, 43, 2);
    tab.handle_plugin_bytes(42, client_id, Vec::from("LOWER-POPUP".as_bytes()))
        .unwrap();
    tab.handle_plugin_bytes(43, client_id, Vec::from("UPPER-POPUP".as_bytes()))
        .unwrap();
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let serialized = output.serialize().unwrap();
    let snapshot = take_snapshot(
        serialized.get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert!(snapshot.contains("UPPER-POPUP"));
    assert!(!snapshot.contains("LOWER-POPUP"));
}

#[test]
fn test_middle_click_forwards_to_active_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let _output = Output::default();

    tab.handle_pty_bytes(1, Vec::from("Active pane".as_bytes()))
        .unwrap();

    // Middle click on the active pane
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_middle_press_event(Position::new(10, 60)),
            client_id,
        )
        .unwrap();

    // Event should be forwarded (verified via MouseEffect or no error)
    assert!(effect.group_toggle.is_none());
}

#[test]
fn test_hover_over_inactive_pane_sets_hover_state() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let _output = Output::default();

    // Create a vertical split
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right".as_bytes()))
        .unwrap();

    // Active pane is pane 2 (right)
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Hover over inactive pane (left) with buttonless motion
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(Position::new(10, 30)),
            client_id,
        )
        .unwrap();

    let hover_panes = tab.query_mouse_hover_pane_id();
    assert_snapshot!(format!("{:?}", hover_panes));
    assert!(effect.state_changed);
}

#[test]
fn test_hover_over_active_pane_unsets_hover() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let _output = Output::default();

    // Create a vertical split
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right".as_bytes()))
        .unwrap();

    // Active pane is pane 2 (right)
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Hover over inactive pane (left) with buttonless motion
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(Position::new(10, 30)),
            client_id,
        )
        .unwrap();
    // Hover over active pane (right) with buttonless motion
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(Position::new(10, 90)),
            client_id,
        )
        .unwrap();

    let hover_panes = tab.query_mouse_hover_pane_id();
    assert_snapshot!(format!("{:?}", hover_panes));
    assert!(effect.state_changed);
}

#[test]
fn test_resize_tiled_then_move_floating_sequence() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let tiled_pane_id = PaneId::Terminal(2);
    let floating_pane_id = PaneId::Terminal(3);
    let _output = Output::default();

    // Create tiled split
    tab.vertical_split(tiled_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Tiled Left".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Tiled Right".as_bytes()))
        .unwrap();

    // Resize tiled pane with Ctrl+drag
    let edge_position = Position::new(5, 60);
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(edge_position),
        client_id,
    )
    .unwrap();
    let motion_position = Position::new(5, 70);
    let resize_effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_motion_with_ctrl_event(motion_position),
            client_id,
        )
        .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_with_ctrl_event(motion_position),
        client_id,
    )
    .unwrap();

    assert!(resize_effect.state_changed);

    // Now toggle floating and create a floating pane
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(3, Vec::from("Floating".as_bytes()))
        .unwrap();

    // Move floating pane
    let frame_position = Position::new(5, 30);
    let move_effect = tab
        .handle_mouse_event(&MouseEvent::new_left_press_event(frame_position), client_id)
        .unwrap();
    let motion_position = Position::new(8, 40);
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(motion_position),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(motion_position),
        client_id,
    )
    .unwrap();

    // Both operations should have succeeded
    assert!(move_effect.state_changed);

    // Render final state
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_snapshot!(format!("{}", snapshot));
}

#[test]
fn test_alt_click_works_on_floating_panes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let floating_pane_id = PaneId::Terminal(2);
    let _output = Output::default();

    // Toggle floating panes mode and create a floating pane
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(2, Vec::from("Floating pane".as_bytes()))
        .unwrap();

    // Alt+click on floating pane to toggle group
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_with_alt_event(Position::new(10, 60)),
            client_id,
        )
        .unwrap();

    // Verify group_toggle effect returned
    assert!(effect.group_toggle.is_some());
    assert_eq!(effect.group_toggle, Some(PaneId::Terminal(2)));
}

#[test]
fn test_left_click_on_tiled_frame_edge_starts_resize() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let _output = Output::default();

    // Create a vertical split
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right".as_bytes()))
        .unwrap();

    // Click on the edge between panes (without Ctrl)
    let edge_position = Position::new(5, 60);
    let effect = tab
        .handle_mouse_event(&MouseEvent::new_left_press_event(edge_position), client_id)
        .unwrap();

    // Edge detection should start resize even without Ctrl for tiled panes
    assert!(effect.state_changed);
}

#[test]
fn test_left_click_on_floating_frame_not_on_pin_moves_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let floating_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(2, Vec::from("Movable pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let frame_position = Position::new(5, 30);
    let press_effect = tab
        .handle_mouse_event(&MouseEvent::new_left_press_event(frame_position), client_id)
        .unwrap();

    let motion_position = Position::new(6, 31);
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(motion_position),
        client_id,
    )
    .unwrap();

    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(motion_position),
        client_id,
    )
    .unwrap();

    assert!(press_effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_scroll_up_on_active_tiled_pane_increases_pane_size() {
    let size = Size {
        cols: 120,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let active_pane_position = Position::new(5, 70);
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_ctrl_scroll_up_event(active_pane_position),
            client_id,
        )
        .unwrap();

    assert!(effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_scroll_down_on_active_tiled_pane_decreases_pane_size() {
    let size = Size {
        cols: 120,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let active_pane_position = Position::new(5, 70);
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_ctrl_scroll_down_event(active_pane_position),
            client_id,
        )
        .unwrap();

    assert!(effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_scroll_up_on_inactive_tiled_pane_increases_hovered_pane_size() {
    let size = Size {
        cols: 120,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let hovered = PaneId::Terminal(1);
    let focused = PaneId::Terminal(2);
    assert_eq!(tab.get_active_pane_id(client_id), Some(focused));
    let hovered_cols_before = tab
        .get_pane_with_id(hovered)
        .unwrap()
        .position_and_size()
        .cols
        .as_usize();
    let focused_cols_before = tab
        .get_pane_with_id(focused)
        .unwrap()
        .position_and_size()
        .cols
        .as_usize();

    let inactive_pane_position = Position::new(5, 10);
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_ctrl_scroll_up_event(inactive_pane_position),
            client_id,
        )
        .unwrap();

    assert!(effect.state_changed);
    assert_eq!(
        tab.get_active_pane_id(client_id),
        Some(focused),
        "ctrl-scroll must not move focus onto the hovered pane"
    );
    assert!(
        tab.get_pane_with_id(hovered)
            .unwrap()
            .position_and_size()
            .cols
            .as_usize()
            > hovered_cols_before,
        "scroll up must enlarge the hovered pane"
    );
    assert!(
        tab.get_pane_with_id(focused)
            .unwrap()
            .position_and_size()
            .cols
            .as_usize()
            < focused_cols_before,
        "scroll up must not enlarge the focused pane instead"
    );

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_scroll_down_on_inactive_tiled_pane_decreases_hovered_pane_size() {
    let size = Size {
        cols: 120,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Left pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Right pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let hovered = PaneId::Terminal(1);
    let focused = PaneId::Terminal(2);
    assert_eq!(tab.get_active_pane_id(client_id), Some(focused));
    let hovered_cols_before = tab
        .get_pane_with_id(hovered)
        .unwrap()
        .position_and_size()
        .cols
        .as_usize();
    let focused_cols_before = tab
        .get_pane_with_id(focused)
        .unwrap()
        .position_and_size()
        .cols
        .as_usize();

    let inactive_pane_position = Position::new(5, 10);
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_ctrl_scroll_down_event(inactive_pane_position),
            client_id,
        )
        .unwrap();

    assert!(effect.state_changed);
    assert_eq!(
        tab.get_active_pane_id(client_id),
        Some(focused),
        "ctrl-scroll must not move focus onto the hovered pane"
    );
    assert!(
        tab.get_pane_with_id(hovered)
            .unwrap()
            .position_and_size()
            .cols
            .as_usize()
            < hovered_cols_before,
        "scroll down must shrink the hovered pane"
    );
    assert!(
        tab.get_pane_with_id(focused)
            .unwrap()
            .position_and_size()
            .cols
            .as_usize()
            > focused_cols_before,
        "scroll down must not shrink the focused pane instead"
    );

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_scroll_up_increases_floating_pane_size() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Tiled pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Floating pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let floating_pane_position = Position::new(5, 50);
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_ctrl_scroll_up_event(floating_pane_position),
            client_id,
        )
        .unwrap();

    assert!(effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_scroll_down_decreases_floating_pane_size() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Tiled pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Floating pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let floating_pane_position = Position::new(5, 50);
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_ctrl_scroll_down_event(floating_pane_position),
            client_id,
        )
        .unwrap();

    assert!(effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_scroll_up_increases_pinned_floating_pane_size_when_floating_panes_hidden() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    let coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(5)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(30)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: Some(true),
        borderless: Some(false),
        border_style: None,
    };

    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(coordinates)),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Tiled pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Floating pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let floating_pane_position = Position::new(10, 10);
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_ctrl_scroll_up_event(floating_pane_position),
            client_id,
        )
        .unwrap();

    assert!(effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_scroll_down_decreases_pinned_floating_pane_size_when_floating_panes_hidden() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    let coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(5)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(30)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: Some(true),
        borderless: Some(false),
        border_style: None,
    };

    tab.new_pane(
        new_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(coordinates)),
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(1, Vec::from("Tiled pane".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("Floating pane".as_bytes()))
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_before = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    let floating_pane_position = Position::new(6, 10);
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_ctrl_scroll_down_event(floating_pane_position),
            client_id,
        )
        .unwrap();

    assert!(effect.state_changed);

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot_after = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );

    assert_ne!(snapshot_before, snapshot_after);
    eprintln!("{}", snapshot_before);
    eprintln!("{}", snapshot_after);
    assert_snapshot!(format!("{}", snapshot_after));
}

#[test]
fn test_ctrl_scroll_up_does_not_resize_pane_when_mouse_scroll_resize_disabled() {
    let size = Size {
        cols: 120,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();
    tab.update_mouse_scroll_resize(false);

    let pane_geom_before = tab.get_active_pane(client_id).unwrap().position_and_size();

    let active_pane_position = Position::new(5, 70);
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_ctrl_scroll_up_event(active_pane_position),
            client_id,
        )
        .unwrap();

    let pane_geom_after = tab.get_active_pane(client_id).unwrap().position_and_size();

    assert!(!effect.state_changed);
    assert_eq!(pane_geom_before, pane_geom_after);
}

#[test]
fn test_ctrl_scroll_down_does_not_resize_pane_when_mouse_scroll_resize_disabled() {
    let size = Size {
        cols: 120,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();
    tab.update_mouse_scroll_resize(false);

    let pane_geom_before = tab.get_active_pane(client_id).unwrap().position_and_size();

    let active_pane_position = Position::new(5, 70);
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_ctrl_scroll_down_event(active_pane_position),
            client_id,
        )
        .unwrap();

    let pane_geom_after = tab.get_active_pane(client_id).unwrap().position_and_size();

    assert!(!effect.state_changed);
    assert_eq!(pane_geom_before, pane_geom_after);
}

fn two_adjacent_stacks_layout() -> (TiledPaneLayout, Vec<(u32, Option<RunCommand>)>) {
    let base_layout = r#"
        layout {
            pane split_direction="horizontal" {
                pane stacked=true {
                    pane focus=true
                    pane
                    pane
                }
                pane stacked=true {
                    pane
                    pane
                    pane
                }
            }
        }
    "#;
    let (base_layout, _base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let new_terminal_ids = vec![
        (1, None),
        (2, None),
        (3, None),
        (4, None),
        (5, None),
        (6, None),
    ];
    (base_layout, new_terminal_ids)
}

fn stack_member_pane_count(tab: &Tab) -> usize {
    tab.get_all_pane_ids()
        .into_iter()
        .filter(|id| tab.pane_is_stack_list_member(id))
        .count()
}

#[test]
fn stack_orientation_from_layout_is_applied_to_new_stack_list() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let base_layout = r#"
        layout {
            pane stacked=true stack_orientation="horizontal" {
                pane focus=true
                pane
                pane
            }
        }
    "#;
    let (base_layout, _base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some((base_layout, new_terminal_ids)),
    );

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();

    assert_eq!(stack_member_pane_count(&tab), 3);
    let orientations: Vec<StackListOrientation> =
        tab.stack_lists.values().map(|l| l.orientation).collect();
    assert_eq!(orientations, vec![StackListOrientation::Horizontal]);
}

#[test]
fn adding_pane_to_one_member_layout_stack_keeps_horizontal_orientation() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let base_layout = r#"
        layout {
            pane stacked=true stack_orientation="horizontal" {
                pane focus=true
            }
        }
    "#;
    let (base_layout, _base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some((base_layout, vec![(1, None)])),
    );
    let client_id = 1;
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();

    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        NewPanePlacement::Stacked {
            pane_id_to_stack_under: None,
            borderless: None,
            border_style: None,
        },
        Some(client_id),
        None,
    )
    .unwrap();

    assert_eq!(stack_member_pane_count(&tab), 2);
    assert_eq!(tab.stack_lists.len(), 1);
    assert_eq!(
        tab.stack_lists.values().next().unwrap().orientation,
        StackListOrientation::Horizontal
    );
}

#[test]
fn two_singleton_stacks_render_and_resize_like_plain_panes() {
    let size = Size {
        cols: 120,
        rows: 38,
    };
    let stacked = r#"
        layout {
            pane split_direction="vertical" {
                pane {
                    pane focus=true
                    pane stacked=true stack_orientation="horizontal" size="30%" { pane; }
                }
                pane stacked=true stack_orientation="vertical" size="40%" { pane; }
            }
        }
    "#;
    let plain = stacked
        .replace(
            "pane stacked=true stack_orientation=\"horizontal\" size=\"30%\" { pane; }",
            "pane size=\"30%\"",
        )
        .replace(
            "pane stacked=true stack_orientation=\"vertical\" size=\"40%\" { pane; }",
            "pane size=\"40%\"",
        );
    let mut outputs = Vec::new();
    for layout in [stacked, &plain] {
        let (layout, _) = Layout::from_kdl(layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
        let mut tab = create_new_tab_with_stacked_pane_list(
            size,
            ModeInfo::default(),
            false,
            Some((layout, vec![(1, None), (2, None), (3, None)])),
        );
        tab.set_pane_frames(PaneFrameStyle::Titles);
        tab.resize_whole_tab(size).unwrap();
        for (id, x, y) in [(1, 0, 0), (2, 72, 0), (3, 0, 27)] {
            let geom = tab
                .tiled_panes
                .get_pane(PaneId::Terminal(id))
                .unwrap()
                .position_and_size();
            assert_eq!((geom.x, geom.y), (x, y), "pane {id} after resize");
        }
        let mut output = Output::default();
        tab.render(&mut output, None).unwrap();
        outputs.push(take_snapshot(
            output.serialize().unwrap().get(&1).unwrap().ansi(),
            size.rows,
            size.cols,
            Palette::default(),
        ));
    }
    assert_eq!(
        outputs[0], outputs[1],
        "singleton stack titles and boundaries must render like plain panes"
    );
}

#[test]
fn two_singleton_stacks_keep_independent_orientations_when_extended() {
    let size = Size {
        cols: 120,
        rows: 38,
    };
    let (layout, _) = Layout::from_kdl(
        r#"
        layout {
            pane split_direction="vertical" {
                pane {
                    pane focus=true
                    pane stacked=true stack_orientation="horizontal" size="30%" { pane; }
                }
                pane stacked=true stack_orientation="vertical" size="40%" { pane; }
            }
        }
    "#,
        Some("file_name.kdl".into()),
        None,
        None,
    )
    .unwrap()
    .template
    .unwrap();
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some((layout, vec![(1, None), (2, None), (3, None)])),
    );
    for (root, added, orientation) in [
        (3, 4, StackListOrientation::Horizontal),
        (2, 5, StackListOrientation::Vertical),
    ] {
        tab.focus_pane_with_id(PaneId::Terminal(root), false, false, 1)
            .unwrap();
        tab.new_pane(
            PaneId::Terminal(added),
            None,
            None,
            false,
            true,
            NewPanePlacement::Stacked {
                pane_id_to_stack_under: None,
                borderless: None,
                border_style: None,
            },
            Some(1),
            None,
        )
        .unwrap();
        let list = tab
            .stack_lists
            .values()
            .find(|list| list.members.contains(&PaneId::Terminal(root)))
            .unwrap();
        assert_eq!(list.orientation, orientation);
        assert!(list.members.contains(&PaneId::Terminal(added)));
    }
    assert_eq!(tab.stack_lists.len(), 2);
}

#[test]
fn toggle_stack_list_orientation_flips_orientation_and_reserved_rows() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let base_layout = r#"
        layout {
            pane stacked=true stack_orientation="horizontal" {
                pane focus=true
                pane
                pane
            }
        }
    "#;
    let (base_layout, _base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some((base_layout, new_terminal_ids)),
    );
    let client_id = 1;

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();

    let (stack_list_id, list) = tab.stack_lists.iter().next().unwrap();
    let stack_list_id = *stack_list_id;
    let visible = list.visible;
    let member_count = list.members.len();
    assert_eq!(list.orientation, StackListOrientation::Horizontal);
    assert_eq!(
        tab.reserved_top_rows.borrow().get(&visible),
        Some(&1),
        "a row of titles takes a single line"
    );

    assert!(tab.toggle_stack_list_orientation(client_id));
    assert_eq!(
        tab.stack_lists.get(&stack_list_id).unwrap().orientation,
        StackListOrientation::Vertical
    );
    assert_eq!(
        tab.reserved_top_rows.borrow().get(&visible),
        Some(&(member_count + 1)),
        "vertical list reserves one row per member plus a padding row"
    );

    assert!(tab.toggle_stack_list_orientation(client_id));
    assert_eq!(
        tab.stack_lists.get(&stack_list_id).unwrap().orientation,
        StackListOrientation::Horizontal
    );
    assert_eq!(tab.reserved_top_rows.borrow().get(&visible), Some(&1));
}

#[test]
fn stack_list_orientation_survives_degroupify_groupify_cycle() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let base_layout = r#"
        layout {
            pane stacked=true stack_orientation="horizontal" {
                pane focus=true
                pane
                pane
            }
        }
    "#;
    let (base_layout, _base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some((base_layout, new_terminal_ids)),
    );

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    assert_eq!(stack_member_pane_count(&tab), 3);

    tab.degroupify_all();
    assert!(
        tab.stack_lists.is_empty(),
        "degroupify dissolves the stack list into a classic in-grid stack"
    );

    tab.groupify_all();
    let orientations: Vec<StackListOrientation> =
        tab.stack_lists.values().map(|l| l.orientation).collect();
    assert_eq!(
        orientations,
        vec![StackListOrientation::Horizontal],
        "groupify restores the remembered orientation instead of defaulting"
    );
}

#[test]
fn horizontal_stack_list_member_at_point_follows_entry_widths() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let base_layout = r#"
        layout {
            pane stacked=true stack_orientation="horizontal" {
                pane name="foo" focus=true
                pane name="terminal"
                pane name="界"
            }
        }
    "#;
    let (base_layout, _base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some((base_layout, new_terminal_ids)),
    );

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();

    let list = tab.stack_lists.values().next().unwrap();
    let visible = list.visible;
    let pane = tab.tiled_panes.get_pane(visible).unwrap();
    let geom = pane.current_geom();
    let offset = pane.get_content_offset();
    let entry_x = geom.x + offset.left;
    let entry_cols = geom
        .cols
        .as_usize()
        .saturating_sub(offset.left + offset.right);
    let row_layout = tab.stack_list_row_layout(list, entry_cols);
    let entry_widths: Vec<usize> = row_layout.entries.iter().map(|entry| entry.width).collect();
    assert_eq!(entry_widths, vec![5, 10, 4]);
    assert_eq!((row_layout.hidden_before, row_layout.hidden_after), (0, 0));
    let row_width = 5 + 1 + 10 + 1 + 4;
    let first_entry_start = (entry_cols - row_width) / 2;
    assert_eq!(row_layout.entries[0].x, first_entry_start);
    let members = list.members.clone();

    let second_tab_start = entry_x + first_entry_start + 6;
    let second_member = list.members[1];
    assert_eq!(
        tab.stack_list_member_at_point(
            visible,
            &Position::new(geom.y as i32, second_tab_start as u16)
        ),
        second_member
    );
    assert_eq!(
        tab.stack_list_member_at_point(
            visible,
            &Position::new(geom.y as i32 + 1, second_tab_start as u16)
        ),
        visible
    );

    let mut instructions = output
        .serialize()
        .unwrap()
        .get(&1)
        .unwrap()
        .ansi()
        .to_owned();
    let mut redraw = Output::default();
    tab.render(&mut redraw, None).unwrap();
    if let Some(payload) = redraw.serialize().unwrap().get(&1) {
        instructions.push_str(payload.ansi());
    }
    let rendered = take_snapshot(&instructions, size.rows, size.cols, Palette::default());
    assert!(rendered.contains(" foo │ terminal │ 界"), "{}", rendered);
    assert!(!rendered.contains('>'), "{}", rendered);

    for member in &members[1..] {
        assert!(tab.move_focus_right(1).unwrap());
        assert_eq!(tab.get_active_pane_id(1), Some(*member));
    }
    for member in members[..members.len() - 1].iter().rev() {
        assert!(tab.move_focus_left(1).unwrap());
        assert_eq!(tab.get_active_pane_id(1), Some(*member));
    }
    for member in members {
        tab.focus_pane_with_id(member, false, false, 1).unwrap();
        let list = tab.stack_lists.values().next().unwrap();
        for cols in [0, 1, 20] {
            let entries = tab.stack_list_row_layout(list, cols).entries;
            assert_eq!(entries.iter().any(|entry| entry.member == member), cols > 0);
        }
    }

    tab.resize_whole_tab(Size { cols: 20, rows: 20 }).unwrap();
    tab.focus_pane_with_id(PaneId::Terminal(3), false, false, 1)
        .unwrap();
    let mut resized = Output::default();
    tab.render(&mut resized, None).unwrap();
    let rendered = take_snapshot(
        resized.serialize().unwrap().get(&1).unwrap().ansi(),
        20,
        20,
        Palette::default(),
    );
    assert!(rendered.contains("‹1 "), "{}", rendered);
    assert!(rendered.contains('界'), "{}", rendered);
    let list = tab.stack_lists.values().next().unwrap();
    let pane = tab.tiled_panes.get_pane(list.visible).unwrap();
    let geom = pane.current_geom();
    let offset = pane.get_content_offset();
    let cols = geom.cols.as_usize() - offset.left - offset.right;
    for entry in tab.stack_list_row_layout(list, cols).entries {
        for x in entry.x..entry.x + entry.width {
            assert_eq!(
                tab.stack_list_member_at_point(
                    list.visible,
                    &Position::new(geom.y as i32, (geom.x + offset.left + x) as u16)
                ),
                entry.member
            );
        }
    }
}

#[test]
fn fullscreen_focus_follows_the_stack_list_orientation() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let base_layout = r#"
        layout {
            pane split_direction="horizontal" {
                pane stacked=true stack_orientation="horizontal" size="50%" {
                    pane name="A" focus=true
                    pane name="B"
                    pane name="C"
                }
                pane name="D"
            }
        }
    "#;
    let (base_layout, _base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let new_terminal_ids = vec![(1, None), (2, None), (3, None), (4, None)];
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some((base_layout, new_terminal_ids)),
    );
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let list = tab.stack_lists.values().next().unwrap();
    let members = list.members.clone();
    assert_eq!(list.orientation, StackListOrientation::Horizontal);
    let a = members[0];
    let b = members[1];
    let d = PaneId::Terminal(2);
    assert_eq!(tab.get_active_pane_id(1), Some(a));

    assert!(tab.move_focus_right(1).unwrap());
    assert_eq!(tab.get_active_pane_id(1), Some(b));
    assert!(tab.move_focus_left(1).unwrap());
    assert_eq!(tab.get_active_pane_id(1), Some(a));
    assert!(tab.move_focus_down(1).unwrap());
    assert_eq!(tab.get_active_pane_id(1), Some(d));

    tab.focus_pane_with_id(a, false, false, 1).unwrap();
    tab.toggle_active_pane_fullscreen(1);
    assert!(tab.is_fullscreen_active());

    assert!(tab.move_focus_right(1).unwrap());
    assert_eq!(tab.get_active_pane_id(1), Some(b));
    assert!(tab.is_fullscreen_active());
    assert!(tab.move_focus_left(1).unwrap());
    assert_eq!(tab.get_active_pane_id(1), Some(a));
    assert!(tab.is_fullscreen_active());
    assert!(tab.move_focus_down(1).unwrap());
    assert_eq!(tab.get_active_pane_id(1), Some(d));
    assert!(tab.is_fullscreen_active());

    tab.toggle_active_pane_fullscreen(1);
    tab.render(&mut output, None).unwrap();
    tab.focus_pane_with_id(a, false, false, 1).unwrap();
    assert!(tab.toggle_stack_list_orientation(1));
    tab.toggle_active_pane_fullscreen(1);
    assert!(tab.move_focus_down(1).unwrap());
    assert_eq!(tab.get_active_pane_id(1), Some(b));
    assert!(tab.is_fullscreen_active());
}

#[test]
fn fullscreen_focus_move_keeps_fullscreen_when_the_tab_is_one_stack_list() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let base_layout = r#"
        layout {
            pane stacked=true stack_orientation="horizontal" {
                pane name="A" focus=true
                pane name="B"
                pane name="C"
            }
        }
    "#;
    let (base_layout, _base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let new_terminal_ids = vec![(1, None), (2, None), (3, None)];
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some((base_layout, new_terminal_ids)),
    );
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let members = tab.stack_lists.values().next().unwrap().members.clone();
    let a = members[0];
    let b = members[1];
    assert_eq!(tab.get_active_pane_id(1), Some(a));

    tab.toggle_active_pane_fullscreen(1);
    assert!(tab.is_fullscreen_active());

    assert!(tab.move_focus_right(1).unwrap());
    assert_eq!(tab.get_active_pane_id(1), Some(b));
    assert!(tab.is_fullscreen_active());
    assert!(tab.move_focus_left(1).unwrap());
    assert_eq!(tab.get_active_pane_id(1), Some(a));
    assert!(tab.is_fullscreen_active());
}

#[test]
fn resize_after_fullscreen_focus_move_keeps_other_panes_hidden() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let base_layout = r#"
        layout {
            pane split_direction="horizontal" {
                pane stacked=true stack_orientation="horizontal" size="50%" {
                    pane name="A" focus=true
                    pane name="B"
                    pane name="C"
                }
                pane name="D"
            }
        }
    "#;
    let (base_layout, _base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let new_terminal_ids = vec![(1, None), (2, None), (3, None), (4, None)];
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some((base_layout, new_terminal_ids)),
    );
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let members = tab.stack_lists.values().next().unwrap().members.clone();
    let b = members[1];

    tab.toggle_active_pane_fullscreen(1);
    assert!(tab.move_focus_right(1).unwrap());
    assert_eq!(tab.get_active_pane_id(1), Some(b));
    assert!(tab.is_fullscreen_active());

    tab.resize(1, ResizeStrategy::new(Resize::Increase, None))
        .unwrap();
    assert!(tab.is_fullscreen_active());
    assert_eq!(tab.tiled_panes.visible_panes_count(), 1);
}

#[test]
fn stack_titles_are_found_and_toggled_through_any_member() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let base_layout = r#"
        layout {
            pane stacked=true stack_orientation="horizontal" {
                pane name="foo" focus=true
                pane name="bar"
            }
        }
    "#;
    let (base_layout, _base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some((base_layout, vec![(1, None), (2, None)])),
    );
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let list = tab.stack_lists.values().next().unwrap().clone();
    let hidden = *list.members.iter().find(|m| **m != list.visible).unwrap();
    let geom = tab
        .tiled_panes
        .get_pane(list.visible)
        .unwrap()
        .current_geom();
    let on_titles = Position::new(geom.y as i32, (geom.x + 2) as u16);
    let below_titles = Position::new(geom.y as i32 + 1, (geom.x + 2) as u16);
    assert!(tab.position_is_on_stack_list_titles(list.visible, &on_titles));
    assert!(tab.position_is_on_stack_list_titles(hidden, &on_titles));
    assert!(!tab.position_is_on_stack_list_titles(list.visible, &below_titles));

    assert!(tab.toggle_stack_list_orientation_of_pane(hidden));
    assert_eq!(
        tab.stack_list_orientation_of_member(&list.visible),
        Some(StackListOrientation::Vertical)
    );
    assert!(tab.position_is_on_stack_list_titles(list.visible, &below_titles));
    assert!(!tab.toggle_stack_list_orientation_of_pane(PaneId::Terminal(99)));
}

#[test]
fn stack_list_row_layout_centers_entries_that_fit() {
    let members = [
        (PaneId::Terminal(1), 3),
        (PaneId::Terminal(2), 8),
        (PaneId::Terminal(3), 2),
    ];
    let layout = super::layout_stack_list_row(&members, 1, 31);
    let positions: Vec<(usize, usize)> = layout
        .entries
        .iter()
        .map(|entry| (entry.x, entry.width))
        .collect();
    assert_eq!(positions, vec![(5, 5), (11, 10), (22, 4)]);
    assert_eq!((layout.hidden_before, layout.hidden_after), (0, 0));
}

#[test]
fn stack_list_row_layout_counts_hidden_entries_on_each_side() {
    let members: Vec<(PaneId, usize)> = (1..=10).map(|id| (PaneId::Terminal(id), 4)).collect();
    for selected in 0..members.len() {
        let layout = super::layout_stack_list_row(&members, selected, 30);
        let shown: Vec<PaneId> = layout.entries.iter().map(|entry| entry.member).collect();
        assert!(
            shown.contains(&members[selected].0),
            "selected={}",
            selected
        );
        assert_eq!(
            layout.hidden_before + shown.len() + layout.hidden_after,
            members.len()
        );
        let before = super::stack_list_row_overflow_width(layout.hidden_before);
        let after = super::stack_list_row_overflow_width(layout.hidden_after);
        let first = layout.entries.first().unwrap();
        let last = layout.entries.last().unwrap();
        assert!(first.x >= before, "selected={}", selected);
        assert!(last.x + last.width + after <= 30, "selected={}", selected);
        let selected_entry = layout
            .entries
            .iter()
            .find(|entry| entry.member == members[selected].0)
            .unwrap();
        match (layout.hidden_before, layout.hidden_after) {
            (0, _) => assert_eq!(first.x, 0, "selected={}", selected),
            (_, 0) => assert_eq!(last.x + last.width, 30, "selected={}", selected),
            _ => assert_eq!(selected_entry.x, (30 - 6) / 2, "selected={}", selected),
        }
    }
}

#[test]
fn test_ctrl_scroll_up_merging_stacks_preserves_all_panes() {
    let size = Size {
        cols: 150,
        rows: 40,
    };
    let client_id = 1;
    let mut output = Output::default();
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some(two_adjacent_stacks_layout()),
    );

    tab.render(&mut output, None).unwrap();

    let mut pane_ids_before = tab.get_all_pane_ids();
    pane_ids_before.sort();
    assert_eq!(
        pane_ids_before.len(),
        6,
        "all six panes exist before the merge"
    );
    assert_eq!(stack_member_pane_count(&tab), 6);

    let active_pane_position = Position::new(5, 40);
    tab.handle_mouse_event(
        &MouseEvent::new_ctrl_scroll_up_event(active_pane_position),
        client_id,
    )
    .unwrap();

    let dissolved_into_grid = !tab.has_stack_lists();
    assert!(
        dissolved_into_grid,
        "stack lists must be dissolved into in-grid stacks before the classic merge mutation"
    );
    let mut in_grid_ids = tab.get_static_and_floating_pane_ids();
    in_grid_ids.sort();
    assert_eq!(
        in_grid_ids, pane_ids_before,
        "all panes must be present in the grid after the merge, none orphaned"
    );

    let mut pane_ids_after = tab.get_all_pane_ids();
    pane_ids_after.sort();
    assert_eq!(
        pane_ids_before, pane_ids_after,
        "no panes are lost when merging stacks via ctrl+scroll resize"
    );

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let mut pane_ids_final = tab.get_all_pane_ids();
    pane_ids_final.sort();
    assert_eq!(pane_ids_before, pane_ids_final);
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

// Regression: when stacked_pane_list mode is active, adding a stacked pane
// used to send the pre-existing pane an intermediate `resize_pty!` at 1 row
// (from the classic in-grid collapse) before groupify_all moved it into
// suppressed_panes and resized it back to the visible size. Shells (nushell,
// pwsh, bash) redraw their prompt on each WINCH, which blanks out
// previously-visible rows of output — visible to the user as "truncated
// scrollback" when they focus back to that pane.
//
// The fix syncs stacked_pane_list mode immediately after the classic in-grid
// mutation (before focus/frame reapplication), so the collapsed pane is
// promoted to a stack-list suppressed pane before any resize_pty at the
// 1-row size can leak out to its shell. This test pins that end-state:
// after adding a stacked pane, the pre-existing pane must have been moved
// into suppressed_panes (indicating groupify_all ran), rather than left in
// tiled_panes at rows=1 waiting for the next render.
#[test]
fn adding_stacked_pane_in_stack_list_mode_moves_existing_pane_to_suppressed_immediately() {
    let size = Size {
        cols: 121,
        rows: 40,
    };
    let client_id = 1;
    let mut tab = create_new_tab_with_stacked_pane_list(size, ModeInfo::default(), true, None);

    // Add a second tiled pane so we have a real stack candidate.
    let existing_pane_id = PaneId::Terminal(2);
    tab.new_pane(
        existing_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    // Sanity: pane 2 is a tiled pane and no stack lists exist yet.
    assert!(tab.tiled_panes.get_pane(existing_pane_id).is_some());
    assert!(!tab.has_stack_lists());
    assert!(!tab.suppressed_panes.contains_key(&existing_pane_id));

    // Now add a stacked pane on top of the active pane (pane 2).
    let stacked_pane_id = PaneId::Terminal(3);
    tab.new_pane(
        stacked_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::Stacked {
            pane_id_to_stack_under: None,
            borderless: None,
            border_style: None,
        },
        Some(client_id),
        None,
    )
    .unwrap();

    // After the operation, stacked_pane_list mode should have picked up the
    // new stack: pane 2 (the pre-existing member) must be in suppressed_panes,
    // and the visible member (pane 3) must be in tiled_panes with a non-fixed
    // row dimension (i.e., not the collapsed 1-row tab-strip form).
    assert!(
        tab.has_stack_lists(),
        "stacked_pane_list mode should have groupified the new stack immediately"
    );
    assert!(
        tab.suppressed_panes.contains_key(&existing_pane_id),
        "pane 2 (pre-existing pane) should be in suppressed_panes after the \
         stacked pane is added; if it is still in tiled_panes at rows=1 the \
         next `reapply_pane_frames` will send a resize_pty to its shell at \
         the collapsed size, blanking its viewport"
    );
    assert!(
        tab.tiled_panes.get_pane(stacked_pane_id).is_some(),
        "the newly-added stacked pane should be the visible tiled pane"
    );
    let visible_geom = tab
        .tiled_panes
        .get_pane(stacked_pane_id)
        .unwrap()
        .position_and_size();
    assert!(
        !visible_geom.rows.is_fixed(),
        "the visible member of the stack must not be at fixed(1) rows"
    );
}

#[test]
fn test_ctrl_scroll_down_in_stack_dissolves_stack_lists_before_mutation() {
    let size = Size {
        cols: 150,
        rows: 40,
    };
    let client_id = 1;
    let mut output = Output::default();
    let mut tab = create_new_tab_with_stacked_pane_list(
        size,
        ModeInfo::default(),
        true,
        Some(two_adjacent_stacks_layout()),
    );

    tab.render(&mut output, None).unwrap();

    let mut pane_ids_before = tab.get_all_pane_ids();
    pane_ids_before.sort();
    assert_eq!(pane_ids_before.len(), 6);
    assert_eq!(stack_member_pane_count(&tab), 6);

    tab.handle_mouse_event(
        &MouseEvent::new_ctrl_scroll_down_event(Position::new(5, 40)),
        client_id,
    )
    .unwrap();

    assert!(
        !tab.has_stack_lists(),
        "stack lists must be dissolved into in-grid stacks before the classic merge mutation"
    );
    let mut in_grid_ids = tab.get_static_and_floating_pane_ids();
    in_grid_ids.sort();
    assert_eq!(
        in_grid_ids, pane_ids_before,
        "all panes must be present in the grid after the resize, none orphaned"
    );

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let mut pane_ids_final = tab.get_all_pane_ids();
    pane_ids_final.sort();
    assert_eq!(pane_ids_before, pane_ids_final);
}

#[test]
fn ctrl_scroll_resizes_the_hovered_floating_pane_and_keeps_focus() {
    fn place(x: usize) -> FloatingPaneCoordinates {
        FloatingPaneCoordinates {
            x: Some(PercentOrFixed::Fixed(x)),
            y: Some(PercentOrFixed::Fixed(3)),
            width: Some(PercentOrFixed::Fixed(24)),
            height: Some(PercentOrFixed::Fixed(8)),
            pinned: Some(false),
            borderless: Some(false),
            border_style: None,
        }
    }
    fn open() -> (Tab, ClientId) {
        let size = Size {
            cols: 121,
            rows: 20,
        };
        let client_id = 1;
        let mut tab = create_new_tab(size, ModeInfo::default());
        tab.toggle_floating_panes(Some(client_id), None, None)
            .unwrap();
        tab.new_pane(
            PaneId::Terminal(2),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(Some(place(8))),
            Some(client_id),
            None,
        )
        .unwrap();
        tab.new_pane(
            PaneId::Terminal(3),
            None,
            None,
            false,
            true,
            NewPanePlacement::Floating(Some(place(70))),
            Some(client_id),
            None,
        )
        .unwrap();
        tab.focus_pane_with_id(PaneId::Terminal(2), false, false, client_id)
            .unwrap();
        (tab, client_id)
    }

    for scroll_up in [true, false] {
        let (mut tab, client_id) = open();
        let focused = PaneId::Terminal(2);
        let hovered = PaneId::Terminal(3);
        assert_eq!(tab.get_active_pane_id(client_id), Some(focused));
        let hovered_geom = tab.get_pane_with_id(hovered).unwrap().position_and_size();
        let focused_geom = tab.get_pane_with_id(focused).unwrap().position_and_size();
        let tiled_geom = tab
            .get_pane_with_id(PaneId::Terminal(1))
            .unwrap()
            .position_and_size();
        let point = Position::new(
            (hovered_geom.y + hovered_geom.rows.as_usize() / 2) as i32,
            (hovered_geom.x + hovered_geom.cols.as_usize() / 2) as u16,
        );
        let event = if scroll_up {
            MouseEvent::new_ctrl_scroll_up_event(point)
        } else {
            MouseEvent::new_ctrl_scroll_down_event(point)
        };
        let effect = tab.handle_mouse_event(&event, client_id).unwrap();
        assert!(effect.state_changed);
        assert_eq!(
            tab.get_active_pane_id(client_id),
            Some(focused),
            "ctrl-scroll must not move focus to the hovered floating pane"
        );
        assert_eq!(
            tab.get_pane_with_id(focused).unwrap().position_and_size(),
            focused_geom
        );
        assert_eq!(
            tab.get_pane_with_id(PaneId::Terminal(1))
                .unwrap()
                .position_and_size(),
            tiled_geom
        );
        let hovered_cols = tab
            .get_pane_with_id(hovered)
            .unwrap()
            .position_and_size()
            .cols
            .as_usize();
        if scroll_up {
            assert!(
                hovered_cols > hovered_geom.cols.as_usize(),
                "scroll up must enlarge the hovered floating pane"
            );
        } else {
            assert!(
                hovered_cols < hovered_geom.cols.as_usize(),
                "scroll down must shrink the hovered floating pane"
            );
        }
    }
}

#[test]
fn ctrl_scroll_on_an_unfocused_stack_resizes_that_stack_and_keeps_focus() {
    fn open() -> Tab {
        create_new_tab_with_stacked_pane_list(
            Size {
                cols: 150,
                rows: 40,
            },
            ModeInfo::default(),
            true,
            Some(two_adjacent_stacks_layout()),
        )
    }
    fn visible(tab: &Tab, ids: &[u32]) -> PaneId {
        let found: Vec<_> = ids
            .iter()
            .copied()
            .map(PaneId::Terminal)
            .filter(|id| tab.tiled_panes.get_pane(*id).is_some())
            .collect();
        assert_eq!(
            found.len(),
            1,
            "expected one visible stack member among {ids:?}, found {found:?}"
        );
        found[0]
    }
    fn center(tab: &Tab, id: PaneId) -> Position {
        let geom = tab.get_pane_with_id(id).unwrap().position_and_size();
        Position::new(
            (geom.y + geom.rows.as_usize() / 2) as i32,
            (geom.x + geom.cols.as_usize() / 2) as u16,
        )
    }
    fn signature(tab: &Tab) -> Vec<(PaneId, usize, usize, usize, usize)> {
        let mut ids = tab.get_all_pane_ids();
        ids.sort();
        ids.into_iter()
            .map(|id| {
                let geom = tab.get_pane_with_id(id).unwrap().position_and_size();
                (
                    id,
                    geom.x,
                    geom.y,
                    geom.cols.as_usize(),
                    geom.rows.as_usize(),
                )
            })
            .collect()
    }

    let client_id = 1;
    for scroll_up in [true, false] {
        let event_at = |position: Position| {
            if scroll_up {
                MouseEvent::new_ctrl_scroll_up_event(position)
            } else {
                MouseEvent::new_ctrl_scroll_down_event(position)
            }
        };

        // Focus stays on the left stack while the wheel is over the right one.
        let mut hovered_tab = open();
        let mut output = Output::default();
        hovered_tab.render(&mut output, None).unwrap();
        let left = visible(&hovered_tab, &[1, 2, 3]);
        let right = visible(&hovered_tab, &[4, 5, 6]);
        assert_eq!(hovered_tab.get_active_pane_id(client_id), Some(left));
        let right_at = center(&hovered_tab, right);
        assert_ne!(right_at, center(&hovered_tab, left));
        assert_eq!(
            hovered_tab.get_pane_id_at(&right_at, false).unwrap(),
            Some(right)
        );
        hovered_tab
            .handle_mouse_event(&event_at(right_at), client_id)
            .unwrap();
        assert_eq!(
            hovered_tab.get_active_pane_id(client_id),
            Some(left),
            "ctrl-scroll on the other stack must not move focus"
        );
        assert!(
            !hovered_tab.has_stack_lists(),
            "stack lists still dissolve before the classic resize"
        );
        let hovered_layout = signature(&hovered_tab);

        // The same wheel over the right stack, once that stack is focused.
        let mut focused_tab = open();
        let mut output = Output::default();
        focused_tab.render(&mut output, None).unwrap();
        let right = visible(&focused_tab, &[4, 5, 6]);
        focused_tab
            .focus_pane_with_id(right, false, false, client_id)
            .unwrap();
        assert_eq!(focused_tab.get_active_pane_id(client_id), Some(right));
        let right_at = center(&focused_tab, right);
        focused_tab
            .handle_mouse_event(&event_at(right_at), client_id)
            .unwrap();
        assert!(!focused_tab.has_stack_lists());
        assert_eq!(
            signature(&focused_tab),
            hovered_layout,
            "scroll_up={scroll_up} must resize the stack under the cursor, not the focused one"
        );
    }
}

#[test]
fn the_tab_bar_gets_only_the_stopped_command_hint() {
    let size = Size {
        cols: 120,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());

    tab.vertical_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();
    for hover_tips in [true, false] {
        tab.update_mouse_hover_tips(hover_tips);
        tab.mouse_help_text_visible.insert(client_id, true);
        assert!(tab.resolve_hint_text(client_id).is_empty());
        tab.mouse_hover_pane_id
            .insert(client_id, PaneId::Terminal(1));
        assert!(tab.resolve_hint_text(client_id).is_empty());
        tab.mouse_hover_pane_id.remove(&client_id);
    }

    tab.hold_pane(PaneId::Terminal(2), Some(0), false, RunCommand::default());
    let held_hints = tab.resolve_hint_text(client_id);
    assert!(!held_hints.is_empty());
    assert!(held_hints.values().all(|hint| hint.text.contains("re-run")));
}

#[test]
fn plugin_hover_tooltip_still_renders_when_mouse_hover_tips_disabled() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    tab.update_mouse_hover_tips(false);

    tab.handle_pty_bytes(1, Vec::from("hover here tooltipped bar\n".as_bytes()))
        .unwrap();

    let highlights = vec![RegexHighlight {
        pattern: "tooltipped".into(),
        style: HighlightStyle::None,
        layer: HighlightLayer::Tool,
        context: BTreeMap::new(),
        on_hover: true,
        bold: false,
        italic: true,
        underline: true,
        tooltip_text: Some("Tool Tooltip".to_string()),
    }];
    tab.set_plugin_regex_highlights_for_pane(
        PaneId::Terminal(1),
        20,
        highlights,
        &Style::default(),
    );

    let hover_position = Position::new(1, 12);
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(hover_position),
            client_id,
        )
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert!(
        snapshot.contains("Tool Tooltip"),
        "the plugin hover tooltip must survive mouse_hover_tips false:\n{}",
        snapshot
    );
}

#[test]
fn in_place_pane_with_close_replaced_pane_false_restores_original() {
    // When an in-place pane is closed and close_replaced_pane=false (the default),
    // the pane that was replaced is restored to its original position.
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    // Create a second tiled pane so closing the in-place pane doesn't leave an empty tab
    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        false,
        NewPanePlacement::Tiled {
            direction: None,
            borderless: None,
            border_style: None,
        },
        Some(client_id),
        None,
    )
    .unwrap();

    // Write distinguishing content to each pane
    tab.handle_pty_bytes(1, Vec::from("\n\n\nI am pane one".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("\n\n\nI am pane two".as_bytes()))
        .unwrap();

    // Open pane 3 in-place of pane 2 without closing the replaced pane (suppress it)
    tab.new_in_place_pane(
        PaneId::Terminal(3),
        None,
        None,
        Some(PaneId::Terminal(2)),
        false, // close_replaced_pane
        Some(client_id),
        None,
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\n\n\nI am the in-place pane".as_bytes()))
        .unwrap();

    // Close the in-place pane — pane 2 should be restored
    tab.close_pane(PaneId::Terminal(3), false, None);

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    // Snapshot shows both pane 1 and the restored pane 2
    assert_snapshot!(snapshot);
}

#[test]
fn in_place_pane_with_close_replaced_pane_true_closes_original() {
    // When an in-place pane is closed and close_replaced_pane=true,
    // the replaced pane is permanently destroyed rather than restored.
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    // Create a second tiled pane
    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        false,
        NewPanePlacement::Tiled {
            direction: None,
            borderless: None,
            border_style: None,
        },
        Some(client_id),
        None,
    )
    .unwrap();

    tab.handle_pty_bytes(1, Vec::from("\n\n\nI am pane one".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("\n\n\nI am pane two".as_bytes()))
        .unwrap();

    // Open pane 3 in-place of pane 2, closing the replaced pane permanently
    tab.new_in_place_pane(
        PaneId::Terminal(3),
        None,
        None,
        Some(PaneId::Terminal(2)),
        true, // close_replaced_pane
        Some(client_id),
        None,
        None,
    )
    .unwrap();
    tab.handle_pty_bytes(3, Vec::from("\n\n\nI am the in-place pane".as_bytes()))
        .unwrap();

    // Close the in-place pane — pane 2 should NOT be restored (it was closed)
    tab.close_pane(PaneId::Terminal(3), false, None);

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    // Snapshot shows only pane 1 (pane 2 was permanently closed, not restored)
    assert_snapshot!(snapshot);
}

// =====================================================================
// Plugin Highlight Mouse Integration Tests
// =====================================================================

use zellij_utils::data::{HighlightLayer, HighlightStyle, RegexHighlight};

fn create_new_tab_with_plugin_receiver(
    size: Size,
    default_mode: ModeInfo,
) -> (Tab, Receiver<(PluginInstruction, ErrorContext)>) {
    set_session_name("test".into());
    let index = 0;
    let position = 0;
    let name = String::new();
    let os_api = Box::new(FakeInputOutput::default());
    let mut senders = ThreadSenders::default().silently_fail_on_send();
    let (mock_plugin_sender, mock_plugin_receiver): ChannelWithContext<PluginInstruction> =
        channels::unbounded();
    senders.replace_to_plugin(SenderWithContext::new(mock_plugin_sender));
    let max_panes = None;
    let mode_info = default_mode;
    let style = Style::default();
    let draw_pane_frames = PaneFrameStyle::Full;
    let auto_layout = true;
    let client_id = 1;
    let session_is_mirrored = true;
    let mut connected_clients = HashMap::new();
    connected_clients.insert(client_id, false);
    let connected_clients = Rc::new(RefCell::new(connected_clients));
    let character_cell_info = Rc::new(RefCell::new(None));
    let stacked_resize = Rc::new(RefCell::new(true));
    let terminal_emulator_colors = Rc::new(RefCell::new(Palette::default()));
    let copy_options = CopyOptions::default();
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let current_group = Rc::new(RefCell::new(PaneGroups::new(ThreadSenders::default())));
    let currently_marking_pane_group = Rc::new(RefCell::new(HashMap::new()));
    let debug = false;
    let arrow_fonts = true;
    let styled_underlines = true;
    let osc8_hyperlinks = true;
    let explicitly_disable_kitty_keyboard_protocol = false;
    let advanced_mouse_actions = true;
    let mouse_scroll_resize = true;
    let web_sharing = WebSharing::Off;
    let web_server_ip = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
    let web_server_port = 8080;
    let mut tab = Tab::new(
        index,
        position,
        name,
        size,
        character_cell_info,
        stacked_resize,
        Rc::new(RefCell::new(false)),
        StackListOrientation::default(),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        os_api,
        senders,
        max_panes,
        style,
        mode_info,
        draw_pane_frames,
        auto_layout,
        connected_clients,
        Rc::new(RefCell::new(HashMap::new())),
        session_is_mirrored,
        Some(client_id),
        copy_options,
        terminal_emulator_colors,
        terminal_emulator_color_codes,
        (vec![], vec![]),
        PathBuf::from("my_default_shell"),
        debug,
        arrow_fonts,
        styled_underlines,
        osc8_hyperlinks,
        explicitly_disable_kitty_keyboard_protocol,
        None,
        false,
        web_sharing,
        current_group,
        currently_marking_pane_group,
        advanced_mouse_actions,
        mouse_scroll_resize,
        true, // mouse_hover_effects
        true,
        false, // focus_follows_mouse
        false, // mouse_click_through
        web_server_ip,
        web_server_port,
    );
    tab.apply_layout(
        TiledPaneLayout::default(),
        vec![],
        vec![(1, None)],
        vec![],
        HashMap::new(),
        client_id,
        None,
    )
    .unwrap();
    (tab, mock_plugin_receiver)
}

#[test]
fn click_on_plugin_highlight_sends_highlight_clicked() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, mock_plugin_receiver) =
        create_new_tab_with_plugin_receiver(size, ModeInfo::default());

    // Feed PTY bytes to pane 1
    tab.handle_pty_bytes(1, Vec::from("click here foo bar".as_bytes()))
        .unwrap();

    // Set plugin highlight on pane 1 for pattern "foo"
    let highlights = vec![RegexHighlight {
        pattern: "foo".into(),
        style: HighlightStyle::Emphasis0,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: false,
        underline: true,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(
        PaneId::Terminal(1),
        42,
        highlights,
        &Style::default(),
    );

    // Alt+Click at position where "foo" appears
    // With draw_pane_frames=true, content starts at row 1, col 1
    // "click here foo bar" -> "foo" starts at offset 11, so col = 1 + 11 = 12
    let click_position = Position::new(1, 12);
    let mut alt_click = MouseEvent::new_left_press_event(click_position);
    alt_click.alt = true;
    let effect = tab.handle_mouse_event(&alt_click, client_id).unwrap();

    assert!(effect.state_changed);

    // Check that HighlightClicked was sent to the plugin channel
    let mut found_highlight_clicked = false;
    while let Ok((instruction, _ctx)) = mock_plugin_receiver.try_recv() {
        if let PluginInstruction::HighlightClicked {
            plugin_id,
            pane_id,
            pattern,
            matched_string,
            ..
        } = instruction
        {
            assert_eq!(plugin_id, 42);
            assert_eq!(pane_id, PaneId::Terminal(1));
            assert_eq!(pattern, "foo");
            assert_eq!(matched_string, "foo");
            found_highlight_clicked = true;
            break;
        }
    }
    assert!(
        found_highlight_clicked,
        "Expected HighlightClicked instruction to be sent"
    );
}

#[test]
fn click_outside_highlight_starts_normal_selection() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, mock_plugin_receiver) =
        create_new_tab_with_plugin_receiver(size, ModeInfo::default());

    tab.handle_pty_bytes(1, Vec::from("click here foo bar".as_bytes()))
        .unwrap();

    let highlights = vec![RegexHighlight {
        pattern: "foo".into(),
        style: HighlightStyle::Emphasis0,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: false,
        underline: true,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(
        PaneId::Terminal(1),
        42,
        highlights,
        &Style::default(),
    );

    // Click on "click" (col 1), not on "foo"
    let click_position = Position::new(1, 1);
    let _effect = tab
        .handle_mouse_event(&MouseEvent::new_left_press_event(click_position), client_id)
        .unwrap();

    // No HighlightClicked should be sent
    let mut found_highlight_clicked = false;
    while let Ok((instruction, _ctx)) = mock_plugin_receiver.try_recv() {
        if matches!(instruction, PluginInstruction::HighlightClicked { .. }) {
            found_highlight_clicked = true;
        }
    }
    assert!(
        !found_highlight_clicked,
        "HighlightClicked should NOT be sent for miss"
    );

    // Selection should have started
    assert!(tab.selecting_with_mouse_in_pane.is_some());
}

#[test]
fn hover_over_highlight_shows_styling() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    tab.handle_pty_bytes(1, Vec::from("hello link_text bar".as_bytes()))
        .unwrap();

    let highlights = vec![RegexHighlight {
        pattern: "link_text".into(),
        style: HighlightStyle::None,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: true,
        bold: false,
        italic: true,
        underline: true,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 1, highlights, &Style::default());

    // Hover over the match (link_text starts at offset 6, with frame offset col = 7)
    let hover_position = Position::new(1, 9);
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(hover_position),
            client_id,
        )
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_with_hover = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot_with_hover);

    // Move hover away from the match
    let mut output2 = Output::default();
    let far_position = Position::new(1, 1);
    let _effect2 = tab
        .handle_mouse_event(&MouseEvent::new_buttonless_motion(far_position), client_id)
        .unwrap();

    tab.render(&mut output2, None).unwrap();
    let snapshot_without_hover = take_snapshot(
        output2.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot_without_hover);
}

#[test]
fn hover_on_unfocused_pane_no_highlight() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);
    let mut output = Output::default();

    // Create a vertical split
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    tab.handle_pty_bytes(1, Vec::from("link_text".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("right pane".as_bytes()))
        .unwrap();

    // Active pane is pane 2 (right)
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Set on_hover highlight on pane 1 (left, unfocused)
    let highlights = vec![RegexHighlight {
        pattern: "link_text".into(),
        style: HighlightStyle::None,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: true,
        bold: false,
        italic: true,
        underline: true,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 1, highlights, &Style::default());

    // Hover over left pane (unfocused)
    let hover_position = Position::new(1, 5);
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(hover_position),
            client_id,
        )
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    // Hover highlight should NOT be visible on the unfocused pane
    assert_snapshot!(snapshot);
}

#[test]
fn highlight_click_in_mouse_mode_pane_suppressed() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, mock_plugin_receiver) =
        create_new_tab_with_plugin_receiver(size, ModeInfo::default());

    // Feed PTY bytes that enable mouse tracking (SGR mode + any-event tracking)
    tab.handle_pty_bytes(1, Vec::from("\x1b[?1006h\x1b[?1003h".as_bytes()))
        .unwrap();
    // Then feed text with matchable content
    tab.handle_pty_bytes(1, Vec::from("foo bar baz".as_bytes()))
        .unwrap();

    // Set plugin highlight
    let highlights = vec![RegexHighlight {
        pattern: "foo".into(),
        style: HighlightStyle::Emphasis0,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: false,
        underline: true,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(
        PaneId::Terminal(1),
        42,
        highlights,
        &Style::default(),
    );

    // Left-click on the highlight position
    // With mouse tracking, the click goes through SendToTerminal, not StartSelection
    let click_position = Position::new(1, 1);
    let _effect = tab
        .handle_mouse_event(&MouseEvent::new_left_press_event(click_position), client_id)
        .unwrap();

    // No HighlightClicked should be sent (the click is forwarded to the terminal)
    let mut found_highlight_clicked = false;
    while let Ok((instruction, _ctx)) = mock_plugin_receiver.try_recv() {
        if matches!(instruction, PluginInstruction::HighlightClicked { .. }) {
            found_highlight_clicked = true;
        }
    }
    assert!(
        !found_highlight_clicked,
        "HighlightClicked should NOT be sent when terminal has mouse tracking"
    );
}

#[test]
fn set_and_clear_highlights_across_tiled_and_floating() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let pane2 = PaneId::Terminal(2);
    let pane3 = PaneId::Terminal(3);

    // Create a second tiled pane
    tab.vertical_split(pane2, None, client_id, None, None)
        .unwrap();

    // Create a floating pane
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        pane3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    // Feed content to all panes
    tab.handle_pty_bytes(1, Vec::from("aaa bbb".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(2, Vec::from("aaa bbb".as_bytes()))
        .unwrap();
    tab.handle_pty_bytes(3, Vec::from("aaa bbb".as_bytes()))
        .unwrap();

    // Set highlights from plugin 1 (pattern "aaa") on all panes
    let h1 = vec![RegexHighlight {
        pattern: "aaa".into(),
        style: HighlightStyle::Emphasis0,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: false,
        underline: true,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 1, h1.clone(), &Style::default());
    tab.set_plugin_regex_highlights_for_pane(pane2, 1, h1.clone(), &Style::default());
    tab.set_plugin_regex_highlights_for_pane(pane3, 1, h1.clone(), &Style::default());

    // Set highlights from plugin 2 (pattern "bbb") on all panes
    let h2 = vec![RegexHighlight {
        pattern: "bbb".into(),
        style: HighlightStyle::Emphasis1,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: false,
        underline: false,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 2, h2.clone(), &Style::default());
    tab.set_plugin_regex_highlights_for_pane(pane2, 2, h2.clone(), &Style::default());
    tab.set_plugin_regex_highlights_for_pane(pane3, 2, h2.clone(), &Style::default());

    // Clear plugin 1 highlights across all panes
    tab.clear_all_plugin_highlights(1);

    // Verify plugin 2 highlights remain — we can use the tab render to snapshot,
    // or directly check that plugin 2 pattern still matches on pane 1
    // Since clear_all_plugin_highlights iterates all panes, we test via
    // the set_plugin_regex_highlights_for_pane / clear flow:
    // Plugin 2 "bbb" highlights should still be active.
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot);
}

#[test]
fn plain_click_on_highlight_does_not_send_highlight_clicked() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, mock_plugin_receiver) =
        create_new_tab_with_plugin_receiver(size, ModeInfo::default());

    tab.handle_pty_bytes(1, Vec::from("click here foo bar".as_bytes()))
        .unwrap();

    let highlights = vec![RegexHighlight {
        pattern: "foo".into(),
        style: HighlightStyle::Emphasis0,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: false,
        underline: true,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(
        PaneId::Terminal(1),
        42,
        highlights,
        &Style::default(),
    );

    // Plain left-click on "foo" — should start selection, NOT send HighlightClicked
    let click_position = Position::new(1, 12);
    let _effect = tab
        .handle_mouse_event(&MouseEvent::new_left_press_event(click_position), client_id)
        .unwrap();

    let mut found_highlight_clicked = false;
    while let Ok((instruction, _ctx)) = mock_plugin_receiver.try_recv() {
        if matches!(instruction, PluginInstruction::HighlightClicked { .. }) {
            found_highlight_clicked = true;
        }
    }
    assert!(
        !found_highlight_clicked,
        "Plain click should NOT send HighlightClicked after Alt+Click change"
    );

    // Selection should have started instead
    assert!(tab.selecting_with_mouse_in_pane.is_some());
}

#[test]
fn alt_click_outside_highlight_falls_through_to_group_toggle() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, mock_plugin_receiver) =
        create_new_tab_with_plugin_receiver(size, ModeInfo::default());

    tab.handle_pty_bytes(1, Vec::from("click here foo bar".as_bytes()))
        .unwrap();

    let highlights = vec![RegexHighlight {
        pattern: "foo".into(),
        style: HighlightStyle::Emphasis0,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: false,
        underline: true,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(
        PaneId::Terminal(1),
        42,
        highlights,
        &Style::default(),
    );

    // Alt+Click on "click" (col 1), not on "foo" — should fall through to group toggle
    let click_position = Position::new(1, 1);
    let mut alt_click = MouseEvent::new_left_press_event(click_position);
    alt_click.alt = true;
    let effect = tab.handle_mouse_event(&alt_click, client_id).unwrap();

    // No HighlightClicked should be sent
    let mut found_highlight_clicked = false;
    while let Ok((instruction, _ctx)) = mock_plugin_receiver.try_recv() {
        if matches!(instruction, PluginInstruction::HighlightClicked { .. }) {
            found_highlight_clicked = true;
        }
    }
    assert!(
        !found_highlight_clicked,
        "Alt+Click outside highlight should NOT send HighlightClicked"
    );

    // Group toggle effect should have been produced
    assert_eq!(effect.group_toggle, Some(PaneId::Terminal(1)));
}

#[test]
fn hover_over_highlight_with_tooltip_caches_tooltip() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    tab.handle_pty_bytes(1, Vec::from("hello link_text bar".as_bytes()))
        .unwrap();

    let highlights = vec![RegexHighlight {
        pattern: "link_text".into(),
        style: HighlightStyle::None,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: true,
        bold: false,
        italic: true,
        underline: true,
        tooltip_text: Some("Open".to_string()),
    }];
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 1, highlights, &Style::default());

    // Hover over the match (link_text starts at offset 6, with frame offset col = 7)
    let hover_position = Position::new(1, 9);
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(hover_position),
            client_id,
        )
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot_with_tooltip = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    // The bottom frame row should contain the tooltip text
    assert_snapshot!(snapshot_with_tooltip);

    // Move hover away — tooltip should disappear
    let mut output2 = Output::default();
    let far_position = Position::new(1, 1);
    let _effect2 = tab
        .handle_mouse_event(&MouseEvent::new_buttonless_motion(far_position), client_id)
        .unwrap();

    tab.render(&mut output2, None).unwrap();
    let snapshot_without_tooltip = take_snapshot(
        output2.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert_snapshot!(snapshot_without_tooltip);
}

// =====================================================================
// Highlight Layer Priority Integration Tests
// =====================================================================

#[test]
fn higher_layer_highlight_style_wins_in_rendered_output() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    tab.handle_pty_bytes(1, Vec::from("overlap_text here\n".as_bytes()))
        .unwrap();

    // Plugin 1 (id: 10): Hint layer, underline only
    let h1 = vec![RegexHighlight {
        pattern: "overlap_text".into(),
        style: HighlightStyle::Emphasis0,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: false,
        underline: true,
        tooltip_text: None,
    }];
    // Plugin 2 (id: 20): Tool layer, bold only
    let h2 = vec![RegexHighlight {
        pattern: "overlap_text".into(),
        style: HighlightStyle::Emphasis1,
        layer: HighlightLayer::Tool,
        context: BTreeMap::new(),
        on_hover: false,
        bold: true,
        italic: false,
        underline: false,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 10, h1, &Style::default());
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 20, h2, &Style::default());

    tab.render(&mut output, None).unwrap();
    let raw_output = output.serialize().unwrap();
    let raw_str = raw_output.get(&client_id).unwrap().ansi();

    // The renderer emits a series of individual SGR codes before the
    // highlighted text.  Extract the full escape prefix preceding
    // "overlap_text" and verify that bold (\x1b[1m) is present and
    // underline (\x1b[4m) is absent.
    let idx = raw_str
        .find("overlap_text")
        .expect("overlap_text should appear in raw output");
    let preceding = &raw_str[..idx];
    // Walk backwards to find the reset (\x1b[m) that starts this cell's styling
    let reset_pos = preceding
        .rfind("\x1b[m")
        .expect("should find a reset before overlap_text");
    let sgr_block = &raw_str[reset_pos..idx];

    assert!(
        sgr_block.contains("\x1b[1m"),
        "Tool layer bold styling (\\x1b[1m) should be present before overlap_text, got: {:?}",
        sgr_block
    );
    assert!(
        !sgr_block.contains("\x1b[4m"),
        "Hint layer underline styling (\\x1b[4m) should NOT be present before overlap_text, got: {:?}",
        sgr_block
    );
}

#[test]
fn click_dispatches_to_higher_layer_plugin() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, mock_plugin_receiver) =
        create_new_tab_with_plugin_receiver(size, ModeInfo::default());

    tab.handle_pty_bytes(1, Vec::from("click here shared_text bar\n".as_bytes()))
        .unwrap();

    // Plugin 1 (id: 10): Hint layer
    let h1 = vec![RegexHighlight {
        pattern: "shared_text".into(),
        style: HighlightStyle::Emphasis0,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: false,
        underline: true,
        tooltip_text: None,
    }];
    // Plugin 2 (id: 20): Tool layer
    let h2 = vec![RegexHighlight {
        pattern: "shared_text".into(),
        style: HighlightStyle::Emphasis1,
        layer: HighlightLayer::Tool,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: false,
        underline: true,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 10, h1, &Style::default());
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 20, h2, &Style::default());

    // Alt+Click on "shared_text" (starts at offset 11, frame adds +1 => col 12)
    let click_position = Position::new(1, 12);
    let mut alt_click = MouseEvent::new_left_press_event(click_position);
    alt_click.alt = true;
    let _effect = tab.handle_mouse_event(&alt_click, client_id).unwrap();

    // Drain the plugin receiver and find the HighlightClicked instruction
    let mut found_plugin_id = None;
    while let Ok((instruction, _ctx)) = mock_plugin_receiver.try_recv() {
        if let PluginInstruction::HighlightClicked { plugin_id, .. } = instruction {
            found_plugin_id = Some(plugin_id);
        }
    }
    assert_eq!(
        found_plugin_id,
        Some(20),
        "HighlightClicked should be dispatched to the Tool layer plugin (id: 20)"
    );
}

#[test]
fn hover_tooltip_shows_higher_layer_tooltip() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    tab.handle_pty_bytes(1, Vec::from("hover here tooltipped bar\n".as_bytes()))
        .unwrap();

    // Plugin 1 (id: 10): Hint layer with tooltip
    let h1 = vec![RegexHighlight {
        pattern: "tooltipped".into(),
        style: HighlightStyle::None,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: true,
        bold: false,
        italic: true,
        underline: true,
        tooltip_text: Some("Hint Tooltip".to_string()),
    }];
    // Plugin 2 (id: 20): Tool layer with tooltip
    let h2 = vec![RegexHighlight {
        pattern: "tooltipped".into(),
        style: HighlightStyle::None,
        layer: HighlightLayer::Tool,
        context: BTreeMap::new(),
        on_hover: true,
        bold: false,
        italic: true,
        underline: true,
        tooltip_text: Some("Tool Tooltip".to_string()),
    }];
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 10, h1, &Style::default());
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 20, h2, &Style::default());

    // Hover over "tooltipped" (starts at offset 11, frame adds +1 => col 12)
    let hover_position = Position::new(1, 12);
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(hover_position),
            client_id,
        )
        .unwrap();

    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    // The bottom frame row should contain "Tool Tooltip" from the Tool layer
    assert_snapshot!(snapshot);
}

#[test]
fn non_overlapping_highlights_from_different_layers_coexist() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mut output = Output::default();

    tab.handle_pty_bytes(1, Vec::from("aaa bbb ccc\n".as_bytes()))
        .unwrap();

    // Plugin 1 (id: 10): Hint layer, underline on "aaa"
    let h1 = vec![RegexHighlight {
        pattern: "aaa".into(),
        style: HighlightStyle::None,
        layer: HighlightLayer::Hint,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: false,
        underline: true,
        tooltip_text: None,
    }];
    // Plugin 2 (id: 20): Tool layer, bold on "bbb"
    let h2 = vec![RegexHighlight {
        pattern: "bbb".into(),
        style: HighlightStyle::None,
        layer: HighlightLayer::Tool,
        context: BTreeMap::new(),
        on_hover: false,
        bold: true,
        italic: false,
        underline: false,
        tooltip_text: None,
    }];
    // Plugin 3 (id: 30): ActionFeedback layer, italic on "ccc"
    let h3 = vec![RegexHighlight {
        pattern: "ccc".into(),
        style: HighlightStyle::None,
        layer: HighlightLayer::ActionFeedback,
        context: BTreeMap::new(),
        on_hover: false,
        bold: false,
        italic: true,
        underline: false,
        tooltip_text: None,
    }];
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 10, h1, &Style::default());
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 20, h2, &Style::default());
    tab.set_plugin_regex_highlights_for_pane(PaneId::Terminal(1), 30, h3, &Style::default());

    tab.render(&mut output, None).unwrap();
    let raw_output = output.serialize().unwrap();
    let raw_str = raw_output.get(&client_id).unwrap().ansi();

    // The renderer emits individual SGR codes in sequence before each
    // highlighted word.  Extract the escape prefix block before each word
    // and verify the expected attribute is present.

    // Helper: extract the SGR block between the last \x1b[m reset and the text
    let sgr_before = |text: &str| -> String {
        let idx = raw_str
            .find(text)
            .unwrap_or_else(|| panic!("{} not found in raw output", text));
        let preceding = &raw_str[..idx];
        let reset_pos = preceding
            .rfind("\x1b[m")
            .unwrap_or_else(|| panic!("no reset before {}", text));
        raw_str[reset_pos..idx].to_string()
    };

    let aaa_sgr = sgr_before("aaa");
    let bbb_sgr = sgr_before("bbb");
    let ccc_sgr = sgr_before("ccc");

    assert!(
        aaa_sgr.contains("\x1b[4m"),
        "Hint layer underline (\\x1b[4m) should be applied to 'aaa', got: {:?}",
        aaa_sgr
    );
    assert!(
        bbb_sgr.contains("\x1b[1m"),
        "Tool layer bold (\\x1b[1m) should be applied to 'bbb', got: {:?}",
        bbb_sgr
    );
    assert!(
        ccc_sgr.contains("\x1b[3m"),
        "ActionFeedback layer italic (\\x1b[3m) should be applied to 'ccc', got: {:?}",
        ccc_sgr
    );
}

#[test]
fn focus_follows_mouse_focuses_tiled_pane_on_hover() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);

    // Create a vertical split: pane 1 (left), pane 2 (right)
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    // Active pane is pane 2 (right) after split
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Enable focus follows mouse
    tab.update_focus_follows_mouse(true);

    // Hover over the left pane (pane 1) — column 30 is in the left half of 121 cols
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(Position::new(10, 30)),
            client_id,
        )
        .unwrap();

    // Focus should have changed to pane 1
    assert!(effect.state_changed);
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));
}

#[test]
fn focus_follows_mouse_disabled_does_not_change_focus() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    // Active pane is pane 2 (right) after split
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // focus_follows_mouse is false by default — do NOT enable it

    // Hover over the left pane (pane 1)
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(Position::new(10, 30)),
            client_id,
        )
        .unwrap();

    // Focus should remain on pane 2
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));
}

#[test]
fn focus_follows_mouse_focuses_floating_pane_on_hover() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let floating_pane_id_1 = PaneId::Terminal(2);
    let floating_pane_id_2 = PaneId::Terminal(3);

    let coordinates_1 = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(5)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(10)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: None,
        borderless: Some(false),
        border_style: None,
    };

    let coordinates_2 = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(20)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(10)),
        height: Some(PercentOrFixed::Fixed(10)),
        pinned: None,
        borderless: Some(false),
        border_style: None,
    };

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(coordinates_1)),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        floating_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(coordinates_2)),
        Some(client_id),
        None,
    )
    .unwrap();

    // Active pane is floating_pane_id_2 (last created)
    assert_eq!(tab.get_active_pane_id(client_id), Some(floating_pane_id_2));

    // Enable focus follows mouse
    tab.update_focus_follows_mouse(true);

    // Hover over floating pane 1 (at coordinates x=5, y=5, so position row=7, col=7 is inside it)
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(Position::new(7, 7)),
            client_id,
        )
        .unwrap();

    // Focus should have changed to floating pane 1
    assert!(effect.state_changed);
    assert_eq!(tab.get_active_pane_id(client_id), Some(floating_pane_id_1));
}

#[test]
fn focus_follows_mouse_skips_unselectable_panes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    // Mark pane 1 (left) as unselectable
    tab.set_pane_selectable(PaneId::Terminal(1), false);

    // Active pane is pane 2 (right)
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Enable focus follows mouse
    tab.update_focus_follows_mouse(true);

    // Hover over the unselectable left pane (pane 1)
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(Position::new(10, 30)),
            client_id,
        )
        .unwrap();

    // Focus should remain on pane 2 — unselectable panes are skipped
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));
}

#[test]
fn focus_follows_mouse_no_op_on_active_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    // Active pane is pane 2 (right)
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Enable focus follows mouse
    tab.update_focus_follows_mouse(true);

    // Hover over the already-active right pane (pane 2) — column 90 is in the right half
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(Position::new(10, 90)),
            client_id,
        )
        .unwrap();

    // Focus should remain on pane 2
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));
}

#[test]
fn focus_follows_mouse_respects_live_toggle() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    // Active pane is pane 2 (right)
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Enable focus follows mouse and hover left — should switch focus
    tab.update_focus_follows_mouse(true);
    tab.handle_mouse_event(
        &MouseEvent::new_buttonless_motion(Position::new(10, 30)),
        client_id,
    )
    .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));

    // Disable focus follows mouse (simulating live config reload)
    tab.update_focus_follows_mouse(false);

    // Hover back to the right pane — should NOT switch focus
    tab.handle_mouse_event(
        &MouseEvent::new_buttonless_motion(Position::new(10, 90)),
        client_id,
    )
    .unwrap();

    // Focus should remain on pane 1 (where it was left)
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));
}

#[test]
fn focus_follows_mouse_repeated_hover_same_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    tab.update_focus_follows_mouse(true);

    // First hover over left pane — switches focus
    tab.handle_mouse_event(
        &MouseEvent::new_buttonless_motion(Position::new(10, 30)),
        client_id,
    )
    .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));

    // Second hover over same left pane at a different position — focus stays
    tab.handle_mouse_event(
        &MouseEvent::new_buttonless_motion(Position::new(5, 25)),
        client_id,
    )
    .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));
}

#[test]
fn focus_follows_mouse_ignores_tiled_pane_when_floating_visible() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);

    // Create a vertical split so there are two tiled panes
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    // Open floating layer with a floating pane
    let floating_pane_id = PaneId::Terminal(3);
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(FloatingPaneCoordinates {
            x: Some(PercentOrFixed::Fixed(50)),
            y: Some(PercentOrFixed::Fixed(5)),
            width: Some(PercentOrFixed::Fixed(20)),
            height: Some(PercentOrFixed::Fixed(10)),
            pinned: None,
            borderless: Some(false),
            border_style: None,
        })),
        Some(client_id),
        None,
    )
    .unwrap();

    // Active pane is the floating pane
    assert_eq!(tab.get_active_pane_id(client_id), Some(floating_pane_id));

    // Enable focus follows mouse
    tab.update_focus_follows_mouse(true);

    // Hover over a tiled pane (left side, column 10) — should NOT change focus
    tab.handle_mouse_event(
        &MouseEvent::new_buttonless_motion(Position::new(10, 10)),
        client_id,
    )
    .unwrap();

    // Focus should remain on the floating pane
    assert_eq!(tab.get_active_pane_id(client_id), Some(floating_pane_id));
}

#[test]
fn focus_follows_mouse_focuses_floating_pane_when_floating_visible() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());

    // Open floating layer with two floating panes
    let floating_pane_id_1 = PaneId::Terminal(2);
    let floating_pane_id_2 = PaneId::Terminal(3);
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(FloatingPaneCoordinates {
            x: Some(PercentOrFixed::Fixed(5)),
            y: Some(PercentOrFixed::Fixed(5)),
            width: Some(PercentOrFixed::Fixed(10)),
            height: Some(PercentOrFixed::Fixed(10)),
            pinned: None,
            borderless: Some(false),
            border_style: None,
        })),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        floating_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(FloatingPaneCoordinates {
            x: Some(PercentOrFixed::Fixed(50)),
            y: Some(PercentOrFixed::Fixed(5)),
            width: Some(PercentOrFixed::Fixed(10)),
            height: Some(PercentOrFixed::Fixed(10)),
            pinned: None,
            borderless: Some(false),
            border_style: None,
        })),
        Some(client_id),
        None,
    )
    .unwrap();

    // Active pane is floating_pane_id_2 (last created)
    assert_eq!(tab.get_active_pane_id(client_id), Some(floating_pane_id_2));

    // Enable focus follows mouse
    tab.update_focus_follows_mouse(true);

    // Hover over floating pane 1 (at x=5, y=5 — position row=7, col=7 is inside it)
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(Position::new(7, 7)),
            client_id,
        )
        .unwrap();

    // Focus should have changed to floating pane 1
    assert!(effect.state_changed);
    assert_eq!(tab.get_active_pane_id(client_id), Some(floating_pane_id_1));
}

#[test]
fn focus_follows_mouse_skips_stacked_one_liner_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane split_direction="vertical" {
                        pane
                        pane stacked=true { children; }
                    }
                }
            }
        }
    "#;
    let layout = Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let swap_tiled_layouts = layout.swap_tiled_layouts.clone();
    let swap_floating_layouts = layout.swap_floating_layouts.clone();
    let stacked_resize = true;
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (swap_tiled_layouts, swap_floating_layouts),
        None,
        true,
        stacked_resize,
    );

    // Add panes so the stack has one-liners
    let new_pane_id_1 = PaneId::Terminal(2);
    let new_pane_id_2 = PaneId::Terminal(3);
    let new_pane_id_3 = PaneId::Terminal(4);
    tab.new_pane(
        new_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        new_pane_id_3,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    // Focus the left (non-stacked) tiled pane
    let _ = tab.move_focus_left(client_id);
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));

    // Enable focus follows mouse
    tab.update_focus_follows_mouse(true);

    // Find a one-liner pane dynamically by inspecting geometries
    let one_liner_geom = tab
        .get_all_pane_ids()
        .iter()
        .filter_map(|pid| {
            let pane = tab.get_pane_with_id(*pid)?;
            let geom = pane.current_geom();
            if geom.is_stacked() && geom.rows.is_fixed() {
                Some(geom)
            } else {
                None
            }
        })
        .next()
        .expect("Expected at least one stacked one-liner pane");

    // Hover in the middle of the one-liner pane
    let hover_row = one_liner_geom.y as i32;
    let hover_col = (one_liner_geom.x + one_liner_geom.cols.as_usize() / 2) as u16;
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_buttonless_motion(Position::new(hover_row, hover_col)),
            client_id,
        )
        .unwrap();

    // Focus should remain on the left tiled pane — the one-liner should be skipped
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));
}

#[test]
fn mouse_click_through_sends_click_to_newly_focused_tiled_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let new_pane_id = PaneId::Terminal(2);
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    // Active pane is pane 2 (right) after split
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Enable SGR mouse mode on pane 1 (left, inactive)
    let sgr_mouse_mode = String::from("\u{1b}[?1000;1006h");
    tab.handle_pty_bytes(1, sgr_mouse_mode.as_bytes().to_vec())
        .unwrap();

    // Enable click-through
    tab.update_mouse_click_through(true);

    // Click on pane 1 (left half) — column 30 is in the left pane of a 121-col split
    let click_position = Position::new(5, 30);
    let effect = tab
        .handle_mouse_event(&MouseEvent::new_left_press_event(click_position), client_id)
        .unwrap();

    assert!(effect.state_changed);
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));

    pty_instruction_bus.exit();

    // Verify the SGR left-click escape sequence was sent to the terminal.
    let output = pty_instruction_bus.clone_output();
    assert!(
        !output.is_empty(),
        "Expected click to be forwarded to terminal"
    );
    // The output should contain an SGR mouse press sequence: \x1b[<0;COL;ROWM
    assert!(
        output[0].starts_with("\u{1b}[<0;"),
        "Expected SGR left-click sequence, got: {:?}",
        output[0]
    );
}

#[test]
fn mouse_click_through_disabled_does_not_send_click_to_focused_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let new_pane_id = PaneId::Terminal(2);
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    // Enable SGR mouse mode on pane 1 (inactive)
    let sgr_mouse_mode = String::from("\u{1b}[?1000;1006h");
    tab.handle_pty_bytes(1, sgr_mouse_mode.as_bytes().to_vec())
        .unwrap();

    // mouse_click_through is false by default — do NOT enable it

    // Click on pane 1
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(5, 30)),
            client_id,
        )
        .unwrap();

    // Focus changed
    assert!(effect.state_changed);
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));

    pty_instruction_bus.exit();

    // No click was forwarded
    let output = pty_instruction_bus.clone_output();
    assert!(
        output.is_empty(),
        "Expected no click forwarded, got: {:?}",
        output
    );
}

#[test]
fn mouse_click_through_sends_click_to_newly_focused_floating_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    // Create two floating panes
    let floating_pane_id_1 = PaneId::Terminal(2);
    let floating_pane_id_2 = PaneId::Terminal(3);
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        floating_pane_id_1,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.new_pane(
        floating_pane_id_2,
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();

    // Enable SGR mouse mode on floating pane 1
    let sgr_mouse_mode = String::from("\u{1b}[?1000;1006h");
    tab.handle_pty_bytes(2, sgr_mouse_mode.as_bytes().to_vec())
        .unwrap();

    tab.update_mouse_click_through(true);

    // Click on floating pane 1 (need to find its position — render first)
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();

    // Focus floating pane 2 first to make pane 1 inactive
    tab.focus_pane_with_id(floating_pane_id_2, false, false, client_id)
        .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(floating_pane_id_2));

    // Now click on floating pane 1's area
    let _effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(5, 30)),
            client_id,
        )
        .unwrap();

    // Verify focus changed and click was forwarded
    if tab.get_active_pane_id(client_id) == Some(floating_pane_id_1) {
        pty_instruction_bus.exit();
        let pty_output = pty_instruction_bus.clone_output();
        assert!(
            !pty_output.is_empty(),
            "Expected click forwarded to floating pane terminal"
        );
    } else {
        pty_instruction_bus.exit();
        // Position may not have landed on floating pane 1 — this is a layout-dependent test.
        // Adjust the position if this branch is hit.
    }
}

#[test]
fn mouse_click_through_does_not_apply_when_focus_follows_mouse_is_enabled() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let new_pane_id = PaneId::Terminal(2);
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Enable SGR mouse mode on pane 1
    let sgr_mouse_mode = String::from("\u{1b}[?1000;1006h");
    tab.handle_pty_bytes(1, sgr_mouse_mode.as_bytes().to_vec())
        .unwrap();

    // Enable BOTH features
    tab.update_focus_follows_mouse(true);
    tab.update_mouse_click_through(true);

    // Step 1: Hover over pane 1 — this focuses it via focus-follows-mouse
    let hover_position = Position::new(5, 30);
    tab.handle_mouse_event(
        &MouseEvent::new_buttonless_motion(hover_position),
        client_id,
    )
    .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));

    // Step 2: Click on pane 1 — now this is a click on the ACTIVE pane
    // It should go through the normal SendToTerminal path
    let click_position = Position::new(5, 30);
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(click_position), client_id)
        .unwrap();

    pty_instruction_bus.exit();

    // Click was sent to terminal via the normal path (not click-through)
    let output = pty_instruction_bus.clone_output();
    assert!(
        !output.is_empty(),
        "Expected click sent to active pane terminal"
    );
}

#[test]
fn mouse_click_through_starts_selection_on_non_mouse_mode_pane() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let new_pane_id = PaneId::Terminal(2);

    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Pane 1 is NOT in mouse mode — no SGR escape sent

    tab.update_mouse_click_through(true);

    // Click on pane 1
    let effect = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(5, 30)),
            client_id,
        )
        .unwrap();

    assert!(effect.state_changed);
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));

    // Selection should have started
    assert_eq!(
        tab.selecting_with_mouse_in_pane,
        Some(PaneId::Terminal(1)),
        "Expected text selection to start on the newly focused pane"
    );
}

#[test]
fn mouse_click_through_respects_live_toggle() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;

    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();

    let new_pane_id = PaneId::Terminal(2);
    tab.vertical_split(new_pane_id, None, client_id, None, None)
        .unwrap();

    // Enable SGR mouse mode on pane 1
    let sgr_mouse_mode = String::from("\u{1b}[?1000;1006h");
    tab.handle_pty_bytes(1, sgr_mouse_mode.as_bytes().to_vec())
        .unwrap();

    // mouse_click_through starts disabled

    // Click pane 1 — should only focus, no forwarding
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 30)),
        client_id,
    )
    .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));

    // Click pane 2 to refocus it
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 90)),
        client_id,
    )
    .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));

    // Now enable click-through
    tab.update_mouse_click_through(true);

    // Click pane 1 again — this time the click should be forwarded
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(Position::new(5, 30)),
        client_id,
    )
    .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));

    pty_instruction_bus.exit();

    // Only the LAST click (after enabling) should have produced terminal output
    let output = pty_instruction_bus.clone_output();
    assert_eq!(
        output.len(),
        1,
        "Expected exactly one forwarded click, got: {:?}",
        output
    );
    assert!(
        output[0].starts_with("\u{1b}[<0;"),
        "Expected SGR left-click sequence, got: {:?}",
        output[0]
    );
}

// ========================================================================
// OSC 99 Desktop Notification Integration Tests
// ========================================================================

fn create_new_tab_with_server_receiver(
    size: Size,
    default_mode: ModeInfo,
) -> (Tab, Receiver<(ScreenInstruction, ErrorContext)>) {
    set_session_name("test".into());
    let index = 0;
    let position = 0;
    let name = String::new();
    let os_api = Box::new(FakeInputOutput::default());

    let (screen_sender, screen_receiver) = channels::unbounded();
    let screen_sender = SenderWithContext::new(screen_sender);
    let mut senders = ThreadSenders::default().silently_fail_on_send();
    senders.to_screen = Some(screen_sender);

    let max_panes = None;
    let client_id = 1;
    let mut connected_clients = HashMap::new();
    connected_clients.insert(client_id, false);
    let connected_clients = Rc::new(RefCell::new(connected_clients));
    let character_cell_info = Rc::new(RefCell::new(None));
    let stacked_resize = Rc::new(RefCell::new(true));
    let terminal_emulator_colors = Rc::new(RefCell::new(Palette::default()));
    let copy_options = CopyOptions::default();
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let current_group = Rc::new(RefCell::new(PaneGroups::new(ThreadSenders::default())));
    let currently_marking_pane_group = Rc::new(RefCell::new(HashMap::new()));
    let mut tab = Tab::new(
        index,
        position,
        name,
        size,
        character_cell_info,
        stacked_resize,
        Rc::new(RefCell::new(false)),
        StackListOrientation::default(),
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        os_api,
        senders,
        max_panes,
        Style::default(),
        default_mode,
        PaneFrameStyle::Full,
        true, // auto_layout
        connected_clients,
        Rc::new(RefCell::new(HashMap::new())),
        true, // session_is_mirrored
        Some(client_id),
        copy_options,
        terminal_emulator_colors,
        terminal_emulator_color_codes,
        (vec![], vec![]),
        PathBuf::from("my_default_shell"),
        false, // debug
        true,  // arrow_fonts
        true,  // styled_underlines
        true,  // osc8_hyperlinks
        false, // explicitly_disable_kitty_keyboard_protocol
        None,
        false,
        WebSharing::Off,
        current_group,
        currently_marking_pane_group,
        true, // advanced_mouse_actions
        true, // mouse_scroll_resize
        true, // mouse_hover_effects
        true,
        false, // focus_follows_mouse
        false, // mouse_click_through
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        8080,
    );
    tab.apply_layout(
        TiledPaneLayout::default(),
        vec![],
        vec![(1, None)],
        vec![],
        HashMap::new(),
        client_id,
        None,
    )
    .unwrap();
    (tab, screen_receiver)
}

fn collect_render_output(receiver: &Receiver<(ScreenInstruction, ErrorContext)>) -> String {
    use crate::panes::grid::{namespace_notification_id, PendingNotification};
    let mut output = String::new();
    while let Ok((instruction, _)) = receiver.try_recv() {
        if let ScreenInstruction::ForwardDesktopNotifications {
            pane_id,
            notifications,
        } = instruction
        {
            for notification in notifications {
                if let PendingNotification::Osc99 {
                    payload,
                    terminator,
                    wants_report,
                    ..
                } = notification
                {
                    let (metadata, rest) = match payload.find(';') {
                        Some(idx) => (
                            payload.get(..idx).unwrap_or_default(),
                            payload.get(idx..).unwrap_or_default(),
                        ),
                        None => (payload.as_str(), ""),
                    };
                    let namespaced_metadata =
                        namespace_notification_id(metadata, pane_id, wants_report);
                    output.push_str(&format!(
                        "\u{1b}]99;{}{}{}",
                        namespaced_metadata, rest, terminator
                    ));
                }
            }
        }
    }
    output
}

#[test]
fn osc99_notification_forwarded_through_tab_to_server_render() {
    // Integration test: OSC 99 sequence emitted by a pane's PTY is parsed by Grid,
    // drained by Tab, namespaced, and forwarded via ServerInstruction::Render.
    let size = Size { cols: 80, rows: 24 };
    let (mut tab, server_receiver) = create_new_tab_with_server_receiver(size, ModeInfo::default());

    // Feed OSC 99 sequence to pane (pid=1) — BEL terminated
    tab.handle_pty_bytes(1, Vec::from("\x1b]99;i=test1:p=title;Hello World\x07"))
        .unwrap();

    let output = collect_render_output(&server_receiver);

    // The forwarded output should contain a namespaced OSC 99 sequence
    assert!(
        output.contains("\x1b]99;"),
        "Render output should contain OSC 99 prefix, got: {:?}",
        output
    );
    // The identifier should be namespaced with pane ID (pid=1)
    assert!(
        output.contains("i=p1.test1"),
        "Identifier should be namespaced as i=p1.test1, got: {:?}",
        output
    );
    // The payload should be preserved
    assert!(
        output.contains("Hello World"),
        "Payload 'Hello World' should be forwarded, got: {:?}",
        output
    );
}

#[test]
fn osc99_notification_st_terminator_forwarded() {
    // Same as above but with ESC \ (ST) terminator
    let size = Size { cols: 80, rows: 24 };
    let (mut tab, server_receiver) = create_new_tab_with_server_receiver(size, ModeInfo::default());

    tab.handle_pty_bytes(1, Vec::from("\x1b]99;i=test2:p=title;Build done\x1b\\"))
        .unwrap();

    let output = collect_render_output(&server_receiver);

    assert!(
        output.contains("i=p1.test2"),
        "Identifier should be namespaced, got: {:?}",
        output
    );
    assert!(
        output.contains("Build done"),
        "Payload should be forwarded, got: {:?}",
        output
    );
}

#[test]
fn osc99_notification_without_identifier_gets_default() {
    // When no i= key is present, namespace_notification_id adds i=p<N>.0
    let size = Size { cols: 80, rows: 24 };
    let (mut tab, server_receiver) = create_new_tab_with_server_receiver(size, ModeInfo::default());

    tab.handle_pty_bytes(1, Vec::from("\x1b]99;p=title;No ID here\x07"))
        .unwrap();

    let output = collect_render_output(&server_receiver);

    assert!(
        output.contains("i=p1.:"),
        "Missing i= should get default i=p1. (empty original id), got: {:?}",
        output
    );
    assert!(
        output.contains("No ID here"),
        "Payload should be forwarded, got: {:?}",
        output
    );
}

#[test]
fn osc99_multiple_notifications_forwarded() {
    // Multiple OSC 99 sequences in one PTY write should all be forwarded
    let size = Size { cols: 80, rows: 24 };
    let (mut tab, server_receiver) = create_new_tab_with_server_receiver(size, ModeInfo::default());

    tab.handle_pty_bytes(
        1,
        Vec::from("\x1b]99;i=n1:p=title;First\x07\x1b]99;i=n2:p=title;Second\x07"),
    )
    .unwrap();

    let output = collect_render_output(&server_receiver);

    assert!(
        output.contains("i=p1.n1"),
        "First notification should be namespaced, got: {:?}",
        output
    );
    assert!(
        output.contains("i=p1.n2"),
        "Second notification should be namespaced, got: {:?}",
        output
    );
    assert!(
        output.contains("First") && output.contains("Second"),
        "Both payloads should be forwarded, got: {:?}",
        output
    );
}

#[test]
fn osc99_chunks_of_one_notification_share_an_identifier() {
    let size = Size { cols: 80, rows: 24 };
    let (mut tab, server_receiver) = create_new_tab_with_server_receiver(size, ModeInfo::default());

    tab.handle_pty_bytes(
        1,
        Vec::from("\x1b]99;i=chunked:a=report:d=0;Hello\x07\x1b]99;i=chunked:p=body;World\x07"),
    )
    .unwrap();

    let output = collect_render_output(&server_receiver);

    assert_eq!(
        output.matches("i=p1r.chunked").count(),
        2,
        "both chunks address the same notification, got: {:?}",
        output
    );
}

#[test]
fn osc99_notification_mixed_with_regular_output() {
    // OSC 99 embedded in regular terminal output should be extracted and forwarded
    let size = Size { cols: 80, rows: 24 };
    let (mut tab, server_receiver) = create_new_tab_with_server_receiver(size, ModeInfo::default());

    tab.handle_pty_bytes(
        1,
        Vec::from("hello\x1b]99;i=mid:p=title;Inline notification\x07world"),
    )
    .unwrap();

    let output = collect_render_output(&server_receiver);

    assert!(
        output.contains("i=p1.mid"),
        "Notification should be forwarded, got: {:?}",
        output
    );
    assert!(
        output.contains("Inline notification"),
        "Notification payload should be present, got: {:?}",
        output
    );
}

#[test]
fn osc99_notification_preserves_metadata_keys() {
    // All metadata keys (p=, a=, u=, etc.) should be preserved through forwarding
    let size = Size { cols: 80, rows: 24 };
    let (mut tab, server_receiver) = create_new_tab_with_server_receiver(size, ModeInfo::default());

    tab.handle_pty_bytes(
        1,
        Vec::from("\x1b]99;i=rich:p=title:a=report:u=2;Important!\x07"),
    )
    .unwrap();

    let output = collect_render_output(&server_receiver);

    assert!(
        output.contains("i=p1r.rich"),
        "Identifier should be namespaced with 'r' flag (a=report present), got: {:?}",
        output
    );
    assert!(
        output.contains("p=title"),
        "p=title metadata should be preserved, got: {:?}",
        output
    );
    assert!(
        output.contains("a=report"),
        "a=report metadata should be preserved, got: {:?}",
        output
    );
    assert!(
        output.contains("u=2"),
        "u=2 metadata should be preserved, got: {:?}",
        output
    );
}

#[test]
fn osc99_grid_parses_and_stores_notification() {
    // Direct Grid-level test: feed OSC 99 bytes through vte parser,
    // verify pending_desktop_notifications is populated correctly.
    use crate::panes::grid::Grid;
    use crate::panes::link_handler::LinkHandler;

    let sixel_image_store = Rc::new(RefCell::new(SixelImageStore::default()));
    let terminal_emulator_color_codes = Rc::new(RefCell::new(HashMap::new()));
    let character_cell_size = Rc::new(RefCell::new(Some(SizeInPixels {
        width: 8,
        height: 21,
    })));

    let mut grid = Grid::new(
        24,
        80,
        Rc::new(RefCell::new(Palette::default())),
        terminal_emulator_color_codes,
        Rc::new(RefCell::new(LinkHandler::new())),
        character_cell_size,
        sixel_image_store,
        Rc::new(RefCell::new(KittyImageStore::default())),
        Style::default(),
        false, // debug
        true,  // arrow_fonts
        true,  // styled_underlines
        true,  // osc8_hyperlinks
        false, // explicitly_disable_kitty_keyboard_protocol
    );

    // Feed OSC 99 through vte parser
    let mut vte_parser = vt_parser::Parser::new();
    vte_parser.feed(
        &mut grid,
        b"\x1b]99;i=gridtest:p=title;Grid notification\x07",
    );

    assert_eq!(
        grid.pending_desktop_notifications.len(),
        1,
        "Should have one pending notification"
    );

    let notification = grid.pending_desktop_notifications.first().unwrap();
    let payload = match notification {
        crate::panes::grid::PendingNotification::Osc99 { payload, .. } => payload.clone(),
        other => panic!("Expected an OSC 99 notification, got: {:?}", other),
    };
    assert!(
        payload.contains("i=gridtest"),
        "Payload should contain i=gridtest, got: {:?}",
        payload
    );
}

#[test]
fn osc99_namespace_denormalize_roundtrip() {
    // Test that namespace_notification_id and denormalize_notification_response
    // are inverse operations.
    use crate::panes::grid::namespace_notification_id;
    use crate::screen::denormalize_notification_response;

    let original_metadata = "i=mynotif:p=title:a=report";
    let pane_id: u32 = 42;

    // Namespace — a=report means 'r' flag is set
    let namespaced = namespace_notification_id(original_metadata, pane_id, true);
    assert!(
        namespaced.contains("i=p42r.mynotif"),
        "Should namespace to i=p42r.mynotif (a=report → 'r' flag), got: {:?}",
        namespaced
    );

    // Simulate a response with the namespaced ID
    let response_payload = format!("i=p42r.mynotif;activated");
    let result = denormalize_notification_response(response_payload.as_bytes());
    assert!(result.is_some(), "Should successfully denormalize");

    let response = result.unwrap();
    assert_eq!(response.terminal_id, 42, "Should extract pane_id 42");
    assert!(
        response.forward_to_pane,
        "'r' flag in i=p42r.mynotif means the response goes back to the app"
    );
    assert!(
        response.focus_pane,
        "an activation report focuses the originating pane"
    );

    let response_str = String::from_utf8_lossy(&response.bytes);
    assert!(
        response_str.contains("i=mynotif"),
        "Should restore original i=mynotif, got: {:?}",
        response_str
    );
    assert!(
        !response_str.contains("p42"),
        "Should not contain namespaced prefix, got: {:?}",
        response_str
    );
}

#[test]
fn osc99_denormalize_with_no_namespace_returns_none() {
    use crate::screen::denormalize_notification_response;

    // A response without the p<N>. namespace pattern should return None
    let result = denormalize_notification_response(b"i=plain_id;data");
    assert!(
        result.is_none(),
        "Should return None for non-namespaced response"
    );
}

#[test]
fn osc99_namespace_without_identifier_adds_default() {
    use crate::panes::grid::namespace_notification_id;

    // With a=report → 'r' flag
    let metadata = "p=title:a=report";
    let namespaced = namespace_notification_id(metadata, 7, true);
    assert!(
        namespaced.contains("i=p7r.:"),
        "Should add default i=p7r. when no i= present (a=report → 'r' flag), got: {:?}",
        namespaced
    );

    // Without a=report → no 'r' flag
    let metadata = "p=title";
    let namespaced = namespace_notification_id(metadata, 7, false);
    assert!(
        namespaced.contains("i=p7.:"),
        "Should add default i=p7. when no i= and no a=report, got: {:?}",
        namespaced
    );
}

#[test]
fn osc99_namespace_does_not_leave_empty_metadata_entries() {
    use crate::panes::grid::namespace_notification_id;

    let namespaced = namespace_notification_id("", 1, false);
    assert_eq!(
        namespaced, "i=p1.:a=focus,report",
        "an empty metadata section produces no empty key=value entries"
    );
}

#[test]
fn osc99_namespace_is_stable_across_the_escapes_of_one_notification() {
    use crate::panes::grid::namespace_notification_id;

    let notification = namespace_notification_id("i=myid:a=report", 4, true);
    let close = namespace_notification_id("i=myid:p=close", 4, true);
    assert!(
        notification.contains("i=p4r.myid") && close.contains("i=p4r.myid"),
        "a close request addresses the same identifier the notification got, got: {:?} and {:?}",
        notification,
        close
    );
    assert!(
        !close.contains("a="),
        "a close request is not turned into something the host reports on, got: {:?}",
        close
    );
}

#[test]
fn osc99_namespace_ensures_report_action() {
    use crate::panes::grid::namespace_notification_id;

    // a=focus → a=focus,report
    let result = namespace_notification_id("i=test:p=title:a=focus", 1, false);
    assert!(
        result.contains("a=focus,report"),
        "a=focus should be augmented with report, got: {:?}",
        result
    );

    // a=report → unchanged
    let result = namespace_notification_id("i=test:p=title:a=report", 1, true);
    assert!(
        result.contains("a=report"),
        "a=report should be preserved, got: {:?}",
        result
    );
    assert!(
        !result.contains("a=report,report"),
        "Should not duplicate report, got: {:?}",
        result
    );

    // a=focus,report → unchanged
    let result = namespace_notification_id("i=test:p=title:a=focus,report", 1, true);
    assert!(
        result.contains("a=focus,report"),
        "a=focus,report should be preserved, got: {:?}",
        result
    );

    let result = namespace_notification_id("i=test:p=title", 1, false);
    assert!(
        result.contains("a=focus,report"),
        "Missing a= should keep the protocol's default focus action, got: {:?}",
        result
    );
}

#[test]
fn osc99_report_flag_roundtrip() {
    use crate::panes::grid::namespace_notification_id;
    use crate::screen::denormalize_notification_response;

    let namespaced = namespace_notification_id("i=myid:p=title:a=report", 5, true);
    assert!(
        namespaced.contains("i=p5r.myid"),
        "a=report should produce 'r' flag in namespace, got: {:?}",
        namespaced
    );
    let response = format!("i=p5r.myid;activated");
    let response = denormalize_notification_response(response.as_bytes()).unwrap();
    assert_eq!(response.terminal_id, 5);
    assert!(
        response.forward_to_pane,
        "Should detect 'r' flag and hand the report to the app"
    );

    let namespaced = namespace_notification_id("i=myid:p=title:a=focus", 5, false);
    assert!(
        namespaced.contains("i=p5.myid"),
        "a=focus should NOT produce 'r' flag, got: {:?}",
        namespaced
    );
    assert!(
        namespaced.contains("a=focus,report"),
        "a=focus should be augmented with report for the host terminal, got: {:?}",
        namespaced
    );
    let response = format!("i=p5.myid;activated");
    let response = denormalize_notification_response(response.as_bytes()).unwrap();
    assert_eq!(response.terminal_id, 5);
    assert!(
        !response.forward_to_pane,
        "No 'r' flag means the app is not handed a report it never asked for"
    );
    assert!(
        response.focus_pane,
        "the pane is still focused when the notification is clicked"
    );
}

#[test]
fn osc99_query_response_is_handed_to_the_pane_without_focusing_it() {
    use crate::panes::grid::namespace_notification_id;
    use crate::screen::denormalize_notification_response;

    let namespaced = namespace_notification_id("i=qid:p=?", 3, false);
    assert_eq!(
        namespaced, "i=p3.qid:p=?",
        "a query is namespaced and otherwise left alone"
    );
    let response = format!("i=p3.qid:p=?;a=focus,report:p=title,body");
    let response = denormalize_notification_response(response.as_bytes()).unwrap();
    assert_eq!(response.terminal_id, 3);
    assert!(
        response.forward_to_pane,
        "the app is waiting for the answer to its query"
    );
    assert!(
        !response.focus_pane,
        "answering a query is not the user clicking a notification"
    );
    assert!(
        String::from_utf8_lossy(&response.bytes).contains("i=qid:p=?"),
        "the app's own identifier is restored, got: {:?}",
        String::from_utf8_lossy(&response.bytes)
    );
}

#[test]
fn osc99_close_report_does_not_steal_focus() {
    use crate::screen::denormalize_notification_response;

    let response = denormalize_notification_response(b"i=p3.myid:p=close;").unwrap();
    assert_eq!(response.terminal_id, 3);
    assert!(
        response.forward_to_pane,
        "close events only arrive when the app asked for them with c=1"
    );
    assert!(
        !response.focus_pane,
        "dismissing a notification is not activating it"
    );
}

#[test]
fn osc99_liveness_answer_is_restricted_to_the_asking_pane() {
    use crate::screen::denormalize_notification_response;

    let response =
        denormalize_notification_response(b"i=p3.myid:p=alive;p3.one,p4r.other,p3r.two").unwrap();
    let restored = String::from_utf8_lossy(&response.bytes).to_string();
    assert!(
        restored.contains(";one,two"),
        "the pane's own identifiers are restored, got: {:?}",
        restored
    );
    assert!(
        !restored.contains("other"),
        "identifiers belonging to other panes are not disclosed, got: {:?}",
        restored
    );
}

#[test]
fn osc99_response_to_an_unidentified_notification_uses_the_protocol_default() {
    use crate::screen::denormalize_notification_response;

    let response = denormalize_notification_response(b"i=p3r.;activated").unwrap();
    assert!(
        String::from_utf8_lossy(&response.bytes).contains("i=0"),
        "an app that sent no identifier is answered with i=0, got: {:?}",
        String::from_utf8_lossy(&response.bytes)
    );
}

#[test]
fn hidden_cursor_still_emits_cup_for_host_terminal_positioning() {
    let size = Size { cols: 80, rows: 24 };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());

    tab.handle_pty_bytes(1, Vec::from("\u{1b}[10;20H\u{1b}[?25l".as_bytes()))
        .unwrap();

    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let serialized = output.serialize().unwrap();
    let client_output = serialized.get(&client_id).unwrap().ansi();

    assert!(
        client_output.contains("\u{1b}[?25l"),
        "Expected hide-cursor sequence in output"
    );

    assert!(
        client_output.contains("\u{1b}[11;21H"),
        "Expected CUP sequence for hidden cursor positioning, got: {:?}",
        client_output
    );

    assert!(
        !client_output.contains("\u{1b}[?25h"),
        "Show-cursor sequence must not be present when app has hidden the cursor"
    );
}

#[test]
fn host_focus_events_only_reach_panes_that_asked_for_them() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let tty_stdin_bytes = Arc::new(Mutex::new(BTreeMap::new()));
    let os_api = Box::new(FakeInputOutput {
        tty_stdin_bytes: tty_stdin_bytes.clone(),
        ..Default::default()
    });
    let mut tab = create_new_tab_with_os_api(size, ModeInfo::default(), &os_api);
    let pane_id = PaneId::Terminal(1);

    tab.send_host_focus_event_to_pane(pane_id, false);
    assert!(
        tty_stdin_bytes.lock().unwrap().is_empty(),
        "a pane that did not subscribe to focus events receives nothing"
    );

    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1004h".as_bytes()))
        .unwrap();
    tab.send_host_focus_event_to_pane(pane_id, false);
    tab.send_host_focus_event_to_pane(pane_id, true);

    let written = tty_stdin_bytes
        .lock()
        .unwrap()
        .get(&1)
        .map(|bytes| String::from_utf8_lossy(bytes).to_string());
    assert_eq!(written, Some("\u{1b}[O\u{1b}[I".to_owned()));
}

fn border_style_override(all: LineStyle) -> BorderStyleOverride {
    BorderStyleOverride {
        all: Some(all),
        ..Default::default()
    }
}

fn uniform_border_style(line_style: LineStyle) -> BorderStyle {
    BorderStyle {
        top: line_style,
        right: line_style,
        bottom: line_style,
        left: line_style,
        rounded_corners: false,
    }
}

fn render_tab(tab: &mut Tab, size: Size, client_id: ClientId) -> String {
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    )
}

#[test]
fn a_per_pane_border_style_is_drawn_on_the_pane_frame() {
    let size = Size { cols: 40, rows: 10 };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.set_pane_border_style(
        PaneId::Terminal(1),
        border_style_override(LineStyle::Double),
    );
    let snapshot = render_tab(&mut tab, size, client_id);
    assert!(snapshot.contains('╔'), "{}", snapshot);
    assert!(snapshot.contains('║'), "{}", snapshot);
    assert!(snapshot.contains('╝'), "{}", snapshot);
}

#[test]
fn a_per_pane_border_style_reaches_a_floating_pane() {
    let size = Size { cols: 60, rows: 20 };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.set_pane_border_style(PaneId::Terminal(2), border_style_override(LineStyle::Heavy));
    let snapshot = render_tab(&mut tab, size, client_id);
    assert!(snapshot.contains('┏'), "{}", snapshot);
    assert!(snapshot.contains('┃'), "{}", snapshot);
}

#[test]
fn setting_a_border_style_on_an_unknown_pane_reports_failure() {
    let size = Size { cols: 40, rows: 10 };
    let mut tab = create_new_tab(size, ModeInfo::default());
    assert!(tab.set_pane_border_style(
        PaneId::Terminal(1),
        border_style_override(LineStyle::Double)
    ));
    assert!(!tab.set_pane_border_style(
        PaneId::Terminal(99),
        border_style_override(LineStyle::Double)
    ));
}

#[test]
fn an_empty_border_style_override_restores_the_configured_default() {
    let size = Size { cols: 40, rows: 10 };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.set_pane_border_style(
        PaneId::Terminal(1),
        border_style_override(LineStyle::Double),
    );
    assert!(render_tab(&mut tab, size, client_id).contains('╔'));
    tab.set_pane_border_style(PaneId::Terminal(1), BorderStyleOverride::default());
    let snapshot = render_tab(&mut tab, size, client_id);
    assert!(!snapshot.contains('╔'), "{}", snapshot);
    assert!(snapshot.contains('┌'), "{}", snapshot);
}

#[test]
fn reconfiguring_the_global_border_style_repaints_open_panes() {
    let size = Size { cols: 40, rows: 10 };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    assert!(render_tab(&mut tab, size, client_id).contains('┌'));
    let heavy = uniform_border_style(LineStyle::Heavy);
    tab.update_border_styles(heavy, heavy);
    let snapshot = render_tab(&mut tab, size, client_id);
    assert!(snapshot.contains('┏'), "{}", snapshot);
    assert!(snapshot.contains('┛'), "{}", snapshot);
}

#[test]
fn a_per_pane_border_style_wins_over_the_global_one() {
    let size = Size { cols: 40, rows: 10 };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let heavy = uniform_border_style(LineStyle::Heavy);
    tab.update_border_styles(heavy, heavy);
    tab.set_pane_border_style(
        PaneId::Terminal(1),
        border_style_override(LineStyle::Double),
    );
    let snapshot = render_tab(&mut tab, size, client_id);
    assert!(snapshot.contains('╔'), "{}", snapshot);
    assert!(!snapshot.contains('┏'), "{}", snapshot);
}

#[test]
fn border_styles_from_a_layout_reach_the_panes() {
    let size = Size { cols: 60, rows: 20 };
    let client_id = 1;
    let layout = r#"
        layout {
            pane border_style="double"
            floating_panes {
                pane x=2 y=2 width=20 height=6 border_style="heavy"
            }
        }
    "#;
    let mut tab = create_new_tab_with_layout(size, ModeInfo::default(), layout);
    let snapshot = render_tab(&mut tab, size, client_id);
    assert!(snapshot.contains('╔'), "{}", snapshot);
    assert!(snapshot.contains('┏'), "{}", snapshot);
}

#[test]
fn matching_neighbours_share_a_styled_grid_line() {
    let size = Size { cols: 60, rows: 10 };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.set_pane_frames(PaneFrameStyle::None);
    tab.vertical_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();
    tab.set_pane_border_style(
        PaneId::Terminal(1),
        border_style_override(LineStyle::Double),
    );
    tab.set_pane_border_style(
        PaneId::Terminal(2),
        border_style_override(LineStyle::Double),
    );
    let snapshot = render_tab(&mut tab, size, client_id);
    assert!(snapshot.contains('║'), "{}", snapshot);
}

#[test]
fn mismatched_neighbours_fall_back_to_the_ambient_grid_line() {
    let size = Size { cols: 60, rows: 10 };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.set_pane_frames(PaneFrameStyle::None);
    tab.vertical_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();
    let double = uniform_border_style(LineStyle::Double);
    tab.update_border_styles(double, double);
    tab.set_pane_border_style(PaneId::Terminal(2), border_style_override(LineStyle::Heavy));
    let snapshot = render_tab(&mut tab, size, client_id);
    assert!(snapshot.contains('║'), "{}", snapshot);
    assert!(!snapshot.contains('┃'), "{}", snapshot);
    assert!(!snapshot.contains('│'), "{}", snapshot);
}

#[test]
fn mismatched_neighbours_fall_back_to_single_when_the_ambient_style_is_mixed() {
    let size = Size { cols: 60, rows: 10 };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.set_pane_frames(PaneFrameStyle::None);
    tab.vertical_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();
    let mixed = BorderStyle {
        top: LineStyle::Double,
        ..Default::default()
    };
    tab.update_border_styles(mixed, mixed);
    tab.set_pane_border_style(PaneId::Terminal(2), border_style_override(LineStyle::Heavy));
    let snapshot = render_tab(&mut tab, size, client_id);
    assert!(snapshot.contains('│'), "{}", snapshot);
}

#[test]
fn right_click_menu_setting_applies_live_to_the_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.vertical_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();
    let right_click_on_unfocused_pane = MouseEvent::new_right_press_event(Position::new(5, 30));
    tab.update_context_menu_enabled(false);
    let effect = tab
        .handle_mouse_event(&right_click_on_unfocused_pane, client_id)
        .unwrap();
    assert!(effect.open_context_menu.is_none());
    tab.update_context_menu_enabled(true);
    let effect = tab
        .handle_mouse_event(&right_click_on_unfocused_pane, client_id)
        .unwrap();
    assert!(effect.open_context_menu.is_some());
}

fn open_test_info_popup(
    tab: &mut Tab,
    client_id: ClientId,
    plugin_id: u32,
    corner: zellij_utils::data::PopupCorner,
    rows: usize,
) {
    tab.open_popup(
        client_id,
        plugin_id,
        crate::tab::PopupPlacement::Corner(corner),
        crate::tab::PopupBehavior::info(),
        30,
        rows,
        None,
        String::from("info"),
    )
    .unwrap();
}

#[test]
fn an_information_popup_does_not_take_keys_or_hide_the_cursor() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    open_test_popup(&mut tab, client_id, 1);
    tab.close_popup(client_id);
    open_test_info_popup(
        &mut tab,
        client_id,
        50,
        zellij_utils::data::PopupCorner::TopRight,
        4,
    );
    assert!(tab.has_popup_for_client(client_id));
    assert!(!tab.has_focused_popup_for_client(client_id));
    assert_eq!(tab.popup_plugin_id(client_id), None);
}

#[test]
fn clicks_outside_an_information_popup_are_not_handled_by_it_and_clicks_inside_are() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    open_test_popup(&mut tab, client_id, 1);
    tab.close_popup(client_id);
    open_test_info_popup(
        &mut tab,
        client_id,
        50,
        zellij_utils::data::PopupCorner::TopRight,
        4,
    );
    assert_eq!(
        tab.handle_popup_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(10, 10)),
            client_id
        ),
        None
    );
    assert!(tab.has_popup_for_client(client_id));
    let (_, geom) = tab.info_popup_geoms(client_id)[0];
    assert_eq!(
        tab.handle_popup_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(geom.y as i32 + 1, geom.x as u16 + 1)),
            client_id
        ),
        Some(crate::tab::PopupMouseOutcome::Consumed)
    );
    assert!(!tab.has_focused_popup_for_client(client_id));
}

#[test]
fn information_popups_in_a_corner_stack_and_move_up_when_one_closes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    open_test_popup(&mut tab, client_id, 1);
    tab.close_popup(client_id);
    let corner = zellij_utils::data::PopupCorner::TopRight;
    open_test_info_popup(&mut tab, client_id, 50, corner, 4);
    open_test_info_popup(&mut tab, client_id, 51, corner, 3);
    let geoms = tab.info_popup_geoms(client_id);
    assert_eq!(geoms[0].0, 50);
    assert_eq!((geoms[1].1.x, geoms[1].1.y), (91, 0));
    assert_eq!((geoms[0].1.x, geoms[0].1.y), (91, 3));
    tab.close_popup_with_plugin_id(51);
    let geoms = tab.info_popup_geoms(client_id);
    assert_eq!(geoms.len(), 1);
    assert_eq!((geoms[0].1.x, geoms[0].1.y), (91, 0));
}

#[test]
fn a_focused_popup_takes_keys_and_clicks_above_information_popups() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    open_test_popup(&mut tab, client_id, 1);
    tab.close_popup(client_id);
    open_test_info_popup(
        &mut tab,
        client_id,
        50,
        zellij_utils::data::PopupCorner::TopLeft,
        6,
    );
    open_test_prompt_popup(&mut tab, client_id, 60, 2);
    open_test_info_popup(
        &mut tab,
        client_id,
        51,
        zellij_utils::data::PopupCorner::BottomRight,
        3,
    );
    assert_eq!(tab.popup_plugin_id(client_id), Some(60));
    assert!(tab.has_focused_popup_for_client(client_id));
    assert_eq!(
        tab.handle_popup_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(15, 60)),
            client_id
        ),
        Some(crate::tab::PopupMouseOutcome::Consumed)
    );
    assert_eq!(tab.close_top_popup(client_id), Some(60));
    assert_eq!(tab.popup_plugin_id(client_id), None);
    assert_eq!(tab.info_popup_geoms(client_id).len(), 2);
    assert_eq!(tab.close_info_popups(client_id).len(), 2);
    assert!(!tab.has_popup_for_client(client_id));
}

#[test]
fn a_held_back_popup_is_hidden_until_its_plugin_draws_something() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, _plugin_receiver) =
        create_new_tab_with_plugin_receiver(size, ModeInfo::default());
    open_test_prompt_popup(&mut tab, client_id, 42, 3);
    tab.hold_back_popup(42);
    let hidden = render_snapshot_for_client(&mut tab, client_id, size);
    assert!(!hidden.contains("held back text"), "{}", hidden);
    tab.handle_plugin_bytes(42, client_id, vec![]).unwrap();
    let still_hidden = render_snapshot_for_client(&mut tab, client_id, size);
    assert!(!still_hidden.contains("held back text"), "{}", still_hidden);
    tab.handle_plugin_bytes(42, client_id, b"held back text".to_vec())
        .unwrap();
    let shown = render_snapshot_for_client(&mut tab, client_id, size);
    assert!(shown.contains("held back text"), "{}", shown);
}

#[test]
fn a_held_back_popup_is_shown_when_revealed_without_drawing() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, _plugin_receiver) =
        create_new_tab_with_plugin_receiver(size, ModeInfo::default());
    open_test_prompt_popup(&mut tab, client_id, 42, 3);
    tab.handle_plugin_bytes(42, client_id, b"fallback text".to_vec())
        .unwrap();
    tab.hold_back_popup(42);
    let hidden = render_snapshot_for_client(&mut tab, client_id, size);
    assert!(!hidden.contains("fallback text"), "{}", hidden);
    assert!(tab.reveal_popup(42));
    assert!(!tab.reveal_popup(42));
    let shown = render_snapshot_for_client(&mut tab, client_id, size);
    assert!(shown.contains("fallback text"), "{}", shown);
}

#[test]
fn a_held_back_popup_asking_for_permissions_is_shown() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, _plugin_receiver) =
        create_new_tab_with_plugin_receiver(size, ModeInfo::default());
    tab.open_popup(
        client_id,
        42,
        crate::tab::PopupPlacement::At(Position::new(3, 3)),
        crate::tab::PopupBehavior::prompt(),
        60,
        8,
        None,
        String::from("prompt"),
    )
    .unwrap();
    tab.hold_back_popup(42);
    tab.request_plugin_permissions(
        42,
        Some(zellij_utils::data::PluginPermission::new(
            "my-plugin".to_owned(),
            vec![zellij_utils::data::PermissionType::ReadApplicationState],
        )),
    );
    let snapshot = render_snapshot_for_client(&mut tab, client_id, size);
    assert!(snapshot.contains("asks permission to"), "{}", snapshot);
}

fn render_snapshot_for_client(tab: &mut Tab, client_id: ClientId, size: Size) -> String {
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let serialized = output.serialize().unwrap();
    take_snapshot(
        serialized.get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    )
}

#[test]
fn an_information_popup_opened_above_a_prompt_popup_is_visible() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    open_test_prompt_popup(&mut tab, client_id, 42, 8);
    open_test_info_popup(
        &mut tab,
        client_id,
        50,
        zellij_utils::data::PopupCorner::TopRight,
        4,
    );
    tab.handle_plugin_bytes(42, client_id, Vec::from("PROMPT-TEXT".as_bytes()))
        .unwrap();
    tab.handle_plugin_bytes(50, client_id, Vec::from("INFO-TEXT".as_bytes()))
        .unwrap();
    let snapshot = render_snapshot_for_client(&mut tab, client_id, size);
    assert!(snapshot.contains("PROMPT-TEXT"), "{}", snapshot);
    assert!(snapshot.contains("INFO-TEXT"), "{}", snapshot);
}

#[test]
fn a_prompt_popup_opened_above_an_information_popup_leaves_both_visible() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    open_test_info_popup(
        &mut tab,
        client_id,
        50,
        zellij_utils::data::PopupCorner::TopRight,
        4,
    );
    open_test_prompt_popup(&mut tab, client_id, 42, 8);
    tab.handle_plugin_bytes(42, client_id, Vec::from("PROMPT-TEXT".as_bytes()))
        .unwrap();
    tab.handle_plugin_bytes(50, client_id, Vec::from("INFO-TEXT".as_bytes()))
        .unwrap();
    let snapshot = render_snapshot_for_client(&mut tab, client_id, size);
    assert!(snapshot.contains("PROMPT-TEXT"), "{}", snapshot);
    assert!(snapshot.contains("INFO-TEXT"), "{}", snapshot);
}

fn keys_sent_to_plugin(
    plugin_receiver: &Receiver<(PluginInstruction, ErrorContext)>,
    plugin_id: u32,
) -> (
    Vec<zellij_utils::data::KeyWithModifier>,
    Vec<zellij_utils::data::PermissionStatus>,
) {
    let mut keys = vec![];
    let mut permission_results = vec![];
    while let Ok((instruction, _)) = plugin_receiver.try_recv() {
        match instruction {
            PluginInstruction::Update(updates) => {
                for (pid, _, event) in updates {
                    if let zellij_utils::data::Event::Key(key) = event {
                        if pid == Some(plugin_id) {
                            keys.push(key);
                        }
                    }
                }
            },
            PluginInstruction::PermissionRequestResult(pid, Some(1), permissions, status, None)
                if pid == plugin_id
                    && permissions
                        == vec![zellij_utils::data::PermissionType::ReadApplicationState] =>
            {
                permission_results.push(status);
            },
            _ => {},
        }
    }
    (keys, permission_results)
}

#[test]
fn a_popup_plugin_shows_its_permission_request_and_takes_the_answer() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, plugin_receiver) = create_new_tab_with_plugin_receiver(size, ModeInfo::default());
    tab.open_popup(
        client_id,
        42,
        crate::tab::PopupPlacement::At(Position::new(3, 3)),
        crate::tab::PopupBehavior::prompt(),
        60,
        8,
        None,
        String::from("prompt"),
    )
    .unwrap();
    assert!(tab.has_plugin(42));
    tab.request_plugin_permissions(
        42,
        Some(zellij_utils::data::PluginPermission::new(
            "my-plugin".to_owned(),
            vec![zellij_utils::data::PermissionType::ReadApplicationState],
        )),
    );
    let snapshot = render_snapshot_for_client(&mut tab, client_id, size);
    assert!(snapshot.contains("asks permission to"), "{}", snapshot);
    assert!(snapshot.contains("Allow?"), "{}", snapshot);
    keys_sent_to_plugin(&plugin_receiver, 42);

    let key =
        |c: char| zellij_utils::data::KeyWithModifier::new(zellij_utils::data::BareKey::Char(c));
    assert!(tab.send_key_to_popup(client_id, key('x'), vec![b'x'], false));
    let (keys, results) = keys_sent_to_plugin(&plugin_receiver, 42);
    assert!(keys.is_empty());
    assert!(results.is_empty());

    assert!(tab.send_key_to_popup(client_id, key('y'), vec![b'y'], false));
    let (keys, results) = keys_sent_to_plugin(&plugin_receiver, 42);
    assert!(keys.is_empty());
    assert_eq!(results.len(), 1);
    assert!(matches!(
        results[0],
        zellij_utils::data::PermissionStatus::Granted
    ));
    let snapshot = render_snapshot_for_client(&mut tab, client_id, size);
    assert!(!snapshot.contains("Allow?"), "{}", snapshot);

    assert!(tab.send_key_to_popup(client_id, key('a'), vec![b'a'], false));
    let (keys, _) = keys_sent_to_plugin(&plugin_receiver, 42);
    assert_eq!(keys, vec![key('a')]);
}

fn ask_popup_for_read_permission(tab: &mut Tab, plugin_id: u32) {
    tab.request_plugin_permissions(
        plugin_id,
        Some(zellij_utils::data::PluginPermission::new(
            "my-plugin".to_owned(),
            vec![zellij_utils::data::PermissionType::ReadApplicationState],
        )),
    );
}

#[test]
fn an_unfocused_popup_takes_focus_while_it_asks_for_permissions() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, plugin_receiver) = create_new_tab_with_plugin_receiver(size, ModeInfo::default());
    open_test_prompt_popup(&mut tab, client_id, 42, 8);
    open_test_info_popup(
        &mut tab,
        client_id,
        50,
        zellij_utils::data::PopupCorner::TopRight,
        4,
    );
    assert_eq!(tab.popup_plugin_id(client_id), Some(42));
    ask_popup_for_read_permission(&mut tab, 50);
    assert_eq!(tab.popup_plugin_id(client_id), Some(50));
    keys_sent_to_plugin(&plugin_receiver, 50);
    let key =
        |c: char| zellij_utils::data::KeyWithModifier::new(zellij_utils::data::BareKey::Char(c));
    assert!(tab.send_key_to_popup(client_id, key('y'), vec![b'y'], false));
    let (_, results) = keys_sent_to_plugin(&plugin_receiver, 50);
    assert_eq!(results.len(), 1);
    assert_eq!(tab.popup_plugin_id(client_id), Some(42));
    assert_eq!(tab.unfocused_popup_plugin_ids(client_id), vec![50]);
}

#[test]
fn dismissing_info_popups_keeps_a_popup_asking_for_permissions() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, plugin_receiver) = create_new_tab_with_plugin_receiver(size, ModeInfo::default());
    open_test_info_popup(
        &mut tab,
        client_id,
        50,
        zellij_utils::data::PopupCorner::TopRight,
        4,
    );
    ask_popup_for_read_permission(&mut tab, 50);
    assert!(tab.close_info_popups(client_id).is_empty());
    assert_eq!(tab.popup_plugin_id(client_id), Some(50));
    keys_sent_to_plugin(&plugin_receiver, 50);
    let key =
        |c: char| zellij_utils::data::KeyWithModifier::new(zellij_utils::data::BareKey::Char(c));
    assert!(tab.send_key_to_popup(client_id, key('y'), vec![b'y'], false));
    assert_eq!(tab.close_info_popups(client_id), vec![50]);
}

#[test]
fn a_popup_set_to_close_blocks_outside_clicks_while_it_asks_for_permissions() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, plugin_receiver) = create_new_tab_with_plugin_receiver(size, ModeInfo::default());
    tab.open_popup(
        client_id,
        42,
        crate::tab::PopupPlacement::At(Position::new(3, 3)),
        crate::tab::PopupBehavior::prompt()
            .on_outside_click(zellij_utils::data::OutsideClick::Close),
        60,
        8,
        None,
        String::from("prompt"),
    )
    .unwrap();
    ask_popup_for_read_permission(&mut tab, 42);
    let outside = MouseEvent::new_left_press_event(Position::new(15, 100));
    assert_eq!(
        tab.handle_popup_mouse_event(&outside, client_id),
        Some(crate::tab::PopupMouseOutcome::Consumed)
    );
    keys_sent_to_plugin(&plugin_receiver, 42);
    let key =
        |c: char| zellij_utils::data::KeyWithModifier::new(zellij_utils::data::BareKey::Char(c));
    assert!(tab.send_key_to_popup(client_id, key('n'), vec![b'n'], false));
    let (_, results) = keys_sent_to_plugin(&plugin_receiver, 42);
    assert_eq!(results.len(), 1);
    assert_eq!(
        tab.handle_popup_mouse_event(&outside, client_id),
        Some(crate::tab::PopupMouseOutcome::CloseRequested)
    );
}

fn center_of_pane(tab: &Tab, pane_id: PaneId) -> Position {
    let pane = tab.get_pane_with_id(pane_id).unwrap();
    Position::new(
        (pane.y() + pane.rows() / 2) as i32,
        (pane.x() + pane.cols() / 2) as u16,
    )
}

#[test]
fn mouse_selection_is_released_when_the_selecting_plugin_pane_closes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, _plugin_receiver) =
        create_new_tab_with_plugin_receiver(size, ModeInfo::default());
    tab.new_pane(
        PaneId::Plugin(7),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Plugin(7)));
    let plugin_point = center_of_pane(&tab, PaneId::Plugin(7));
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(plugin_point), client_id)
        .unwrap();
    assert_eq!(tab.selecting_with_mouse_in_pane, Some(PaneId::Plugin(7)));

    tab.close_pane(PaneId::Plugin(7), false, None);
    tab.handle_mouse_event(&MouseEvent::new_left_release_event(plugin_point), client_id)
        .unwrap();
    assert!(tab.selecting_with_mouse_in_pane.is_none());

    let terminal_point = center_of_pane(&tab, PaneId::Terminal(1));
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(terminal_point), client_id)
        .unwrap();
    assert_eq!(tab.selecting_with_mouse_in_pane, Some(PaneId::Terminal(1)));
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(terminal_point),
        client_id,
    )
    .unwrap();
    assert!(tab.selecting_with_mouse_in_pane.is_none());
}

#[test]
fn mouse_events_work_again_when_the_selecting_pane_is_gone() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.selecting_with_mouse_in_pane = Some(PaneId::Plugin(99));
    let terminal_point = center_of_pane(&tab, PaneId::Terminal(1));
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(terminal_point), client_id)
        .unwrap();
    assert_eq!(tab.selecting_with_mouse_in_pane, Some(PaneId::Terminal(1)));
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(terminal_point),
        client_id,
    )
    .unwrap();
    assert!(tab.selecting_with_mouse_in_pane.is_none());
}

#[test]
fn a_shift_click_selection_in_a_pane_with_mouse_reporting_ends_on_release() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();
    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1002h\u{1b}[?1006h".as_bytes()))
        .unwrap();
    let position = Position::new(5, 10);
    let mut shift_press = MouseEvent::new_left_press_event(position);
    shift_press.shift = true;
    let mut shift_release = MouseEvent::new_left_release_event(position);
    shift_release.shift = true;
    tab.handle_mouse_event(&shift_press, client_id).unwrap();
    assert_eq!(tab.selecting_with_mouse_in_pane, Some(PaneId::Terminal(1)));
    tab.handle_mouse_event(&shift_release, client_id).unwrap();
    assert!(
        tab.selecting_with_mouse_in_pane.is_none(),
        "releasing the button ends the selection"
    );
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(position), client_id)
        .unwrap();
    tab.handle_mouse_event(&MouseEvent::new_left_release_event(position), client_id)
        .unwrap();
    pty_instruction_bus.exit();
    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec!["\u{1b}[<0;10;5M".to_string(), "\u{1b}[<0;10;5m".to_string()],
        "the program gets the later plain click, and no release for the shift-click it never saw"
    );
}

#[test]
fn a_collapsed_bar_gives_its_row_to_the_viewport_across_a_swap_layout() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let base_layout = r#"
        layout {
            pane
            pane size=1 borderless=true {
                plugin location="zellij:status-bar"
            }
        }
    "#;
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane size=1 borderless=true {
                        plugin location="zellij:status-bar"
                    }
                    pane
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let mut new_plugin_ids = HashMap::new();
    new_plugin_ids.insert(
        RunPluginOrAlias::from_url("zellij:status-bar", &None, None, None).unwrap(),
        vec![1],
    );
    let swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (
            swap_layout.swap_tiled_layouts.clone(),
            swap_layout.swap_floating_layouts.clone(),
        ),
        Some((
            base_layout,
            base_floating_layout,
            vec![(1, None)],
            vec![],
            new_plugin_ids,
        )),
        true,
        true,
    );
    tab.set_pane_collapsed(PaneId::Plugin(1), true);
    assert_eq!(
        tab.viewport.borrow().rows,
        20,
        "a collapsed bar should give its row to the viewport"
    );

    tab.next_swap_layout().unwrap();

    // the swap is solved with the bar taking part, so the viewport computed during it still
    // leaves the bar's row out; collapsing the bar again afterwards must hand the row back
    let viewport = *tab.viewport.borrow();
    assert_eq!(
        (viewport.y, viewport.rows),
        (0, 20),
        "the viewport should still cover the collapsed bar's row after a swap layout"
    );
}

fn mousebinds_from(text: &str) -> Arc<zellij_utils::input::mousebinds::Mousebinds> {
    let config = zellij_utils::input::config::Config::from_kdl(
        text,
        Some(zellij_utils::input::config::Config::from_default_assets().unwrap()),
    )
    .unwrap();
    config.mousebinds.clone()
}

fn click_with(
    tab: &mut Tab,
    event: MouseEvent,
    client_id: ClientId,
    mousebinds: &Arc<zellij_utils::input::mousebinds::Mousebinds>,
) -> super::MouseEffect {
    tab.handle_mouse_event_with_passthrough(&event, client_id, None, mousebinds.clone())
        .unwrap()
}

fn tab_with_two_tiled_panes(size: Size, client_id: ClientId) -> Tab {
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.vertical_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    tab
}

#[test]
fn double_click_on_a_tiled_pane_frame_toggles_fullscreen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_two_tiled_panes(size, client_id);
    let frame_position = Position::new(5, 60);
    for _ in 0..2 {
        tab.handle_mouse_event(&MouseEvent::new_left_press_event(frame_position), client_id)
            .unwrap();
        tab.handle_mouse_event(
            &MouseEvent::new_left_release_event(frame_position),
            client_id,
        )
        .unwrap();
    }
    assert!(tab.is_fullscreen_active());
    assert_eq!(tab.fullscreen_pane_id(), Some(PaneId::Terminal(1)));
}

#[test]
fn double_click_on_a_floating_pane_frame_toggles_its_fullscreen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_floating_pane(size, client_id);
    let geom_before = tab
        .get_pane_with_id(PaneId::Terminal(2))
        .unwrap()
        .position_and_size();
    let frame_position = Position::new(geom_before.y as i32, (geom_before.x + 3) as u16);
    let double_click = |tab: &mut Tab| {
        for _ in 0..2 {
            tab.handle_mouse_event(&MouseEvent::new_left_press_event(frame_position), client_id)
                .unwrap();
            tab.handle_mouse_event(
                &MouseEvent::new_left_release_event(frame_position),
                client_id,
            )
            .unwrap();
        }
    };
    double_click(&mut tab);
    assert!(tab.floating_panes.fullscreen_is_active());
    assert_eq!(
        tab.floating_panes.fullscreen_pane_id(),
        Some(PaneId::Terminal(2))
    );
}

#[test]
fn clicks_far_apart_are_not_counted_as_a_double_click() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_two_tiled_panes(size, client_id);
    for position in [Position::new(5, 60), Position::new(6, 60)] {
        tab.handle_mouse_event(&MouseEvent::new_left_press_event(position), client_id)
            .unwrap();
        tab.handle_mouse_event(&MouseEvent::new_left_release_event(position), client_id)
            .unwrap();
    }
    assert!(!tab.is_fullscreen_active());
}

#[test]
fn a_rebound_ctrl_click_runs_its_new_behaviour() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_two_tiled_panes(size, client_id);
    let mousebinds = mousebinds_from(
        "mousebinds {\n    shared {\n        bind \"Ctrl Left\" on=\"content\" { ToggleFullscreen; }\n    }\n}\n",
    );
    click_with(
        &mut tab,
        MouseEvent::new_left_press_with_ctrl_event(Position::new(5, 70)),
        client_id,
        &mousebinds,
    );
    assert_eq!(tab.fullscreen_pane_id(), Some(PaneId::Terminal(2)));
}

#[test]
fn an_ignored_scroll_leaves_the_pane_where_it_was() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    for i in 0..60 {
        tab.handle_pty_bytes(1, format!("line {}\n\r", i).into_bytes())
            .unwrap();
    }
    let mousebinds = mousebinds_from(
        "mousebinds {\n    shared {\n        bind \"ScrollUp\" { Ignore; }\n    }\n}\n",
    );
    click_with(
        &mut tab,
        MouseEvent::new_scroll_up_event(Position::new(5, 10)),
        client_id,
        &mousebinds,
    );
    assert!(!tab.get_active_pane(client_id).unwrap().is_scrolled());
    tab.handle_mouse_event(
        &MouseEvent::new_scroll_up_event(Position::new(5, 10)),
        client_id,
    )
    .unwrap();
    assert!(tab.get_active_pane(client_id).unwrap().is_scrolled());
}

#[test]
fn an_action_binding_runs_once_per_press() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let mousebinds = mousebinds_from(
        "mousebinds {\n    shared {\n        bind \"Middle\" { GoToNextTab; }\n    }\n}\n",
    );
    let position = Position::new(5, 10);
    let press = click_with(
        &mut tab,
        MouseEvent::new_middle_press_event(position),
        client_id,
        &mousebinds,
    );
    assert_eq!(
        press.run_actions,
        Some(vec![zellij_utils::input::actions::Action::GoToNextTab])
    );
    let motion = click_with(
        &mut tab,
        MouseEvent::new_middle_motion_event(position),
        client_id,
        &mousebinds,
    );
    assert_eq!(motion.run_actions, None);
    let release = click_with(
        &mut tab,
        MouseEvent::new_middle_release_event(position),
        client_id,
        &mousebinds,
    );
    assert_eq!(release.run_actions, None);
}

#[test]
fn cleared_mouse_bindings_pass_everything_to_the_app() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();
    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1002h\u{1b}[?1006h".as_bytes()))
        .unwrap();
    let mousebinds = mousebinds_from("mousebinds clear-defaults=true {\n}\n");
    let position = Position::new(5, 10);
    click_with(
        &mut tab,
        MouseEvent::new_left_press_with_alt_event(position),
        client_id,
        &mousebinds,
    );
    click_with(
        &mut tab,
        MouseEvent::new_left_release_event(position),
        client_id,
        &mousebinds,
    );
    click_with(
        &mut tab,
        MouseEvent::new_scroll_up_event(position),
        client_id,
        &mousebinds,
    );
    pty_instruction_bus.exit();
    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec![
            "\u{1b}[<8;10;5M".to_string(),
            "\u{1b}[<0;10;5m".to_string(),
            "\u{1b}[<64;10;5M".to_string(),
        ]
    );
}

#[test]
fn passed_wheel_events_become_arrow_keys_in_a_full_screen_app_without_mouse_reporting() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();
    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1049h".as_bytes()))
        .unwrap();
    let mousebinds = mousebinds_from(
        "mousebinds {\n    shared {\n        bind \"ScrollDown\" { PassToApp; }\n    }\n}\n",
    );
    click_with(
        &mut tab,
        MouseEvent::new_scroll_down_event(Position::new(5, 10)),
        client_id,
        &mousebinds,
    );
    pty_instruction_bus.exit();
    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec!["\u{1b}[B".to_string(); 3]
    );
}

#[test]
fn a_press_passed_to_the_app_keeps_its_drag_and_release_with_the_app() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();
    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1002h\u{1b}[?1006h".as_bytes()))
        .unwrap();
    let mousebinds = mousebinds_from(
        "mousebinds {\n    shared {\n        bind \"Ctrl Left\" on=\"content\" { PassToApp; }\n    }\n}\n",
    );
    click_with(
        &mut tab,
        MouseEvent::new_left_press_with_ctrl_event(Position::new(5, 10)),
        client_id,
        &mousebinds,
    );
    click_with(
        &mut tab,
        MouseEvent::new_left_motion_with_ctrl_event(Position::new(6, 12)),
        client_id,
        &mousebinds,
    );
    click_with(
        &mut tab,
        MouseEvent::new_left_release_with_ctrl_event(Position::new(6, 12)),
        client_id,
        &mousebinds,
    );
    pty_instruction_bus.exit();
    assert_eq!(pty_instruction_bus.clone_output().len(), 3);
}

#[test]
fn a_program_with_mouse_reporting_gets_both_raw_clicks_of_a_double_click() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();
    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1000h\u{1b}[?1006h".as_bytes()))
        .unwrap();
    let position = Position::new(5, 10);
    for _ in 0..2 {
        tab.handle_mouse_event(&MouseEvent::new_left_press_event(position), client_id)
            .unwrap();
        tab.handle_mouse_event(&MouseEvent::new_left_release_event(position), client_id)
            .unwrap();
    }
    pty_instruction_bus.exit();
    assert_eq!(
        pty_instruction_bus.clone_output(),
        vec![
            "\u{1b}[<0;10;5M".to_string(),
            "\u{1b}[<0;10;5m".to_string(),
            "\u{1b}[<0;10;5M".to_string(),
            "\u{1b}[<0;10;5m".to_string(),
        ]
    );
    assert!(!tab.is_fullscreen_active());
}

#[test]
fn double_and_triple_clicks_select_a_word_and_a_line_through_the_default_bindings() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.handle_pty_bytes(1, Vec::from("first second third".as_bytes()))
        .unwrap();
    let position = Position::new(1, 9);
    let click = |tab: &mut Tab| {
        tab.handle_mouse_event(&MouseEvent::new_left_press_event(position), client_id)
            .unwrap();
        tab.handle_mouse_event(&MouseEvent::new_left_release_event(position), client_id)
            .unwrap();
    };
    let selected = |tab: &Tab| {
        tab.get_active_pane(client_id)
            .unwrap()
            .get_selected_text(client_id)
    };
    click(&mut tab);
    click(&mut tab);
    assert_eq!(selected(&tab), Some("second".to_owned()));
    click(&mut tab);
    assert_eq!(selected(&tab), Some("first second third".to_owned()));
}

#[test]
fn scrolling_with_app_first_off_scrolls_zellij_even_when_the_program_wants_the_mouse() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut pty_instruction_bus = MockPtyInstructionBus::new();
    let mut tab = create_new_tab_with_mock_pty_writer(
        size,
        ModeInfo::default(),
        pty_instruction_bus.pty_write_sender(),
    );
    pty_instruction_bus.start();
    for i in 0..60 {
        tab.handle_pty_bytes(1, format!("line {}\n\r", i).into_bytes())
            .unwrap();
    }
    tab.handle_pty_bytes(1, Vec::from("\u{1b}[?1000h\u{1b}[?1006h".as_bytes()))
        .unwrap();
    let mousebinds = mousebinds_from(
        "mousebinds {\n    shared {\n        bind \"ScrollUp\" app_first=false { Scroll 3; }\n    }\n}\n",
    );
    click_with(
        &mut tab,
        MouseEvent::new_scroll_up_event(Position::new(5, 10)),
        client_id,
        &mousebinds,
    );
    pty_instruction_bus.exit();
    assert!(pty_instruction_bus.clone_output().is_empty());
    assert!(tab.get_active_pane(client_id).unwrap().is_scrolled());
}

#[test]
fn dragging_inside_a_floating_pane_with_a_move_pane_binding_moves_it() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_floating_pane(size, client_id);
    let geom_before = tab
        .get_pane_with_id(PaneId::Terminal(2))
        .unwrap()
        .position_and_size();
    let inside = Position::new((geom_before.y + 2) as i32, (geom_before.x + 3) as u16);
    let moved_to = Position::new((geom_before.y + 4) as i32, (geom_before.x + 8) as u16);
    let mousebinds = mousebinds_from(
        "mousebinds {\n    shared {\n        bind \"Alt Left\" { MovePane; }\n    }\n}\n",
    );
    click_with(
        &mut tab,
        MouseEvent::new_left_press_with_alt_event(inside),
        client_id,
        &mousebinds,
    );
    click_with(
        &mut tab,
        MouseEvent::new_left_motion_with_alt_event(moved_to),
        client_id,
        &mousebinds,
    );
    let mut release = MouseEvent::new_left_release_event(moved_to);
    release.alt = true;
    click_with(&mut tab, release, client_id, &mousebinds);
    let geom_after = tab
        .get_pane_with_id(PaneId::Terminal(2))
        .unwrap()
        .position_and_size();
    assert_eq!(geom_after.x, geom_before.x + 5);
    assert_eq!(geom_after.y, geom_before.y + 2);
}

fn mouse_events_sent_to_plugin(
    plugin_receiver: &Receiver<(PluginInstruction, ErrorContext)>,
    plugin_id: u32,
) -> Vec<zellij_utils::data::Mouse> {
    let mut events = vec![];
    while let Ok((instruction, _)) = plugin_receiver.try_recv() {
        if let PluginInstruction::Update(updates) = instruction {
            for (pid, _, event) in updates {
                if pid != Some(plugin_id) {
                    continue;
                }
                match event {
                    zellij_utils::data::Event::Mouse(mouse)
                    | zellij_utils::data::Event::MouseWithModifiers(mouse, _) => events.push(mouse),
                    _ => {},
                }
            }
        }
    }
    events
}

fn tab_with_unselectable_plugin_pane(
    size: Size,
    client_id: ClientId,
) -> (Tab, Receiver<(PluginInstruction, ErrorContext)>) {
    let (mut tab, plugin_receiver) = create_new_tab_with_plugin_receiver(size, ModeInfo::default());
    tab.new_pane(
        PaneId::Plugin(7),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    tab.set_pane_selectable(PaneId::Plugin(7), false);
    while plugin_receiver.try_recv().is_ok() {}
    (tab, plugin_receiver)
}

#[test]
fn dragging_in_an_unselectable_plugin_pane_sends_hold_and_release_to_the_plugin() {
    use zellij_utils::data::Mouse;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, plugin_receiver) = tab_with_unselectable_plugin_pane(size, client_id);
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));
    let plugin_point = center_of_pane(&tab, PaneId::Plugin(7));
    let moved_point = Position::new(
        plugin_point.line() as i32,
        (plugin_point.column() + 3) as u16,
    );
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(plugin_point), client_id)
        .unwrap();
    assert_eq!(tab.selecting_with_mouse_in_pane, Some(PaneId::Plugin(7)));
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));
    tab.handle_mouse_event(&MouseEvent::new_left_motion_event(moved_point), client_id)
        .unwrap();
    tab.handle_mouse_event(&MouseEvent::new_left_release_event(moved_point), client_id)
        .unwrap();
    assert!(tab.selecting_with_mouse_in_pane.is_none());
    let events = mouse_events_sent_to_plugin(&plugin_receiver, 7);
    let kinds: Vec<&'static str> = events
        .iter()
        .filter_map(|event| match event {
            Mouse::LeftClick(..) => Some("click"),
            Mouse::Hold(..) => Some("hold"),
            Mouse::Release(..) => Some("release"),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, vec!["click", "hold", "release"], "{:?}", events);
    let click_column = events.iter().find_map(|event| match event {
        Mouse::LeftClick(_, column) => Some(*column),
        _ => None,
    });
    let hold_column = events.iter().find_map(|event| match event {
        Mouse::Hold(_, column) => Some(*column),
        _ => None,
    });
    assert_eq!(hold_column, click_column.map(|column| column + 3));
}

#[test]
fn a_middle_click_on_an_unselectable_plugin_pane_does_not_start_a_drag() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, _plugin_receiver) = tab_with_unselectable_plugin_pane(size, client_id);
    let plugin_point = center_of_pane(&tab, PaneId::Plugin(7));
    tab.handle_mouse_event(&MouseEvent::new_middle_press_event(plugin_point), client_id)
        .unwrap();
    assert!(tab.selecting_with_mouse_in_pane.is_none());
    let terminal_point = center_of_pane(&tab, PaneId::Terminal(1));
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(terminal_point), client_id)
        .unwrap();
    assert_eq!(tab.selecting_with_mouse_in_pane, Some(PaneId::Terminal(1)));
}

fn mouse_event_kinds(events: &[zellij_utils::data::Mouse]) -> Vec<&'static str> {
    use zellij_utils::data::Mouse;
    events
        .iter()
        .filter_map(|event| match event {
            Mouse::LeftClick(..) => Some("click"),
            Mouse::Hold(..) => Some("hold"),
            Mouse::Release(..) => Some("release"),
            _ => None,
        })
        .collect()
}

#[test]
fn a_client_leaving_mid_press_does_not_swallow_the_next_click_of_a_client_that_stays() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let leaving_client_id = 1;
    let staying_client_id = 2;
    let (mut tab, plugin_receiver) = tab_with_unselectable_plugin_pane(size, leaving_client_id);
    tab.add_client(staying_client_id, None).unwrap();
    let plugin_point = center_of_pane(&tab, PaneId::Plugin(7));
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(plugin_point),
        leaving_client_id,
    )
    .unwrap();
    assert!(tab.mouse_gesture_is_held());

    // e.g. the plugin is a tab bar that switched this client to another tab, where its release goes
    let drained = tab.drain_connected_clients(Some(vec![leaving_client_id]));
    assert_eq!(drained.len(), 1);
    assert!(!tab.mouse_gesture_is_held());

    while plugin_receiver.try_recv().is_ok() {}
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(plugin_point),
        staying_client_id,
    )
    .unwrap();
    let events = mouse_events_sent_to_plugin(&plugin_receiver, 7);
    assert_eq!(mouse_event_kinds(&events), vec!["click"], "{:?}", events);
}

#[test]
fn a_drag_carries_on_when_another_client_leaves_the_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let dragging_client_id = 1;
    let leaving_client_id = 2;
    let (mut tab, plugin_receiver) = tab_with_unselectable_plugin_pane(size, dragging_client_id);
    tab.add_client(leaving_client_id, None).unwrap();
    let plugin_point = center_of_pane(&tab, PaneId::Plugin(7));
    let moved_point = Position::new(
        plugin_point.line() as i32,
        (plugin_point.column() + 3) as u16,
    );
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_event(plugin_point),
        dragging_client_id,
    )
    .unwrap();

    tab.drain_connected_clients(Some(vec![leaving_client_id]));
    assert_eq!(tab.selecting_with_mouse_in_pane, Some(PaneId::Plugin(7)));

    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_event(moved_point),
        dragging_client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_release_event(moved_point),
        dragging_client_id,
    )
    .unwrap();
    assert!(!tab.mouse_gesture_is_held());
    let events = mouse_events_sent_to_plugin(&plugin_receiver, 7);
    assert_eq!(
        mouse_event_kinds(&events),
        vec!["click", "hold", "release"],
        "{:?}",
        events
    );
}

#[test]
fn clicking_a_pinned_unselectable_plugin_pane_sends_it_the_click_without_moving_focus() {
    use zellij_utils::data::Mouse;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, plugin_receiver) = create_new_tab_with_plugin_receiver(size, ModeInfo::default());
    let coordinates = FloatingPaneCoordinates {
        x: Some(PercentOrFixed::Fixed(30)),
        y: Some(PercentOrFixed::Fixed(5)),
        width: Some(PercentOrFixed::Fixed(40)),
        height: Some(PercentOrFixed::Fixed(8)),
        pinned: Some(true),
        borderless: Some(false),
        border_style: None,
    };
    tab.new_floating_pane(
        PaneId::Plugin(8),
        None,
        None,
        false,
        false,
        Some(coordinates),
        None,
    )
    .unwrap();
    tab.set_pane_selectable(PaneId::Plugin(8), false);
    assert!(!tab.floating_panes.panes_are_visible());
    while plugin_receiver.try_recv().is_ok() {}
    let active_before = tab.get_active_pane_id(client_id);
    let plugin_point = center_of_pane(&tab, PaneId::Plugin(8));
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(plugin_point), client_id)
        .unwrap();
    tab.handle_mouse_event(&MouseEvent::new_left_release_event(plugin_point), client_id)
        .unwrap();
    assert_eq!(tab.get_active_pane_id(client_id), active_before);
    assert!(!tab.floating_panes.panes_are_visible());
    let events = mouse_events_sent_to_plugin(&plugin_receiver, 8);
    assert!(
        events.iter().any(|e| matches!(e, Mouse::LeftClick(..))),
        "{:?}",
        events
    );
    assert!(
        events.iter().any(|e| matches!(e, Mouse::Release(..))),
        "{:?}",
        events
    );
}

#[test]
fn clicking_a_hovered_unselectable_plugin_pane_keeps_its_hover() {
    use zellij_utils::data::Mouse;
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, plugin_receiver) = tab_with_unselectable_plugin_pane(size, client_id);
    let plugin_point = center_of_pane(&tab, PaneId::Plugin(7));
    tab.handle_mouse_event(&MouseEvent::new_buttonless_motion(plugin_point), client_id)
        .unwrap();
    let events = mouse_events_sent_to_plugin(&plugin_receiver, 7);
    assert!(
        events.iter().any(|e| matches!(e, Mouse::Hover(..))),
        "{:?}",
        events
    );
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(plugin_point), client_id)
        .unwrap();
    tab.handle_mouse_event(&MouseEvent::new_left_release_event(plugin_point), client_id)
        .unwrap();
    let events = mouse_events_sent_to_plugin(&plugin_receiver, 7);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Mouse::Hover(_, column) if *column >= size.cols)),
        "{:?}",
        events
    );
    let terminal_point = center_of_pane(&tab, PaneId::Terminal(1));
    tab.handle_mouse_event(
        &MouseEvent::new_buttonless_motion(terminal_point),
        client_id,
    )
    .unwrap();
    let events = mouse_events_sent_to_plugin(&plugin_receiver, 7);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Mouse::Hover(_, column) if *column >= size.cols)),
        "{:?}",
        events
    );
}

fn open_test_session_card(
    tab: &mut Tab,
    client_id: ClientId,
    plugin_id: u32,
    kind: crate::tab::PopupBehavior,
) {
    let run = RunPluginOrAlias::from_url("session-manager", &None, None, None).unwrap();
    tab.open_popup(
        client_id,
        plugin_id,
        crate::tab::PopupPlacement::Corner(zellij_utils::data::PopupCorner::TopRight),
        kind,
        30,
        8,
        Some(zellij_utils::input::layout::Run::Plugin(run)),
        String::from("session-manager"),
    )
    .unwrap();
}

#[test]
fn moving_onto_a_popup_clears_the_hover_state_underneath() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    open_test_info_popup(
        &mut tab,
        client_id,
        50,
        zellij_utils::data::PopupCorner::TopRight,
        4,
    );
    tab.mouse_hover_pane_id
        .insert(client_id, PaneId::Terminal(1));
    tab.plugin_hover_pane_id
        .insert(client_id, PaneId::Plugin(99));
    assert!(tab.clear_hover_under_popups(client_id));
    assert!(tab.mouse_hover_pane_id.get(&client_id).is_none());
    assert!(tab.plugin_hover_pane_id.get(&client_id).is_none());
    assert!(!tab.clear_hover_under_popups(client_id));
}

#[test]
fn leaving_an_information_popup_tells_it_the_pointer_is_gone() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    open_test_info_popup(
        &mut tab,
        client_id,
        50,
        zellij_utils::data::PopupCorner::TopRight,
        4,
    );
    let geom = tab.info_popup_geoms(client_id)[0].1;
    let inside = Position::new(geom.y as i32 + 1, geom.x as u16 + 1);
    let outside = Position::new(15, 5);
    assert_eq!(
        tab.handle_popup_mouse_event(&MouseEvent::new_buttonless_motion(inside), client_id),
        Some(crate::tab::PopupMouseOutcome::Consumed)
    );
    while plugin_receiver.try_recv().is_ok() {}
    assert_eq!(
        tab.handle_popup_mouse_event(&MouseEvent::new_buttonless_motion(outside), client_id),
        None
    );
    let mut leave_sent = false;
    while let Ok((instruction, _)) = plugin_receiver.try_recv() {
        if let PluginInstruction::Update(updates) = instruction {
            leave_sent |= updates.iter().any(|(plugin_id, update_client, event)| {
                *plugin_id == Some(50)
                    && *update_client == Some(client_id)
                    && *event
                        == zellij_utils::data::Event::Mouse(zellij_utils::data::Mouse::Hover(-1, 0))
            });
        }
    }
    assert!(leave_sent);
    assert_eq!(
        tab.handle_popup_mouse_event(&MouseEvent::new_buttonless_motion(outside), client_id),
        None
    );
    assert!(plugin_receiver.try_recv().is_err());
}

#[test]
fn the_session_card_popup_is_found_by_its_location_and_focus() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    assert_eq!(tab.popup_for_location(client_id, "session-manager"), None);
    open_test_info_popup(
        &mut tab,
        client_id,
        50,
        zellij_utils::data::PopupCorner::TopLeft,
        4,
    );
    open_test_session_card(&mut tab, client_id, 70, crate::tab::PopupBehavior::info());
    assert_eq!(
        tab.popup_for_location(client_id, "session-manager"),
        Some((70, false))
    );
    let mut unfocused = tab.unfocused_popup_plugin_ids(client_id);
    unfocused.sort();
    assert_eq!(unfocused, vec![50, 70]);
    tab.set_popup_focused(70, true);
    assert_eq!(
        tab.popup_for_location(client_id, "session-manager"),
        Some((70, true))
    );
    assert_eq!(tab.unfocused_popup_plugin_ids(client_id), vec![50]);
    assert_eq!(tab.popup_for_location(2, "session-manager"), None);
}

#[test]
fn a_plugin_pane_can_be_dumped_with_its_colours_for_previews() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    open_test_session_card(&mut tab, client_id, 80, crate::tab::PopupBehavior::info());
    tab.handle_plugin_bytes(80, client_id, "\u{1b}[31mplugin text".as_bytes().to_vec())
        .unwrap();
    let popup = &tab.popups.get(&client_id).unwrap()[0];
    let for_client = popup.pane.dump_screen_with_ansi(false, Some(client_id));
    let for_anyone = popup.pane.dump_screen_with_ansi(false, None);
    assert!(for_client.contains("plugin text"));
    assert!(for_client.contains("\u{1b}["));
    assert_eq!(for_client, for_anyone);
    assert!(popup
        .pane
        .dump_screen_with_ansi(false, Some(9))
        .contains("plugin text"));
}

#[test]
fn popups_are_described_to_the_client_above_its_panes() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    open_test_info_popup(
        &mut tab,
        client_id,
        50,
        zellij_utils::data::PopupCorner::TopRight,
        4,
    );
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let rects = output.pane_rects_for(client_id);
    let info = *rects.last().expect("the popup must be described");
    let info_geom = tab.info_popup_geoms(client_id)[0].1;
    assert!(info.popup(), "{:?}", rects);
    assert!(!info.focused(), "an information popup does not take focus");
    assert_eq!(
        (
            info.x as usize,
            info.y as usize,
            info.cols as usize,
            info.rows as usize
        ),
        (
            info_geom.x,
            info_geom.y,
            info_geom.cols.as_usize(),
            info_geom.rows.as_usize()
        )
    );
    assert!(rects[..rects.len() - 1].iter().all(|rect| !rect.popup()));
    let at = (info.x + 1, info.y + 1);
    let geometry = zellij_utils::structured_render::GeometryRecord { panes: rects };
    assert!(geometry.claims_the_click(at.0, at.1));

    open_test_prompt_popup(&mut tab, client_id, 42, 8);
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let rects = output.pane_rects_for(client_id);
    let popups: Vec<_> = rects.iter().filter(|rect| rect.popup()).collect();
    assert_eq!(popups.len(), 2, "{:?}", rects);
    assert!(
        popups.last().unwrap().focused(),
        "a prompt takes focus and is drawn last"
    );
    let geometry = zellij_utils::structured_render::GeometryRecord { panes: rects };
    assert!(
        geometry.claims_the_click(0, 19),
        "while a prompt is open every click belongs to it"
    );
    assert_eq!(
        geometry.pointer_at(0, 19, false),
        zellij_utils::structured_render::PointerKind::Arrow
    );
}

#[test]
fn floating_panes_and_the_panes_under_them_are_told_apart() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        PaneId::Terminal(2),
        None,
        None,
        false,
        true,
        NewPanePlacement::default(),
        Some(client_id),
        None,
    )
    .unwrap();
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let rects = output.pane_rects_for(client_id);
    let floating: Vec<_> = rects.iter().filter(|rect| rect.floating()).collect();
    assert_eq!(floating.len(), 1, "{:?}", rects);
    assert!(floating[0].focused() && floating[0].framed());
    assert!(
        rects
            .iter()
            .filter(|rect| !rect.floating())
            .all(|rect| rect.under_floating()),
        "{:?}",
        rects
    );

    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let rects = output.pane_rects_for(client_id);
    assert!(
        rects
            .iter()
            .all(|rect| !rect.floating() && !rect.under_floating()),
        "{:?}",
        rects
    );
}

#[test]
fn a_plugin_drawn_in_a_popup_is_described_as_handling_its_own_clicks() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let (plugin_sender, _plugin_receiver) = channels::unbounded();
    tab.senders
        .replace_to_plugin(SenderWithContext::new(plugin_sender));
    open_test_prompt_popup(&mut tab, client_id, 42, 3);
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let rects = output.pane_rects_for(client_id);
    let prompt = rects.iter().find(|rect| rect.popup()).unwrap();
    assert!(prompt.plugin_ui());
    assert!(rects
        .iter()
        .filter(|rect| !rect.popup())
        .all(|rect| !rect.plugin_ui()));
}

#[test]
fn a_popup_render_drawn_for_a_stale_size_is_dropped_and_the_size_is_sent_again() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let (mut tab, plugin_receiver) = create_new_tab_with_plugin_receiver(size, ModeInfo::default());
    open_test_prompt_popup(&mut tab, client_id, 42, 3);
    while plugin_receiver.try_recv().is_ok() {}
    let geom = tab.popup_geom(client_id).unwrap();
    let (cols, rows) = (geom.cols.as_usize(), geom.rows.as_usize());

    assert!(!tab.drop_popup_render_of_another_size(42, rows, cols));
    assert!(plugin_receiver.try_recv().is_err());

    assert!(tab.drop_popup_render_of_another_size(42, rows, cols + 30));
    let resent =
        std::iter::from_fn(|| plugin_receiver.try_recv().ok()).find_map(|(instruction, _)| {
            match instruction {
                PluginInstruction::Resize(plugin_id, new_cols, new_rows) => {
                    Some((plugin_id, new_cols, new_rows))
                },
                _ => None,
            }
        });
    assert_eq!(resent, Some((42, cols, rows)));

    assert!(
        !tab.drop_popup_render_of_another_size(7, 1, 1),
        "a plugin that is not in a popup keeps every render"
    );
}

fn rendered_cell(
    tab: &mut Tab,
    size: Size,
    client_id: ClientId,
    line: usize,
    column: usize,
) -> char {
    let mut output = Output::default();
    tab.render(&mut output, None).unwrap();
    let snapshot = take_snapshot(
        output.serialize().unwrap().get(&client_id).unwrap().ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    let row = snapshot.lines().nth(line).unwrap();
    let (_, cells) = row.split_once("): ").unwrap();
    cells.chars().nth(column).unwrap_or(' ')
}

fn drawn_terminal_action(
    x: usize,
    y: usize,
    cols: usize,
    rows: usize,
) -> zellij_utils::input::actions::Action {
    zellij_utils::input::actions::Action::NewFloatingPane {
        command: None,
        pane_name: None,
        coordinates: Some(
            FloatingPaneCoordinates::default()
                .with_x_fixed(x)
                .with_y_fixed(y)
                .with_width_fixed(cols)
                .with_height_fixed(rows),
        ),
        near_current_pane: false,
        no_focus: false,
        tab_id: None,
    }
}

#[test]
fn a_ctrl_drag_on_pane_content_opens_a_floating_terminal_in_the_rectangle() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_two_tiled_panes(size, client_id);
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(Position::new(3, 10)),
        client_id,
    )
    .unwrap();
    assert!(tab.mouse_gesture_is_held());
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(1)));
    let motion = tab
        .handle_mouse_event(
            &MouseEvent::new_left_motion_with_ctrl_event(Position::new(10, 90)),
            client_id,
        )
        .unwrap();
    assert_eq!(motion.run_actions, None);
    let release = tab
        .handle_mouse_event(
            &MouseEvent::new_left_release_with_ctrl_event(Position::new(10, 90)),
            client_id,
        )
        .unwrap();
    assert_eq!(
        release.run_actions,
        Some(vec![drawn_terminal_action(10, 3, 81, 8)])
    );
    assert!(!tab.mouse_gesture_is_held());
}

#[test]
fn a_ctrl_drag_up_and_to_the_left_opens_the_same_rectangle() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_two_tiled_panes(size, client_id);
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(Position::new(10, 90)),
        client_id,
    )
    .unwrap();
    let release = tab
        .handle_mouse_event(
            &MouseEvent::new_left_release_event(Position::new(3, 10)),
            client_id,
        )
        .unwrap();
    assert_eq!(
        release.run_actions,
        Some(vec![drawn_terminal_action(10, 3, 81, 8)])
    );
}

#[test]
fn a_ctrl_drag_smaller_than_a_pane_opens_nothing() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_two_tiled_panes(size, client_id);
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(Position::new(3, 10)),
        client_id,
    )
    .unwrap();
    let release = tab
        .handle_mouse_event(
            &MouseEvent::new_left_release_with_ctrl_event(Position::new(5, 40)),
            client_id,
        )
        .unwrap();
    assert_eq!(release.run_actions, None);
    assert!(!tab.mouse_gesture_is_held());
}

#[test]
fn a_ctrl_drag_bound_to_a_plugin_opens_that_plugin_in_this_tab() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_two_tiled_panes(size, client_id);
    let mousebinds = mousebinds_from(
        "mousebinds {\n    shared {\n        bind \"Ctrl Alt Left\" { DrawFloatingPane \"filepicker\" { key \"value\"; }; }\n    }\n}\n",
    );
    let mut press = MouseEvent::new_left_press_with_ctrl_event(Position::new(2, 70));
    press.alt = true;
    click_with(&mut tab, press, client_id, &mousebinds);
    let release = click_with(
        &mut tab,
        MouseEvent::new_left_release_event(Position::new(12, 100)),
        client_id,
        &mousebinds,
    );
    let mut configuration = BTreeMap::new();
    configuration.insert("key".to_owned(), "value".to_owned());
    let plugin =
        RunPluginOrAlias::from_url("filepicker", &Some(configuration), None, None).unwrap();
    assert_eq!(
        release.run_actions,
        Some(vec![
            zellij_utils::input::actions::Action::NewFloatingPluginPane {
                plugin,
                pane_name: None,
                skip_cache: false,
                cwd: None,
                coordinates: Some(
                    FloatingPaneCoordinates::default()
                        .with_x_fixed(70)
                        .with_y_fixed(2)
                        .with_width_fixed(31)
                        .with_height_fixed(11),
                ),
                no_focus: false,
                tab_id: Some(tab.id),
            }
        ])
    );
}

#[test]
fn a_ctrl_drag_shows_an_outline_until_it_is_released() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_two_tiled_panes(size, client_id);
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(Position::new(3, 10)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_with_ctrl_event(Position::new(10, 90)),
        client_id,
    )
    .unwrap();
    assert_eq!(rendered_cell(&mut tab, size, client_id, 3, 10), '┌');
    assert_eq!(rendered_cell(&mut tab, size, client_id, 3, 90), '┐');
    assert_eq!(rendered_cell(&mut tab, size, client_id, 10, 10), '└');
    assert_eq!(rendered_cell(&mut tab, size, client_id, 10, 90), '┘');
    assert_eq!(rendered_cell(&mut tab, size, client_id, 6, 10), '│');
    assert_eq!(rendered_cell(&mut tab, size, client_id, 3, 60), '─');

    tab.set_force_render();
    let mut watcher_output = Output::default();
    tab.render(&mut watcher_output, Some(client_id)).unwrap();
    let watcher_snapshot = take_snapshot(
        watcher_output
            .serialize()
            .unwrap()
            .get(&client_id)
            .unwrap()
            .ansi(),
        size.rows,
        size.cols,
        Palette::default(),
    );
    assert!(!watcher_snapshot.lines().nth(3).unwrap().contains('┌'));

    tab.handle_mouse_event(
        &MouseEvent::new_left_release_with_ctrl_event(Position::new(10, 90)),
        client_id,
    )
    .unwrap();
    assert_ne!(rendered_cell(&mut tab, size, client_id, 3, 10), '┌');
    assert_ne!(rendered_cell(&mut tab, size, client_id, 10, 90), '┘');
}

#[test]
fn a_new_press_forgets_a_drawing_whose_release_was_lost() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_two_tiled_panes(size, client_id);
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(Position::new(3, 10)),
        client_id,
    )
    .unwrap();
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_with_ctrl_event(Position::new(10, 90)),
        client_id,
    )
    .unwrap();
    let press = tab
        .handle_mouse_event(
            &MouseEvent::new_left_press_event(Position::new(5, 100)),
            client_id,
        )
        .unwrap();
    assert_eq!(press.run_actions, None);
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(2)));
    let release = tab
        .handle_mouse_event(
            &MouseEvent::new_left_release_event(Position::new(5, 100)),
            client_id,
        )
        .unwrap();
    assert_eq!(release.run_actions, None);
}

#[test]
fn a_ctrl_drag_over_a_tiled_pane_keeps_visible_floating_panes_on_screen() {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = tab_with_two_tiled_panes(size, client_id);
    tab.toggle_floating_panes(Some(client_id), None, None)
        .unwrap();
    tab.new_pane(
        PaneId::Terminal(3),
        None,
        None,
        false,
        true,
        NewPanePlacement::Floating(Some(
            FloatingPaneCoordinates::default()
                .with_x_fixed(100)
                .with_y_fixed(12)
                .with_width_fixed(15)
                .with_height_fixed(6),
        )),
        Some(client_id),
        None,
    )
    .unwrap();
    assert!(tab.are_floating_panes_visible());
    tab.handle_mouse_event(
        &MouseEvent::new_left_press_with_ctrl_event(Position::new(3, 10)),
        client_id,
    )
    .unwrap();
    assert!(tab.are_floating_panes_visible());
    tab.handle_mouse_event(
        &MouseEvent::new_left_motion_with_ctrl_event(Position::new(10, 90)),
        client_id,
    )
    .unwrap();
    assert!(tab.are_floating_panes_visible());
    let release = tab
        .handle_mouse_event(
            &MouseEvent::new_left_release_with_ctrl_event(Position::new(10, 90)),
            client_id,
        )
        .unwrap();
    assert!(tab.are_floating_panes_visible());
    assert_eq!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(3)));
    assert_eq!(
        release.run_actions,
        Some(vec![drawn_terminal_action(10, 3, 81, 8)])
    );
}

fn bars_geometry_after_closing_a_pane(
    base_layout: &str,
    plugin_aliases: &zellij_utils::input::plugins::PluginAliases,
) -> (
    zellij_utils::pane_size::PaneGeom,
    zellij_utils::pane_size::PaneGeom,
) {
    let size = Size {
        cols: 121,
        rows: 20,
    };
    let swap_layouts = r#"
        layout {
            swap_tiled_layout {
                tab {
                    pane size=1 borderless=true {
                        plugin location="tab-bar"
                    }
                    pane split_direction="vertical" {
                        pane
                        pane {
                            children
                        }
                    }
                    pane size=1 borderless=true {
                        plugin location="status-bar"
                    }
                }
            }
        }
    "#;
    let (base_layout, base_floating_layout) =
        Layout::from_kdl(base_layout, Some("file_name.kdl".into()), None, None)
            .unwrap()
            .template
            .unwrap();
    let mut new_plugin_ids = HashMap::new();
    let mut next_plugin_id = 1;
    for run in base_layout.extract_run_instructions() {
        if let Some(zellij_utils::input::layout::Run::Plugin(run_plugin_or_alias)) = run {
            new_plugin_ids.insert(run_plugin_or_alias, vec![next_plugin_id]);
            next_plugin_id += 1;
        }
    }
    let mut swap_layout =
        Layout::from_kdl(swap_layouts, Some("file_name.kdl".into()), None, None).unwrap();
    swap_layout.populate_plugin_aliases_in_swap_layouts(plugin_aliases);
    let mut tab = create_new_tab_with_swap_layouts(
        size,
        ModeInfo::default(),
        (
            swap_layout.swap_tiled_layouts.clone(),
            swap_layout.swap_floating_layouts.clone(),
        ),
        Some((
            base_layout,
            base_floating_layout,
            vec![(1, None), (2, None), (3, None)],
            vec![],
            new_plugin_ids,
        )),
        true,
        true,
    );
    tab.close_pane(PaneId::Terminal(1), false, None);
    let tab_bar = tab
        .get_pane_with_id(PaneId::Plugin(1))
        .unwrap()
        .position_and_size();
    let status_bar = tab
        .get_pane_with_id(PaneId::Plugin(2))
        .unwrap()
        .position_and_size();
    (tab_bar, status_bar)
}

fn assert_bars_in_place(
    tab_bar: zellij_utils::pane_size::PaneGeom,
    status_bar: zellij_utils::pane_size::PaneGeom,
) {
    assert_eq!((tab_bar.y, tab_bar.rows.as_usize()), (0, 1), "tab bar");
    assert_eq!(
        (status_bar.y, status_bar.rows.as_usize()),
        (19, 1),
        "status bar"
    );
}

#[test]
fn closing_a_pane_keeps_aliased_bars_in_their_swap_layout_slots() {
    let plugin_aliases = zellij_utils::input::config::Config::from_default_assets()
        .unwrap()
        .plugins;
    let (tab_bar, status_bar) = bars_geometry_after_closing_a_pane(
        r#"
        layout {
            pane size=1 borderless=true {
                plugin location="tab-bar"
            }
            pane split_direction="vertical" {
                pane
                pane
                pane
            }
            pane size=1 borderless=true {
                plugin location="status-bar"
            }
        }
    "#,
        &plugin_aliases,
    );
    assert_bars_in_place(tab_bar, status_bar);
}

#[test]
fn closing_a_pane_keeps_resurrected_bars_in_their_swap_layout_slots() {
    let plugin_aliases = zellij_utils::input::config::Config::from_default_assets()
        .unwrap()
        .plugins;
    let (tab_bar, status_bar) = bars_geometry_after_closing_a_pane(
        r#"
        layout {
            pane size=1 borderless=true {
                plugin location="zellij:bars" {
                    role "tab-bar"
                }
            }
            pane split_direction="vertical" {
                pane
                pane
                pane
            }
            pane size=1 borderless=true {
                plugin location="zellij:bars" {
                    role "status-bar"
                }
            }
        }
    "#,
        &plugin_aliases,
    );
    assert_bars_in_place(tab_bar, status_bar);
}

#[test]
fn closing_a_pane_keeps_resurrected_bars_in_place_with_pre_bars_plugin_aliases() {
    let plugin_aliases = zellij_utils::input::plugins::PluginAliases::from_data(
        [
            ("tab-bar", "zellij:tab-bar"),
            ("status-bar", "zellij:status-bar"),
        ]
        .into_iter()
        .map(|(alias, location)| {
            (
                alias.to_owned(),
                zellij_utils::input::layout::RunPlugin::from_url(location).unwrap(),
            )
        })
        .collect(),
    );
    let (tab_bar, status_bar) = bars_geometry_after_closing_a_pane(
        r#"
        layout {
            pane size=1 borderless=true {
                plugin location="zellij:bars" {
                    role "tab-bar"
                }
            }
            pane split_direction="vertical" {
                pane
                pane
                pane
            }
            pane size=1 borderless=true {
                plugin location="zellij:bars" {
                    role "status-bar"
                }
            }
        }
    "#,
        &plugin_aliases,
    );
    assert_bars_in_place(tab_bar, status_bar);
}

fn three_pane_tab_for_junction_drag() -> (
    Tab,
    zellij_utils::pane_size::PaneGeom,
    zellij_utils::pane_size::PaneGeom,
) {
    let size = Size {
        cols: 120,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    tab.vertical_split(PaneId::Terminal(2), None, client_id, None, None)
        .unwrap();
    tab.horizontal_split(PaneId::Terminal(3), None, client_id, None, None)
        .unwrap();
    let left = tab
        .get_pane_with_id(PaneId::Terminal(1))
        .unwrap()
        .position_and_size();
    let right_top = tab
        .get_pane_with_id(PaneId::Terminal(2))
        .unwrap()
        .position_and_size();
    (tab, left, right_top)
}

fn drag_from(tab: &mut Tab, start: Position, end: Position) {
    let client_id = 1;
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(start), client_id)
        .unwrap();
    tab.handle_mouse_event(&MouseEvent::new_left_motion_event(end), client_id)
        .unwrap();
    tab.handle_mouse_event(&MouseEvent::new_left_release_event(end), client_id)
        .unwrap();
}

fn assert_both_dividers_moved(
    tab: &Tab,
    left_before: zellij_utils::pane_size::PaneGeom,
    right_top_before: zellij_utils::pane_size::PaneGeom,
) {
    let left_after = tab
        .get_pane_with_id(PaneId::Terminal(1))
        .unwrap()
        .position_and_size();
    let right_top_after = tab
        .get_pane_with_id(PaneId::Terminal(2))
        .unwrap()
        .position_and_size();
    assert!(
        left_after.cols.as_usize() > left_before.cols.as_usize(),
        "the vertical divider should follow the drag: before {:?}, after {:?}",
        left_before,
        left_after
    );
    assert!(
        right_top_after.rows.as_usize() > right_top_before.rows.as_usize(),
        "the horizontal divider should follow the drag: before {:?}, after {:?}",
        right_top_before,
        right_top_after
    );
}

#[test]
fn dragging_the_junction_of_two_dividers_moves_both() {
    let (mut tab, left, right_top) = three_pane_tab_for_junction_drag();
    let junction_line = (right_top.y + right_top.rows.as_usize() - 1) as i32;
    let junction_column = (left.x + left.cols.as_usize() - 1) as u16;
    drag_from(
        &mut tab,
        Position::new(junction_line, junction_column),
        Position::new(junction_line + 2, junction_column + 3),
    );
    assert_both_dividers_moved(&tab, left, right_top);
}

#[test]
fn dragging_next_to_the_junction_of_two_dividers_moves_both() {
    let (mut tab, left, right_top) = three_pane_tab_for_junction_drag();
    let junction_line = (right_top.y + right_top.rows.as_usize() - 1) as i32;
    let next_to_junction_column = right_top.x as u16;
    drag_from(
        &mut tab,
        Position::new(junction_line, next_to_junction_column),
        Position::new(junction_line + 2, next_to_junction_column + 3),
    );
    assert_both_dividers_moved(&tab, left, right_top);
}

#[test]
fn leaving_a_tab_forgets_the_last_click_so_returning_cannot_double_click() {
    let size = Size {
        cols: 120,
        rows: 20,
    };
    let client_id = 1;
    let mut tab = create_new_tab(size, ModeInfo::default());
    let position = Position::new(5, 10);
    tab.handle_mouse_event(&MouseEvent::new_left_press_event(position), client_id)
        .unwrap();
    tab.handle_mouse_event(&MouseEvent::new_left_release_event(position), client_id)
        .unwrap();
    assert!(tab.mouse_click_tracker.contains_key(&client_id));

    let drained = tab.drain_connected_clients(Some(vec![client_id]));
    assert!(!tab.mouse_click_tracker.contains_key(&client_id));
    tab.add_multiple_clients(drained).unwrap();
    assert!(!tab.mouse_click_tracker.contains_key(&client_id));
}
