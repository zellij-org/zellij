use crate::plugins::PluginInstruction;
use crate::screen::ScreenInstruction;
use crate::thread_bus::ThreadSenders;
use crate::{ClientId, ServerInstruction};
use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use zellij_utils::attention::{AttentionItem, SessionAttention};
use zellij_utils::data::{ConnectToSession, Event};
use zellij_utils::remote::{
    clean_remote_text, host_part, IncomingToken, LocalWebServer, NewToken, PendingTrust,
    RemoteAttentionAction, RemoteAttentionResponse, RemoteCommand, RemoteConnections, RemoteHost,
    RemoteOutcome, RemoteServerInfo, RemoteServerStatus, RemoteSessionListResponse, Secret,
    MAX_REMOTE_ITEMS_PER_SESSION, MAX_REMOTE_SESSIONS,
};
use zellij_utils::remote_http::{self, RemoteError};
use zellij_utils::remote_servers::{self, PreparedServer, SavedRemoteServer};
use zellij_utils::session_history::SwitchContext;

pub const REMOTE_POLL_INTERVAL: Duration = Duration::from_secs(5);
pub const REMOTE_IDLE_CHECK: Duration = Duration::from_secs(30);
const REMOTE_WORKERS: usize = 4;
const CLIENT_KIND: &str = "inbox";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RemoteJob {
    Clients(usize),
    Command {
        client_id: ClientId,
        command: RemoteCommand,
    },
    Exit,
}

