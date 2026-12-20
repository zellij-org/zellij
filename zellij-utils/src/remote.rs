use crate::attention::sanitize_display_text;
use crate::data::PaneId;
use serde::{Deserialize, Serialize};

pub const MAX_REMOTE_TEXT_CHARS: usize = 512;
pub const MAX_REMOTE_SESSIONS: usize = 256;
pub const MAX_REMOTE_ITEMS_PER_SESSION: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default)]
pub struct RemoteHost {
    pub url: String,
    pub name: String,
}

impl RemoteHost {
    pub fn new(url: impl Into<String>, name: impl Into<String>) -> Self {
        RemoteHost {
            url: url.into(),
            name: name.into(),
        }
    }
    pub fn label(&self) -> String {
        let name = clean_remote_text(&self.name);
        if !name.is_empty() {
            return name;
        }
        host_part(&self.url)
    }
    pub fn session_url(&self, session: &str) -> String {
        session_url(&self.url, session)
    }
}

pub fn host_part(url: &str) -> String {
    let without_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    clean_remote_text(without_scheme.split('/').next().unwrap_or(without_scheme))
}

pub fn session_url(server_url: &str, session: &str) -> String {
    let base = server_url.trim_end_matches('/');
    if session.is_empty() {
        base.to_owned()
    } else {
        format!("{}/{}", base, percent_encode_path(session))
    }
}

fn percent_encode_path(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            },
            other => encoded.push_str(&format!("%{:02X}", other)),
        }
    }
    encoded
}

pub const DEFAULT_WEB_SERVER_PORT: u16 = 8082;
pub const CONNECTION_LINE_PREFIX: &str = "zellij-remote";

pub fn normalize_server_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("The address is empty".to_owned());
    }
    let has_scheme = trimmed.starts_with("https://") || trimmed.starts_with("http://");
    let with_scheme = if has_scheme {
        trimmed.to_owned()
    } else {
        format!("https://{}", trimmed)
    };
    let parsed = url::Url::parse(&with_scheme).map_err(|e| format!("Invalid address: {}", e))?;
    if parsed.host_str().map(|h| h.is_empty()).unwrap_or(true) {
        return Err("The address has no host".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("The address must not contain a user name or password".to_owned());
    }
    let port = match parsed.port() {
        Some(port) => format!(":{}", port),
        None if !has_scheme => format!(":{}", DEFAULT_WEB_SERVER_PORT),
        None => String::new(),
    };
    let host = match parsed.host() {
        Some(url::Host::Ipv6(address)) => format!("[{}]", address),
        Some(host) => host.to_string(),
        None => return Err("The address has no host".to_owned()),
    };
    Ok(format!("{}://{}{}", parsed.scheme(), host, port))
}

pub fn is_plain_http(url: &str) -> bool {
    url.starts_with("http://")
}

