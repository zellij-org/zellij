use crate::remote_attach::websockets::{
    connect_with_trust, ClientDeclaration, WebSocketConnections,
};
use crate::web_client::control_message::{
    WebClientToWebServerControlMessage, WebServerToWebClientControlMessage,
};
use crate::web_client::types::{ClientConnectionBus, ConnectionTable, RelayHandle, RelayInput};
use futures_util::{SinkExt, StreamExt};
use std::sync::{Arc, Mutex};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use zellij_utils::data::ConnectToSession;
use zellij_utils::pane_size::Size;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayOutcome {
    ClientGone,
    Ended,
    Failed(String),
}

pub struct RelayRequest<'a> {
    pub runtime: &'a tokio::runtime::Handle,
    pub connection_table: &'a Arc<Mutex<ConnectionTable>>,
    pub web_client_id: &'a str,
    pub target: &'a ConnectToSession,
    pub watch_only: bool,
    pub structured: bool,
    pub size: Option<Size>,
}

pub fn run_relay(request: RelayRequest) -> RelayOutcome {
    let Some(server_url) = request.target.remote_url.clone() else {
        return RelayOutcome::Failed("The switch has no remote server".to_owned());
    };
    let session = request.target.name.clone().unwrap_or_default();
    let Some((server, session_token)) = zellij_utils::remote_http::saved_login(&server_url) else {
        return RelayOutcome::Failed(format!(
            "This machine is not logged in to {}",
            zellij_utils::remote::host_part(&server_url)
        ));
    };
    let trust = server.trust();
    let kind = if request.structured {
        "relayed-app"
    } else {
        "relayed"
    };
    let (remote_client_id, _) = match zellij_utils::remote_http::create_web_client(
        &server.url,
        &trust,
        &session_token,
        &session,
        request.watch_only,
        kind,
    ) {
        Ok(created) => created,
        Err(e) => return RelayOutcome::Failed(e.to_string()),
    };
    let declaration = ClientDeclaration {
        size: request.size,
        cell: None,
        structured: request.structured,
        focus: request.target.pane_id,
        came_from: crate::remote_attach::came_from_label(request.target.switch_context.as_ref()),
    };
    let connections = match request.runtime.block_on(connect_with_trust(
        &remote_client_id,
        &session_token,
        &server.url,
        &session,
        &trust,
        declaration,
    )) {
        Ok(connections) => connections,
        Err(e) => return RelayOutcome::Failed(e.to_string()),
    };
    let (input_tx, input_rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    {
        let mut table = request.connection_table.lock().unwrap();
        if !table.has_client(request.web_client_id) {
            return RelayOutcome::ClientGone;
        }
        table.set_relay(
            request.web_client_id,
            RelayHandle {
                input_tx,
                cancel: cancel.clone(),
            },
        );
        table.set_client_session(
            request.web_client_id,
            Some(format!(
                "{} (via {})",
                session,
                zellij_utils::remote::host_part(&server.url)
            )),
        );
    }
    let bus = ClientConnectionBus::new(request.web_client_id, request.connection_table);
    let outcome = request
        .runtime
        .block_on(pump(connections, input_rx, cancel, bus, request.size));
    request
        .connection_table
        .lock()
        .unwrap()
        .clear_relay(request.web_client_id);
    outcome
}

fn control_text(
    web_client_id: &str,
    payload: crate::web_client::control_message::WebClientToWebServerControlMessagePayload,
) -> Option<Message> {
    serde_json::to_string(&WebClientToWebServerControlMessage {
        web_client_id: web_client_id.to_owned(),
        payload,
    })
    .ok()
    .map(|text| Message::Text(text.into()))
}

async fn pump(
    mut connections: WebSocketConnections,
    mut input_rx: tokio::sync::mpsc::UnboundedReceiver<RelayInput>,
    cancel: CancellationToken,
    mut bus: ClientConnectionBus,
    size: Option<Size>,
) -> RelayOutcome {
    let remote_client_id = connections.web_client_id.clone();
    if let Some(size) = size {
        if let Some(message) = control_text(
            &remote_client_id,
            crate::web_client::control_message::WebClientToWebServerControlMessagePayload::TerminalResize(size),
        ) {
            let _ = connections.control_ws.send(message).await;
        }
    }
    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = connections.terminal_ws.close(None).await;
                let _ = connections.control_ws.close(None).await;
                return RelayOutcome::ClientGone;
            },
            input = input_rx.recv() => match input {
                Some(RelayInput::Terminal(bytes)) => {
                    if connections.terminal_ws.send(Message::Binary(bytes.into())).await.is_err() {
                        return RelayOutcome::Ended;
                    }
                },
                Some(RelayInput::Control(payload)) => {
                    if let Some(message) = control_text(&remote_client_id, payload) {
                        if connections.control_ws.send(message).await.is_err() {
                            return RelayOutcome::Ended;
                        }
                    }
                },
                None => return RelayOutcome::ClientGone,
            },
            frame = connections.terminal_ws.next() => match frame {
                Some(Ok(Message::Text(text))) => bus.send_stdout(text.to_string()),
                Some(Ok(Message::Binary(bytes))) => bus.send_frame(bytes.to_vec()),
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return RelayOutcome::Ended,
                Some(Ok(_)) => {},
            },
            control = connections.control_ws.next() => match control {
                Some(Ok(Message::Text(text))) => {
                    match serde_json::from_str::<WebServerToWebClientControlMessage>(&text) {
                        Ok(WebServerToWebClientControlMessage::Exit { .. }) => {
                            return RelayOutcome::Ended;
                        },
                        Ok(WebServerToWebClientControlMessage::SwitchedSession { .. }) => {},
                        Ok(WebServerToWebClientControlMessage::NestedSessionFrame { .. }) => {},
                        Ok(message) => bus.send_control(message),
                        Err(e) => log::debug!("Ignoring a relayed control message: {}", e),
                    }
                },
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return RelayOutcome::Ended,
                Some(Ok(_)) => {},
            },
        }
    }
}