#[derive(Debug, Clone, PartialEq)]
enum ServiceMessage {
    Job(RemoteJob),
    Prepared {
        login: Login,
        prepared: Result<PreparedServer, String>,
    },
    Finished {
        url: String,
        outcome: Result<String, String>,
    },
    PollNow,
    Polled(Vec<PolledServer>),
    Notice(String),
    Tested(RemoteOutcome),
    LocalState {
        local_server: LocalWebServer,
        shared_sessions: BTreeMap<String, bool>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PolledServer {
    pub server: SavedRemoteServer,
    pub status: RemoteServerStatus,
    pub read_only: bool,
    pub last_error: Option<String>,
    pub sessions: Vec<zellij_utils::remote::RemoteSessionSummary>,
    pub attention: Vec<(String, SessionAttention)>,
}

#[derive(Debug, Clone, PartialEq)]
struct Login {
    url: String,
    name: String,
    token: Secret,
    polling: bool,
    known_fingerprint: Option<String>,
    expected_fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct Pending {
    login: Login,
    prepared: PreparedServer,
}

pub struct RemoteServiceHandle {
    sender: Sender<ServiceMessage>,
}

impl RemoteServiceHandle {
    pub fn send(&self, job: RemoteJob) -> Result<(), ()> {
        self.sender.send(ServiceMessage::Job(job)).map_err(|_| ())
    }
}

pub fn spawn_remote_service(senders: ThreadSenders) -> RemoteServiceHandle {
    let (sender, receiver) = channel();
    let own_sender = sender.clone();
    let _ = thread::Builder::new()
        .name("remote_servers".to_owned())
        .spawn(move || {
            let mut service = RemoteService::new(senders, own_sender);
            service.run(receiver);
        });
    RemoteServiceHandle { sender }
}

struct RemoteService {
    senders: ThreadSenders,
    own_sender: Sender<ServiceMessage>,
    clients: usize,
    next_poll: Option<Instant>,
    polling: bool,
    polled: Vec<PolledServer>,
    notice: Option<String>,
    new_token: Option<NewToken>,
    incoming: Vec<IncomingToken>,
    web_server_running: bool,
    last_published: Option<RemoteConnections>,
    last_attention: Option<Vec<(RemoteHost, String, SessionAttention)>>,
    busy: Option<String>,
    pending: Option<Pending>,
    outcome: Option<RemoteOutcome>,
    next_outcome_id: u64,
    test_result: Option<RemoteOutcome>,
    local_server: LocalWebServer,
    shared_sessions: BTreeMap<String, bool>,
    last_problems: Option<Vec<String>>,
}

impl RemoteService {
    fn new(senders: ThreadSenders, own_sender: Sender<ServiceMessage>) -> Self {
        RemoteService {
            senders,
            own_sender,
            clients: 0,
            next_poll: None,
            polling: false,
            polled: vec![],
            notice: None,
            new_token: None,
            incoming: vec![],
            web_server_running: false,
            last_published: None,
            last_attention: None,
            busy: None,
            pending: None,
            outcome: None,
            next_outcome_id: 0,
            test_result: None,
            local_server: LocalWebServer::default(),
            shared_sessions: BTreeMap::new(),
            last_problems: None,
        }
    }

    fn run(&mut self, receiver: Receiver<ServiceMessage>) {
        loop {
            let wait = self
                .next_poll
                .map(|at| at.saturating_duration_since(Instant::now()))
                .unwrap_or(REMOTE_IDLE_CHECK);
            match receiver.recv_timeout(wait) {
                Ok(ServiceMessage::Job(RemoteJob::Exit)) => break,
                Ok(message) => self.handle(message),
                Err(RecvTimeoutError::Timeout) => {},
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if self
                .next_poll
                .map(|at| Instant::now() >= at)
                .unwrap_or(false)
            {
                self.start_poll();
            }
        }
    }

    fn schedule_poll(&mut self, after: Duration) {
        let at = Instant::now() + after;
        match self.next_poll {
            Some(existing) if existing <= at => {},
            _ => self.next_poll = Some(at),
        }
    }

    fn handle(&mut self, message: ServiceMessage) {
        match message {
            ServiceMessage::Job(RemoteJob::Clients(count)) => {
                let was_idle = self.clients == 0;
                self.clients = count;
                if count > 0 && was_idle {
                    self.schedule_poll(Duration::ZERO);
                }
            },
            ServiceMessage::Job(RemoteJob::Command { client_id, command }) => {
                self.command(client_id, command)
            },
            ServiceMessage::Job(RemoteJob::Exit) => {},
            ServiceMessage::Prepared { login, prepared } => self.prepared(login, prepared),
            ServiceMessage::Finished { url, outcome } => {
                self.busy = None;
                self.finish_with(url, outcome);
                self.schedule_poll(Duration::ZERO);
            },
            ServiceMessage::PollNow => self.schedule_poll(Duration::ZERO),
            ServiceMessage::Polled(polled) => {
                self.polling = false;
                self.polled = polled;
                self.refresh_incoming();
                self.publish();
                if self.clients > 0 {
                    self.schedule_poll(REMOTE_POLL_INTERVAL);
                }
            },
            ServiceMessage::Notice(notice) => {
                self.notice = Some(notice);
                self.publish();
            },
            ServiceMessage::Tested(result) => {
                self.test_result = Some(result);
                self.publish();
            },
            ServiceMessage::LocalState {
                local_server,
                shared_sessions,
            } => {
                self.local_server = local_server;
                self.shared_sessions = shared_sessions;
                self.publish();
            },
        }
    }

    fn finish_with(&mut self, url: String, outcome: Result<String, String>) {
        self.next_outcome_id += 1;
        let (ok, message) = match outcome {
            Ok(message) => (true, message),
            Err(message) => (false, message),
        };
        self.notice = Some(message.clone());
        self.outcome = Some(RemoteOutcome {
            id: self.next_outcome_id,
            url,
            ok,
            message,
        });
        self.publish();
    }

    fn start_poll(&mut self) {
        self.next_poll = None;
        if self.polling {
            return;
        }
        self.polling = true;
        let sender = self.own_sender.clone();
        let spawned = thread::Builder::new()
            .name("remote_servers_poll".to_owned())
            .spawn(move || {
                let servers = remote_servers::list_servers().unwrap_or_default();
                let _ = sender.send(ServiceMessage::Polled(poll_servers(servers)));
                let _ = sender.send(local_state());
            });
        if spawned.is_err() {
            self.polling = false;
        }
    }

    fn refresh_incoming(&mut self) {
        let sockets =
            zellij_utils::web_server_commands::discover_webserver_sockets().unwrap_or_default();
        let connections = if sockets.is_empty() {
            vec![]
        } else {
            zellij_utils::web_server_commands::list_incoming_connections()
        };
        self.web_server_running = !sockets.is_empty();
        let tokens = zellij_utils::web_authentication_tokens::list_tokens().unwrap_or_default();
        self.incoming = tokens
            .into_iter()
            .map(|token| IncomingToken {
                connections: connections
                    .iter()
                    .filter(|c| c.token_name == token.name)
                    .cloned()
                    .collect(),
                name: token.name,
                read_only: token.read_only,
                created_at: token.created_at,
                last_seen: token.last_used_at,
            })
            .collect();
    }

    fn connections(&self) -> RemoteConnections {
        RemoteConnections {
            servers: self
                .polled
                .iter()
                .map(|polled| RemoteServerInfo {
                    host: polled.server.host(),
                    status: polled.status,
                    read_only: polled.read_only,
                    fingerprint: polled.server.fingerprint.clone(),
                    insecure: polled.server.insecure,
                    polling: polled.server.polling,
                    last_error: polled.last_error.clone(),
                    sessions: polled.sessions.clone(),
                })
                .collect(),
            incoming: self.incoming.clone(),
            web_server_running: self.web_server_running,
            notice: self.notice.clone(),
            new_token: self.new_token.clone(),
            busy: self.busy.clone(),
            pending_trust: self.pending.as_ref().map(|pending| PendingTrust {
                url: pending.prepared.url.clone(),
                fingerprint: pending.prepared.fingerprint.clone().unwrap_or_default(),
                changed: pending.login.known_fingerprint.is_some(),
                expected: pending.login.expected_fingerprint.clone(),
            }),
            outcome: self.outcome.clone(),
            local_server: self.local_server.clone(),
            shared_sessions: self.shared_sessions.clone(),
            test_result: self.test_result.clone(),
        }
    }

    fn problems(&self) -> Vec<String> {
        self.polled
            .iter()
            .filter_map(|polled| {
                let what = match polled.status {
                    RemoteServerStatus::Offline => "offline",
                    RemoteServerStatus::LoginNeeded => "login needed",
                    RemoteServerStatus::CertificateChanged => "certificate changed",
                    _ => return None,
                };
                Some(format!("{} {}", polled.server.host().label(), what))
            })
            .collect()
    }

    fn publish(&mut self) {
        let attention: Vec<(RemoteHost, String, SessionAttention)> =
            self.polled
                .iter()
                .filter(|polled| polled.status == RemoteServerStatus::Online)
                .flat_map(|polled| {
                    let host = polled.server.host();
                    polled.attention.iter().map(move |(name, attention)| {
                        (host.clone(), name.clone(), attention.clone())
                    })
                })
                .collect();
        let problems = self.problems();
        if self.last_attention.as_ref() != Some(&attention)
            || self.last_problems.as_ref() != Some(&problems)
        {
            self.last_attention = Some(attention.clone());
            self.last_problems = Some(problems.clone());
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::RemoteAttentionUpdate(
                    attention, problems,
                ));
        }
        let connections = self.connections();
        if self.last_published.as_ref() != Some(&connections) {
            self.last_published = Some(connections.clone());
            self.send_connections(connections);
        }
    }

    fn send_connections(&self, connections: RemoteConnections) {
        let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
            None,
            None,
            Event::RemoteConnectionsUpdate(connections),
        )]));
    }

    fn command(&mut self, client_id: ClientId, command: RemoteCommand) {
        match command {
            RemoteCommand::Refresh => {
                self.refresh_incoming();
                let sender = self.own_sender.clone();
                let _ = thread::Builder::new()
                    .name("remote_servers_local".to_owned())
                    .spawn(move || {
                        let _ = sender.send(local_state());
                    });
                let connections = self.connections();
                self.last_published = Some(connections.clone());
                self.send_connections(connections);
                self.schedule_poll(Duration::ZERO);
            },
            RemoteCommand::AddServer {
                url,
                name,
                token,
                expected_fingerprint,
            } => {
                let url = match zellij_utils::remote::normalize_server_url(&url) {
                    Ok(url) => url,
                    Err(e) => return self.finish_with(url, Err(e)),
                };
                if token.0.trim().is_empty() {
                    return self.finish_with(url, Err("Enter the login token".to_owned()));
                }
                let existing = remote_servers::get_server(&url).ok().flatten();
                let login = Login {
                    name: if name.trim().is_empty() {
                        existing
                            .as_ref()
                            .map(|e| e.name.clone())
                            .unwrap_or_default()
                    } else {
                        name
                    },
                    polling: existing.as_ref().map(|e| e.polling).unwrap_or(true),
                    known_fingerprint: existing.as_ref().and_then(|e| e.fingerprint.clone()),
                    expected_fingerprint,
                    url: url.clone(),
                    token,
                };
                let (ca_cert, insecure) = existing
                    .map(|e| (e.ca_cert, e.insecure))
                    .unwrap_or((None, false));
                self.prepare(login, ca_cert, insecure);
            },
            RemoteCommand::LogInAgain { url, token } => {
                match remote_servers::get_server(&url).ok().flatten() {
                    Some(server) => {
                        let login = Login {
                            url: url.clone(),
                            name: server.name.clone(),
                            token,
                            polling: server.polling,
                            known_fingerprint: server.fingerprint.clone(),
                            expected_fingerprint: None,
                        };
                        self.prepare(login, server.ca_cert.clone(), server.insecure);
                    },
                    None => self.finish_with(url.clone(), Err(format!("No remote server {}", url))),
                }
            },
            RemoteCommand::TrustCertificate { url, trust } => {
                let Some(pending) = self.pending.take() else {
                    return;
                };
                if pending.prepared.url != url || !trust {
                    self.finish_with(
                        url,
                        Err("The certificate was not trusted; nothing was saved".to_owned()),
                    );
                    return;
                }
                self.login(pending.login, pending.prepared);
            },
            RemoteCommand::ForgetServer { url } => {
                match remote_servers::forget_server(&url) {
                    Ok(_) => self.notice = Some(format!("Forgot {}", host_part(&url))),
                    Err(e) => self.notice = Some(e.to_string()),
                }
                self.polled.retain(|polled| polled.server.url != url);
                self.publish();
                self.schedule_poll(Duration::ZERO);
            },
            RemoteCommand::RenameServer { url, name } => self.rename(&url, &name),
            RemoteCommand::SetPolling { url, polling } => {
                if let Err(e) = remote_servers::set_polling(&url, polling) {
                    self.set_notice(e.to_string());
                }
                for polled in self.polled.iter_mut() {
                    if polled.server.url == url {
                        polled.server.polling = polling;
                    }
                }
                self.publish();
                self.schedule_poll(Duration::ZERO);
            },
            RemoteCommand::BlockToken { name } => self.block(&name),
            RemoteCommand::TestServer { url } => self.test(url),
            RemoteCommand::StartWebServer => {
                let _ = self
                    .senders
                    .send_to_server(ServerInstruction::StartWebServer);
                self.notice = Some("Starting the web server".to_owned());
                self.publish();
                self.refresh_local_soon();
            },
            RemoteCommand::StopWebServer => {
                let _ = zellij_utils::web_server_commands::shutdown_all_webserver_instances();
                self.notice = Some("Stopped the web server".to_owned());
                self.publish();
                self.refresh_local_soon();
            },
            RemoteCommand::SetSharing { session, share } => {
                let sender = self.own_sender.clone();
                let _ = thread::Builder::new()
                    .name("remote_servers_share".to_owned())
                    .spawn(move || {
                        let notice =
                            match zellij_utils::session_link::set_web_sharing(&session, share) {
                                Ok(()) if share => format!("Sharing {} on the web", session),
                                Ok(()) => format!("Stopped sharing {} on the web", session),
                                Err(e) => format!("Could not change sharing of {}: {}", session, e),
                            };
                        let _ = sender.send(ServiceMessage::Notice(notice));
                        thread::sleep(Duration::from_millis(1200));
                        let _ = sender.send(local_state());
                    });
            },
            RemoteCommand::DisconnectConnection { id } => {
                let closed = zellij_utils::web_server_commands::disconnect_everywhere(
                    zellij_utils::web_server_commands::InstructionForWebServer::DisconnectConnection(id),
                );
                self.notice = Some(if closed > 0 {
                    "Disconnected".to_owned()
                } else {
                    "That connection was already closed".to_owned()
                });
                self.refresh_incoming();
                self.publish();
            },
            RemoteCommand::CreateToken { name, read_only } => {
                match zellij_utils::web_authentication_tokens::create_token(name, read_only) {
                    Ok((token, name)) => {
                        self.new_token = Some(NewToken {
                            name,
                            token,
                            read_only,
                        });
                        self.notice = None;
                    },
                    Err(e) => self.notice = Some(e.to_string()),
                }
                self.refresh_incoming();
                self.publish();
            },
            RemoteCommand::DismissNewToken => {
                self.new_token = None;
                self.publish();
            },
            RemoteCommand::Attention { url, action } => self.attention_action(url, action),
            RemoteCommand::Switch {
                url,
                session,
                pane_id,
            } => self.switch(client_id, url, session, pane_id),
        }
    }

    fn refresh_local_soon(&mut self) {
        let sender = self.own_sender.clone();
        let _ = thread::Builder::new()
            .name("remote_servers_local".to_owned())
            .spawn(move || {
                for _ in 0..6 {
                    thread::sleep(Duration::from_millis(500));
                    let _ = sender.send(local_state());
                }
            });
    }

    fn test(&mut self, url: String) {
        self.next_outcome_id += 1;
        let id = self.next_outcome_id;
        let sender = self.own_sender.clone();
        let _ = thread::Builder::new()
            .name("remote_servers_test".to_owned())
            .spawn(move || {
                let result = test_server(&url);
                let (ok, message) = match result {
                    Ok(message) => (true, message),
                    Err(message) => (false, message),
                };
                let _ = sender.send(ServiceMessage::Tested(RemoteOutcome {
                    id,
                    url,
                    ok,
                    message,
                }));
            });
    }

    fn set_notice(&mut self, notice: String) {
        self.notice = Some(notice);
        self.publish();
    }

    fn rename(&mut self, url: &str, name: &str) {
        let name = clean_remote_text(name.trim());
        if name.is_empty() {
            return;
        }
        match remote_servers::rename_server(url, &name) {
            Ok(true) => {
                for polled in self.polled.iter_mut() {
                    if polled.server.url == url {
                        polled.server.name = name.clone();
                    }
                }
            },
            Ok(false) => self.notice = Some(format!("No remote server {}", url)),
            Err(e) => self.notice = Some(e.to_string()),
        }
        self.publish();
    }

    fn prepare(&mut self, login: Login, ca_cert: Option<std::path::PathBuf>, insecure: bool) {
        self.pending = None;
        self.busy = Some(login.url.clone());
        self.notice = Some(format!("Contacting {}", host_part(&login.url)));
        self.publish();
        let sender = self.own_sender.clone();
        let _ = thread::Builder::new()
            .name("remote_servers_prepare".to_owned())
            .spawn(move || {
                let prepared = remote_servers::prepare_server(&login.url, ca_cert, insecure);
                let _ = sender.send(ServiceMessage::Prepared { login, prepared });
            });
    }

    fn prepared(&mut self, login: Login, prepared: Result<PreparedServer, String>) {
        match prepared {
            Ok(prepared) => {
                let changed = login.known_fingerprint.is_some()
                    && prepared.fingerprint.is_some()
                    && login.known_fingerprint != prepared.fingerprint;
                if let (Some(expected), Some(found)) = (
                    login.expected_fingerprint.as_ref(),
                    prepared.fingerprint.as_ref(),
                ) {
                    if !zellij_utils::remote::same_fingerprint(expected, found) {
                        self.busy = None;
                        self.finish_with(
                            login.url,
                            Err(format!(
                                "The server's certificate ({}) does not match the fingerprint in the connection line. Nothing was saved.",
                                found
                            )),
                        );
                        return;
                    }
                }
                if prepared.needs_confirmation && (changed || login.known_fingerprint.is_none()) {
                    self.busy = None;
                    self.notice = None;
                    self.pending = Some(Pending { login, prepared });
                    self.publish();
                } else {
                    self.login(login, prepared);
                }
            },
            Err(e) => {
                self.busy = None;
                self.finish_with(login.url, Err(e));
            },
        }
    }

    fn login(&mut self, login: Login, prepared: PreparedServer) {
        self.busy = Some(login.url.clone());
        self.notice = Some(format!("Logging in to {}", host_part(&login.url)));
        self.publish();
        let sender = self.own_sender.clone();
        let _ = thread::Builder::new()
            .name("remote_servers_login".to_owned())
            .spawn(move || {
                let outcome = remote_servers::finish_server(
                    &prepared,
                    &login.name,
                    &login.token.0,
                    login.polling,
                )
                .map(|server| format!("Logged in to {}", server.host().label()))
                .map_err(|e| e.explain(&prepared.url));
                let _ = sender.send(ServiceMessage::Finished {
                    url: login.url,
                    outcome,
                });
            });
    }

    fn block(&mut self, token_name: &str) {
        let revoked = zellij_utils::web_authentication_tokens::revoke_token(token_name);
        let closed = zellij_utils::web_server_commands::disconnect_everywhere(
            zellij_utils::web_server_commands::InstructionForWebServer::DisconnectToken(
                token_name.to_owned(),
            ),
        );
        self.notice = Some(match revoked {
            Ok(true) => format!(
                "Revoked '{}': it no longer works and {} connection(s) were closed",
                token_name, closed
            ),
            Ok(false) => format!("No token named '{}'", token_name),
            Err(e) => e.to_string(),
        });
        self.refresh_incoming();
        self.publish();
    }

    fn attention_action(&mut self, url: String, action: RemoteAttentionAction) {
        let sender = self.own_sender.clone();
        let _ = thread::Builder::new()
            .name("remote_servers_action".to_owned())
            .spawn(move || {
                let outcome = match remote_http::saved_login(&url) {
                    Some((server, session_token)) => remote_http::post_json(
                        &server.url,
                        &server.trust(),
                        &session_token,
                        remote_http::ATTENTION_ACTION_PATH,
                        &action,
                        CLIENT_KIND,
                    )
                    .map(|_| ()),
                    None => Err(RemoteError::LoginNeeded),
                };
                match outcome {
                    Ok(()) => {
                        let _ = sender.send(ServiceMessage::PollNow);
                    },
                    Err(e) => {
                        let _ = sender.send(ServiceMessage::Notice(e.explain(&url)));
                    },
                }
            });
    }

    fn switch(
        &mut self,
        client_id: ClientId,
        url: String,
        session: String,
        pane_id: Option<zellij_utils::data::PaneId>,
    ) {
        if remote_http::saved_login(&url).is_none() {
            self.set_notice(format!("Log in to {} first", host_part(&url)));
            return;
        }
        let pane_id = pane_id.map(|pane_id| match pane_id {
            zellij_utils::data::PaneId::Terminal(id) => (id, false),
            zellij_utils::data::PaneId::Plugin(id) => (id, true),
        });
        let connect_to_session = ConnectToSession {
            name: Some(session),
            remote_url: Some(url),
            pane_id,
            switch_context: Some(SwitchContext::default()),
            ..Default::default()
        };
        let _ = self
            .senders
            .send_to_server(ServerInstruction::SwitchSession(
                connect_to_session,
                client_id,
                None,
            ));
    }
}

