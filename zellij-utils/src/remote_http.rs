use crate::remote_servers::SavedRemoteServer;
use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const LOGIN_PATH: &str = "/command/login";
pub const SESSION_PATH: &str = "/session";
pub const SESSION_LIST_PATH: &str = "/session-list";
pub const ATTENTION_PATH: &str = "/attention";
pub const ATTENTION_ACTION_PATH: &str = "/attention/action";
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub const CLIENT_KIND_HEADER: &str = "X-Zellij-Client";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    Pinned(String),
    CaFile(PathBuf),
    System,
    Insecure,
}

impl Trust {
    pub fn from_saved(server: &SavedRemoteServer) -> Self {
        if server.insecure {
            Trust::Insecure
        } else if let Some(fingerprint) = server.fingerprint.as_ref() {
            Trust::Pinned(fingerprint.clone())
        } else if let Some(ca_cert) = server.ca_cert.as_ref() {
            Trust::CaFile(ca_cert.clone())
        } else {
            Trust::System
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteError {
    Connect(String),
    Tls(String),
    CertificateChanged { expected: String, found: String },
    Protocol(String),
    TooLarge,
    InvalidToken,
    LoginNeeded,
    Forbidden,
    Status(u16),
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RemoteError::Connect(e) => write!(f, "Could not connect: {}", e),
            RemoteError::Tls(e) => write!(f, "Secure connection failed: {}", e),
            RemoteError::CertificateChanged { expected, found } => write!(
                f,
                "The server certificate changed (expected {}, got {})",
                expected, found
            ),
            RemoteError::Protocol(e) => write!(f, "Unexpected answer: {}", e),
            RemoteError::TooLarge => write!(f, "The answer was too large"),
            RemoteError::InvalidToken => write!(f, "The token was not accepted"),
            RemoteError::LoginNeeded => write!(f, "The login expired or was revoked"),
            RemoteError::Forbidden => write!(f, "This token is read-only"),
            RemoteError::Status(status) => write!(f, "The server answered with status {}", status),
        }
    }
}

impl std::error::Error for RemoteError {}

impl RemoteError {
    pub fn explain(&self, server_url: &str) -> String {
        let place = server_url
            .strip_prefix("https://")
            .or_else(|| server_url.strip_prefix("http://"))
            .unwrap_or(server_url)
            .trim_end_matches('/')
            .to_owned();
        let host = place
            .rsplit_once(':')
            .map(|(host, _)| host)
            .unwrap_or(&place)
            .to_owned();
        match self {
            RemoteError::Connect(e) => {
                let lower = e.to_lowercase();
                if lower.contains("refused") {
                    format!(
                        "Nothing is listening at {}. Is `zellij web` running there, and on that port?",
                        place
                    )
                } else if lower.contains("timed out") || lower.contains("timeout") {
                    format!(
                        "No answer from {}: wrong address, or a firewall is in the way.",
                        host
                    )
                } else if lower.contains("lookup")
                    || lower.contains("name or service")
                    || lower.contains("no address")
                    || lower.contains("nodename")
                {
                    format!("Unknown host {}.", host)
                } else if lower.contains("unreachable") {
                    format!("{} cannot be reached from this machine.", host)
                } else {
                    format!("Could not connect to {}: {}", place, e)
                }
            },
            RemoteError::Tls(e) => {
                let lower = e.to_lowercase();
                if lower.contains("content") || lower.contains("corrupt") || lower.contains("http") {
                    format!(
                        "{} does not answer in https. If it serves plain http, use http:// (allowed only for this machine).",
                        place
                    )
                } else if lower.contains("unknownissuer") || lower.contains("unknown issuer") {
                    "Its certificate is not signed by an authority this machine trusts.".to_owned()
                } else {
                    format!("The secure connection to {} failed: {}", place, e)
                }
            },
            RemoteError::InvalidToken => {
                "The token was not accepted: mistyped, or revoked on that machine.".to_owned()
            },
            RemoteError::LoginNeeded => {
                "The login expired or was revoked there. Log in again with a new token.".to_owned()
            },
            RemoteError::CertificateChanged { .. } => format!(
                "The certificate of {} changed since it was added. Log in again to check the new one.",
                place
            ),
            RemoteError::Status(404) => {
                format!("{} answered, but it does not look like a Zellij web server.", place)
            },
            other => other.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub version: String,
    pub fingerprint: Option<String>,
    pub trusted_by_system: bool,
}

pub fn probe(server_url: &str) -> Result<ProbeReport, RemoteError> {
    let response = send(
        server_url,
        &Trust::Insecure,
        &Request::get("/info/version"),
        DEFAULT_TIMEOUT,
        64 * 1024,
    )?;
    if response.status != 200 {
        return Err(RemoteError::Status(response.status));
    }
    let version = String::from_utf8_lossy(&response.body).trim().to_owned();
    if version.is_empty() || version.len() > 64 || version.contains('<') {
        return Err(RemoteError::Status(404));
    }
    let fingerprint = probe_fingerprint(server_url, DEFAULT_TIMEOUT)?;
    let trusted_by_system = fingerprint.is_some() && system_trusts(server_url, DEFAULT_TIMEOUT);
    Ok(ProbeReport {
        version,
        fingerprint,
        trusted_by_system,
    })
}

pub fn fingerprint_of(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    digest
        .iter()
        .map(|byte| format!("{:02X}", byte))
        .collect::<Vec<_>>()
        .join(":")
}

pub fn fingerprint_of_pem_file(path: &std::path::Path) -> Result<String, String> {
    let pem = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut cursor = std::io::Cursor::new(pem);
    let first = rustls_pemfile::certs(&mut cursor)
        .next()
        .ok_or_else(|| "No certificate found in the file".to_owned())?
        .map_err(|e| e.to_string())?;
    Ok(fingerprint_of(first.as_ref()))
}

pub fn normalize_fingerprint(fingerprint: &str) -> String {
    let hex: String = fingerprint
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    hex.as_bytes()
        .chunks(2)
        .map(|pair| String::from_utf8_lossy(pair).to_string())
        .collect::<Vec<_>>()
        .join(":")
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

#[derive(Debug)]
struct FingerprintVerifier {
    expected: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl rustls::client::danger::ServerCertVerifier for FingerprintVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls_pki_types::CertificateDer<'_>,
        _intermediates: &[rustls_pki_types::CertificateDer<'_>],
        _server_name: &rustls_pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls_pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let found = fingerprint_of(end_entity.as_ref());
        if let Ok(mut seen) = self.seen.lock() {
            *seen = Some(found.clone());
        }
        match self.expected.as_ref() {
            Some(expected) if normalize_fingerprint(expected) != found => Err(
                rustls::Error::General(format!("certificate fingerprint mismatch: {}", found)),
            ),
            _ => Ok(rustls::client::danger::ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub struct TlsSetup {
    pub config: Arc<rustls::ClientConfig>,
    pub seen_fingerprint: Arc<Mutex<Option<String>>>,
}

pub fn tls_config(trust: &Trust) -> Result<TlsSetup, RemoteError> {
    let provider = provider();
    let seen = Arc::new(Mutex::new(None));
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| RemoteError::Tls(e.to_string()))?;
    let config = match trust {
        Trust::Pinned(expected) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(FingerprintVerifier {
                expected: Some(expected.clone()),
                seen: seen.clone(),
                provider,
            }))
            .with_no_client_auth(),
        Trust::Insecure => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(FingerprintVerifier {
                expected: None,
                seen: seen.clone(),
                provider,
            }))
            .with_no_client_auth(),
        Trust::CaFile(path) => {
            let pem = std::fs::read(path).map_err(|e| RemoteError::Tls(e.to_string()))?;
            let mut cursor = std::io::Cursor::new(pem);
            let mut roots = rustls::RootCertStore::empty();
            for cert in rustls_pemfile::certs(&mut cursor).filter_map(|c| c.ok()) {
                roots
                    .add(cert)
                    .map_err(|e| RemoteError::Tls(e.to_string()))?;
            }
            builder.with_root_certificates(roots).with_no_client_auth()
        },
        Trust::System => {
            let native = rustls_native_certs::load_native_certs();
            let mut roots = rustls::RootCertStore::empty();
            roots.add_parsable_certificates(native.certs);
            builder.with_root_certificates(roots).with_no_client_auth()
        },
    };
    Ok(TlsSetup {
        config: Arc::new(config),
        seen_fingerprint: seen,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub is_tls: bool,
    pub host: String,
    pub port: u16,
    pub host_header: String,
}

impl Endpoint {
    pub fn parse(server_url: &str) -> Result<Self, RemoteError> {
        let parsed =
            url::Url::parse(server_url).map_err(|e| RemoteError::Connect(e.to_string()))?;
        let is_tls = match parsed.scheme() {
            "https" => true,
            "http" => false,
            other => {
                return Err(RemoteError::Connect(format!(
                    "unsupported scheme {}",
                    other
                )))
            },
        };
        let host = match parsed.host() {
            Some(url::Host::Domain(domain)) => domain.to_owned(),
            Some(url::Host::Ipv4(address)) => address.to_string(),
            Some(url::Host::Ipv6(address)) => address.to_string(),
            None => return Err(RemoteError::Connect("no host".to_owned())),
        };
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| RemoteError::Connect("no port".to_owned()))?;
        let host_header = match parsed.port() {
            Some(port) => format!("{}:{}", parsed.host_str().unwrap_or(&host), port),
            None => parsed.host_str().unwrap_or(&host).to_owned(),
        };
        Ok(Endpoint {
            is_tls,
            host,
            port,
            host_header,
        })
    }
    pub fn server_name(&self) -> Result<rustls_pki_types::ServerName<'static>, RemoteError> {
        rustls_pki_types::ServerName::try_from(self.host.clone())
            .map_err(|e| RemoteError::Tls(e.to_string()))
    }
    fn addresses(&self) -> Result<Vec<SocketAddr>, RemoteError> {
        (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map(|addresses| addresses.collect())
            .map_err(|e| RemoteError::Connect(e.to_string()))
    }
    fn connect(&self, timeout: Duration) -> Result<TcpStream, RemoteError> {
        let mut last_error = RemoteError::Connect("the host has no address".to_owned());
        for address in self.addresses()? {
            match TcpStream::connect_timeout(&address, timeout) {
                Ok(stream) => {
                    let _ = stream.set_read_timeout(Some(timeout));
                    let _ = stream.set_write_timeout(Some(timeout));
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                },
                Err(e) => last_error = RemoteError::Connect(e.to_string()),
            }
        }
        Err(last_error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    pub fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("set-cookie"))
            .filter_map(|(_, value)| {
                let first = value.split(';').next()?.trim();
                let (key, value) = first.split_once('=')?;
                if key.trim() == name && !value.trim().is_empty() {
                    Some(value.trim().to_owned())
                } else {
                    None
                }
            })
            .last()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub cookie: Option<String>,
    pub body: Option<Vec<u8>>,
    pub client_kind: Option<String>,
}

impl Request {
    pub fn get(path: impl Into<String>) -> Self {
        Request {
            method: "GET".to_owned(),
            path: path.into(),
            ..Default::default()
        }
    }
    pub fn post(path: impl Into<String>, body: Vec<u8>) -> Self {
        Request {
            method: "POST".to_owned(),
            path: path.into(),
            body: Some(body),
            ..Default::default()
        }
    }
    pub fn with_session_token(mut self, session_token: &str) -> Self {
        self.cookie = Some(format!("session_token={}", session_token));
        self
    }
    pub fn with_client_kind(mut self, kind: &str) -> Self {
        self.client_kind = Some(kind.to_owned());
        self
    }
    fn encode(&self, endpoint: &Endpoint) -> Vec<u8> {
        let mut head = format!(
            "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: application/json\r\nUser-Agent: zellij-remote/{}\r\n",
            self.method,
            self.path,
            endpoint.host_header,
            crate::consts::VERSION
        );
        if let Some(cookie) = self.cookie.as_ref() {
            head.push_str(&format!("Cookie: {}\r\n", cookie));
        }
        if let Some(kind) = self.client_kind.as_ref() {
            head.push_str(&format!("{}: {}\r\n", CLIENT_KIND_HEADER, kind));
        }
        let body = self.body.clone().unwrap_or_default();
        if self.body.is_some() {
            head.push_str("Content-Type: application/json\r\n");
        }
        head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
        let mut bytes = head.into_bytes();
        bytes.extend(body);
        bytes
    }
}

fn read_bounded(stream: &mut dyn Read, max: usize) -> Result<Vec<u8>, RemoteError> {
    let mut received = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                received.extend_from_slice(&buffer[..count]);
                if received.len() > max {
                    return Err(RemoteError::TooLarge);
                }
                if response_is_complete(&received) {
                    break;
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e)
                if e.kind() == std::io::ErrorKind::UnexpectedEof
                    || e.kind() == std::io::ErrorKind::ConnectionAborted =>
            {
                break
            },
            Err(e) => return Err(RemoteError::Connect(e.to_string())),
        }
    }
    Ok(received)
}

fn header_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
}

fn response_is_complete(bytes: &[u8]) -> bool {
    let Some(end) = header_end(bytes) else {
        return false;
    };
    let head = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
    for line in head.lines() {
        if let Some(value) = line.strip_prefix("content-length:") {
            if let Ok(length) = value.trim().parse::<usize>() {
                return bytes.len() >= end + length;
            }
        }
        if line.starts_with("transfer-encoding:") && line.contains("chunked") {
            return bytes[end..].windows(5).any(|w| w == b"0\r\n\r\n");
        }
    }
    false
}

fn decode_chunked(mut body: &[u8]) -> Result<Vec<u8>, RemoteError> {
    let mut decoded = Vec::new();
    loop {
        let line_end = body
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| RemoteError::Protocol("broken chunk".to_owned()))?;
        let size_text = String::from_utf8_lossy(&body[..line_end]);
        let size_text = size_text.split(';').next().unwrap_or("").trim().to_owned();
        let size = usize::from_str_radix(&size_text, 16)
            .map_err(|_| RemoteError::Protocol("broken chunk size".to_owned()))?;
        body = &body[line_end + 2..];
        if size == 0 {
            return Ok(decoded);
        }
        if body.len() < size + 2 {
            return Err(RemoteError::Protocol("truncated chunk".to_owned()));
        }
        decoded.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
}

pub fn parse_response(bytes: &[u8]) -> Result<Response, RemoteError> {
    let end = header_end(bytes).ok_or_else(|| RemoteError::Protocol("no headers".to_owned()))?;
    let head = String::from_utf8_lossy(&bytes[..end - 4]).to_string();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| RemoteError::Protocol("no status".to_owned()))?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            Some((key.trim().to_owned(), value.trim().to_owned()))
        })
        .collect();
    let raw_body = &bytes[end..];
    let chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    let body = if chunked {
        decode_chunked(raw_body)?
    } else {
        let length = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse::<usize>().ok());
        match length {
            Some(length) if raw_body.len() >= length => raw_body[..length].to_vec(),
            Some(_) => return Err(RemoteError::Protocol("truncated body".to_owned())),
            None => raw_body.to_vec(),
        }
    };
    Ok(Response {
        status,
        headers,
        body,
    })
}

