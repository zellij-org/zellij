use crate::web_client::authentication::{ClientAddress, IsReadOnly, TokenName};
use crate::web_client::types::{AppState, ConnectionInfo, MirrorBridge};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use futures::{SinkExt, StreamExt};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zellij_utils::data::PaneAddress;
use zellij_utils::pane_mirror::{
    LocalSocketConnector, MirrorConnector, MirrorEventSink, MirrorTransportEvent, ViewerMessage,
};
use zellij_utils::remote_mirror::{restrict_attach, restrict_viewer_message};

pub async fn ws_handler_mirror(
    ws: WebSocketUpgrade,
    AxumPath(session): AxumPath<String>,
    State(state): State<AppState>,
    axum::Extension(is_read_only): axum::Extension<IsReadOnly>,
    axum::Extension(token_name): axum::Extension<TokenName>,
    axum::Extension(address): axum::Extension<ClientAddress>,
) -> Response {
    if zellij_utils::sessions::validate_session_name(&session).is_err() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let allowed = state
        .session_manager
        .list_sessions()
        .into_iter()
        .find(|listed| listed.name == session)
        .map(|listed| listed.reachable_by(is_read_only.0));
    match allowed {
        None => return StatusCode::NOT_FOUND.into_response(),
        Some(false) => return StatusCode::FORBIDDEN.into_response(),
        Some(true) => {},
    }
    let info = ConnectionInfo {
        token_name: token_name.0,
        address: address.0,
        kind: zellij_utils::remote_mirror::MIRROR_CLIENT_KIND.to_owned(),
        session: Some(session.clone()),
        connected_at: std::time::Instant::now(),
    };
    ws.on_upgrade(move |socket| bridge(socket, session, is_read_only.0, info, state))
}

enum Outgoing {
    Frame(Vec<u8>),
    End,
}

async fn bridge(
    socket: WebSocket,
    session: String,
    read_only: bool,
    info: ConnectionInfo,
    state: AppState,
) {
    let (mut socket_tx, mut socket_rx) = socket.split();
    let attach = loop {
        match socket_rx.next().await {
            Some(Ok(Message::Binary(bytes))) => match ViewerMessage::decode(&bytes) {
                Ok(ViewerMessage::Attach(attach)) => break attach,
                _ => return,
            },
            Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
            _ => return,
        }
    };
    let attach = restrict_attach(attach, read_only);
    let id = Uuid::new_v4().to_string();
    let cancel = CancellationToken::new();
    state.connection_table.lock().unwrap().add_mirror(
        &id,
        MirrorBridge {
            info,
            read_only,
            cancel: cancel.clone(),
        },
    );
    let (outgoing_tx, mut outgoing_rx) = tokio::sync::mpsc::unbounded_channel();
    let sink: MirrorEventSink = Arc::new(move |event| match event {
        MirrorTransportEvent::Message(message) => {
            let closed = matches!(
                message,
                zellij_utils::pane_mirror::SourceMessage::Closed { .. }
            );
            let _ = outgoing_tx.send(Outgoing::Frame(message.encode()));
            if closed {
                let _ = outgoing_tx.send(Outgoing::End);
            }
        },
        MirrorTransportEvent::ConnectFailed(_)
        | MirrorTransportEvent::Unreadable(_)
        | MirrorTransportEvent::Disconnected => {
            let _ = outgoing_tx.send(Outgoing::End);
        },
    });
    let target = PaneAddress::local(session, attach.target_pane_id);
    let mut transport = LocalSocketConnector.connect(&target, attach, sink);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            outgoing = outgoing_rx.recv() => match outgoing {
                Some(Outgoing::Frame(bytes)) => {
                    if socket_tx.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                },
                Some(Outgoing::End) | None => break,
            },
            incoming = socket_rx.next() => match incoming {
                Some(Ok(Message::Binary(bytes))) => {
                    let Ok(message) = ViewerMessage::decode(&bytes) else {
                        break;
                    };
                    let detach = matches!(message, ViewerMessage::Detach);
                    if let Some(message) = restrict_viewer_message(message, read_only) {
                        transport.send(message);
                    }
                    if detach {
                        break;
                    }
                },
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {},
            },
        }
    }
    transport.close();
    let _ = socket_tx.send(Message::Close(None)).await;
    state.connection_table.lock().unwrap().remove_mirror(&id);
}