fn local_state() -> ServiceMessage {
    let shared_sessions = zellij_utils::sessions::read_live_session_states_default_dirs("")
        .into_values()
        .map(|info| (info.name, info.web_clients_allowed))
        .collect();
    ServiceMessage::LocalState {
        local_server: zellij_utils::web_server_commands::local_web_server(),
        shared_sessions,
    }
}

pub fn test_server(url: &str) -> Result<String, String> {
    let url = zellij_utils::remote::normalize_server_url(url)?;
    if zellij_utils::remote::is_plain_http(&url) && !zellij_utils::remote::is_loopback_url(&url) {
        return Err(
            "Plain http is only allowed for this machine. Use https, or set a certificate on that web server."
                .to_owned(),
        );
    }
    let report = remote_http::probe(&url).map_err(|e| e.explain(&url))?;
    let certificate = match (report.fingerprint, report.trusted_by_system) {
        (None, _) => "plain http".to_owned(),
        (Some(_), true) => "certificate signed by a trusted authority".to_owned(),
        (Some(fingerprint), false) => format!(
            "self-signed certificate {} (you will be asked to confirm it)",
            fingerprint
        ),
    };
    Ok(format!(
        "Zellij {} answers at {}: {}",
        report.version, url, certificate
    ))
}

pub fn poll_servers(servers: Vec<SavedRemoteServer>) -> Vec<PolledServer> {
    let queue = Mutex::new(servers.into_iter().enumerate());
    let answers: Mutex<BTreeMap<usize, PolledServer>> = Mutex::new(BTreeMap::new());
    thread::scope(|scope| {
        for _ in 0..REMOTE_WORKERS {
            scope.spawn(|| loop {
                let Some((index, server)) = queue.lock().ok().and_then(|mut q| q.next()) else {
                    break;
                };
                let polled = poll_server(server);
                if let Ok(mut answers) = answers.lock() {
                    answers.insert(index, polled);
                }
            });
        }
    });
    answers
        .into_inner()
        .unwrap_or_default()
        .into_values()
        .collect()
}