fn map_tls_error(
    error: std::io::Error,
    seen: &Arc<Mutex<Option<String>>>,
    trust: &Trust,
) -> RemoteError {
    if let Trust::Pinned(expected) = trust {
        if let Some(found) = seen.lock().ok().and_then(|seen| seen.clone()) {
            if normalize_fingerprint(expected) != found {
                return RemoteError::CertificateChanged {
                    expected: normalize_fingerprint(expected),
                    found,
                };
            }
        }
    }
    RemoteError::Tls(error.to_string())
}

pub fn send(
    server_url: &str,
    trust: &Trust,
    request: &Request,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Response, RemoteError> {
    let endpoint = Endpoint::parse(server_url)?;
    let mut tcp = endpoint.connect(timeout)?;
    let encoded = request.encode(&endpoint);
    let received = if endpoint.is_tls {
        let setup = tls_config(trust)?;
        let connection =
            rustls::ClientConnection::new(setup.config.clone(), endpoint.server_name()?)
                .map_err(|e| RemoteError::Tls(e.to_string()))?;
        let mut tls = rustls::StreamOwned::new(connection, tcp);
        tls.write_all(&encoded)
            .and_then(|_| tls.flush())
            .map_err(|e| map_tls_error(e, &setup.seen_fingerprint, trust))?;
        read_bounded(&mut tls, max_bytes)?
    } else {
        tcp.write_all(&encoded)
            .and_then(|_| tcp.flush())
            .map_err(|e| RemoteError::Connect(e.to_string()))?;
        read_bounded(&mut tcp, max_bytes)?
    };
    parse_response(&received)
}

pub fn probe_fingerprint(
    server_url: &str,
    timeout: Duration,
) -> Result<Option<String>, RemoteError> {
    let endpoint = Endpoint::parse(server_url)?;
    if !endpoint.is_tls {
        return Ok(None);
    }
    let tcp = endpoint.connect(timeout)?;
    let setup = tls_config(&Trust::Insecure)?;
    let mut connection =
        rustls::ClientConnection::new(setup.config.clone(), endpoint.server_name()?)
            .map_err(|e| RemoteError::Tls(e.to_string()))?;
    let mut tcp = tcp;
    while connection.is_handshaking() {
        connection
            .complete_io(&mut tcp)
            .map_err(|e| RemoteError::Tls(e.to_string()))?;
    }
    let found = setup
        .seen_fingerprint
        .lock()
        .ok()
        .and_then(|seen| seen.clone());
    found
        .map(Some)
        .ok_or_else(|| RemoteError::Tls("the server sent no certificate".to_owned()))
}

pub fn system_trusts(server_url: &str, timeout: Duration) -> bool {
    send(
        server_url,
        &Trust::System,
        &Request::get("/info/version"),
        timeout,
        64 * 1024,
    )
    .map(|response| response.status == 200)
    .unwrap_or(false)
}

#[derive(Serialize)]
struct LoginBody<'a> {
    auth_token: &'a str,
    remember_me: bool,
}

