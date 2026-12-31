use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use zellij_client::os_input_output::{
    AsyncSignals, AsyncStdin, ClientOsApi, SignalEvent, SignalListenerHandle,
};
use zellij_utils::data::Palette;
use zellij_utils::errors::ErrorContext;
use zellij_utils::input::terminal::TerminalSettings;
use zellij_utils::ipc::{
    ClientToServerMsg, IpcReceiveError, IpcReceiverWithContext, IpcSenderWithContext,
    ServerToClientMsg,
};
use zellij_utils::pane_size::Size;
use zellij_utils::shared::default_palette;

use crate::client_screen::{ClientScreen, HostTerminal};

type ServerSpawner = Box<dyn FnOnce(PathBuf) + Send>;

fn server_message_name(msg: &ServerToClientMsg) -> String {
    if let ServerToClientMsg::SwitchSession { connect_to_session } = msg {
        return format!(
            "SwitchSession layout={:?} startup_card={:?}",
            connect_to_session
                .layout
                .as_ref()
                .map(|layout| layout.name().to_owned()),
            connect_to_session.startup_card().map(|c| c.as_str())
        );
    }
    match msg {
        ServerToClientMsg::Render { .. } => "Render",
        ServerToClientMsg::RenderFrame { .. } => "RenderFrame",
        ServerToClientMsg::UnblockInputThread => "UnblockInputThread",
        ServerToClientMsg::Exit { .. } => "Exit",
        ServerToClientMsg::Connected => "Connected",
        ServerToClientMsg::Log { .. } => "Log",
        ServerToClientMsg::LogError { .. } => "LogError",
        ServerToClientMsg::SwitchSession { .. } => "SwitchSession",
        ServerToClientMsg::UnblockCliPipeInput { .. } => "UnblockCliPipeInput",
        ServerToClientMsg::CliPipeOutput { .. } => "CliPipeOutput",
        ServerToClientMsg::QueryTerminalSize => "QueryTerminalSize",
        ServerToClientMsg::SetSoftKeyboard { .. } => "SetSoftKeyboard",
        ServerToClientMsg::RenamedSession { .. } => "RenamedSession",
        ServerToClientMsg::ConfigFileUpdated => "ConfigFileUpdated",
        ServerToClientMsg::TerminalSettingsChanged { .. } => "TerminalSettingsChanged",
        ServerToClientMsg::PaneRenderUpdate { .. } => "PaneRenderUpdate",
        ServerToClientMsg::SubscribedPaneClosed { .. } => "SubscribedPaneClosed",
        ServerToClientMsg::SessionEvent { .. } => "SessionEvent",
        ServerToClientMsg::ForwardQueryToHost { .. } => "ForwardQueryToHost",
        ServerToClientMsg::MobileState { .. } => "MobileState",
        ServerToClientMsg::HostProgramStatus { .. } => "HostProgramStatus",
        ServerToClientMsg::SessionAttention { .. } => "SessionAttention",
        ServerToClientMsg::SessionPreview { .. } => "SessionPreview",
        ServerToClientMsg::EmitNestedSessionFrame { .. } => "EmitNestedSessionFrame",
        ServerToClientMsg::HostTerminalThemeChanged { .. } => "HostTerminalThemeChanged",
        ServerToClientMsg::PaneMirror { .. } => "PaneMirror",
        ServerToClientMsg::PasteFromClipboard { .. } => "PasteFromClipboard",
    }
    .to_string()
}

pub struct FakeClientOsApi {
    client_screen: ClientScreen,
    size: Arc<Mutex<Size>>,
    stdin_rx: crossbeam::channel::Receiver<Vec<u8>>,
    signal_rx: crossbeam::channel::Receiver<SignalEvent>,
    send_instructions_to_server: Arc<Mutex<Option<IpcSenderWithContext<ClientToServerMsg>>>>,
    receive_instructions_from_server: Arc<Mutex<Option<IpcReceiverWithContext<ServerToClientMsg>>>>,
    session_name: Arc<Mutex<Option<String>>>,
    server_spawner: Arc<Mutex<Option<ServerSpawner>>>,
    env: Arc<Mutex<HashMap<String, String>>>,
    received_server_messages: Arc<Mutex<Vec<String>>>,
    received_terminal_settings: Arc<Mutex<Vec<TerminalSettings>>>,
    piped_stdin: Arc<Mutex<Option<crossbeam::channel::Receiver<Vec<u8>>>>>,
}