fn status_of(error: &RemoteError) -> RemoteServerStatus {
    match error {
        RemoteError::LoginNeeded | RemoteError::InvalidToken => RemoteServerStatus::LoginNeeded,
        RemoteError::CertificateChanged { .. } => RemoteServerStatus::CertificateChanged,
        _ => RemoteServerStatus::Offline,
    }
}

pub fn poll_server(server: SavedRemoteServer) -> PolledServer {
    let mut polled = PolledServer {
        server: server.clone(),
        status: RemoteServerStatus::Paused,
        read_only: false,
        last_error: None,
        sessions: vec![],
        attention: vec![],
    };
    if !server.polling {
        return polled;
    }
    let Some(session_token) = zellij_utils::remote_session_tokens::get_session_token(&server.url)
        .ok()
        .flatten()
    else {
        polled.status = RemoteServerStatus::LoginNeeded;
        return polled;
    };
    let trust = server.trust();
    let sessions: Result<RemoteSessionListResponse, RemoteError> = remote_http::get_json(
        &server.url,
        &trust,
        &session_token,
        remote_http::SESSION_LIST_PATH,
        CLIENT_KIND,
    );
    let sessions = match sessions {
        Ok(sessions) => sessions,
        Err(e) => {
            polled.status = status_of(&e);
            polled.last_error = Some(e.explain(&server.url));
            return polled;
        },
    };
    let attention: Result<RemoteAttentionResponse, RemoteError> = remote_http::get_json(
        &server.url,
        &trust,
        &session_token,
        remote_http::ATTENTION_PATH,
        CLIENT_KIND,
    );
    match attention {
        Ok(attention) => {
            polled.read_only = attention.read_only || sessions.read_only;
            polled.attention = attention
                .sessions
                .into_iter()
                .take(MAX_REMOTE_SESSIONS)
                .map(|(name, attention)| (clean_remote_text(&name), clean_attention(attention)))
                .filter(|(name, _)| !name.is_empty())
                .collect();
        },
        Err(RemoteError::Status(404)) => {
            polled.read_only = sessions.read_only;
            polled.last_error = Some("This server is too old to share its inbox".to_owned());
        },
        Err(e) => {
            polled.status = status_of(&e);
            polled.last_error = Some(e.explain(&server.url));
            return polled;
        },
    }
    polled.sessions = sessions
        .sessions
        .into_iter()
        .take(MAX_REMOTE_SESSIONS)
        .map(|session| session.cleaned())
        .filter(|session| !session.name.is_empty())
        .collect();
    polled.status = RemoteServerStatus::Online;
    polled
}