pub fn login(server_url: &str, trust: &Trust, auth_token: &str) -> Result<String, RemoteError> {
    let body = serde_json::to_vec(&LoginBody {
        auth_token,
        remember_me: true,
    })
    .map_err(|e| RemoteError::Protocol(e.to_string()))?;
    let response = send(
        server_url,
        trust,
        &Request::post(LOGIN_PATH, body),
        DEFAULT_TIMEOUT,
        64 * 1024,
    )?;
    match response.status {
        200 => response
            .cookie("session_token")
            .ok_or_else(|| RemoteError::Protocol("no session cookie".to_owned())),
        401 => Err(RemoteError::InvalidToken),
        status => Err(RemoteError::Status(status)),
    }
}

fn check_status(response: &Response) -> Result<(), RemoteError> {
    match response.status {
        200..=299 => Ok(()),
        401 => Err(RemoteError::LoginNeeded),
        403 => Err(RemoteError::Forbidden),
        status => Err(RemoteError::Status(status)),
    }
}

pub fn get_json<T: DeserializeOwned>(
    server_url: &str,
    trust: &Trust,
    session_token: &str,
    path: &str,
    client_kind: &str,
) -> Result<T, RemoteError> {
    let response = send(
        server_url,
        trust,
        &Request::get(path)
            .with_session_token(session_token)
            .with_client_kind(client_kind),
        DEFAULT_TIMEOUT,
        MAX_RESPONSE_BYTES,
    )?;
    check_status(&response)?;
    serde_json::from_slice(&response.body).map_err(|e| RemoteError::Protocol(e.to_string()))
}