pub struct ChannelReader {
    receiver: crossbeam::channel::Receiver<Vec<u8>>,
    pending: Vec<u8>,
}

impl std::io::Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pending.is_empty() {
            match self.receiver.recv() {
                Ok(bytes) => self.pending = bytes,
                Err(_) => return Ok(0),
            }
        }
        let count = buf.len().min(self.pending.len());
        buf[..count].copy_from_slice(&self.pending[..count]);
        self.pending.drain(..count);
        Ok(count)
    }
}

impl Clone for FakeClientOsApi {
    fn clone(&self) -> Self {
        FakeClientOsApi {
            client_screen: self.client_screen.clone(),
            size: self.size.clone(),
            stdin_rx: self.stdin_rx.clone(),
            signal_rx: self.signal_rx.clone(),
            send_instructions_to_server: self.send_instructions_to_server.clone(),
            receive_instructions_from_server: self.receive_instructions_from_server.clone(),
            session_name: self.session_name.clone(),
            server_spawner: self.server_spawner.clone(),
            env: self.env.clone(),
            received_server_messages: self.received_server_messages.clone(),
            received_terminal_settings: self.received_terminal_settings.clone(),
            piped_stdin: self.piped_stdin.clone(),
        }
    }
}

impl std::fmt::Debug for FakeClientOsApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeClientOsApi").finish()
    }
}

pub struct FakeClientHandle {
    pub client_screen: ClientScreen,
    pub size: Arc<Mutex<Size>>,
    pub stdin_tx: crossbeam::channel::Sender<Vec<u8>>,
    pub signal_tx: crossbeam::channel::Sender<SignalEvent>,
    pub received_server_messages: Arc<Mutex<Vec<String>>>,
    pub received_terminal_settings: Arc<Mutex<Vec<TerminalSettings>>>,
    pub server_sender: Arc<Mutex<Option<IpcSenderWithContext<ClientToServerMsg>>>>,
}

impl FakeClientHandle {
    pub fn received_server_messages(&self) -> Vec<String> {
        self.received_server_messages.lock().unwrap().clone()
    }

    pub fn received_terminal_settings(&self) -> Vec<TerminalSettings> {
        self.received_terminal_settings.lock().unwrap().clone()
    }

    pub fn send_action(&self, action: zellij_utils::input::actions::Action) {
        let msg = ClientToServerMsg::Action {
            action,
            terminal_id: None,
            client_id: None,
            is_cli_client: false,
        };
        if let Some(sender) = self.server_sender.lock().unwrap().as_mut() {
            let _ = sender.send_client_msg(msg);
        }
    }
}

impl FakeClientOsApi {
    pub fn new(
        initial_size: Size,
        server_spawner: Option<ServerSpawner>,
    ) -> (Self, FakeClientHandle) {
        Self::new_with_env(initial_size, server_spawner, HashMap::new())
    }

    pub fn new_with_env(
        initial_size: Size,
        server_spawner: Option<ServerSpawner>,
        env: HashMap<String, String>,
    ) -> (Self, FakeClientHandle) {
        let size = Arc::new(Mutex::new(initial_size));
        let client_screen = ClientScreen::new(size.clone());
        let (stdin_tx, stdin_rx) = crossbeam::channel::unbounded();
        let (signal_tx, signal_rx) = crossbeam::channel::unbounded();
        let received_server_messages = Arc::new(Mutex::new(Vec::new()));
        let received_terminal_settings = Arc::new(Mutex::new(Vec::new()));
        let server_sender = Arc::new(Mutex::new(None));
        let fake_client_os_api = FakeClientOsApi {
            client_screen: client_screen.clone(),
            size: size.clone(),
            stdin_rx,
            signal_rx,
            send_instructions_to_server: server_sender.clone(),
            receive_instructions_from_server: Arc::new(Mutex::new(None)),
            session_name: Arc::new(Mutex::new(None)),
            server_spawner: Arc::new(Mutex::new(server_spawner)),
            env: Arc::new(Mutex::new(env)),
            received_server_messages: received_server_messages.clone(),
            received_terminal_settings: received_terminal_settings.clone(),
            piped_stdin: Arc::new(Mutex::new(None)),
        };
        client_screen.set_host_terminal(HostTerminal::Basic, stdin_tx.clone());
        let fake_client_handle = FakeClientHandle {
            client_screen,
            size,
            stdin_tx,
            signal_tx,
            received_server_messages,
            received_terminal_settings,
            server_sender,
        };
        (fake_client_os_api, fake_client_handle)
    }

