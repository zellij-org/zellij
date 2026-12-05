use crate::web_client::types::ConnectionTable;
use axum_server::Handle;
use interprocess::local_socket::traits::tokio::Listener;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zellij_utils::consts::{ipc_bind_async, WEBSERVER_SOCKET_PATH};
use zellij_utils::prost::Message;
use zellij_utils::web_server_commands::{InstructionForWebServer, VersionInfo, WebServerResponse};
use zellij_utils::web_server_contract::web_server_contract::InstructionForWebServer as ProtoInstructionForWebServer;
use zellij_utils::web_server_contract::web_server_contract::WebServerResponse as ProtoWebServerResponse;

pub async fn create_webserver_receiver(
    id: &str,
) -> Result<interprocess::local_socket::tokio::Stream, Box<dyn std::error::Error + Send + Sync>> {
    std::fs::create_dir_all(&WEBSERVER_SOCKET_PATH.as_path())?;
    let socket_path = WEBSERVER_SOCKET_PATH.join(format!("{}", id));

    if socket_path.exists() {
        tokio::fs::remove_file(&socket_path).await?;
    }

    let listener = ipc_bind_async(&socket_path)?;
    let stream = listener.accept().await?;
    Ok(stream)
}

pub async fn receive_webserver_instruction(
    receiver: &mut interprocess::local_socket::tokio::Stream,
) -> std::io::Result<InstructionForWebServer> {
    // Read length prefix (4 bytes)
    let mut len_bytes = [0u8; 4];
    receiver.read_exact(&mut len_bytes).await?;
    let len = u32::from_le_bytes(len_bytes) as usize;

    // Read protobuf message
    let mut buffer = vec![0u8; len];
    receiver.read_exact(&mut buffer).await?;

    // Decode protobuf message
    let proto_instruction = ProtoInstructionForWebServer::decode(&buffer[..])
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;

    // Convert to Rust type
    proto_instruction
        .try_into()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
}

pub async fn send_webserver_response(
    sender: &mut interprocess::local_socket::tokio::Stream,
    response: WebServerResponse,
) -> std::io::Result<()> {
    let proto_response: ProtoWebServerResponse = response.into();
    let encoded = proto_response.encode_to_vec();
    let len = encoded.len() as u32;

    sender.write_all(&len.to_le_bytes()).await?;
    sender.write_all(&encoded).await?;
    sender.flush().await?;

    Ok(())
}

pub async fn listen_to_web_server_instructions(
    server_handle: Handle<SocketAddr>,
    id: &str,
    web_server_ip: IpAddr,
    web_server_port: u16,
    connection_table: Arc<Mutex<ConnectionTable>>,
) {
    loop {
        let receiver = create_webserver_receiver(id).await;
        match receiver {
            Ok(mut receiver) => match receive_webserver_instruction(&mut receiver).await {
                Ok(instruction) => match instruction {
                    InstructionForWebServer::ShutdownWebServer => {
                        server_handle.shutdown();
                        break;
                    },
                    InstructionForWebServer::QueryVersion => {
                        let response = WebServerResponse::Version(VersionInfo {
                            version: zellij_utils::consts::VERSION.to_string(),
                            ip: web_server_ip.to_string(),
                            port: web_server_port,
                            fingerprint: super::SERVER_FINGERPRINT.get().cloned(),
                            https: super::SERVER_IS_HTTPS
                                .load(std::sync::atomic::Ordering::Relaxed),
                        });
                        let _ = send_webserver_response(&mut receiver, response).await;
                    },
                    InstructionForWebServer::ListConnections => {
                        let connections = connection_table.lock().unwrap().incoming_connections();
                        let response = WebServerResponse::Connections(connections);
                        let _ = send_webserver_response(&mut receiver, response).await;
                    },
                    InstructionForWebServer::DisconnectConnection(client_id) => {
                        let closed = connection_table.lock().unwrap().kick_client(&client_id);
                        let response = WebServerResponse::Ack {
                            closed: closed as u32,
                        };
                        let _ = send_webserver_response(&mut receiver, response).await;
                    },
                    InstructionForWebServer::DisconnectToken(token_name) => {
                        let closed = {
                            let mut table = connection_table.lock().unwrap();
                            let clients = table.clients_of_token(&token_name);
                            clients
                                .iter()
                                .filter(|client_id| table.kick_client(client_id))
                                .count()
                        };
                        let response = WebServerResponse::Ack {
                            closed: closed as u32,
                        };
                        let _ = send_webserver_response(&mut receiver, response).await;
                    },
                },
                Err(e) => {
                    log::error!("Failed to process web server instruction: {}", e);
                },
            },
            Err(e) => {
                log::error!("Failed to listen to ipc channel: {}", e);
                break;
            },
        }
    }
}