pub fn post_json<B: Serialize>(
    server_url: &str,
    trust: &Trust,
    session_token: &str,
    path: &str,
    body: &B,
    client_kind: &str,
) -> Result<Response, RemoteError> {
    let body = serde_json::to_vec(body).map_err(|e| RemoteError::Protocol(e.to_string()))?;
    let response = send(
        server_url,
        trust,
        &Request::post(path, body)
            .with_session_token(session_token)
            .with_client_kind(client_kind),
        DEFAULT_TIMEOUT,
        MAX_RESPONSE_BYTES,
    )?;
    check_status(&response)?;
    Ok(response)
}

#[derive(serde::Deserialize)]
struct NewClientResponse {
    web_client_id: String,
    #[serde(default)]
    is_read_only: bool,
}

pub fn create_web_client(
    server_url: &str,
    trust: &Trust,
    session_token: &str,
    session: &str,
    watch_only: bool,
    client_kind: &str,
) -> Result<(String, bool), RemoteError> {
    let mut query = vec![];
    if !session.is_empty() {
        query.push(format!("session={}", encode_query(session)));
    }
    if watch_only {
        query.push("read_only=true".to_owned());
    }
    let path = if query.is_empty() {
        SESSION_PATH.to_owned()
    } else {
        format!("{}?{}", SESSION_PATH, query.join("&"))
    };
    let response = post_json(
        server_url,
        trust,
        session_token,
        &path,
        &serde_json::json!({}),
        client_kind,
    )?;
    let parsed: NewClientResponse =
        serde_json::from_slice(&response.body).map_err(|e| RemoteError::Protocol(e.to_string()))?;
    Ok((parsed.web_client_id, parsed.is_read_only))
}

