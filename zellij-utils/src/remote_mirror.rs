use crate::data::{MirrorClosedReason, PaneAddress};
use crate::pane_mirror::{
    MirrorAttach, MirrorConnector, MirrorEventSink, MirrorTransport, MirrorTransportEvent,
    SourceMessage, ViewerMessage, MIRROR_CONNECT_TIMEOUT,
};
use crate::remote_http::{encode_query, saved_login, tls_config, Endpoint, CLIENT_KIND_HEADER};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::{self, Message};

pub const MIRROR_PATH: &str = "/ws/mirror";
pub const MIRROR_CLIENT_KIND: &str = "live view";

#[derive(Debug, Default, Clone, Copy)]
pub struct RemoteMirrorConnector;

pub struct RemoteMirrorTransport {
    outgoing: Option<UnboundedSender<ViewerMessage>>,
}

impl MirrorTransport for RemoteMirrorTransport {
    fn send(&self, message: ViewerMessage) -> bool {
        self.outgoing
            .as_ref()
            .map(|outgoing| outgoing.send(message).is_ok())
            .unwrap_or(false)
    }
    fn close(&mut self) {
        if let Some(outgoing) = self.outgoing.take() {
            let _ = outgoing.send(ViewerMessage::Detach);
        }
    }
}

impl Drop for RemoteMirrorTransport {
    fn drop(&mut self) {
        self.close();
    }
}

impl MirrorConnector for RemoteMirrorConnector {
    fn connect(
        &self,
        address: &PaneAddress,
        attach: MirrorAttach,
        sink: MirrorEventSink,
    ) -> Box<dyn MirrorTransport> {
        let (outgoing, receiver) = unbounded_channel();
        let server_url = address
            .host
            .as_ref()
            .map(|host| host.0.clone())
            .unwrap_or_default();
        let session = address.session.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("remote_mirror_{}", session))
            .spawn({
                let sink = sink.clone();
                move || {
                    let runtime = match tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(runtime) => runtime,
                        Err(e) => {
                            sink(MirrorTransportEvent::ConnectFailed(e.to_string()));
                            return;
                        },
                    };
                    runtime.block_on(run(server_url, session, attach, receiver, sink));
                }
            });
        if let Err(e) = spawned {
            sink(MirrorTransportEvent::ConnectFailed(e.to_string()));
        }
        Box::new(RemoteMirrorTransport {
            outgoing: Some(outgoing),
        })
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RoutingConnector;

impl MirrorConnector for RoutingConnector {
    fn connect(
        &self,
        address: &PaneAddress,
        attach: MirrorAttach,
        sink: MirrorEventSink,
    ) -> Box<dyn MirrorTransport> {
        if address.is_local() {
            crate::pane_mirror::LocalSocketConnector.connect(address, attach, sink)
        } else {
            RemoteMirrorConnector.connect(address, attach, sink)
        }
    }
}

enum Refusal {
    Failed(String),
    Closed(MirrorClosedReason),
}

fn websocket_request(
    endpoint: &Endpoint,
    session: &str,
    session_token: &str,
) -> Result<tungstenite::http::Request<()>, Refusal> {
    let scheme = if endpoint.is_tls { "wss" } else { "ws" };
    let uri = format!(
        "{}://{}{}/{}",
        scheme,
        endpoint.host_header,
        MIRROR_PATH,
        encode_query(session)
    );
    tungstenite::http::Request::builder()
        .uri(uri)
        .header("Host", &endpoint.host_header)
        .header("Upgrade", "websocket")
        .header("Connection", "Upgrade")
        .header(
            "Sec-WebSocket-Key",
            tungstenite::handshake::client::generate_key(),
        )
        .header("Sec-WebSocket-Version", "13")
        .header("Cookie", format!("session_token={}", session_token))
        .header(CLIENT_KIND_HEADER, MIRROR_CLIENT_KIND)
        .body(())
        .map_err(|e| Refusal::Failed(e.to_string()))
}

fn refusal_of(error: tungstenite::Error) -> Refusal {
    match error {
        tungstenite::Error::Http(response) => match response.status().as_u16() {
            403 => Refusal::Closed(MirrorClosedReason::NotShared),
            404 => Refusal::Closed(MirrorClosedReason::SessionEnding),
            401 => Refusal::Failed("the login expired or was revoked".to_owned()),
            status => Refusal::Failed(format!("the server answered with status {}", status)),
        },
        other => Refusal::Failed(other.to_string()),
    }
}

async fn open_and_pump(
    server_url: &str,
    session: &str,
    attach: MirrorAttach,
    receiver: &mut UnboundedReceiver<ViewerMessage>,
    sink: &MirrorEventSink,
) -> Result<(), Refusal> {
    let (server, session_token) = saved_login(server_url).ok_or_else(|| {
        Refusal::Failed(format!("this machine is not logged in to {}", server_url))
    })?;
    let trust = server.trust();
    let endpoint = Endpoint::parse(&server.url).map_err(|e| Refusal::Failed(e.to_string()))?;
    let request = websocket_request(&endpoint, session, &session_token)?;
    let tcp = tokio::time::timeout(
        MIRROR_CONNECT_TIMEOUT,
        tokio::net::TcpStream::connect((endpoint.host.as_str(), endpoint.port)),
    )
    .await
    .map_err(|_| Refusal::Failed("timed out connecting".to_owned()))?
    .map_err(|e| Refusal::Failed(e.to_string()))?;
    let _ = tcp.set_nodelay(true);
    if endpoint.is_tls {
        let setup = tls_config(&trust).map_err(|e| Refusal::Failed(e.to_string()))?;
        let server_name = endpoint
            .server_name()
            .map_err(|e| Refusal::Failed(e.to_string()))?;
        let tls = tokio_rustls::TlsConnector::from(setup.config)
            .connect(server_name, tcp)
            .await
            .map_err(|e| Refusal::Failed(e.to_string()))?;
        let (socket, _) = tokio_tungstenite::client_async_with_config(request, tls, None)
            .await
            .map_err(refusal_of)?;
        pump(socket, attach, receiver, sink).await;
    } else {
        let (socket, _) = tokio_tungstenite::client_async_with_config(request, tcp, None)
            .await
            .map_err(refusal_of)?;
        pump(socket, attach, receiver, sink).await;
    }
    Ok(())
}