    pub fn with_piped_stdin(self, receiver: crossbeam::channel::Receiver<Vec<u8>>) -> Self {
        *self.piped_stdin.lock().unwrap() = Some(receiver);
        self
    }
}

struct ForwardedStdin {
    receiver: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
}

#[async_trait::async_trait]
impl AsyncStdin for ForwardedStdin {
    async fn read(&mut self) -> std::io::Result<Vec<u8>> {
        Ok(self.receiver.recv().await.unwrap_or_default())
    }
}

struct ForwardedSignals {
    receiver: tokio::sync::mpsc::UnboundedReceiver<SignalEvent>,
}

#[async_trait::async_trait]
impl AsyncSignals for ForwardedSignals {
    async fn recv(&mut self) -> Option<SignalEvent> {
        self.receiver.recv().await
    }
}

fn forward<T: Send + 'static>(
    source: crossbeam::channel::Receiver<T>,
) -> tokio::sync::mpsc::UnboundedReceiver<T> {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("fake_client_async_forwarder".to_string())
        .spawn(move || {
            while let Ok(item) = source.recv() {
                if sender.send(item).is_err() {
                    break;
                }
            }
        })
        .unwrap();
    receiver
}

impl ClientOsApi for FakeClientOsApi {
    fn get_async_stdin_reader(&self) -> Box<dyn AsyncStdin> {
        Box::new(ForwardedStdin {
            receiver: forward(self.stdin_rx.clone()),
        })
    }
    fn get_async_signal_listener(&self) -> std::io::Result<Box<dyn AsyncSignals>> {
        Ok(Box::new(ForwardedSignals {
            receiver: forward(self.signal_rx.clone()),
        }))
    }
    fn get_terminal_size(&self) -> Size {
        *self.size.lock().unwrap()
    }
    fn set_raw_mode(&mut self) {}
    fn unset_raw_mode(&self) -> Result<(), std::io::Error> {
        Ok(())
    }
    fn get_stdout_writer(&self) -> Box<dyn std::io::Write> {
        self.client_screen.writer()
    }
    fn get_stdin_reader(&self) -> Box<dyn std::io::BufRead> {
        match self.piped_stdin.lock().unwrap().clone() {
            Some(receiver) => Box::new(std::io::BufReader::new(ChannelReader {
                receiver,
                pending: vec![],
            })),
            None => Box::new(std::io::BufReader::new(std::io::empty())),
        }
    }
    fn stdin_is_terminal(&self) -> bool {
        self.piped_stdin.lock().unwrap().is_none()
    }
    fn update_session_name(&mut self, new_session_name: String) {
        *self.session_name.lock().unwrap() = Some(new_session_name);
    }
    fn read_from_stdin(&mut self) -> Result<Vec<u8>, &'static str> {
        self.stdin_rx.recv().map_err(|_| "fake client stdin closed")
    }
    fn box_clone(&self) -> Box<dyn ClientOsApi> {
        Box::new(self.clone())
    }
    fn send_to_server(&self, msg: ClientToServerMsg) {
        match self.send_instructions_to_server.lock().unwrap().as_mut() {
            Some(ipc_sender) => {
                let _ = ipc_sender.send_client_msg(msg);
            },
            None => {
                log::warn!("Server not ready, dropping message.");
            },
        }
    }
    fn recv_from_server(&self) -> Option<(ServerToClientMsg, ErrorContext)> {
        self.try_recv_from_server().ok()
    }
    fn try_recv_from_server(
        &self,
    ) -> std::result::Result<(ServerToClientMsg, ErrorContext), IpcReceiveError> {
        let received = self
            .receive_instructions_from_server
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .try_recv_server_msg();
        if let Ok((msg, _)) = received.as_ref() {
            self.received_server_messages
                .lock()
                .unwrap()
                .push(server_message_name(msg));
            if let ServerToClientMsg::TerminalSettingsChanged { settings } = msg {
                self.received_terminal_settings
                    .lock()
                    .unwrap()
                    .push((**settings).clone());
            }
        }
        received
    }
    fn handle_signals(
        &self,
        sigwinch_cb: Box<dyn Fn()>,
        quit_cb: Box<dyn Fn()>,
        _resize_receiver: Option<std::sync::mpsc::Receiver<()>>,
    ) {
        loop {
            match self.signal_rx.recv() {
                Ok(SignalEvent::Resize) => sigwinch_cb(),
                Ok(SignalEvent::Quit) => {
                    quit_cb();
                    break;
                },
                Err(_) => break,
            }
        }
    }
    fn spawn_signal_listener(
        &self,
        sigwinch_cb: Box<dyn Fn() + Send>,
        quit_cb: Box<dyn Fn() + Send>,
        _resize_receiver: Option<std::sync::mpsc::Receiver<()>>,
    ) -> SignalListenerHandle {
        let signal_rx = self.signal_rx.clone();
        let (stop_tx, stop_rx) = crossbeam::channel::bounded::<()>(1);
        let thread = std::thread::Builder::new()
            .name("signal_listener".to_string())
            .spawn(move || loop {
                crossbeam::select! {
                    recv(stop_rx) -> _ => break,
                    recv(signal_rx) -> msg => match msg {
                        Ok(SignalEvent::Resize) => sigwinch_cb(),
                        Ok(SignalEvent::Quit) => {
                            quit_cb();
                            break;
                        },
                        Err(_) => break,
                    },
                }
            })
            .unwrap();
        SignalListenerHandle::new(
            Box::new(move || {
                let _ = stop_tx.send(());
            }),
            thread,
        )
    }
    fn connect_to_server(&self, path: &Path) -> std::io::Result<()> {
        let socket;
        loop {
            match zellij_utils::consts::ipc_connect(path) {
                Ok(sock) => {
                    socket = sock;
                    break;
                },
                Err(_) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                },
            }
        }
        let ipc_sender = IpcSenderWithContext::new(socket);
        let ipc_receiver = ipc_sender.get_receiver();
        *self.send_instructions_to_server.lock().unwrap() = Some(ipc_sender);
        *self.receive_instructions_from_server.lock().unwrap() = Some(ipc_receiver);
        Ok(())
    }
    fn spawn_server(&self, socket_path: &Path, _debug: bool) -> Result<(), std::io::Error> {
        if let Some(server_spawner) = self.server_spawner.lock().unwrap().take() {
            server_spawner(socket_path.to_path_buf());
        }
        Ok(())
    }
    fn load_palette(&self) -> Palette {
        default_palette()
    }
    fn enable_mouse(&self) -> anyhow::Result<()> {
        use std::io::Write;
        const ENABLE_MOUSE_SUPPORT: &str =
            "\u{1b}[?1000h\u{1b}[?1002h\u{1b}[?1003h\u{1b}[?1015h\u{1b}[?1006h";
        let mut writer = self.client_screen.writer();
        writer.write_all(ENABLE_MOUSE_SUPPORT.as_bytes())?;
        writer.flush()?;
        Ok(())
    }
    fn disable_mouse(&self) -> anyhow::Result<()> {
        Ok(())
    }
    fn env_variable(&self, name: &str) -> Option<String> {
        self.env.lock().unwrap().get(name).cloned()
    }
    fn should_install_panic_hook(&self) -> bool {
        false
    }
}