fn clean_item(mut item: AttentionItem) -> AttentionItem {
    item.tab_name = clean_remote_text(&item.tab_name);
    item.pane_title = clean_remote_text(&item.pane_title);
    let attention = &mut item.attention;
    attention.text = clean_remote_text(&attention.text);
    attention.detail.app = attention.detail.app.as_deref().map(clean_remote_text);
    attention.detail.title = attention.detail.title.as_deref().map(clean_remote_text);
    attention.detail.body = attention.detail.body.as_deref().map(clean_remote_text);
    if let Some(command) = attention.detail.command.as_mut() {
        command.text = clean_remote_text(&command.text);
    }
    if let Some(remembered) = attention.remembered.as_mut() {
        remembered.text = clean_remote_text(&remembered.text);
    }
    attention.detail.progress = attention.detail.progress.map(|p| p.min(100));
    item
}

pub fn clean_attention(mut attention: SessionAttention) -> SessionAttention {
    attention.items = attention
        .items
        .into_iter()
        .take(MAX_REMOTE_ITEMS_PER_SESSION)
        .map(clean_item)
        .collect();
    attention.top = attention.top.map(clean_item);
    attention
}

#[cfg(test)]
mod tests {
    use super::*;
    use zellij_utils::attention::{AttentionStatus, PaneAttention};
    use zellij_utils::data::PaneId;