async fn run(
    server_url: String,
    session: String,
    attach: MirrorAttach,
    mut receiver: UnboundedReceiver<ViewerMessage>,
    sink: MirrorEventSink,
) {
    match open_and_pump(&server_url, &session, attach, &mut receiver, &sink).await {
        Ok(()) => {},
        Err(Refusal::Failed(e)) => sink(MirrorTransportEvent::ConnectFailed(e)),
        Err(Refusal::Closed(reason)) => {
            sink(MirrorTransportEvent::Message(SourceMessage::closed(reason)))
        },
    }
}

async fn pump<S: AsyncRead + AsyncWrite + Unpin>(
    mut socket: tokio_tungstenite::WebSocketStream<S>,
    attach: MirrorAttach,
    receiver: &mut UnboundedReceiver<ViewerMessage>,
    sink: &MirrorEventSink,
) {
    let attach = ViewerMessage::Attach(attach).encode();
    if socket.send(Message::Binary(attach.into())).await.is_err() {
        sink(MirrorTransportEvent::Disconnected);
        return;
    }
    loop {
        tokio::select! {
            outgoing = receiver.recv() => match outgoing {
                Some(message) => {
                    let detach = matches!(message, ViewerMessage::Detach);
                    if socket.send(Message::Binary(message.encode().into())).await.is_err() {
                        if !detach {
                            sink(MirrorTransportEvent::Disconnected);
                        }
                        return;
                    }
                    if detach {
                        let _ = socket.close(None).await;
                        return;
                    }
                },
                None => {
                    let _ = socket
                        .send(Message::Binary(ViewerMessage::Detach.encode().into()))
                        .await;
                    let _ = socket.close(None).await;
                    return;
                },
            },
            incoming = socket.next() => match incoming {
                Some(Ok(Message::Binary(bytes))) => match SourceMessage::decode(&bytes) {
                    Ok(message) => {
                        let closed = matches!(message, SourceMessage::Closed { .. });
                        sink(MirrorTransportEvent::Message(message));
                        if closed {
                            let _ = socket.close(None).await;
                            return;
                        }
                    },
                    Err(e) => {
                        sink(MirrorTransportEvent::Unreadable(e.to_string()));
                        let _ = socket.close(None).await;
                        return;
                    },
                },
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                    sink(MirrorTransportEvent::Disconnected);
                    return;
                },
                Some(Ok(_)) => {},
            },
        }
    }
}

pub fn restrict_viewer_message(message: ViewerMessage, read_only: bool) -> Option<ViewerMessage> {
    match message {
        ViewerMessage::Attach(_) => None,
        ViewerMessage::Input(_) if read_only => None,
        ViewerMessage::Resize { size, .. } if read_only => Some(ViewerMessage::Resize {
            size,
            focused: false,
            resize_allowed: false,
        }),
        ViewerMessage::Unpark { .. } if read_only => Some(ViewerMessage::Unpark {
            resize_allowed: false,
        }),
        other => Some(other),
    }
}

pub fn restrict_attach(mut attach: MirrorAttach, read_only: bool) -> MirrorAttach {
    attach.viewer_sessions = vec![];
    if read_only {
        attach.view_only = true;
        attach.focused = false;
        attach.resize_allowed = false;
    }
    attach
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::PaneId;
    use crate::pane_mirror::MirrorInput;
    use crate::pane_size::Size;

    #[test]
    fn a_read_only_login_can_watch_but_never_type_or_resize() {
        let attach = MirrorAttach {
            focused: true,
            resize_allowed: true,
            viewer_sessions: vec!["here".to_owned()],
            ..MirrorAttach::new(PaneId::Terminal(1), Size { cols: 10, rows: 5 })
        };
        let restricted = restrict_attach(attach.clone(), true);
        assert!(restricted.view_only);
        assert!(!restricted.focused);
        assert!(!restricted.resize_allowed);
        assert!(restricted.viewer_sessions.is_empty());
        assert!(!restrict_attach(attach, false).view_only);
        let input = ViewerMessage::Input(MirrorInput::Bytes(b"x".to_vec()));
        assert_eq!(restrict_viewer_message(input.clone(), true), None);
        assert_eq!(restrict_viewer_message(input.clone(), false), Some(input));
        assert_eq!(
            restrict_viewer_message(
                ViewerMessage::Resize {
                    size: Size { cols: 3, rows: 2 },
                    focused: true,
                    resize_allowed: true,
                },
                true
            ),
            Some(ViewerMessage::Resize {
                size: Size { cols: 3, rows: 2 },
                focused: false,
                resize_allowed: false,
            })
        );
        assert_eq!(
            restrict_viewer_message(
                ViewerMessage::Attach(MirrorAttach::new(PaneId::Terminal(2), Size::default())),
                false
            ),
            None
        );
    }
}
