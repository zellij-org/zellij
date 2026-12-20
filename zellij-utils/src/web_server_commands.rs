use crate::consts::is_ipc_socket;
use crate::consts::WEBSERVER_SOCKET_PATH;
use crate::errors::prelude::*;
use crate::web_server_contract::web_server_contract::InstructionForWebServer as ProtoInstructionForWebServer;
use crate::web_server_contract::web_server_contract::WebServerResponse as ProtoWebServerResponse;
use interprocess::local_socket::Stream as LocalSocketStream;
use prost::Message;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn shutdown_all_webserver_instances() -> Result<()> {
    let entries = fs::read_dir(&*WEBSERVER_SOCKET_PATH)?;

    for entry in entries {
        let entry = entry?;
        let path = entry.path();

        if let Some(file_name) = path.file_name() {
            if let Some(_file_name_str) = file_name.to_str() {
                let metadata = entry.metadata()?;
                let file_type = metadata.file_type();

                if is_ipc_socket(&file_type) {
                    match create_webserver_sender(path.to_str().unwrap_or("")) {
                        Ok(mut sender) => {
                            let _ = send_webserver_instruction(
                                &mut sender,
                                InstructionForWebServer::ShutdownWebServer,
                            );
                        },
                        Err(_) => {
                            // no-op
                        },
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum InstructionForWebServer {
    ShutdownWebServer,
    QueryVersion,
    ListConnections,
    DisconnectConnection(String),
    DisconnectToken(String),
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct VersionInfo {
    pub version: String,
    pub ip: String,
    pub port: u16,
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub https: bool,
}

pub fn local_web_server() -> crate::remote::LocalWebServer {
    for path in discover_webserver_sockets().unwrap_or_default() {
        if let Ok(WebServerResponse::Version(info)) = query_webserver_with_response(
            &path.to_string_lossy(),
            InstructionForWebServer::QueryVersion,
            1000,
        ) {
            let ip: Option<std::net::IpAddr> = info.ip.parse().ok();
            let loopback_only = ip.map(|ip| ip.is_loopback()).unwrap_or(false);
            let host = match ip {
                Some(ip) if ip.is_unspecified() => {
                    crate::session_index::hostname().unwrap_or_else(|| "localhost".to_owned())
                },
                Some(std::net::IpAddr::V6(ip)) => format!("[{}]", ip),
                _ => info.ip.clone(),
            };
            let scheme = if info.https { "https" } else { "http" };
            return crate::remote::LocalWebServer {
                running: true,
                url: Some(format!("{}://{}:{}", scheme, host, info.port)),
                fingerprint: info.fingerprint,
                loopback_only,
                version: Some(info.version),
            };
        }
    }
    crate::remote::LocalWebServer::default()
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum WebServerResponse {
    Version(VersionInfo),
    Connections(Vec<crate::remote::IncomingConnection>),
    Ack { closed: u32 },
}

pub fn create_webserver_sender(path: &str) -> Result<BufWriter<LocalSocketStream>> {
    let stream = crate::consts::ipc_connect(std::path::Path::new(path))?;
    Ok(BufWriter::new(stream))
}

pub fn send_webserver_instruction(
    sender: &mut BufWriter<LocalSocketStream>,
    instruction: InstructionForWebServer,
) -> Result<()> {
    // Convert to protobuf and send with length prefix
    let proto_instruction: ProtoInstructionForWebServer = instruction.into();
    let encoded = proto_instruction.encode_to_vec();
    let len = encoded.len() as u32;

    // Write length prefix
    sender.write_all(&len.to_le_bytes())?;
    // Write protobuf message
    sender.write_all(&encoded)?;
    sender.flush()?;
    Ok(())
}

pub fn discover_webserver_sockets() -> Result<Vec<PathBuf>> {
    let mut sockets = Vec::new();

    if !WEBSERVER_SOCKET_PATH.exists() {
        return Ok(sockets);
    }

    for entry in fs::read_dir(&*WEBSERVER_SOCKET_PATH)? {
        let entry = entry?;
        let path = entry.path();

        if is_ipc_socket(&entry.metadata()?.file_type()) {
            sockets.push(path);
        }
    }

    Ok(sockets)
}

pub fn query_webserver_with_response(
    path: &str,
    instruction: InstructionForWebServer,
    _timeout_ms: u64,
) -> Result<WebServerResponse> {
    let mut sender = create_webserver_sender(path)?;
    send_webserver_instruction(&mut sender, instruction)?;

    let stream = sender.into_inner()?;
    receive_webserver_response(stream)
}

fn receive_webserver_response(mut stream: LocalSocketStream) -> Result<WebServerResponse> {
    let mut len_bytes = [0u8; 4];
    stream.read_exact(&mut len_bytes)?;
    let len = u32::from_le_bytes(len_bytes) as usize;

    let mut buffer = vec![0u8; len];
    stream.read_exact(&mut buffer)?;

    let proto_response = ProtoWebServerResponse::decode(&buffer[..])?;
    proto_response.try_into()
}

pub fn running_webserver_sockets() -> Vec<PathBuf> {
    discover_webserver_sockets()
        .unwrap_or_default()
        .into_iter()
        .filter(|path| {
            query_webserver_with_response(
                &path.to_string_lossy(),
                InstructionForWebServer::QueryVersion,
                1000,
            )
            .is_ok()
        })
        .collect()
}

pub fn list_incoming_connections() -> Vec<crate::remote::IncomingConnection> {
    let mut connections = vec![];
    for path in discover_webserver_sockets().unwrap_or_default() {
        if let Ok(WebServerResponse::Connections(found)) = query_webserver_with_response(
            &path.to_string_lossy(),
            InstructionForWebServer::ListConnections,
            1000,
        ) {
            connections.extend(found);
        }
    }
    connections
}

pub fn disconnect_everywhere(instruction: InstructionForWebServer) -> u32 {
    let mut closed = 0;
    for path in discover_webserver_sockets().unwrap_or_default() {
        if let Ok(WebServerResponse::Ack { closed: count }) =
            query_webserver_with_response(&path.to_string_lossy(), instruction.clone(), 1000)
        {
            closed += count;
        }
    }
    closed
}

fn web_server_command(
    config_file: Option<&Path>,
    config_dir: Option<&Path>,
) -> std::result::Result<Command, String> {
    let mut command = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    if let Some(config_file) = config_file {
        if !config_file.exists() {
            return Err(format!(
                "Config file: {} does not exist",
                config_file.display()
            ));
        }
        command.arg("--config").arg(config_file);
    }
    if let Some(config_dir) = config_dir {
        command.arg("--config-dir").arg(config_dir);
    }
    command.arg("web").arg("--start").arg("--daemonize");
    Ok(command)
}

#[cfg(not(windows))]
pub fn start_web_server_process(
    config_file: Option<&Path>,
    config_dir: Option<&Path>,
) -> std::result::Result<(), String> {
    let output = web_server_command(config_file, config_dir)?
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(if reason.is_empty() {
        format!("the web server exited with {}", output.status)
    } else {
        reason
    })
}

#[cfg(windows)]
pub fn start_web_server_process(
    config_file: Option<&Path>,
    config_dir: Option<&Path>,
) -> std::result::Result<(), String> {
    let status = web_server_command(config_file, config_dir)?
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "Web server process exited with code: {}",
            status.code().unwrap_or(-1)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::web_server_command;

    fn args_of(command: &std::process::Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_web_server_gets_the_session_config_file_and_folder() {
        let dir = tempfile::tempdir().unwrap();
        let config_file = dir.path().join("config.kdl");
        std::fs::write(&config_file, "").unwrap();
        let command = web_server_command(Some(&config_file), Some(dir.path())).unwrap();
        assert_eq!(
            args_of(&command),
            vec![
                "--config".to_owned(),
                config_file.display().to_string(),
                "--config-dir".to_owned(),
                dir.path().display().to_string(),
                "web".to_owned(),
                "--start".to_owned(),
                "--daemonize".to_owned(),
            ]
        );
    }

    #[test]
    fn without_a_session_config_the_web_server_uses_its_defaults() {
        let command = web_server_command(None, None).unwrap();
        assert_eq!(args_of(&command), vec!["web", "--start", "--daemonize"]);
    }

    #[test]
    fn a_missing_config_file_is_reported_instead_of_started() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("gone.kdl");
        let error = web_server_command(Some(&missing), None).unwrap_err();
        assert!(error.contains("does not exist"), "{}", error);
    }
}