    #[test]
    fn remote_attention_is_cleaned_and_bounded() {
        let item = AttentionItem {
            pane_id: PaneId::Terminal(1),
            tab_id: 0,
            tab_name: "t\u{1b}]0;evil\u{7}ab".to_owned(),
            pane_title: "p\u{202E}x".to_owned(),
            attention: PaneAttention {
                status: AttentionStatus::NeedsYou,
                text: "hi\u{1b}[2J".to_owned(),
                ..Default::default()
            },
        };
        let attention = SessionAttention {
            items: vec![item; MAX_REMOTE_ITEMS_PER_SESSION + 5],
            ..Default::default()
        };
        let cleaned = clean_attention(attention);
        assert_eq!(cleaned.items.len(), MAX_REMOTE_ITEMS_PER_SESSION);
        assert_eq!(cleaned.items[0].tab_name, "t]0;evilab");
        assert_eq!(cleaned.items[0].pane_title, "px");
        assert_eq!(cleaned.items[0].attention.text, "hi[2J");
    }

    #[test]
    fn a_paused_server_is_not_contacted() {
        let polled = poll_server(SavedRemoteServer {
            url: "https://192.0.2.1:9".to_owned(),
            name: "nowhere".to_owned(),
            polling: false,
            ..Default::default()
        });
        assert_eq!(polled.status, RemoteServerStatus::Paused);
    }

    #[test]
    fn errors_map_to_statuses() {
        assert_eq!(
            status_of(&RemoteError::LoginNeeded),
            RemoteServerStatus::LoginNeeded
        );
        assert_eq!(
            status_of(&RemoteError::CertificateChanged {
                expected: "A".to_owned(),
                found: "B".to_owned()
            }),
            RemoteServerStatus::CertificateChanged
        );
        assert_eq!(
            status_of(&RemoteError::Connect("x".to_owned())),
            RemoteServerStatus::Offline
        );
    }
}