pub fn is_loopback_url(url: &str) -> bool {
    match url::Url::parse(url)
        .ok()
        .and_then(|u| u.host().map(|h| h.to_owned()))
    {
        Some(url::Host::Domain(domain)) => domain == "localhost",
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

pub fn clean_remote_text(text: &str) -> String {
    sanitize_display_text(text)
        .chars()
        .take(MAX_REMOTE_TEXT_CHARS)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConnectionLine {
    pub url: String,
    pub token: String,
    pub fingerprint: Option<String>,
}

impl ConnectionLine {
    pub fn to_line(&self) -> String {
        let mut line = format!(
            "{} {} token={}",
            CONNECTION_LINE_PREFIX, self.url, self.token
        );
        if let Some(fingerprint) = self.fingerprint.as_ref() {
            line.push_str(&format!(" fingerprint={}", fingerprint));
        }
        line
    }
    pub fn parse(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace();
        if words.next()? != CONNECTION_LINE_PREFIX {
            return None;
        }
        let url = normalize_server_url(words.next()?).ok()?;
        let mut line = ConnectionLine {
            url,
            ..Default::default()
        };
        for word in words {
            if let Some(token) = word.strip_prefix("token=") {
                line.token = token.to_owned();
            } else if let Some(fingerprint) = word.strip_prefix("fingerprint=") {
                line.fingerprint = Some(fingerprint.to_owned());
            }
        }
        if line.token.is_empty() {
            return None;
        }
        Some(line)
    }
}

pub fn web_access_allowed(read_only: bool, shared: bool, sharing_disabled: bool) -> bool {
    if sharing_disabled {
        false
    } else if read_only {
        shared
    } else {
        true
    }
}

pub fn same_fingerprint(a: &str, b: &str) -> bool {
    let hex = |text: &str| -> String {
        text.chars()
            .filter(|c| c.is_ascii_hexdigit())
            .map(|c| c.to_ascii_uppercase())
            .collect()
    };
    !hex(a).is_empty() && hex(a) == hex(b)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct LocalWebServer {
    pub running: bool,
    pub url: Option<String>,
    pub fingerprint: Option<String>,
    pub loopback_only: bool,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum RemoteServerStatus {
    #[default]
    Connecting,
    Online,
    Offline,
    LoginNeeded,
    CertificateChanged,
    Paused,
}

impl RemoteServerStatus {
    pub fn label(&self) -> &'static str {
        match self {
            RemoteServerStatus::Connecting => "connecting",
            RemoteServerStatus::Online => "online",
            RemoteServerStatus::Offline => "offline",
            RemoteServerStatus::LoginNeeded => "login needed",
            RemoteServerStatus::CertificateChanged => "certificate changed",
            RemoteServerStatus::Paused => "paused",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RemotePaneSummary {
    pub id: u32,
    pub title: String,
    pub is_plugin: bool,
    #[serde(default)]
    pub is_focused: bool,
    #[serde(default)]
    pub is_floating: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RemoteTabSummary {
    pub position: usize,
    pub name: String,
    pub panes: Vec<RemotePaneSummary>,
    #[serde(default)]
    pub active: bool,
}

impl RemoteTabSummary {
    pub fn live_pane(&self) -> Option<&RemotePaneSummary> {
        let terminals = || self.panes.iter().filter(|pane| !pane.is_plugin);
        terminals()
            .find(|pane| pane.is_focused && !pane.is_floating)
            .or_else(|| terminals().find(|pane| pane.is_focused))
            .or_else(|| terminals().next())
    }
}

impl RemoteSessionSummary {
    pub fn live_tab(&self) -> Option<&RemoteTabSummary> {
        self.tabs
            .iter()
            .find(|tab| tab.active && tab.live_pane().is_some())
            .or_else(|| self.tabs.iter().find(|tab| tab.live_pane().is_some()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RemoteSessionSummary {
    pub name: String,
    pub web_clients_allowed: bool,
    pub tab_count: usize,
    pub pane_count: usize,
    pub connected_clients: usize,
    pub creation_secs_ago: u64,
    #[serde(default)]
    pub tabs: Vec<RemoteTabSummary>,
}

impl RemoteSessionSummary {
    pub fn cleaned(mut self) -> Self {
        self.name = clean_remote_text(&self.name);
        for tab in self.tabs.iter_mut() {
            tab.name = clean_remote_text(&tab.name);
            for pane in tab.panes.iter_mut() {
                pane.title = clean_remote_text(&pane.title);
            }
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RemoteServerInfo {
    pub host: RemoteHost,
    pub status: RemoteServerStatus,
    pub read_only: bool,
    pub fingerprint: Option<String>,
    pub insecure: bool,
    pub polling: bool,
    pub last_error: Option<String>,
    pub sessions: Vec<RemoteSessionSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct IncomingConnection {
    pub id: String,
    pub token_name: String,
    pub read_only: bool,
    pub address: String,
    pub kind: String,
    pub session: Option<String>,
    pub connected_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct IncomingToken {
    pub name: String,
    pub read_only: bool,
    pub created_at: String,
    pub last_seen: Option<String>,
    pub connections: Vec<IncomingConnection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RemoteConnections {
    pub servers: Vec<RemoteServerInfo>,
    pub incoming: Vec<IncomingToken>,
    pub web_server_running: bool,
    pub notice: Option<String>,
    pub new_token: Option<NewToken>,
    #[serde(default)]
    pub busy: Option<String>,
    #[serde(default)]
    pub pending_trust: Option<PendingTrust>,
    #[serde(default)]
    pub outcome: Option<RemoteOutcome>,
    #[serde(default)]
    pub local_server: LocalWebServer,
    #[serde(default)]
    pub shared_sessions: std::collections::BTreeMap<String, bool>,
    #[serde(default)]
    pub test_result: Option<RemoteOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct PendingTrust {
    pub url: String,
    pub fingerprint: String,
    pub changed: bool,
    #[serde(default)]
    pub expected: Option<String>,
}

impl PendingTrust {
    pub fn matches_expected(&self) -> Option<bool> {
        self.expected
            .as_ref()
            .map(|expected| same_fingerprint(expected, &self.fingerprint))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RemoteOutcome {
    pub id: u64,
    pub url: String,
    pub ok: bool,
    pub message: String,
}

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<hidden>")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct NewToken {
    pub name: String,
    pub token: String,
    pub read_only: bool,
}

impl RemoteConnections {
    pub fn server(&self, url: &str) -> Option<&RemoteServerInfo> {
        self.servers.iter().find(|s| s.host.url == url)
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
    pub fn from_json(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RemotePaneAction {
    MarkSeen,
    ToggleMute,
    ToggleIgnoreOutput,
    ToggleWatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RemoteAttentionAction {
    Pane {
        session: String,
        pane_id: PaneId,
        action: RemotePaneAction,
    },
    MarkAllSeen {
        session: Option<String>,
    },
}

impl RemoteAttentionAction {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
    pub fn from_json(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RemoteCommand {
    Refresh,
    AddServer {
        url: String,
        name: String,
        token: Secret,
        #[serde(default)]
        expected_fingerprint: Option<String>,
    },
    TestServer {
        url: String,
    },
    StartWebServer,
    StopWebServer,
    SetSharing {
        session: String,
        share: bool,
    },
    ForgetServer {
        url: String,
    },
    RenameServer {
        url: String,
        name: String,
    },
    LogInAgain {
        url: String,
        token: Secret,
    },
    TrustCertificate {
        url: String,
        trust: bool,
    },
    SetPolling {
        url: String,
        polling: bool,
    },
    BlockToken {
        name: String,
    },
    DisconnectConnection {
        id: String,
    },
    CreateToken {
        name: Option<String>,
        read_only: bool,
    },
    DismissNewToken,
    Attention {
        url: String,
        action: RemoteAttentionAction,
    },
    Switch {
        url: String,
        session: String,
        pane_id: Option<PaneId>,
    },
}

impl RemoteCommand {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
    pub fn from_json(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RemoteAttentionResponse {
    pub read_only: bool,
    pub sessions: Vec<(String, crate::attention::SessionAttention)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RemoteSessionListResponse {
    #[serde(default)]
    pub read_only: bool,
    pub sessions: Vec<RemoteSessionSummary>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_normalized_to_scheme_host_and_port() {
        assert_eq!(
            normalize_server_url("box.lan:8082").unwrap(),
            "https://box.lan:8082"
        );
        assert_eq!(
            normalize_server_url("https://box.lan:8082/some/session?x=1").unwrap(),
            "https://box.lan:8082"
        );
        assert_eq!(
            normalize_server_url("http://127.0.0.1:8082").unwrap(),
            "http://127.0.0.1:8082"
        );
        assert!(normalize_server_url("https://user:pw@box.lan").is_err());
        assert!(normalize_server_url("").is_err());
    }

    #[test]
    fn sharing_limits_read_only_tokens_and_disabled_refuses_everyone() {
        assert!(web_access_allowed(false, false, false));
        assert!(web_access_allowed(false, true, false));
        assert!(!web_access_allowed(false, false, true));
        assert!(web_access_allowed(true, true, false));
        assert!(!web_access_allowed(true, false, false));
        assert!(!web_access_allowed(true, true, true));
    }

    #[test]
    fn a_bare_host_gets_https_and_the_web_server_port() {
        assert_eq!(
            normalize_server_url("box.lan").unwrap(),
            "https://box.lan:8082"
        );
        assert_eq!(
            normalize_server_url("https://box.lan").unwrap(),
            "https://box.lan"
        );
        assert_eq!(
            normalize_server_url("10.0.0.2:9000").unwrap(),
            "https://10.0.0.2:9000"
        );
    }

    #[test]
    fn a_connection_line_round_trips_and_rejects_other_text() {
        let line = ConnectionLine {
            url: "https://box.lan:8082".to_owned(),
            token: "abc-123".to_owned(),
            fingerprint: Some("AB:CD".to_owned()),
        };
        assert_eq!(ConnectionLine::parse(&line.to_line()), Some(line.clone()));
        assert_eq!(
            ConnectionLine::parse(&format!("  {}\n", line.to_line())),
            Some(line)
        );
        assert_eq!(ConnectionLine::parse("https://box.lan:8082"), None);
        assert_eq!(ConnectionLine::parse("zellij-remote https://box"), None);
        assert!(same_fingerprint("ab:cd", "AB CD"));
        assert!(!same_fingerprint("ab:cd", "AB:CE"));
        assert!(!same_fingerprint("", ""));
    }

    #[test]
    fn session_urls_escape_the_session_name() {
        assert_eq!(
            session_url("https://box:1/", "a b/c"),
            "https://box:1/a%20b%2Fc"
        );
    }

    #[test]
    fn remote_text_is_cleaned_and_bounded() {
        let long = "x".repeat(MAX_REMOTE_TEXT_CHARS * 2);
        assert_eq!(
            clean_remote_text(&long).chars().count(),
            MAX_REMOTE_TEXT_CHARS
        );
        assert_eq!(clean_remote_text("a\u{1b}[31mb\u{202E}c"), "a[31mbc");
    }

    #[test]
    fn the_previewed_pane_is_the_focused_terminal_of_the_active_tab() {
        let pane =
            |id: u32, is_plugin: bool, is_focused: bool, is_floating: bool| RemotePaneSummary {
                id,
                title: String::new(),
                is_plugin,
                is_focused,
                is_floating,
            };
        let session = RemoteSessionSummary {
            tabs: vec![
                RemoteTabSummary {
                    position: 0,
                    panes: vec![pane(1, false, true, false)],
                    ..Default::default()
                },
                RemoteTabSummary {
                    position: 1,
                    active: true,
                    panes: vec![
                        pane(2, true, true, false),
                        pane(3, false, false, false),
                        pane(4, false, true, true),
                        pane(5, false, true, false),
                    ],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let tab = session.live_tab().unwrap();
        assert_eq!(tab.position, 1);
        assert_eq!(tab.live_pane().unwrap().id, 5);
        let plugins_only = RemoteTabSummary {
            active: true,
            panes: vec![pane(9, true, true, false)],
            ..Default::default()
        };
        assert!(plugins_only.live_pane().is_none());
    }

    #[test]
    fn a_token_is_never_printed_in_logs() {
        let command = RemoteCommand::AddServer {
            url: "https://box".to_owned(),
            name: String::new(),
            token: Secret("very-secret".to_owned()),
            expected_fingerprint: None,
        };
        assert!(!format!("{:?}", command).contains("very-secret"));
        let round_trip = RemoteCommand::from_json(&command.to_json()).unwrap();
        assert_eq!(round_trip, command);
    }

    #[test]
    fn loopback_detection() {
        assert!(is_loopback_url("http://127.0.0.1:8082"));
        assert!(is_loopback_url("http://localhost:8082"));
        assert!(is_loopback_url("http://[::1]:8082"));
        assert!(!is_loopback_url("http://10.0.0.2:8082"));
    }
}
