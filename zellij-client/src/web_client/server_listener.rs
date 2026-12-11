use crate::os_input_output::ClientOsApi;
use crate::web_client::control_message::{SetConfigPayload, WebServerToWebClientControlMessage};
use crate::web_client::host_query_seed::build_host_query_seed_msgs;
use crate::web_client::relay::{run_relay, RelayOutcome, RelayRequest};
use crate::web_client::session_management::{
    build_initial_connection, create_first_message, create_ipc_pipe,
};
use crate::web_client::types::{
    take_pending_welcome_session, ClientConnectionBus, ConnectionTable, PendingWelcomeSessions,
    SessionManager,
};
use crate::web_client::utils::terminal_init_messages;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use zellij_utils::{
    cli::CliArgs,
    data::Style,
    input::{config::Config, options::Options},
    ipc::{ClientToServerMsg, ExitReason, PixelDimensions, ServerToClientMsg},
    pane_size::{Size, SizeInPixels},
    sessions::generate_unique_session_name,
    setup::Setup,
};

pub fn zellij_server_listener(
    runtime: tokio::runtime::Handle,
    os_input: Box<dyn ClientOsApi>,
    connection_table: Arc<Mutex<ConnectionTable>>,
    session_name: Option<String>,
    mut config: Config,
    mut config_options: Options,
    config_file_path: Option<PathBuf>,
    web_client_id: String,
    session_manager: Arc<dyn SessionManager>,
    attachment_complete_tx: Option<tokio::sync::oneshot::Sender<()>>,
    client_size: Option<Size>,
    client_pixel_dims: Option<SizeInPixels>,
    pending_welcome_sessions: PendingWelcomeSessions,
    is_structured_client: bool,
    focus_pane: Option<(u32, bool)>,
    came_from: Option<String>,
) {
    let _server_listener_thread = std::thread::Builder::new()
        .name("server_listener".to_string())
        .spawn({
            move || {
                let mut client_connection_bus =
                    ClientConnectionBus::new(&web_client_id, &connection_table);
                let is_welcome_session = session_name
                    .as_ref()
                    .map(|name| take_pending_welcome_session(&pending_welcome_sessions, name))
                    .unwrap_or(true);
                let mut reconnect_to_session =
                    match build_initial_connection(session_name, is_welcome_session, &config) {
                        Ok(initial_session_connection) => initial_session_connection,
                        Err(e) => {
                            log::error!("{}", e);
                            return;
                        },
                    };
                if let (Some(connect), Some((pane_id, is_plugin))) =
                    (reconnect_to_session.as_mut(), focus_pane)
                {
                    let pane = if is_plugin {
                        zellij_utils::data::PaneId::Plugin(pane_id)
                    } else {
                        zellij_utils::data::PaneId::Terminal(pane_id)
                    };
                    connect.pane_id = Some((pane_id, is_plugin));
                    connect.switch_context = Some(zellij_utils::session_history::SwitchContext {
                        arrival: Some(zellij_utils::session_history::SessionArrival::Attention {
                            pane_id: pane,
                        }),
                        ..Default::default()
                    });
                }
                if let (Some(connect), Some(home)) = (
                    reconnect_to_session.as_mut(),
                    came_from
                        .as_deref()
                        .and_then(zellij_utils::session_history::home_entry),
                ) {
                    let session = connect.name.clone().unwrap_or_default();
                    let context = connect.switch_context.get_or_insert_with(Default::default);
                    context.history.record_switch(&home, &session);
                    context.from_session = Some(home);
                    if context.arrival.is_none() {
                        context.arrival =
                            Some(zellij_utils::session_history::SessionArrival::Switch);
                    }
                }
                let mut attachment_complete_tx = attachment_complete_tx;
                let mut host_query_seed_msgs: Option<Vec<ClientToServerMsg>> = None;
                let mut switched_from_previous_session = false;
                'reconnect_loop: loop {
                    let reconnect_info = reconnect_to_session.take();
                    if let Some(remote_target) =
                        reconnect_info.as_ref().filter(|r| r.remote_url.is_some())
                    {
                        let watch_only = connection_table
                            .lock()
                            .unwrap()
                            .is_client_read_only(&web_client_id);
                        if let Some(tx) = attachment_complete_tx.take() {
                            let _ = tx.send(());
                        }
                        let outcome = run_relay(RelayRequest {
                            runtime: &runtime,
                            connection_table: &connection_table,
                            web_client_id: &web_client_id,
                            target: remote_target,
                            watch_only,
                            structured: is_structured_client,
                            size: client_size,
                        });
                        match outcome {
                            RelayOutcome::ClientGone => return,
                            RelayOutcome::Ended => {},
                            RelayOutcome::Failed(error) => {
                                log::error!("Could not open the remote session: {}", error);
                                client_connection_bus.send_control(
                                    WebServerToWebClientControlMessage::LogError {
                                        lines: vec![format!(
                                            "Could not open the remote session: {}",
                                            error
                                        )],
                                    },
                                );
                            },
                        }
                        let Some(way_back) = remote_target.way_back() else {
                            client_connection_bus.close_connection();
                            return;
                        };
                        reconnect_to_session = Some(way_back);
                        switched_from_previous_session = true;
                        continue 'reconnect_loop;
                    }
                    let initial_layout = reconnect_info.as_ref().and_then(|r| r.layout.clone());
                    let switch_context =
                        reconnect_info.as_ref().and_then(|r| r.switch_context.clone());
                    let focus = (
                        reconnect_info.as_ref().and_then(|r| r.tab_position),
                        reconnect_info.as_ref().and_then(|r| r.pane_id),
                    );
                    let session_name = {
                        let Some(name) = reconnect_info
                            .as_ref()
                            .and_then(|r| r.name.clone())
                            .or_else(generate_unique_session_name)
                        else {
                            log::error!("Failed to generate unique session name, bailing.");
                            client_connection_bus.close_connection();
                            return;
                        };
                        if let Err(e) = zellij_utils::sessions::validate_session_name(&name) {
                            log::error!("Invalid session name: {}", e);
                            client_connection_bus.close_connection();
                            return;
                        }
                        name
                    };

                    reload_config_from_disk(&mut config, &mut config_options, &config_file_path);

                    let full_screen_ws =
                        client_size.unwrap_or_else(|| os_input.get_terminal_size());
                    let mut sent_init_messages = false;

                    let palette = config
                        .theme_config(config_options.theme.as_ref())
                        .unwrap_or_else(|| os_input.load_palette().into());
                    let client_attributes = zellij_utils::ipc::ClientAttributes {
                        size: full_screen_ws,
                        style: Style {
                            colors: palette,
                            rounded_corners: config.ui.pane_frames.rounded_corners,
                            hide_session_name: config.ui.pane_frames.hide_session_name,
                            border_style: config.ui.pane_frames.resolved_border_style(),
                            floating_border_style: config
                                .ui
                                .pane_frames
                                .resolved_floating_border_style(),
                        },
                    };

                    // Look up read-only status from connection table
                    let is_read_only = connection_table
                        .lock()
                        .unwrap()
                        .is_client_read_only(&web_client_id);


                    let session_exists = session_manager.session_exists(&session_name).unwrap_or(false);

                    if is_read_only && !session_exists {
                        log::error!("Read only tokens cannot create new sessions.");
                        client_connection_bus.close_connection();
                        return;
                    }

                    let should_create_new_session = !session_exists;
                    let first_message = create_first_message(is_read_only, config_file_path.clone(), client_attributes.clone(), config_options.clone(), should_create_new_session, &session_name, initial_layout, switch_context, focus);
                    let zellij_ipc_pipe = create_ipc_pipe(&session_name, session_exists);

                    session_manager.spawn_session_if_needed(
                        &session_name,
                        os_input.clone(),
                        session_exists,
                        &zellij_ipc_pipe,
                        first_message,
                    );

                    if let Some(pixel_dims) = client_pixel_dims {
                        os_input.send_to_server(ClientToServerMsg::TerminalPixelDimensions {
                            pixel_dimensions: PixelDimensions {
                                text_area_size: client_size.map(|size| SizeInPixels {
                                    width: size.cols * pixel_dims.width,
                                    height: size.rows * pixel_dims.height,
                                }),
                                character_cell_size: Some(pixel_dims),
                            },
                        });
                    }

                    if is_structured_client {
                        for declaration in structured_client_declarations() {
                            os_input.send_to_server(declaration);
                        }
                    }

                    // Seed the server's host-terminal-query cache with web
                    // client state derived from Config (fg/bg/palette).
                    // Without this, OSC 10/11/4 queries from apps
                    // stall on the 1s server forward timeout and then come
                    // back empty. Pixel dimensions are seeded separately
                    // via the TerminalMetrics control message once the
                    // browser has reported them.
                    if !is_structured_client {
                        let seeds = host_query_seed_msgs
                            .get_or_insert_with(|| build_host_query_seed_msgs(&config, &config_options));
                        for seed in seeds.iter().cloned() {
                            os_input.send_to_server(seed);
                        }
                    }

                    if let Some(tx) = attachment_complete_tx.take() {
                        let _ = tx.send(());
                    }

                    connection_table
                        .lock()
                        .unwrap()
                        .set_client_session(&web_client_id, Some(session_name.clone()));
                    if switched_from_previous_session {
                        client_connection_bus.send_control(
                            WebServerToWebClientControlMessage::SwitchedSession {
                                new_session_name: session_name.clone(),
                            },
                        );
                    }

                    let mut unknown_message_count = 0;
                    loop {
                        let msg = os_input.recv_from_server();
                        if msg.is_some() {
                            unknown_message_count = 0;
                        } else {
                            unknown_message_count += 1;
                        }
                        match msg.map(|m| m.0) {
                            Some(ServerToClientMsg::UnblockInputThread) => {},
                            Some(ServerToClientMsg::HostTerminalThemeChanged { mode }) => {
                                if is_structured_client {
                                    client_connection_bus.send_control(
                                        WebServerToWebClientControlMessage::HostTerminalThemeChanged {
                                            mode,
                                        },
                                    );
                                }
                            },
                            Some(ServerToClientMsg::Connected) => {},
                            Some(ServerToClientMsg::TerminalSettingsChanged { .. }) => {},
                            Some(ServerToClientMsg::CliPipeOutput { .. } ) => {},
                            Some(ServerToClientMsg::UnblockCliPipeInput { .. } ) => {},
                            Some(ServerToClientMsg::Exit{exit_reason}) => {
                                handle_exit_reason(&mut client_connection_bus, exit_reason, is_structured_client);
                                os_input.send_to_server(ClientToServerMsg::ClientExited);
                                break;
                            },
                            Some(ServerToClientMsg::Render{content: bytes}) => {
                                if !sent_init_messages {
                                    client_connection_bus
                                        .send_stdout(terminal_init_messages().concat());
                                    sent_init_messages = true;
                                }
                                client_connection_bus.send_stdout(bytes);
                            },
                            Some(ServerToClientMsg::SwitchSession{connect_to_session}) => {
                                reconnect_to_session = Some(connect_to_session);
                                switched_from_previous_session = true;
                                continue 'reconnect_loop;
                            },
                            Some(ServerToClientMsg::QueryTerminalSize) => {
                                client_connection_bus.send_control(
                                    WebServerToWebClientControlMessage::QueryTerminalSize,
                                );
                            },
                            Some(ServerToClientMsg::SetSoftKeyboard{on}) => {
                                client_connection_bus.send_control(
                                    WebServerToWebClientControlMessage::SetSoftKeyboard { on },
                                );
                            },
                            Some(ServerToClientMsg::MobileState{payload}) => {
                                if !is_structured_client {
                                    client_connection_bus.send_control(
                                        WebServerToWebClientControlMessage::MobileState { payload },
                                    );
                                }
                            },
                            Some(ServerToClientMsg::Log{lines}) => {
                                client_connection_bus.send_control(
                                    WebServerToWebClientControlMessage::Log { lines },
                                );
                            },
                            Some(ServerToClientMsg::LogError{lines}) => {
                                client_connection_bus.send_control(
                                    WebServerToWebClientControlMessage::LogError { lines },
                                );
                            },
                            Some(ServerToClientMsg::RenamedSession{name: new_session_name}) => {
                                client_connection_bus.send_control(
                                    WebServerToWebClientControlMessage::SwitchedSession {
                                        new_session_name,
                                    },
                                );
                            },
                            Some(ServerToClientMsg::ConfigFileUpdated) => {
                                let mut new_config = config.clone();
                                let mut new_config_options = config_options.clone();
                                reload_config_from_disk(&mut new_config, &mut new_config_options, &config_file_path);
                                {
                                    // Re-seed host-query cache for this client
                                    // so OSC 10/11/4 replies follow the new theme.
                                    if !is_structured_client {
                                        for seed in build_host_query_seed_msgs(&new_config, &config_options) {
                                            os_input.send_to_server(seed);
                                        }
                                    }
                                    let set_config_payload = SetConfigPayload::from(&new_config);
                                    client_connection_bus.send_control(
                                        WebServerToWebClientControlMessage::SetConfig(set_config_payload),
                                    );
                                }
                            },
                            Some(ServerToClientMsg::RenderFrame { frame }) => {
                                if is_structured_client {
                                    client_connection_bus.send_frame(frame);
                                }
                            },
                            // Subscribe-only messages — not relevant for web clients
                            Some(ServerToClientMsg::PaneRenderUpdate { .. }) => {},
                            Some(ServerToClientMsg::SubscribedPaneClosed { .. }) => {},
                            Some(ServerToClientMsg::SessionEvent { .. }) => {},
                            Some(ServerToClientMsg::EmitNestedSessionFrame { payload_bytes }) => {
                                client_connection_bus.send_control(
                                    WebServerToWebClientControlMessage::NestedSessionFrame {
                                        payload_bytes,
                                    },
                                );
                            },
                            Some(ServerToClientMsg::HostProgramStatus { .. }) => {},
                            Some(ServerToClientMsg::SessionAttention { .. }) => {},
                            Some(ServerToClientMsg::SessionPreview { .. }) => {},
                            Some(ServerToClientMsg::PaneMirror { .. }) => {},
                            Some(ServerToClientMsg::PasteFromClipboard { .. }) => {},
                            Some(ServerToClientMsg::ForwardQueryToHost {
                                token,
                                query_bytes,
                                resolve_async,
                            }) if is_structured_client => {
                                client_connection_bus.send_control(
                                    WebServerToWebClientControlMessage::ForwardQueryToHost {
                                        token,
                                        query_bytes,
                                        resolve_async,
                                    },
                                );
                            },
                            Some(ServerToClientMsg::ForwardQueryToHost { token, .. }) => {
                                // Reply immediately with empty reply_bytes.
                                // This is the existing convention that signals
                                // "no host reply available — please synthesize
                                // from cached state". The server's
                                // synthesize_cached_reply path will use the
                                // pixel dimensions and colors we have already
                                // seeded from the browser/config, returning a
                                // real answer rather than waiting for the
                                // 1000ms forward timeout.
                                os_input.send_to_server(
                                    ClientToServerMsg::ForwardedReplyFromHost {
                                        token,
                                        reply_bytes: Vec::new(),
                                    },
                                );
                            },
                            None => {
                                if unknown_message_count >= 1000 {
                                    log::error!("Error: Received more than 1000 consecutive unknown server messages, disconnecting.");
                                    // this probably means we're in an infinite loop, let's
                                    // disconnect so as not to cause 100% CPU
                                    break;
                                }
                            },
                        }
                    }
                    if reconnect_to_session.is_none() {
                        break;
                    }
                }
            }
        });
}

