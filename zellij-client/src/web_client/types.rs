use axum::extract::ws::Message;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::{atomic::AtomicBool, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::os_input_output::ClientOsApi;
use crate::web_client::control_message::SetConfigPayload;
use crate::web_client::session_management::spawn_new_session;
use std::path::PathBuf;
use zellij_utils::{
    input::{config::Config, options::Options},
    ipc::ClientToServerMsg,
};

pub trait ClientOsApiFactory: Send + Sync + std::fmt::Debug {
    fn create_client_os_api(&self) -> Result<Box<dyn ClientOsApi>, Box<dyn std::error::Error>>;
}

#[derive(Debug, Clone)]
pub struct RealClientOsApiFactory;

impl ClientOsApiFactory for RealClientOsApiFactory {
    fn create_client_os_api(&self) -> Result<Box<dyn ClientOsApi>, Box<dyn std::error::Error>> {
        crate::os_input_output::get_client_os_input()
            .map(|os_input| Box::new(os_input) as Box<dyn ClientOsApi>)
            .map_err(|e| format!("Failed to create client OS API: {:?}", e).into())
    }
}

pub trait SessionManager: Send + Sync + std::fmt::Debug {
    fn session_exists(&self, session_name: &str) -> Result<bool, Box<dyn std::error::Error>>;
    fn list_sessions(&self) -> Vec<WebSessionInfo>;
    fn get_resurrection_layout(
        &self,
        session_name: &str,
    ) -> Option<zellij_utils::input::layout::Layout>;
    fn spawn_session_if_needed(
        &self,
        session_name: &str,
        os_input: Box<dyn ClientOsApi>,
        session_exists: bool,
        zellij_ipc_pipe: &PathBuf,
        first_message: ClientToServerMsg,
    );
}

#[derive(Debug, Clone)]
pub struct RealSessionManager;

impl SessionManager for RealSessionManager {
    fn session_exists(&self, session_name: &str) -> Result<bool, Box<dyn std::error::Error>> {
        zellij_utils::sessions::session_exists(session_name)
            .map_err(|e| format!("Session check failed: {:?}", e).into())
    }

    fn list_sessions(&self) -> Vec<WebSessionInfo> {
        zellij_utils::sessions::read_live_session_states_default_dirs("")
            .into_values()
            .map(|info| {
                let tabs = info
                    .tabs
                    .iter()
                    .map(|tab| zellij_utils::remote::RemoteTabSummary {
                        position: tab.position,
                        name: tab.name.clone(),
                        active: tab.active,
                        panes: info
                            .panes
                            .panes
                            .get(&tab.position)
                            .map(|panes| {
                                panes
                                    .iter()
                                    .filter(|pane| pane.is_selectable && !pane.is_suppressed)
                                    .map(|pane| zellij_utils::remote::RemotePaneSummary {
                                        id: pane.id,
                                        title: pane.title.clone(),
                                        is_plugin: pane.is_plugin,
                                        is_focused: pane.is_focused,
                                        is_floating: pane.is_floating,
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                    .collect();
                WebSessionInfo {
                    name: info.name,
                    web_clients_allowed: info.web_clients_allowed,
                    tab_count: info.tabs.len(),
                    pane_count: info.panes.panes.values().map(|panes| panes.len()).sum(),
                    connected_clients: info.connected_clients,
                    creation_secs_ago: info.creation_time.as_secs(),
                    tabs,
                    web_sharing_disabled: info.web_sharing_disabled,
                }
            })
            .collect()
    }

    fn get_resurrection_layout(
        &self,
        session_name: &str,
    ) -> Option<zellij_utils::input::layout::Layout> {
        zellij_utils::sessions::resurrection_layout(session_name)
            .ok()
            .flatten()
    }

    fn spawn_session_if_needed(
        &self,
        session_name: &str,
        os_input: Box<dyn ClientOsApi>,
        session_exists: bool,
        zellij_ipc_pipe: &PathBuf,
        first_message: ClientToServerMsg,
    ) {
        if !session_exists {
            spawn_new_session(session_name, os_input.clone(), zellij_ipc_pipe);
        }
        os_input.connect_to_server(&zellij_ipc_pipe);
        os_input.send_to_server(first_message);
    }
}

#[derive(Debug, Default, Clone)]
pub struct ConnectionTable {
    pub client_id_to_channels: HashMap<String, ClientChannels>,
    pub client_read_only_status: HashMap<String, bool>,
    pub client_session_token_hash: HashMap<String, String>,
    pub client_structured_status: HashMap<String, bool>,
    pub client_info: HashMap<String, ConnectionInfo>,
    pub relays: HashMap<String, RelayHandle>,
    pub mirrors: HashMap<String, MirrorBridge>,
}

#[derive(Debug, Clone)]
pub struct MirrorBridge {
    pub info: ConnectionInfo,
    pub read_only: bool,
    pub cancel: CancellationToken,
}

#[derive(Debug, Clone)]
pub struct ConnectionInfo {
    pub token_name: String,
    pub address: String,
    pub kind: String,
    pub session: Option<String>,
    pub connected_at: Instant,
}

#[derive(Debug, Clone)]
pub enum RelayInput {
    Terminal(Vec<u8>),
    Control(crate::web_client::control_message::WebClientToWebServerControlMessagePayload),
}

#[derive(Debug, Clone)]
pub struct RelayHandle {
    pub input_tx: UnboundedSender<RelayInput>,
    pub cancel: CancellationToken,
}

const MAX_PENDING_CONTROL_MESSAGES: usize = 64;

#[derive(Debug, Clone)]
pub struct ClientChannels {
    pub os_api: Box<dyn ClientOsApi>,
    pub control_channel_tx: Option<UnboundedSender<Message>>,
    pub terminal_channel_tx: Option<UnboundedSender<Message>>,
    terminal_channel_cancellation_token: Option<CancellationToken>,
    pub should_not_reconnect: Arc<AtomicBool>,
    pending_control_messages: Vec<Message>,
}

impl ClientChannels {
    pub fn new(os_api: Box<dyn ClientOsApi>) -> Self {
        ClientChannels {
            os_api,
            control_channel_tx: None,
            terminal_channel_tx: None,
            terminal_channel_cancellation_token: None,
            should_not_reconnect: Arc::new(AtomicBool::new(false)),
            pending_control_messages: Vec::new(),
        }
    }

    pub fn add_control_tx(&mut self, control_channel_tx: UnboundedSender<Message>) {
        for message in self.pending_control_messages.drain(..) {
            let _ = control_channel_tx.send(message);
        }
        self.control_channel_tx = Some(control_channel_tx);
    }

    pub fn queue_control_message(&mut self, message: Message) {
        if self.pending_control_messages.len() >= MAX_PENDING_CONTROL_MESSAGES {
            self.pending_control_messages.remove(0);
        }
        self.pending_control_messages.push(message);
    }

    pub fn add_terminal_tx(&mut self, terminal_channel_tx: UnboundedSender<Message>) {
        self.terminal_channel_tx = Some(terminal_channel_tx);
    }

    pub fn add_terminal_channel_cancellation_token(
        &mut self,
        terminal_channel_cancellation_token: CancellationToken,
    ) {
        self.terminal_channel_cancellation_token = Some(terminal_channel_cancellation_token);
    }
    pub fn cleanup(&mut self) {
        if let Some(terminal_channel_cancellation_token) =
            self.terminal_channel_cancellation_token.take()
        {
            terminal_channel_cancellation_token.cancel();
        }
    }
}

#[derive(Debug)]
pub struct ClientConnectionBus {
    pub connection_table: Arc<Mutex<ConnectionTable>>,
    pub stdout_channel_tx: Option<UnboundedSender<Message>>,
    pub control_channel_tx: Option<UnboundedSender<Message>>,
    pub web_client_id: String,
}

impl ClientConnectionBus {
    pub fn new(web_client_id: &str, connection_table: &Arc<Mutex<ConnectionTable>>) -> Self {
        let connection_table = connection_table.clone();
        let web_client_id = web_client_id.to_owned();
        let (stdout_channel_tx, control_channel_tx) = {
            let connection_table = connection_table.lock().unwrap();
            (
                connection_table.get_client_terminal_tx(&web_client_id),
                connection_table.get_client_control_tx(&web_client_id),
            )
        };
        ClientConnectionBus {
            connection_table,
            stdout_channel_tx,
            control_channel_tx,
            web_client_id,
        }
    }
}

pub const MAX_PENDING_WELCOME_SESSIONS: usize = 256;
pub const PENDING_WELCOME_SESSION_TTL: Duration = Duration::from_secs(300);

pub type PendingWelcomeSessions = Arc<Mutex<VecDeque<(String, Instant)>>>;

pub fn record_pending_welcome_session(pending: &PendingWelcomeSessions, session_name: &str) {
    let mut pending = pending.lock().unwrap();
    let now = Instant::now();
    pending.retain(|(_, created_at)| now.duration_since(*created_at) < PENDING_WELCOME_SESSION_TTL);
    while pending.len() >= MAX_PENDING_WELCOME_SESSIONS {
        pending.pop_front();
    }
    pending.push_back((session_name.to_owned(), now));
}

pub fn take_pending_welcome_session(pending: &PendingWelcomeSessions, session_name: &str) -> bool {
    let mut pending = pending.lock().unwrap();
    let now = Instant::now();
    pending.retain(|(_, created_at)| now.duration_since(*created_at) < PENDING_WELCOME_SESSION_TTL);
    match pending.iter().position(|(name, _)| name == session_name) {
        Some(index) => {
            pending.remove(index);
            true
        },
        None => false,
    }
}

#[derive(Clone)]
pub struct AppState {
    pub connection_table: Arc<Mutex<ConnectionTable>>,
    pub config: Arc<Mutex<Config>>,
    pub config_options: Options,
    pub config_file_path: Option<PathBuf>,
    pub session_manager: Arc<dyn SessionManager>,
    pub client_os_api_factory: Arc<dyn ClientOsApiFactory>,
    pub is_https: bool,
    pub pending_welcome_sessions: PendingWelcomeSessions,
}

#[derive(Serialize)]
pub struct CreateClientIdResponse {
    pub web_client_id: String,
    pub is_read_only: bool,
    pub session_name: String,
    pub config: SetConfigPayload,
}

#[derive(Deserialize)]
pub struct SessionQuery {
    pub session: Option<String>,
    pub welcome: Option<bool>,
    pub read_only: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WebSessionInfo {
    pub name: String,
    pub web_clients_allowed: bool,
    pub tab_count: usize,
    pub pane_count: usize,
    pub connected_clients: usize,
    pub creation_secs_ago: u64,
    #[serde(default)]
    pub tabs: Vec<zellij_utils::remote::RemoteTabSummary>,
    #[serde(default, skip_serializing)]
    pub web_sharing_disabled: bool,
}

impl WebSessionInfo {
    pub fn reachable_by(&self, read_only: bool) -> bool {
        zellij_utils::remote::web_access_allowed(
            read_only,
            self.web_clients_allowed,
            self.web_sharing_disabled,
        )
    }
}

#[derive(Serialize, Deserialize)]
pub struct SessionListResponse {
    pub sessions: Vec<WebSessionInfo>,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Deserialize)]
pub struct TerminalParams {
    pub web_client_id: String,
    pub rows: Option<u16>,
    pub cols: Option<u16>,
    pub cell_width: Option<u16>,
    pub cell_height: Option<u16>,
    pub structured: Option<bool>,
    pub pane_id: Option<u32>,
    pub pane_is_plugin: Option<bool>,
    pub came_from: Option<String>,
}

#[derive(Deserialize)]
pub struct ControlParams {
    pub web_client_id: String,
}

#[derive(Deserialize)]
pub struct LoginRequest {
    pub auth_token: String,
    pub remember_me: Option<bool>,
}

#[derive(Serialize)]
pub struct LoginResponse {
    pub success: bool,
    pub message: String,
}

pub const BRACKETED_PASTE_START: [u8; 6] = [27, 91, 50, 48, 48, 126]; // \u{1b}[200~
pub const BRACKETED_PASTE_END: [u8; 6] = [27, 91, 50, 48, 49, 126]; // \u{1b}[201~
