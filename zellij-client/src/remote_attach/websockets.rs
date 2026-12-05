use super::config::{WS_CONTROL_ENDPOINT, WS_TERMINAL_ENDPOINT};
use super::http_client::HttpClientWithCookies;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;

// -- MaybeTls stream enum -------------------------------------------------

/// A TCP stream that may or may not be wrapped in TLS.
pub enum MaybeTls {
    Plain(TcpStream),
    Tls(tokio_rustls::client::TlsStream<TcpStream>),
}

impl AsyncRead for MaybeTls {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTls::Plain(s) => Pin::new(s).poll_read(cx, buf),
            MaybeTls::Tls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for MaybeTls {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            MaybeTls::Plain(s) => Pin::new(s).poll_write(cx, buf),
            MaybeTls::Tls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTls::Plain(s) => Pin::new(s).poll_flush(cx),
            MaybeTls::Tls(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            MaybeTls::Plain(s) => Pin::new(s).poll_shutdown(cx),
            MaybeTls::Tls(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

// -- NoVerifier (for --insecure mode) --------------------------------------

#[derive(Debug)]
struct NoVerifier;

impl rustls::client::danger::ServerCertVerifier for NoVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls_pki_types::CertificateDer<'_>,
        _intermediates: &[rustls_pki_types::CertificateDer<'_>],
        _server_name: &rustls_pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls_pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls_pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &rustls_pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

// -- TLS config builder ----------------------------------------------------

fn build_tls_config(
    ca_cert: Option<&Path>,
    insecure: bool,
) -> Result<Arc<rustls::ClientConfig>, Box<dyn std::error::Error>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());

    if insecure {
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerifier))
            .with_no_client_auth();
        Ok(Arc::new(config))
    } else if let Some(ca_path) = ca_cert {
        let ca_pem = std::fs::read(ca_path)?;
        let mut cursor = std::io::Cursor::new(ca_pem);
        let certs: Vec<rustls_pki_types::CertificateDer<'static>> =
            rustls_pemfile::certs(&mut cursor)
                .filter_map(|r| r.ok())
                .collect();
        let mut root_store = rustls::RootCertStore::empty();
        for cert in certs {
            root_store.add(cert)?;
        }
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_root_certificates(root_store)
            .with_no_client_auth();
        Ok(Arc::new(config))
    } else {
        let native_certs = rustls_native_certs::load_native_certs();
        for err in &native_certs.errors {
            log::warn!("Error loading native certificate: {}", err);
        }
        let mut root_store = rustls::RootCertStore::empty();
        root_store.add_parsable_certificates(native_certs.certs);
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_root_certificates(root_store)
            .with_no_client_auth();
        Ok(Arc::new(config))
    }
}

// -- WebSocket connection helpers ------------------------------------------

async fn connect_ws(
    request: tokio_tungstenite::tungstenite::http::Request<()>,
    host: &str,
    port: u16,
    tls_config: Option<Arc<rustls::ClientConfig>>,
) -> Result<WebSocketStream<MaybeTls>, Box<dyn std::error::Error>> {
    let tcp_stream = TcpStream::connect((host, port)).await?;

    let stream = if let Some(config) = tls_config {
        let connector = tokio_rustls::TlsConnector::from(config);
        let server_name = rustls_pki_types::ServerName::try_from(host.to_string())?;
        let tls_stream = connector.connect(server_name, tcp_stream).await?;
        MaybeTls::Tls(tls_stream)
    } else {
        MaybeTls::Plain(tcp_stream)
    };

    let (ws_stream, _response) =
        tokio_tungstenite::client_async_with_config(request, stream, None).await?;
    Ok(ws_stream)
}

// -- Public API ------------------------------------------------------------

pub struct WebSocketConnections {
    pub terminal_ws: WebSocketStream<MaybeTls>,
    pub control_ws: WebSocketStream<MaybeTls>,
    pub web_client_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct ClientDeclaration {
    pub size: Option<zellij_utils::pane_size::Size>,
    pub cell: Option<zellij_utils::pane_size::SizeInPixels>,
    pub structured: bool,
    pub focus: Option<(u32, bool)>,
    pub came_from: Option<String>,
}

pub fn came_from_label(
    switch_context: Option<&zellij_utils::session_history::SwitchContext>,
) -> Option<String> {
    let from = switch_context?.from_session.as_deref()?;
    let from = zellij_utils::session_history::display_name(from);
    Some(match zellij_utils::session_index::hostname() {
        Some(host) => format!("{} on {}", from, host),
        None => from,
    })
}

impl ClientDeclaration {
    fn query(&self) -> String {
        let size = self
            .size
            .unwrap_or_else(crate::os_input_output::get_terminal_size);
        let mut query = format!("&rows={}&cols={}", size.rows, size.cols);
        if let Some(cell) = self.cell {
            query.push_str(&format!(
                "&cell_width={}&cell_height={}",
                cell.width, cell.height
            ));
        }
        if self.structured {
            query.push_str("&structured=true");
        }
        if let Some((pane_id, is_plugin)) = self.focus {
            query.push_str(&format!(
                "&pane_id={}&pane_is_plugin={}",
                pane_id, is_plugin
            ));
        }
        if let Some(came_from) = self.came_from.as_deref() {
            query.push_str(&format!(
                "&came_from={}",
                zellij_utils::remote_http::encode_query(came_from)
            ));
        }
        query
    }
}

impl std::fmt::Debug for WebSocketConnections {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSocketConnections")
            .field("web_client_id", &self.web_client_id)
            .finish()
    }
}

pub async fn establish_websocket_connections(
    web_client_id: &str,
    http_client: &HttpClientWithCookies,
    server_base_url: &str,
    session_name: &str,
    ca_cert: Option<&Path>,
    insecure: bool,
    declaration: ClientDeclaration,
) -> Result<WebSocketConnections, Box<dyn std::error::Error>> {
    let is_tls = url::Url::parse(server_base_url)?.scheme() == "https";
    let tls_config = if is_tls {
        Some(build_tls_config(ca_cert, insecure)?)
    } else {
        None
    };
    establish_with_tls(
        web_client_id,
        http_client.get_cookie_header(),
        server_base_url,
        session_name,
        tls_config,
        declaration,
    )
    .await
}

pub async fn connect_with_trust(
    web_client_id: &str,
    session_token: &str,
    server_base_url: &str,
    session_name: &str,
    trust: &zellij_utils::remote_http::Trust,
    declaration: ClientDeclaration,
) -> Result<WebSocketConnections, Box<dyn std::error::Error>> {
    let is_tls = url::Url::parse(server_base_url)?.scheme() == "https";
    let tls_config = if is_tls {
        Some(
            zellij_utils::remote_http::tls_config(trust)
                .map_err(|e| e.to_string())?
                .config,
        )
    } else {
        None
    };
    establish_with_tls(
        web_client_id,
        Some(format!("session_token={}", session_token)),
        server_base_url,
        session_name,
        tls_config,
        declaration,
    )
    .await
}

async fn establish_with_tls(
    web_client_id: &str,
    cookie_header: Option<String>,
    server_base_url: &str,
    session_name: &str,
    tls_config: Option<Arc<rustls::ClientConfig>>,
    declaration: ClientDeclaration,
) -> Result<WebSocketConnections, Box<dyn std::error::Error>> {
    let endpoint =
        zellij_utils::remote_http::Endpoint::parse(server_base_url).map_err(|e| e.to_string())?;
    let host = endpoint.host.clone();
    let port = endpoint.port;
    let is_tls = endpoint.is_tls;

    let ws_protocol = if is_tls { "wss" } else { "ws" };
    let base_host = endpoint.host_header.clone();

    let size_query = declaration.query();

    let terminal_url = if session_name.is_empty() {
        format!(
            "{}://{}{WS_TERMINAL_ENDPOINT}?web_client_id={}{}",
            ws_protocol,
            base_host,
            urlencoding::encode(web_client_id),
            size_query
        )
    } else {
        format!(
            "{}://{}{WS_TERMINAL_ENDPOINT}/{}?web_client_id={}{}",
            ws_protocol,
            base_host,
            urlencoding::encode(session_name),
            urlencoding::encode(web_client_id),
            size_query
        )
    };

    let control_url = format!(
        "{}://{}{WS_CONTROL_ENDPOINT}?web_client_id={}",
        ws_protocol,
        base_host,
        urlencoding::encode(web_client_id)
    );

    log::info!("Connecting to terminal WebSocket: {}", terminal_url);
    log::info!("Connecting to control WebSocket: {}", control_url);

    // Build WebSocket requests with cookies
    let mut terminal_request = tokio_tungstenite::tungstenite::http::Request::builder()
        .uri(&terminal_url)
        .header("Host", &base_host)
        .header("Upgrade", "websocket")
        .header("Connection", "Upgrade")
        .header(
            "Sec-WebSocket-Key",
            tokio_tungstenite::tungstenite::handshake::client::generate_key(),
        )
        .header("Sec-WebSocket-Version", "13");

    let mut control_request = tokio_tungstenite::tungstenite::http::Request::builder()
        .uri(&control_url)
        .header("Host", &base_host)
        .header("Upgrade", "websocket")
        .header("Connection", "Upgrade")
        .header(
            "Sec-WebSocket-Key",
            tokio_tungstenite::tungstenite::handshake::client::generate_key(),
        )
        .header("Sec-WebSocket-Version", "13");

    // Add cookies if available
    if let Some(cookie_header) = cookie_header {
        terminal_request = terminal_request.header("Cookie", &cookie_header);
        control_request = control_request.header("Cookie", &cookie_header);
    }

    let terminal_request = terminal_request.body(())?;
    let control_request = control_request.body(())?;

    // Connect to both WebSockets
    let terminal_ws = connect_ws(terminal_request, &host, port, tls_config.clone()).await?;
    let control_ws = connect_ws(control_request, &host, port, tls_config).await?;

    Ok(WebSocketConnections {
        terminal_ws,
        control_ws,
        web_client_id: web_client_id.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zellij_utils::pane_size::{Size, SizeInPixels};

    #[test]
    fn a_terminal_client_declares_only_the_size_it_always_declared() {
        let size = crate::os_input_output::get_terminal_size();
        assert_eq!(
            ClientDeclaration::default().query(),
            format!("&rows={}&cols={}", size.rows, size.cols),
            "the terminal client's query string must not change shape"
        );
    }

    #[test]
    fn a_switching_client_names_the_session_it_left_and_this_machine() {
        use zellij_utils::session_history::{home_entry, SwitchContext};
        let host = zellij_utils::session_index::hostname();
        let on_this_machine = |name: &str| match host.as_ref() {
            Some(host) => format!("{} on {}", name, host),
            None => name.to_owned(),
        };
        let from_here = SwitchContext {
            from_session: Some("A-laptop".to_owned()),
            ..Default::default()
        };
        assert_eq!(
            came_from_label(Some(&from_here)),
            Some(on_this_machine("A-laptop"))
        );
        let from_further = SwitchContext {
            from_session: home_entry("C-desk on desk"),
            ..Default::default()
        };
        assert_eq!(
            came_from_label(Some(&from_further)),
            Some(on_this_machine("C-desk on desk"))
        );
        assert_eq!(came_from_label(Some(&SwitchContext::default())), None);
        assert_eq!(came_from_label(None), None);
    }

    #[test]
    fn a_window_declares_its_own_grid_its_measured_cell_and_that_it_is_structured() {
        let declaration = ClientDeclaration {
            size: Some(Size {
                rows: 40,
                cols: 120,
            }),
            cell: Some(SizeInPixels {
                width: 7,
                height: 18,
            }),
            structured: true,
            focus: None,
            came_from: None,
        };
        assert_eq!(
            declaration.query(),
            "&rows=40&cols=120&cell_width=7&cell_height=18&structured=true"
        );
        let from_afar = ClientDeclaration {
            came_from: Some("A-laptop on laptop".to_owned()),
            ..declaration.clone()
        };
        assert!(
            from_afar
                .query()
                .ends_with("&came_from=A-laptop%20on%20laptop"),
            "{}",
            from_afar.query()
        );
        let focused = ClientDeclaration {
            focus: Some((4, false)),
            ..declaration
        };
        assert_eq!(
            focused.query(),
            "&rows=40&cols=120&cell_width=7&cell_height=18&structured=true&pane_id=4&pane_is_plugin=false"
        );
    }
}