pub fn structured_client_declarations() -> Vec<ClientToServerMsg> {
    vec![
        ClientToServerMsg::KittyGraphicsSupport {
            supported: true,
            local_media: false,
            shm_dir: None,
        },
        ClientToServerMsg::SixelSupport { supported: true },
        ClientToServerMsg::StructuredRenderSupport {
            supported: true,
            row_shifts: false,
        },
    ]
}

fn handle_exit_reason(
    client_connection_bus: &mut ClientConnectionBus,
    exit_reason: ExitReason,
    is_structured_client: bool,
) {
    if is_structured_client {
        let kicked = exit_reason == ExitReason::KickedByHost;
        client_connection_bus.send_control(WebServerToWebClientControlMessage::Exit {
            reason: exit_reason,
        });
        if kicked {
            client_connection_bus.close_connection_kicked();
        } else {
            client_connection_bus.close_connection();
        }
        return;
    }
    match exit_reason {
        ExitReason::KickedByHost => {
            client_connection_bus.close_connection_kicked();
            return;
        },
        ExitReason::WebClientsForbidden => {
            client_connection_bus.send_stdout(format!(
                "\u{1b}[2J\n Web Clients are not allowed to attach to this session."
            ));
        },
        ExitReason::Error(e) => {
            let goto_start_of_last_line = format!("\u{1b}[{};{}H", 1, 1);
            let clear_client_terminal_attributes = "\u{1b}[?1l\u{1b}=\u{1b}[r\u{1b}[?1000l\u{1b}[?1002l\u{1b}[?1003l\u{1b}[?1005l\u{1b}[?1006l\u{1b}[?12l";
            let disable_mouse = "\u{1b}[?1006l\u{1b}[?1015l\u{1b}[?1003l\u{1b}[?1002l\u{1b}[?1000l";
            let error = format!(
                "{}{}\n{}{}\n",
                disable_mouse,
                clear_client_terminal_attributes,
                goto_start_of_last_line,
                e.to_string().replace("\n", "\n\r")
            );
            client_connection_bus.send_stdout(format!("\u{1b}[2J\n{}", error));
        },
        _ => {},
    }
    client_connection_bus.close_connection();
}

fn reload_config_from_disk(
    config_without_layout: &mut Config,
    config_options_without_layout: &mut Options,
    config_file_path: &Option<PathBuf>,
) {
    let mut cli_args = CliArgs::default();
    cli_args.config = config_file_path.clone();
    match Setup::from_cli_args(&cli_args) {
        Ok((_, _, _, reloaded_config_without_layout, reloaded_config_options_without_layout)) => {
            *config_without_layout = reloaded_config_without_layout;
            *config_options_without_layout = reloaded_config_options_without_layout;
        },
        Err(e) => {
            log::error!("Failed to reload config: {}", e);
        },
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_structured_client_is_declared_capable_of_inline_graphics_and_nothing_local() {
        let declarations = structured_client_declarations();
        assert_eq!(
            declarations,
            vec![
                ClientToServerMsg::KittyGraphicsSupport {
                    supported: true,
                    local_media: false,
                    shm_dir: None,
                },
                ClientToServerMsg::SixelSupport { supported: true },
                ClientToServerMsg::StructuredRenderSupport {
                    supported: true,
                    row_shifts: false
                },
            ],
            "a remote structured client renders inline media itself and can read no file this \
             machine writes"
        );
    }
}