pub fn encode_query(text: &str) -> String {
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

pub fn saved_login(server_url: &str) -> Option<(SavedRemoteServer, String)> {
    let base = crate::remote::normalize_server_url(server_url).ok()?;
    let token = crate::remote_session_tokens::get_session_token(&base)
        .ok()
        .flatten()?;
    let server = crate::remote_servers::get_server(&base)
        .ok()
        .flatten()
        .unwrap_or_else(|| SavedRemoteServer {
            url: base.clone(),
            name: crate::remote::host_part(&base),
            polling: false,
            ..Default::default()
        });
    Some((server, token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_response_is_parsed() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nSet-Cookie: a=1; Path=/\r\nSet-Cookie: session_token=abc; HttpOnly\r\n\r\nhi";
        let response = parse_response(raw).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hi");
        assert_eq!(response.cookie("session_token").as_deref(), Some("abc"));
        assert_eq!(response.cookie("a").as_deref(), Some("1"));
        assert!(response_is_complete(raw));
    }

    #[test]
    fn a_chunked_response_is_decoded() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        assert!(response_is_complete(raw));
        assert_eq!(parse_response(raw).unwrap().body, b"abcde");
    }

    #[test]
    fn a_truncated_body_is_refused() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort";
        assert!(!response_is_complete(raw));
        assert!(parse_response(raw).is_err());
    }

    #[test]
    fn connection_problems_are_explained_in_plain_words() {
        let url = "https://127.0.0.1:8089";
        assert_eq!(
            RemoteError::Connect("Connection refused (os error 111)".to_owned()).explain(url),
            "Nothing is listening at 127.0.0.1:8089. Is `zellij web` running there, and on that port?"
        );
        assert!(RemoteError::Connect("connection timed out".to_owned())
            .explain(url)
            .starts_with("No answer from 127.0.0.1"));
        assert!(RemoteError::InvalidToken.explain(url).contains("mistyped"));
        assert!(
            RemoteError::Tls("received corrupt message of type InvalidContentType".to_owned())
                .explain(url)
                .contains("http://")
        );
    }

    #[test]
    fn fingerprints_are_normalized() {
        assert_eq!(normalize_fingerprint("ab cd:EF-01"), "AB:CD:EF:01");
        assert_eq!(fingerprint_of(b"").len(), 32 * 3 - 1);
    }

    #[test]
    fn endpoints_keep_the_host_header_and_resolve_ipv6() {
        let endpoint = Endpoint::parse("https://[::1]:8082").unwrap();
        assert_eq!(endpoint.host, "::1");
        assert_eq!(endpoint.host_header, "[::1]:8082");
        assert!(endpoint.is_tls);
        let plain = Endpoint::parse("http://box.lan").unwrap();
        assert_eq!(plain.port, 80);
        assert_eq!(plain.host_header, "box.lan");
    }

    #[test]
    fn the_pinned_verifier_refuses_another_certificate() {
        use rustls::client::danger::ServerCertVerifier;
        let verifier = FingerprintVerifier {
            expected: Some(fingerprint_of(b"one")),
            seen: Arc::new(Mutex::new(None)),
            provider: provider(),
        };
        let name = rustls_pki_types::ServerName::try_from("box.lan").unwrap();
        let now = rustls_pki_types::UnixTime::now();
        let other = rustls_pki_types::CertificateDer::from(b"two".to_vec());
        assert!(verifier
            .verify_server_cert(&other, &[], &name, &[], now)
            .is_err());
        let same = rustls_pki_types::CertificateDer::from(b"one".to_vec());
        assert!(verifier
            .verify_server_cert(&same, &[], &name, &[], now)
            .is_ok());
    }
}
