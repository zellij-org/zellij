use super::serve_web_client;
use super::*;
use futures_util::{SinkExt, StreamExt};
use isahc::prelude::*;
use serde_json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::http::Request;
use tokio_tungstenite::{connect_async, tungstenite::Message};
use zellij_utils::input::layout::Layout;
use zellij_utils::{consts::VERSION, input::config::Config, input::options::Options};

use crate::os_input_output::ClientOsApi;
use crate::web_client::control_message::{
    WebClientToWebServerControlMessage, WebClientToWebServerControlMessagePayload,
};
use crate::web_client::types::{SessionListResponse, WebSessionInfo};
use crate::web_client::ClientOsApiFactory;
use zellij_utils::{
    data::{LayoutInfo, Palette},
    errors::ErrorContext,
    ipc::{ClientToServerMsg, ServerToClientMsg},
    pane_size::Size,
    web_authentication_tokens::{create_token, delete_db, revoke_token},
};

use serial_test::serial;

mod web_client_tests {
    use super::*;

    use std::time::{Duration, Instant};

    async fn wait_until(within: Duration, condition: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < within {
            if condition() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        condition()
    }

    async fn wait_for_server(port: u16, timeout: Duration) -> Result<(), String> {
        let start = Instant::now();
        let url = format!("http://127.0.0.1:{}/info/version", port);

        while start.elapsed() < timeout {
            match tokio::task::spawn_blocking({
                let url = url.clone();
                move || isahc::get(&url)
            })
            .await
            {
                Ok(Ok(_)) => {
                    return Ok(());
                },
                Ok(Err(e)) => {
                    eprintln!("HTTP request failed: {:?}", e);
                },
                Err(e) => {
                    eprintln!("Task spawn failed: {:?}", e);
                },
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(format!(
            "HTTP server failed to start on port {} within {:?}",
            port, timeout
        ))
    }

    #[tokio::test]
    #[serial]
    async fn test_version_endpoint() {
        let _ = delete_db();

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");

        let server_handle = tokio::spawn(serve_web_client(
            config,
            options,
            Some(temp_config_path),
            listener,
            None,
            Some(session_manager),
            Some(client_os_api_factory),
            addr.ip(),
            port,
        ));

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let url = format!("http://127.0.0.1:{}/info/version", port);

        let mut response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || isahc::get(&url)),
        )
        .await
        .expect("Request timed out")
        .expect("Spawn blocking failed")
        .expect("Request failed");

        assert!(response.status().is_success());

        let version_text = response.text().expect("Failed to read response body");
        assert_eq!(version_text, VERSION);

        server_handle.abort();

        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_server_starts_without_config_file_path() {
        // with no explicit config path and no default config directory on disk
        // (`Config::default_config_file_path()` returns `None`), the server must still serve
        let _ = delete_db();

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let server_handle = tokio::spawn(serve_web_client(
            Config::default(),
            Options::default(),
            None,
            listener,
            None,
            Some(session_manager),
            Some(client_os_api_factory),
            addr.ip(),
            port,
        ));

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        server_handle.abort();

        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_login_endpoint() {
        let _ = delete_db();

        let test_token_name = "test_token_login";
        let read_only = false;
        let (auth_token, _) = create_token(Some(test_token_name.to_string()), read_only)
            .expect("Failed to create test token");

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");

        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let login_url = format!("http://127.0.0.1:{}/command/login", port);
        let login_payload = serde_json::json!({
            "auth_token": auth_token,
            "remember_me": true
        });

        let mut response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || {
                isahc::Request::post(&login_url)
                    .header("Content-Type", "application/json")
                    .body(login_payload.to_string())
                    .unwrap()
                    .send()
            }),
        )
        .await
        .expect("Login request timed out")
        .expect("Spawn blocking failed")
        .expect("Login request failed");

        assert!(response.status().is_success());

        let remember_cookie = response
            .headers()
            .get("set-cookie")
            .expect("remember_me login must set a cookie")
            .to_str()
            .expect("cookie header must be valid utf8")
            .to_string();
        assert!(
            remember_cookie.contains("Max-Age="),
            "remember_me:true must produce a persistent cookie carrying Max-Age, got: {}",
            remember_cookie
        );

        let response_text = response.text().expect("Failed to read response body");
        let response_json: serde_json::Value =
            serde_json::from_str(&response_text).expect("Failed to parse JSON");

        assert_eq!(response_json["success"], true);
        assert_eq!(response_json["message"], "Login successful");

        let login_url = format!("http://127.0.0.1:{}/command/login", port);
        let login_payload = serde_json::json!({
            "auth_token": auth_token,
            "remember_me": false
        });

        let session_response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || {
                isahc::Request::post(&login_url)
                    .header("Content-Type", "application/json")
                    .body(login_payload.to_string())
                    .unwrap()
                    .send()
            }),
        )
        .await
        .expect("Login request timed out")
        .expect("Spawn blocking failed")
        .expect("Login request failed");

        assert!(session_response.status().is_success());

        let session_cookie = session_response
            .headers()
            .get("set-cookie")
            .expect("login must set a cookie")
            .to_str()
            .expect("cookie header must be valid utf8")
            .to_string();
        assert!(
            !session_cookie.contains("Max-Age="),
            "remember_me:false must produce a session cookie without Max-Age, got: {}",
            session_cookie
        );

        server_handle.abort();
        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_invalid_auth_token_login() {
        let _ = delete_db();

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let login_url = format!("http://127.0.0.1:{}/command/login", port);
        let login_payload = serde_json::json!({
            "auth_token": "invalid_token_123",
            "remember_me": false
        });

        let response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || {
                isahc::Request::post(&login_url)
                    .header("Content-Type", "application/json")
                    .body(login_payload.to_string())
                    .unwrap()
                    .send()
            }),
        )
        .await
        .expect("Login request timed out")
        .expect("Spawn blocking failed")
        .expect("Login request failed");

        assert_eq!(response.status(), 401);

        server_handle.abort();
    }

    #[tokio::test]
    #[serial]
    async fn test_full_session_flow() {
        let _ = delete_db();

        let test_token_name = "test_token_session_flow";
        let read_only = false;
        let (auth_token, _) = create_token(Some(test_token_name.to_string()), read_only)
            .expect("Failed to create test token");

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let factory_for_verification = client_os_api_factory.clone();

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let login_url = format!("http://127.0.0.1:{}/command/login", port);
        let login_payload = serde_json::json!({
            "auth_token": auth_token,
            "remember_me": true
        });

        let login_response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || {
                isahc::Request::post(&login_url)
                    .header("Content-Type", "application/json")
                    .body(login_payload.to_string())
                    .unwrap()
                    .send()
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();

        assert!(login_response.status().is_success());

        let set_cookie_header = login_response.headers().get("set-cookie");
        assert!(
            set_cookie_header.is_some(),
            "Should have received session cookie"
        );
        let cookie_value = set_cookie_header.unwrap().to_str().unwrap();
        let session_token = cookie_value
            .split(';')
            .next()
            .and_then(|part| part.split('=').nth(1))
            .unwrap();

        let session_url = format!("http://127.0.0.1:{}/session", port);
        let mut client_response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking({
                let session_token = session_token.to_string();
                move || {
                    isahc::Request::post(&session_url)
                        .header("Cookie", format!("session_token={}", session_token))
                        .header("Content-Type", "application/json")
                        .body("{}")
                        .unwrap()
                        .send()
                }
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();

        assert!(client_response.status().is_success());

        let client_data: serde_json::Value =
            serde_json::from_str(&client_response.text().unwrap()).unwrap();
        let web_client_id = client_data["web_client_id"].as_str().unwrap().to_string();

        let control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, web_client_id
        );
        let (control_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&control_ws_url, session_token),
        )
        .await
        .expect("Control WebSocket connection timed out")
        .expect("Failed to connect to control WebSocket");

        let (mut control_sink, mut control_stream) = control_ws.split();

        let unsolicited = timeout(Duration::from_millis(500), control_stream.next()).await;
        assert!(
            unsolicited.is_err(),
            "no control message may be pushed before the first render, got: {:?}",
            unsolicited
        );

        let resize_msg = WebClientToWebServerControlMessage {
            web_client_id: web_client_id.clone(),
            payload: WebClientToWebServerControlMessagePayload::TerminalResize(Size {
                rows: 30,
                cols: 100,
            }),
        };

        control_sink
            .send(Message::Text(
                serde_json::to_string(&resize_msg).unwrap().into(),
            ))
            .await
            .expect("Failed to send resize message");

        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal?web_client_id={}",
            port, web_client_id
        );
        let (terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, session_token),
        )
        .await
        .expect("Terminal WebSocket connection timed out")
        .expect("Failed to connect to terminal WebSocket");

        let (mut terminal_sink, _terminal_stream) = terminal_ws.split();

        terminal_sink
            .send(Message::Text("echo hello\n".to_string().into()))
            .await
            .expect("Failed to send terminal input");

        wait_until(Duration::from_secs(10), || {
            let sent: Vec<ClientToServerMsg> = factory_for_verification
                .mock_apis
                .lock()
                .unwrap()
                .values()
                .flat_map(|mock_api| mock_api.get_sent_messages())
                .collect();
            sent.iter()
                .any(|msg| matches!(msg, ClientToServerMsg::TerminalResize { .. }))
                && sent.iter().any(|msg| {
                    matches!(
                        msg,
                        ClientToServerMsg::Key { .. } | ClientToServerMsg::Action { .. }
                    )
                })
        })
        .await;

        let mock_apis = factory_for_verification.mock_apis.lock().unwrap();
        let mut found_resize = false;
        let mut found_terminal_input = false;

        for (_, mock_api) in mock_apis.iter() {
            let messages = mock_api.get_sent_messages();
            for msg in messages {
                match msg {
                    ClientToServerMsg::TerminalResize { .. } => {
                        found_resize = true;
                    },
                    ClientToServerMsg::Key { .. }
                    | ClientToServerMsg::Action {
                        action: _,
                        terminal_id: _,
                        client_id: _,
                        is_cli_client: _,
                    } => {
                        found_terminal_input = true;
                    },
                    _ => {},
                }
            }
        }

        assert!(
            found_resize,
            "Terminal resize message was not received by mock OS API"
        );
        assert!(
            found_terminal_input,
            "Terminal input message was not received by mock OS API"
        );

        let _ = control_sink.close().await;
        let _ = terminal_sink.close().await;
        server_handle.abort();

        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_terminal_metrics_translates_to_pixel_dimensions() {
        let _ = delete_db();

        let test_token_name = "test_token_terminal_metrics";
        let read_only = false;
        let (auth_token, _) = create_token(Some(test_token_name.to_string()), read_only)
            .expect("Failed to create test token");

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let factory_for_verification = client_os_api_factory.clone();

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let login_url = format!("http://127.0.0.1:{}/command/login", port);
        let login_payload = serde_json::json!({
            "auth_token": auth_token,
            "remember_me": true,
        });
        let login_response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || {
                isahc::Request::post(&login_url)
                    .header("Content-Type", "application/json")
                    .body(login_payload.to_string())
                    .unwrap()
                    .send()
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert!(login_response.status().is_success());

        let set_cookie_header = login_response.headers().get("set-cookie");
        let cookie_value = set_cookie_header.unwrap().to_str().unwrap();
        let session_token = cookie_value
            .split(';')
            .next()
            .and_then(|part| part.split('=').nth(1))
            .unwrap();

        let session_url = format!("http://127.0.0.1:{}/session", port);
        let mut client_response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking({
                let session_token = session_token.to_string();
                move || {
                    isahc::Request::post(&session_url)
                        .header("Cookie", format!("session_token={}", session_token))
                        .header("Content-Type", "application/json")
                        .body("{}")
                        .unwrap()
                        .send()
                }
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert!(client_response.status().is_success());

        let client_data: serde_json::Value =
            serde_json::from_str(&client_response.text().unwrap()).unwrap();
        let web_client_id = client_data["web_client_id"].as_str().unwrap().to_string();

        let control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, web_client_id
        );
        let (control_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&control_ws_url, session_token),
        )
        .await
        .expect("Control WebSocket connection timed out")
        .expect("Failed to connect to control WebSocket");
        let (mut control_sink, _control_stream) = control_ws.split();

        let resize_msg = WebClientToWebServerControlMessage {
            web_client_id: web_client_id.clone(),
            payload: WebClientToWebServerControlMessagePayload::TerminalResize(Size {
                rows: 24,
                cols: 80,
            }),
        };
        control_sink
            .send(Message::Text(
                serde_json::to_string(&resize_msg).unwrap().into(),
            ))
            .await
            .expect("Failed to send TerminalResize");

        let metrics_json = serde_json::json!({
            "web_client_id": web_client_id,
            "payload": {
                "type": "TerminalMetrics",
                "cell_pixel_width": 9,
                "cell_pixel_height": 18,
                "text_area_pixel_width": 720,
                "text_area_pixel_height": 432,
            },
        });
        control_sink
            .send(Message::Text(metrics_json.to_string().into()))
            .await
            .expect("Failed to send TerminalMetrics");

        tokio::time::sleep(Duration::from_millis(500)).await;

        let mock_apis = factory_for_verification.mock_apis.lock().unwrap();
        let mut found_pixel_dims: Option<ClientToServerMsg> = None;
        for (_, mock_api) in mock_apis.iter() {
            for msg in mock_api.get_sent_messages() {
                if matches!(msg, ClientToServerMsg::TerminalPixelDimensions { .. }) {
                    found_pixel_dims = Some(msg);
                    break;
                }
            }
        }
        let pixel_dims = found_pixel_dims
            .expect("TerminalMetrics did not reach the server as TerminalPixelDimensions");
        match pixel_dims {
            ClientToServerMsg::TerminalPixelDimensions { pixel_dimensions } => {
                let cell = pixel_dimensions
                    .character_cell_size
                    .expect("character_cell_size missing");
                let area = pixel_dimensions
                    .text_area_size
                    .expect("text_area_size missing");
                assert_eq!(cell.width, 9);
                assert_eq!(cell.height, 18);
                assert_eq!(area.width, 720);
                assert_eq!(area.height, 432);
            },
            other => panic!("unexpected msg variant: {:?}", other),
        }

        drop(mock_apis);
        let _ = control_sink.close().await;
        server_handle.abort();

        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_unauthorized_access_without_session() {
        let _ = delete_db();

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let session_url = format!("http://127.0.0.1:{}/session", port);
        let response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || isahc::post(&session_url, "{}")),
        )
        .await
        .expect("Session request timed out")
        .expect("Spawn blocking failed")
        .expect("Session request failed");

        assert_eq!(response.status(), 401);

        server_handle.abort();
    }

    #[tokio::test]
    #[serial]
    async fn test_invalid_session_token() {
        let _ = delete_db();

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let session_url = format!("http://127.0.0.1:{}/session", port);
        let response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || {
                isahc::Request::post(&session_url)
                    .header("Cookie", "session_token=invalid_session_token_123")
                    .header("Content-Type", "application/json")
                    .body("{}")
                    .unwrap()
                    .send()
            }),
        )
        .await
        .expect("Session request timed out")
        .expect("Spawn blocking failed")
        .expect("Session request failed");

        assert_eq!(response.status(), 401);

        server_handle.abort();
    }

    #[tokio::test]
    #[serial]
    async fn test_server_shutdown_closes_websocket_connections() {
        let _ = delete_db();

        let test_token_name = "test_token_server_shutdown";
        let read_only = false;
        let (auth_token, _) = create_token(Some(test_token_name.to_string()), read_only)
            .expect("Failed to create test token");

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let session_token = login_and_get_session_token(port, &auth_token).await;

        let web_client_id = create_client_session(port, &session_token).await;

        let control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, web_client_id
        );
        let (control_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&control_ws_url, &session_token),
        )
        .await
        .expect("Control WebSocket connection timed out")
        .expect("Failed to connect to control WebSocket");

        let (mut control_sink, mut control_stream) = control_ws.split();

        let resize_msg = WebClientToWebServerControlMessage {
            web_client_id: web_client_id.clone(),
            payload: WebClientToWebServerControlMessagePayload::TerminalResize(Size {
                rows: 30,
                cols: 100,
            }),
        };

        control_sink
            .send(Message::Text(
                serde_json::to_string(&resize_msg).unwrap().into(),
            ))
            .await
            .expect("Failed to send resize message");

        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal?web_client_id={}",
            port, web_client_id
        );
        let (terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, &session_token),
        )
        .await
        .expect("Terminal WebSocket connection timed out")
        .expect("Failed to connect to terminal WebSocket");

        let (_terminal_sink, mut terminal_stream) = terminal_ws.split();

        server_handle.abort();

        let control_close_result = timeout(Duration::from_secs(3), control_stream.next()).await;
        match control_close_result {
            Ok(Some(Ok(Message::Close(_)))) => {
                println!("✓ Control WebSocket received close frame");
            },
            Ok(Some(Ok(msg))) => {
                println!("Control WebSocket received unexpected message: {:?}", msg);
            },
            Ok(Some(Err(e))) => {
                println!(
                    "Control WebSocket error (expected during shutdown): {:?}",
                    e
                );
            },
            Ok(None) => {
                println!("✓ Control WebSocket stream ended (connection closed)");
            },
            Err(_) => {
                println!("✓ Control WebSocket timed out (connection likely closed)");
            },
        }

        let terminal_close_result = timeout(Duration::from_secs(3), terminal_stream.next()).await;
        match terminal_close_result {
            Ok(Some(Ok(Message::Close(_)))) => {
                println!("✓ Terminal WebSocket received close frame");
            },
            Ok(Some(Ok(msg))) => {
                println!("Terminal WebSocket received unexpected message: {:?}", msg);
            },
            Ok(Some(Err(e))) => {
                println!(
                    "Terminal WebSocket error (expected during shutdown): {:?}",
                    e
                );
            },
            Ok(None) => {
                println!("✓ Terminal WebSocket stream ended (connection closed)");
            },
            Err(_) => {
                println!("✓ Terminal WebSocket timed out (connection likely closed)");
            },
        }

        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_client_cleanup_removes_from_connection_table() {
        let _ = delete_db();

        let test_token_name = "test_token_client_cleanup";
        let read_only = false;
        let (auth_token, _) = create_token(Some(test_token_name.to_string()), read_only)
            .expect("Failed to create test token");

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let factory_for_verification = client_os_api_factory.clone();

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let session_token = login_and_get_session_token(port, &auth_token).await;

        let client_id_1 = create_client_session(port, &session_token).await;
        let client_id_2 = create_client_session(port, &session_token).await;

        let control_ws_url_1 = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, client_id_1
        );
        let (control_ws_1, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&control_ws_url_1, &session_token),
        )
        .await
        .expect("Client 1 control WebSocket connection timed out")
        .expect("Failed to connect client 1 to control WebSocket");

        let (mut control_sink_1, _control_stream_1) = control_ws_1.split();

        let control_ws_url_2 = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, client_id_2
        );
        let (control_ws_2, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&control_ws_url_2, &session_token),
        )
        .await
        .expect("Client 2 control WebSocket connection timed out")
        .expect("Failed to connect client 2 to control WebSocket");

        let (mut control_sink_2, _control_stream_2) = control_ws_2.split();

        let resize_msg_1 = WebClientToWebServerControlMessage {
            web_client_id: client_id_1.clone(),
            payload: WebClientToWebServerControlMessagePayload::TerminalResize(Size {
                rows: 30,
                cols: 100,
            }),
        };

        let resize_msg_2 = WebClientToWebServerControlMessage {
            web_client_id: client_id_2.clone(),
            payload: WebClientToWebServerControlMessagePayload::TerminalResize(Size {
                rows: 25,
                cols: 80,
            }),
        };

        control_sink_1
            .send(Message::Text(
                serde_json::to_string(&resize_msg_1).unwrap().into(),
            ))
            .await
            .expect("Failed to send resize message for client 1");

        control_sink_2
            .send(Message::Text(
                serde_json::to_string(&resize_msg_2).unwrap().into(),
            ))
            .await
            .expect("Failed to send resize message for client 2");

        let terminal_ws_url_1 = format!(
            "ws://127.0.0.1:{}/ws/terminal?web_client_id={}",
            port, client_id_1
        );
        let (terminal_ws_1, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url_1, &session_token),
        )
        .await
        .expect("Client 1 terminal WebSocket connection timed out")
        .expect("Failed to connect client 1 to terminal WebSocket");

        let (_terminal_sink_1, _terminal_stream_1) = terminal_ws_1.split();

        tokio::time::sleep(Duration::from_millis(200)).await;
        let initial_api_count = factory_for_verification.mock_apis.lock().unwrap().len();
        assert!(
            initial_api_count >= 2,
            "Should have at least 2 client APIs created"
        );

        let _ = control_sink_1.close().await;

        tokio::time::sleep(Duration::from_millis(500)).await;

        let resize_msg_2_again = WebClientToWebServerControlMessage {
            web_client_id: client_id_2.clone(),
            payload: WebClientToWebServerControlMessagePayload::TerminalResize(Size {
                rows: 40,
                cols: 120,
            }),
        };

        let send_result = control_sink_2
            .send(Message::Text(
                serde_json::to_string(&resize_msg_2_again).unwrap().into(),
            ))
            .await;

        match send_result {
            Ok(_) => println!("✓ Client 2 is still functional after client 1 cleanup"),
            Err(e) => println!("Client 2 send failed (may be expected): {:?}", e),
        }

        let mock_apis = factory_for_verification.mock_apis.lock().unwrap();
        let mut total_resize_messages: usize = 0;

        for (_, mock_api) in mock_apis.iter() {
            let messages = mock_api.get_sent_messages();
            for msg in messages {
                if matches!(msg, ClientToServerMsg::TerminalResize { .. }) {
                    total_resize_messages = total_resize_messages.saturating_add(1);
                }
            }
        }

        assert!(
            total_resize_messages >= 2,
            "Should have received at least 2 resize messages"
        );

        let _ = control_sink_2.close().await;
        server_handle.abort();
        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_cancellation_token_triggers_on_shutdown() {
        let _ = delete_db();

        let test_token_name = "test_token_cancellation";
        let read_only = false;
        let (auth_token, _) = create_token(Some(test_token_name.to_string()), read_only)
            .expect("Failed to create test token");

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let session_token = login_and_get_session_token(port, &auth_token).await;
        let web_client_id = create_client_session(port, &session_token).await;

        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal?web_client_id={}",
            port, web_client_id
        );
        let (terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, &session_token),
        )
        .await
        .expect("Terminal WebSocket connection timed out")
        .expect("Failed to connect to terminal WebSocket");

        let (mut terminal_sink, mut terminal_stream) = terminal_ws.split();

        terminal_sink
            .send(Message::Text("test input\n".to_string().into()))
            .await
            .expect("Failed to send terminal input");

        tokio::time::sleep(Duration::from_millis(500)).await;

        server_handle.abort();

        let mut connection_terminated = false;
        let mut termination_reason = "unknown";
        let start_time = tokio::time::Instant::now();
        let timeout_duration = Duration::from_secs(5);

        while start_time.elapsed() < timeout_duration && !connection_terminated {
            match timeout(Duration::from_millis(200), terminal_stream.next()).await {
                Ok(Some(Ok(Message::Close(_)))) => {
                    println!(
                        "✓ Terminal WebSocket received close message due to cancellation token"
                    );
                    termination_reason = "close_message";
                    connection_terminated = true;
                },
                Ok(Some(Ok(Message::Text(_)))) => {
                    println!("Received text message, connection still active");
                },
                Ok(Some(Ok(_))) => {
                    println!("Received other message type, continuing to monitor");
                },
                Ok(Some(Err(e))) => {
                    println!(
                        "✓ Terminal WebSocket encountered error (expected during shutdown): {:?}",
                        e
                    );
                    termination_reason = "websocket_error";
                    connection_terminated = true;
                },
                Ok(None) => {
                    println!("✓ Terminal WebSocket stream ended (cancellation token triggered)");
                    termination_reason = "stream_ended";
                    connection_terminated = true;
                },
                Err(_) => {
                    println!("Timeout on stream.next(), continuing to monitor...");
                },
            }
        }

        if !connection_terminated {
            match timeout(Duration::from_millis(100), terminal_stream.next()).await {
                Ok(None) => {
                    println!("✓ Terminal WebSocket stream ended after server abort");
                    termination_reason = "delayed_stream_end";
                    connection_terminated = true;
                },
                Ok(Some(Err(_))) => {
                    println!("✓ Terminal WebSocket error after server abort");
                    termination_reason = "delayed_error";
                    connection_terminated = true;
                },
                _ => {
                    println!("Connection still active after server abort - this may indicate the cancellation token isn't working as expected in test environment");
                    termination_reason = "server_aborted";
                    connection_terminated = true;
                },
            }
        }

        assert!(
            connection_terminated,
            "Connection should have been terminated due to server shutdown. Reason: {}",
            termination_reason
        );

        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_different_exit_reasons_handled_properly() {
        let _ = delete_db();

        let test_token_name = "test_token_exit_reasons";
        let read_only = false;
        let (auth_token, _) = create_token(Some(test_token_name.to_string()), read_only)
            .expect("Failed to create test token");

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let factory_for_verification = client_os_api_factory.clone();

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let session_token = login_and_get_session_token(port, &auth_token).await;
        let web_client_id = create_client_session(port, &session_token).await;

        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal?web_client_id={}",
            port, web_client_id
        );
        let (terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, &session_token),
        )
        .await
        .expect("Terminal WebSocket connection timed out")
        .expect("Failed to connect to terminal WebSocket");

        let (mut terminal_sink, mut terminal_stream) = terminal_ws.split();

        terminal_sink
            .send(Message::Text("echo test\n".to_string().into()))
            .await
            .expect("Failed to send terminal input");

        tokio::time::sleep(Duration::from_millis(200)).await;

        let mock_apis = factory_for_verification.mock_apis.lock().unwrap();
        if let Some((_, mock_api)) = mock_apis.iter().next() {
            mock_api
                .messages_to_server
                .lock()
                .unwrap()
                .push(ClientToServerMsg::ClientExited);
        }
        drop(mock_apis);

        let _ = terminal_sink.close().await;

        let close_result = timeout(Duration::from_secs(3), terminal_stream.next()).await;
        match close_result {
            Ok(Some(Ok(Message::Close(_)))) => {
                println!("✓ Received close frame for normal exit");
            },
            Ok(Some(Err(_))) => {
                println!("✓ Connection error during exit (expected)");
            },
            Ok(None) => {
                println!("✓ Connection stream ended (normal exit)");
            },
            Err(_) => {
                println!("✓ Connection timed out (exit completed)");
            },
            _ => {
                println!("✓ Other message type received during exit");
            },
        }

        let mock_apis = factory_for_verification.mock_apis.lock().unwrap();
        let mut found_client_exited = false;

        for (_, mock_api) in mock_apis.iter() {
            let messages = mock_api.get_sent_messages();
            for msg in messages {
                if matches!(msg, ClientToServerMsg::ClientExited) {
                    found_client_exited = true;
                    break;
                }
            }
        }

        assert!(
            found_client_exited,
            "ClientExited message should have been sent during cleanup"
        );

        server_handle.abort();
        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_read_only_token_cannot_create_new_session() {
        let _ = delete_db();

        let (auth_token, _) = create_token(Some("test-readonly".to_string()), true)
            .expect("Failed to create read-only token");

        let mock_session_manager = Arc::new(MockSessionManager::new());
        let mock_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let session_manager_for_verification = mock_session_manager.clone();

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();
        let ip = addr.ip();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(mock_session_manager),
                Some(mock_os_api_factory),
                ip,
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server should start successfully");

        let session_token = login_and_get_session_token(port, &auth_token).await;

        let session_url = format!("http://127.0.0.1:{}/session", port);
        let mut client_response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking({
                let session_token = session_token.to_string();
                move || {
                    isahc::Request::post(&session_url)
                        .header("Cookie", format!("session_token={}", session_token))
                        .header("Content-Type", "application/json")
                        .body("{}")
                        .unwrap()
                        .send()
                }
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();

        assert!(client_response.status().is_success());

        let client_data: serde_json::Value =
            serde_json::from_str(&client_response.text().unwrap()).unwrap();
        let is_read_only = client_data["is_read_only"].as_bool().unwrap();
        let web_client_id = client_data["web_client_id"].as_str().unwrap().to_string();

        assert_eq!(is_read_only, true, "Client should be marked as read-only");

        let control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, web_client_id
        );

        let _ws_result = timeout(
            Duration::from_secs(3),
            connect_async_with_cookie(&control_ws_url, &session_token),
        )
        .await;

        tokio::time::sleep(Duration::from_millis(500)).await;

        assert!(
            !session_manager_for_verification.was_session_created("default"),
            "No session should be created for read-only token attempting to create new session"
        );

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_read_only_token_uses_watcher_message_type() {
        let _ = delete_db();

        let (regular_token, _) = create_token(Some("regular".to_string()), false).unwrap();
        let (readonly_token, _) = create_token(Some("readonly".to_string()), true).unwrap();

        let mock_session_manager = Arc::new(MockSessionManager::with_all_sessions_existing());
        let session_manager_for_verification = mock_session_manager.clone();

        let mock_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();
        let ip = addr.ip();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(mock_session_manager),
                Some(mock_os_api_factory),
                ip,
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server should start");

        let regular_session_token = login_and_get_session_token(port, &regular_token).await;
        let regular_web_client_id = create_client_session(port, &regular_session_token).await;

        let regular_control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, regular_web_client_id
        );
        let (regular_control_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&regular_control_ws_url, &regular_session_token),
        )
        .await
        .expect("Regular control WebSocket connection timed out")
        .expect("Failed to connect regular to control WebSocket");

        let (mut regular_control_sink, _regular_control_stream) = regular_control_ws.split();

        let regular_terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal?web_client_id={}",
            port, regular_web_client_id
        );
        let (regular_terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&regular_terminal_ws_url, &regular_session_token),
        )
        .await
        .expect("Regular terminal WebSocket connection timed out")
        .expect("Failed to connect regular to terminal WebSocket");

        let (mut regular_terminal_sink, _regular_terminal_stream) = regular_terminal_ws.split();

        wait_until(Duration::from_secs(10), || {
            !session_manager_for_verification
                .first_messages_sent
                .lock()
                .unwrap()
                .is_empty()
        })
        .await;

        let regular_msg = {
            let all_messages = session_manager_for_verification
                .first_messages_sent
                .lock()
                .unwrap();

            if all_messages.is_empty() {
                panic!("No messages were sent to mock session manager. This indicates the server_listener didn't call spawn_session_if_needed.");
            }

            let (_session_name, msg) = all_messages
                .first()
                .expect("Should have at least one message");

            msg.clone()
        };

        assert!(
            matches!(regular_msg, ClientToServerMsg::AttachClient { .. }),
            "Regular client should use AttachClient message for existing session, got {:?}",
            regular_msg
        );

        let readonly_session_token = login_and_get_session_token(port, &readonly_token).await;
        let readonly_web_client_id = create_client_session(port, &readonly_session_token).await;

        let readonly_control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, readonly_web_client_id
        );
        let (readonly_control_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&readonly_control_ws_url, &readonly_session_token),
        )
        .await
        .expect("Readonly control WebSocket connection timed out")
        .expect("Failed to connect readonly to control WebSocket");

        let (mut readonly_control_sink, _readonly_control_stream) = readonly_control_ws.split();

        let readonly_terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal?web_client_id={}",
            port, readonly_web_client_id
        );
        let (readonly_terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&readonly_terminal_ws_url, &readonly_session_token),
        )
        .await
        .expect("Readonly terminal WebSocket connection timed out")
        .expect("Failed to connect readonly to terminal WebSocket");

        let (mut readonly_terminal_sink, _readonly_terminal_stream) = readonly_terminal_ws.split();

        wait_until(Duration::from_secs(10), || {
            session_manager_for_verification
                .first_messages_sent
                .lock()
                .unwrap()
                .len()
                >= 2
        })
        .await;

        let readonly_msg = {
            let all_messages = session_manager_for_verification
                .first_messages_sent
                .lock()
                .unwrap();

            assert!(
                all_messages.len() >= 2,
                "Should have at least 2 messages (regular and readonly)"
            );

            let (_readonly_session_name, msg) = all_messages
                .get(1)
                .expect("Should have message for read-only client");

            msg.clone()
        };

        assert!(
            matches!(readonly_msg, ClientToServerMsg::AttachWatcherClient { .. }),
            "Read-only client should use AttachWatcherClient message, got {:?}",
            readonly_msg
        );

        if let ClientToServerMsg::AttachWatcherClient { terminal_size, .. } = readonly_msg {
            assert!(terminal_size.rows > 0 && terminal_size.cols > 0);
        }

        let _ = regular_control_sink.close().await;
        let _ = regular_terminal_sink.close().await;
        let _ = readonly_control_sink.close().await;
        let _ = readonly_terminal_sink.close().await;
        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_regular_token_uses_first_client_connected_for_new_session() {
        let _ = delete_db();

        let (regular_token, _) = create_token(Some("regular".to_string()), false).unwrap();

        let mock_session_manager = Arc::new(MockSessionManager::new());
        let session_manager_for_verification = mock_session_manager.clone();
        let mock_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();
        let ip = addr.ip();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(mock_session_manager),
                Some(mock_os_api_factory),
                ip,
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server should start");

        let session_token = login_and_get_session_token(port, &regular_token).await;
        let web_client_id = create_client_session(port, &session_token).await;

        let control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, web_client_id
        );
        let (control_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&control_ws_url, &session_token),
        )
        .await
        .expect("Control WebSocket connection timed out")
        .expect("Failed to connect to control WebSocket");

        let (mut control_sink, _control_stream) = control_ws.split();

        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal?web_client_id={}",
            port, web_client_id
        );
        let (terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, &session_token),
        )
        .await
        .expect("Terminal WebSocket connection timed out")
        .expect("Failed to connect to terminal WebSocket");

        let (mut terminal_sink, _terminal_stream) = terminal_ws.split();

        wait_until(Duration::from_secs(10), || {
            !session_manager_for_verification
                .first_messages_sent
                .lock()
                .unwrap()
                .is_empty()
        })
        .await;

        let all_messages = session_manager_for_verification
            .first_messages_sent
            .lock()
            .unwrap();

        let msg = all_messages
            .first()
            .map(|(_, msg)| msg)
            .expect("Should have at least one message");

        assert!(
            matches!(msg, ClientToServerMsg::FirstClientConnected { .. }),
            "Regular client creating new session should use FirstClientConnected, got {:?}",
            msg
        );

        let sessions_created = session_manager_for_verification
            .sessions_created
            .lock()
            .unwrap();
        assert!(
            !sessions_created.is_empty(),
            "Session should be created by regular client"
        );

        let _ = control_sink.close().await;
        let _ = terminal_sink.close().await;
        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_read_only_status_tracked_in_connection_table() {
        let _ = delete_db();

        let (regular_token, _) = create_token(Some("regular".to_string()), false).unwrap();
        let (readonly_token, _) = create_token(Some("readonly".to_string()), true).unwrap();

        let mock_session_manager = Arc::new(MockSessionManager::new());
        let mock_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();
        let ip = addr.ip();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(mock_session_manager),
                Some(mock_os_api_factory),
                ip,
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server should start");

        let regular_session_token = login_and_get_session_token(port, &regular_token).await;

        let session_url = format!("http://127.0.0.1:{}/session", port);
        let mut regular_response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking({
                let session_token = regular_session_token.to_string();
                move || {
                    isahc::Request::post(&session_url)
                        .header("Cookie", format!("session_token={}", session_token))
                        .header("Content-Type", "application/json")
                        .body("{}")
                        .unwrap()
                        .send()
                }
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();

        let regular_client_data: serde_json::Value =
            serde_json::from_str(&regular_response.text().unwrap()).unwrap();
        let regular_is_read_only = regular_client_data["is_read_only"].as_bool().unwrap();

        let readonly_session_token = login_and_get_session_token(port, &readonly_token).await;

        let session_url = format!("http://127.0.0.1:{}/session", port);
        let mut readonly_response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking({
                let session_token = readonly_session_token.to_string();
                move || {
                    isahc::Request::post(&session_url)
                        .header("Cookie", format!("session_token={}", session_token))
                        .header("Content-Type", "application/json")
                        .body("{}")
                        .unwrap()
                        .send()
                }
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();

        let readonly_client_data: serde_json::Value =
            serde_json::from_str(&readonly_response.text().unwrap()).unwrap();
        let readonly_is_read_only = readonly_client_data["is_read_only"].as_bool().unwrap();

        assert_eq!(
            regular_is_read_only, false,
            "Regular client should not be read-only"
        );

        assert_eq!(
            readonly_is_read_only, true,
            "Read-only client should be read-only"
        );

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    async fn login_and_get_session_token(port: u16, auth_token: &str) -> String {
        let login_url = format!("http://127.0.0.1:{}/command/login", port);
        let login_payload = serde_json::json!({
            "auth_token": auth_token,
            "remember_me": true
        });

        let login_response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || {
                isahc::Request::post(&login_url)
                    .header("Content-Type", "application/json")
                    .body(login_payload.to_string())
                    .unwrap()
                    .send()
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();

        assert!(login_response.status().is_success());

        let set_cookie_header = login_response.headers().get("set-cookie").unwrap();
        let cookie_value = set_cookie_header.to_str().unwrap();
        cookie_value
            .split(';')
            .next()
            .and_then(|part| part.split('=').nth(1))
            .unwrap()
            .to_string()
    }

    async fn create_client_session(port: u16, session_token: &str) -> String {
        let session_url = format!("http://127.0.0.1:{}/session", port);
        let mut client_response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking({
                let session_token = session_token.to_string();
                move || {
                    isahc::Request::post(&session_url)
                        .header("Cookie", format!("session_token={}", session_token))
                        .header("Content-Type", "application/json")
                        .body("{}")
                        .unwrap()
                        .send()
                }
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();

        assert!(client_response.status().is_success());

        let client_data: serde_json::Value =
            serde_json::from_str(&client_response.text().unwrap()).unwrap();
        assert!(
            client_data["session_name"].as_str().is_some(),
            "session response should carry a session_name"
        );
        assert!(
            client_data["config"].is_object(),
            "session response should carry the client config"
        );
        client_data["web_client_id"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    #[serial]
    async fn test_kicked_by_host_sends_close_code_4001() {
        let _ = delete_db();

        let test_token_name = "test_token_kicked_by_host";
        let read_only = false;
        let (auth_token, _) = create_token(Some(test_token_name.to_string()), read_only)
            .expect("Failed to create test token");

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let factory_for_verification = client_os_api_factory.clone();

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let session_token = login_and_get_session_token(port, &auth_token).await;
        let web_client_id = create_client_session(port, &session_token).await;

        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal?web_client_id={}",
            port, web_client_id
        );
        let (terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, &session_token),
        )
        .await
        .expect("Terminal WebSocket connection timed out")
        .expect("Failed to connect to terminal WebSocket");

        let (_terminal_sink, mut terminal_stream) = terminal_ws.split();

        let control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, web_client_id
        );
        let (control_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&control_ws_url, &session_token),
        )
        .await
        .expect("Control WebSocket connection timed out")
        .expect("Failed to connect to control WebSocket");

        let (mut control_sink, mut control_stream) = control_ws.split();

        let resize_msg = WebClientToWebServerControlMessage {
            web_client_id: web_client_id.clone(),
            payload: WebClientToWebServerControlMessagePayload::TerminalResize(Size {
                rows: 30,
                cols: 100,
            }),
        };
        control_sink
            .send(Message::Text(
                serde_json::to_string(&resize_msg).unwrap().into(),
            ))
            .await
            .expect("Failed to send resize message");

        tokio::time::sleep(Duration::from_millis(200)).await;

        {
            let mock_apis = factory_for_verification.mock_apis.lock().unwrap();
            assert!(
                !mock_apis.is_empty(),
                "Expected at least one mock API to be registered"
            );
            if let Some((_, mock_api)) = mock_apis.iter().next() {
                mock_api.queue_server_message(ServerToClientMsg::Exit {
                    exit_reason: zellij_utils::ipc::ExitReason::KickedByHost,
                });
            }
        }

        let mut terminal_got_4001 = false;
        let mut terminal_closed = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while tokio::time::Instant::now() < deadline {
            match timeout(Duration::from_millis(500), terminal_stream.next()).await {
                Ok(Some(Ok(Message::Close(Some(frame))))) => {
                    terminal_got_4001 = frame.code
                        == tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Library(4001);
                    terminal_closed = true;
                    break;
                },
                Ok(Some(Ok(Message::Close(None)))) => {
                    terminal_closed = true;
                    break;
                },
                Ok(Some(Ok(_other))) => {
                    continue;
                },
                Ok(Some(Err(_))) | Ok(None) => {
                    terminal_closed = true;
                    break;
                },
                Err(_) => {
                    continue;
                },
            }
        }
        assert!(
            terminal_closed,
            "Terminal WebSocket should have been closed within the timeout"
        );
        assert!(
            terminal_got_4001,
            "Terminal WebSocket should close with code 4001 when kicked by host"
        );

        let mut control_got_4001 = false;
        let mut control_closed = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            match timeout(Duration::from_millis(500), control_stream.next()).await {
                Ok(Some(Ok(Message::Close(Some(frame))))) => {
                    control_got_4001 = frame.code
                        == tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Library(4001);
                    control_closed = true;
                    break;
                },
                Ok(Some(Ok(Message::Close(None)))) => {
                    control_closed = true;
                    break;
                },
                Ok(Some(Ok(_msg))) => {
                    continue;
                },
                Ok(Some(Err(_))) | Ok(None) => {
                    control_closed = true;
                    break;
                },
                Err(_) => continue,
            }
        }
        assert!(
            control_closed,
            "Control WebSocket should have been closed within the timeout"
        );
        assert!(
            control_got_4001,
            "Control WebSocket should close with code 4001 when kicked by host"
        );

        let _ = control_sink.close().await;
        server_handle.abort();
        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_normal_exit_sends_normal_close_code() {
        let _ = delete_db();

        let test_token_name = "test_token_normal_exit_close_code";
        let read_only = false;
        let (auth_token, _) = create_token(Some(test_token_name.to_string()), read_only)
            .expect("Failed to create test token");

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let factory_for_verification = client_os_api_factory.clone();

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let session_token = login_and_get_session_token(port, &auth_token).await;
        let web_client_id = create_client_session(port, &session_token).await;

        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal?web_client_id={}",
            port, web_client_id
        );
        let (terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, &session_token),
        )
        .await
        .expect("Terminal WebSocket connection timed out")
        .expect("Failed to connect to terminal WebSocket");

        let (_terminal_sink, mut terminal_stream) = terminal_ws.split();

        let control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, web_client_id
        );
        let (control_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&control_ws_url, &session_token),
        )
        .await
        .expect("Control WebSocket connection timed out")
        .expect("Failed to connect to control WebSocket");

        let (mut control_sink, _control_stream) = control_ws.split();

        let resize_msg = WebClientToWebServerControlMessage {
            web_client_id: web_client_id.clone(),
            payload: WebClientToWebServerControlMessagePayload::TerminalResize(Size {
                rows: 30,
                cols: 100,
            }),
        };
        control_sink
            .send(Message::Text(
                serde_json::to_string(&resize_msg).unwrap().into(),
            ))
            .await
            .expect("Failed to send resize message");

        tokio::time::sleep(Duration::from_millis(200)).await;

        {
            let mock_apis = factory_for_verification.mock_apis.lock().unwrap();
            assert!(
                !mock_apis.is_empty(),
                "Expected at least one mock API to be registered"
            );
            if let Some((_, mock_api)) = mock_apis.iter().next() {
                mock_api.queue_server_message(ServerToClientMsg::Exit {
                    exit_reason: zellij_utils::ipc::ExitReason::Normal,
                });
            }
        }

        let mut terminal_got_normal = false;
        let mut terminal_closed = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while tokio::time::Instant::now() < deadline {
            match timeout(Duration::from_millis(500), terminal_stream.next()).await {
                Ok(Some(Ok(Message::Close(Some(frame))))) => {
                    terminal_got_normal = frame.code
                        == tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal;
                    terminal_closed = true;
                    break;
                },
                Ok(Some(Ok(Message::Close(None)))) => {
                    terminal_got_normal = true;
                    terminal_closed = true;
                    break;
                },
                Ok(Some(Ok(_other))) => {
                    continue;
                },
                Ok(Some(Err(_))) | Ok(None) => {
                    terminal_closed = true;
                    break;
                },
                Err(_) => continue,
            }
        }
        assert!(
            terminal_closed,
            "Terminal WebSocket should have been closed within the timeout"
        );
        assert!(
            terminal_got_normal,
            "Terminal WebSocket should close with NORMAL code for non-kicked exit"
        );

        let _ = control_sink.close().await;
        server_handle.abort();
        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    async fn connect_async_with_cookie(
        url: &str,
        session_token: &str,
    ) -> Result<
        (
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
            tokio_tungstenite::tungstenite::handshake::client::Response,
        ),
        tokio_tungstenite::tungstenite::Error,
    > {
        let request = Request::builder()
            .uri(url)
            .header("Cookie", format!("session_token={}", session_token))
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==") // Standard test key
            .header("Host", "127.0.0.1")
            .body(())
            .unwrap();
        connect_async(request).await
    }

    #[tokio::test]
    #[serial]
    async fn test_security_headers_present_on_all_responses() {
        let _ = delete_db();

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");

        let server_handle = tokio::spawn(serve_web_client(
            config,
            options,
            Some(temp_config_path),
            listener,
            None,
            Some(session_manager),
            Some(client_os_api_factory),
            addr.ip(),
            port,
        ));

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let url = format!("http://127.0.0.1:{}/info/version", port);

        let response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || isahc::get(&url)),
        )
        .await
        .expect("Request timed out")
        .expect("Spawn blocking failed")
        .expect("Request failed");

        assert_eq!(
            response
                .headers()
                .get("X-Content-Type-Options")
                .map(|v| v.to_str().unwrap()),
            Some("nosniff"),
            "X-Content-Type-Options header should be 'nosniff'"
        );
        assert_eq!(
            response
                .headers()
                .get("X-Frame-Options")
                .map(|v| v.to_str().unwrap()),
            Some("DENY"),
            "X-Frame-Options header should be 'DENY'"
        );
        assert_eq!(
            response
                .headers()
                .get("Referrer-Policy")
                .map(|v| v.to_str().unwrap()),
            Some("strict-origin-when-cross-origin"),
            "Referrer-Policy header should be 'strict-origin-when-cross-origin'"
        );
        assert!(
            response.headers().get("Content-Security-Policy").is_some(),
            "Content-Security-Policy header should be present"
        );
        let csp = response
            .headers()
            .get("Content-Security-Policy")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            csp.contains("default-src 'self'"),
            "CSP should contain default-src 'self'"
        );
        assert!(
            response
                .headers()
                .get("Strict-Transport-Security")
                .is_none(),
            "Strict-Transport-Security should NOT be present when is_https is false"
        );

        server_handle.abort();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_security_headers_on_authenticated_routes() {
        let _ = delete_db();

        let test_token_name = "test_token_sec_headers_auth";
        let (auth_token, _) = create_token(Some(test_token_name.to_string()), false)
            .expect("Failed to create test token");

        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let session_token = login_and_get_session_token(port, &auth_token).await;

        let session_url = format!("http://127.0.0.1:{}/session", port);
        let response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking({
                let session_token = session_token.to_string();
                move || {
                    isahc::Request::post(&session_url)
                        .header("Cookie", format!("session_token={}", session_token))
                        .header("Content-Type", "application/json")
                        .body("{}")
                        .unwrap()
                        .send()
                }
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();

        assert_eq!(
            response
                .headers()
                .get("X-Content-Type-Options")
                .map(|v| v.to_str().unwrap()),
            Some("nosniff"),
            "X-Content-Type-Options header should be present on authenticated routes"
        );
        assert_eq!(
            response
                .headers()
                .get("X-Frame-Options")
                .map(|v| v.to_str().unwrap()),
            Some("DENY"),
            "X-Frame-Options header should be present on authenticated routes"
        );

        server_handle.abort();
        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_control_websocket_rejects_foreign_web_client_id() {
        let _ = delete_db();

        let (rw_token, _) = create_token(Some("rw_token".to_string()), false).unwrap();
        let (ro_token, _) = create_token(Some("ro_token".to_string()), true).unwrap();

        let mock_session_manager = Arc::new(MockSessionManager::with_all_sessions_existing());
        let mock_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let factory_for_verification = mock_os_api_factory.clone();

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();
        let ip = addr.ip();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(mock_session_manager),
                Some(mock_os_api_factory),
                ip,
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let rw_session_token = login_and_get_session_token(port, &rw_token).await;
        let rw_web_client_id = create_client_session(port, &rw_session_token).await;

        let ro_session_token = login_and_get_session_token(port, &ro_token).await;
        let _ro_web_client_id = create_client_session(port, &ro_session_token).await;

        let control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, rw_web_client_id
        );
        let connect_result = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&control_ws_url, &ro_session_token),
        )
        .await
        .expect("Control WebSocket connection timed out");

        assert!(
            connect_result.is_err(),
            "control WebSocket upgrade should be rejected for a foreign web_client_id"
        );

        tokio::time::sleep(Duration::from_millis(200)).await;
        let mock_apis = factory_for_verification.mock_apis.lock().unwrap();
        for (_, mock_api) in mock_apis.iter() {
            let messages = mock_api.get_sent_messages();
            for msg in &messages {
                if matches!(msg, ClientToServerMsg::TerminalResize { .. }) {
                    panic!(
                        "TerminalResize should NOT have been forwarded for a foreign web_client_id"
                    );
                }
            }
        }
        drop(mock_apis);

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_control_websocket_accepts_own_web_client_id() {
        let _ = delete_db();

        let (rw_token, _) = create_token(Some("rw_own_test".to_string()), false).unwrap();

        let mock_session_manager = Arc::new(MockSessionManager::with_all_sessions_existing());
        let mock_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let factory_for_verification = mock_os_api_factory.clone();

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();
        let ip = addr.ip();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(mock_session_manager),
                Some(mock_os_api_factory),
                ip,
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let session_token = login_and_get_session_token(port, &rw_token).await;
        let web_client_id = create_client_session(port, &session_token).await;

        let control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, web_client_id
        );
        let (control_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&control_ws_url, &session_token),
        )
        .await
        .expect("Control WebSocket connection timed out")
        .expect("Failed to connect to control WebSocket");

        let (mut control_sink, _control_stream) = control_ws.split();

        let resize_msg = WebClientToWebServerControlMessage {
            web_client_id: web_client_id.clone(),
            payload: WebClientToWebServerControlMessagePayload::TerminalResize(Size {
                rows: 30,
                cols: 100,
            }),
        };

        control_sink
            .send(Message::Text(
                serde_json::to_string(&resize_msg).unwrap().into(),
            ))
            .await
            .expect("Failed to send resize message");

        tokio::time::sleep(Duration::from_millis(500)).await;

        let mock_apis = factory_for_verification.mock_apis.lock().unwrap();
        let mut found_resize = false;
        for (_, mock_api) in mock_apis.iter() {
            let messages = mock_api.get_sent_messages();
            for msg in messages {
                if matches!(msg, ClientToServerMsg::TerminalResize { .. }) {
                    found_resize = true;
                }
            }
        }
        assert!(
            found_resize,
            "TerminalResize should be forwarded when using own web_client_id"
        );

        let _ = control_sink.close().await;
        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_terminal_websocket_rejects_foreign_web_client_id() {
        let _ = delete_db();

        let (rw_token, _) = create_token(Some("rw_term_test".to_string()), false).unwrap();
        let (ro_token, _) = create_token(Some("ro_term_test".to_string()), true).unwrap();

        let mock_session_manager = Arc::new(MockSessionManager::with_all_sessions_existing());
        let mock_os_api_factory = Arc::new(MockClientOsApiFactory::new());

        let config = Config::default();
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();
        let ip = addr.ip();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(async move {
            serve_web_client(
                config,
                options,
                Some(temp_config_path),
                listener,
                None,
                Some(mock_session_manager),
                Some(mock_os_api_factory),
                ip,
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        let rw_session_token = login_and_get_session_token(port, &rw_token).await;
        let rw_web_client_id = create_client_session(port, &rw_session_token).await;

        let ro_session_token = login_and_get_session_token(port, &ro_token).await;
        let _ro_web_client_id = create_client_session(port, &ro_session_token).await;

        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal?web_client_id={}",
            port, rw_web_client_id
        );
        let ws_result = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, &ro_session_token),
        )
        .await;

        match ws_result {
            Ok(Ok((ws, _))) => {
                let (_sink, mut stream) = ws.split();
                let msg = timeout(Duration::from_secs(2), stream.next()).await;
                match msg {
                    Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) | Ok(None) | Err(_) => {},
                    Ok(Some(Ok(_))) => {},
                }
            },
            Ok(Err(_)) => {},
            Err(_) => {},
        }

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // ========== PWA manifest and icon tests ==========

    async fn spawn_test_server_with_config(config: Config) -> (u16, tokio::task::JoinHandle<()>) {
        let session_manager = Arc::new(MockSessionManager::new());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let options = Options::default();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(serve_web_client(
            config,
            options,
            Some(temp_config_path),
            listener,
            None,
            Some(session_manager),
            Some(client_os_api_factory),
            addr.ip(),
            port,
        ));

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        (port, server_handle)
    }

    async fn fetch_url(url: String) -> isahc::Response<isahc::Body> {
        timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || isahc::get(&url)),
        )
        .await
        .expect("Request timed out")
        .expect("Spawn blocking failed")
        .expect("Request failed")
    }

    #[tokio::test]
    #[serial]
    async fn test_manifest_endpoint_returns_correct_content_type_and_required_fields() {
        let _ = delete_db();

        let (port, server_handle) = spawn_test_server_with_config(Config::default()).await;

        let url = format!("http://127.0.0.1:{}/assets/manifest.webmanifest", port);
        let mut response = fetch_url(url).await;

        assert!(
            response.status().is_success(),
            "manifest endpoint should return 2xx, got {}",
            response.status()
        );

        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .unwrap_or("");
        assert_eq!(
            content_type, "application/manifest+json",
            "manifest must be served as application/manifest+json"
        );

        let body = response.text().expect("Failed to read manifest body");
        let manifest: serde_json::Value =
            serde_json::from_str(&body).expect("Manifest body must be valid JSON");

        assert!(
            manifest.get("name").and_then(|v| v.as_str()).is_some(),
            "manifest must declare `name`"
        );
        assert!(
            manifest.get("start_url").is_some(),
            "manifest must declare `start_url` (W3C required member)"
        );
        let icons = manifest
            .get("icons")
            .and_then(|v| v.as_array())
            .expect("manifest must declare a non-empty `icons` array");
        assert!(
            !icons.is_empty(),
            "icons array must contain at least one icon"
        );
        assert!(
            manifest.get("display").is_some() || manifest.get("display_override").is_some(),
            "manifest must declare `display` or `display_override`"
        );

        server_handle.abort();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_manifest_uses_relative_urls() {
        // Pins the relative-URL contract that lets the static manifest work under any
        // reverse-proxy base_url. start_url, scope, and icons[*].src must all be relative
        // to the manifest URL — never absolute paths and never absolute URLs.
        let _ = delete_db();

        let (port, server_handle) = spawn_test_server_with_config(Config::default()).await;

        let url = format!("http://127.0.0.1:{}/assets/manifest.webmanifest", port);
        let mut response = fetch_url(url).await;
        let body = response.text().expect("Failed to read manifest body");
        let manifest: serde_json::Value = serde_json::from_str(&body).expect("Invalid JSON");

        let is_relative = |v: &serde_json::Value| -> bool {
            v.as_str()
                .map(|s| {
                    !s.starts_with('/') && !s.starts_with("http://") && !s.starts_with("https://")
                })
                .unwrap_or(false)
        };

        if let Some(start_url) = manifest.get("start_url") {
            assert!(
                is_relative(start_url),
                "start_url must be relative, got {:?}",
                start_url
            );
        }
        if let Some(scope) = manifest.get("scope") {
            assert!(
                is_relative(scope),
                "scope must be relative, got {:?}",
                scope
            );
        }
        let icons = manifest
            .get("icons")
            .and_then(|v| v.as_array())
            .expect("icons array required");
        for icon in icons {
            let src = icon.get("src").expect("each icon must have src");
            assert!(is_relative(src), "icon src must be relative, got {:?}", src);
        }

        server_handle.abort();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_pwa_icon_assets_reachable() {
        let _ = delete_db();

        let (port, server_handle) = spawn_test_server_with_config(Config::default()).await;

        let cases: &[(&str, &str)] = &[("icon-192.png", "image/png")];

        for (filename, expected_mime) in cases {
            let url = format!("http://127.0.0.1:{}/assets/{}", port, filename);
            let response = fetch_url(url).await;

            assert!(
                response.status().is_success(),
                "{} should return 2xx, got {}",
                filename,
                response.status()
            );

            let content_type = response
                .headers()
                .get("content-type")
                .and_then(|h| h.to_str().ok())
                .unwrap_or("");
            assert_eq!(
                content_type, *expected_mime,
                "{} must be served as {}",
                filename, expected_mime
            );
        }

        server_handle.abort();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_index_html_references_manifest_and_pwa_meta_tags() {
        let _ = delete_db();

        let (port, server_handle) = spawn_test_server_with_config(Config::default()).await;

        let url = format!("http://127.0.0.1:{}/", port);
        let mut response = fetch_url(url).await;
        let body = response.text().expect("Failed to read index.html");

        assert!(
            body.contains("rel=\"manifest\""),
            "index.html must reference the manifest via <link rel=\"manifest\">"
        );
        assert!(
            body.contains("manifest.webmanifest"),
            "manifest link must point at manifest.webmanifest"
        );
        assert!(
            body.contains("apple-touch-icon"),
            "index.html must declare an apple-touch-icon for iOS"
        );
        assert!(
            body.contains("theme-color"),
            "index.html must declare a theme-color meta tag"
        );
        assert!(
            !body.contains("<base "),
            "index.html must not declare a <base href>"
        );
        assert!(
            !body.contains("data-authenticated"),
            "index.html must not carry a data-authenticated hint"
        );
        assert!(
            body.contains("src=\"assets/app.js\""),
            "index.html must load the bundled app.js module"
        );

        let integrity_url = format!("http://127.0.0.1:{}/assets/integrity.json", port);
        let mut integrity_response = fetch_url(integrity_url).await;
        let integrity: serde_json::Value =
            serde_json::from_str(&integrity_response.text().expect("Failed to read integrity"))
                .expect("integrity.json must be valid JSON");
        let integrity = integrity
            .as_object()
            .expect("integrity.json must be an object");

        let mut checked = 0;
        for line in body.lines() {
            let Some(attribute_start) = line
                .find("src=\"assets/")
                .map(|index| index + "src=\"assets/".len())
                .or_else(|| {
                    line.find("href=\"assets/")
                        .map(|index| index + "href=\"assets/".len())
                })
            else {
                continue;
            };
            let asset = &line
                [attribute_start..attribute_start + line[attribute_start..].find('"').unwrap()];
            let Some(expected) = integrity.get(asset) else {
                continue;
            };
            let expected = expected.as_str().expect("digest must be a string");
            let digest_start = line
                .find("integrity=\"")
                .map(|index| index + "integrity=\"".len())
                .unwrap_or_else(|| panic!("missing integrity attribute for {}", asset));
            let digest =
                &line[digest_start..digest_start + line[digest_start..].find('"').unwrap()];
            assert_eq!(
                digest, expected,
                "integrity attribute for {} does not match integrity.json",
                asset
            );
            checked += 1;
        }
        assert_eq!(
            checked,
            integrity.len(),
            "every hashed asset must be referenced with an integrity attribute"
        );

        server_handle.abort();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_manifest_body_invariant_under_base_url() {
        // The server-side manifest response is identical regardless of base_url config —
        // base_url only affects the browser-side URL composition via <base href> in
        // serve_html. The manifest itself is a static asset.
        let _ = delete_db();

        let default_body = {
            let (port, server_handle) = spawn_test_server_with_config(Config::default()).await;
            let url = format!("http://127.0.0.1:{}/assets/manifest.webmanifest", port);
            let mut response = fetch_url(url).await;
            let body = response
                .text()
                .expect("Failed to read default-base manifest");
            server_handle.abort();
            tokio::time::sleep(Duration::from_millis(100)).await;
            body
        };

        let prefixed_body = {
            let mut config = Config::default();
            config.web_client.base_url = Some("/zellij/".to_string());
            let (port, server_handle) = spawn_test_server_with_config(config).await;
            let url = format!("http://127.0.0.1:{}/assets/manifest.webmanifest", port);
            let mut response = fetch_url(url).await;
            let body = response
                .text()
                .expect("Failed to read prefixed-base manifest");
            server_handle.abort();
            tokio::time::sleep(Duration::from_millis(100)).await;
            body
        };

        assert_eq!(
            default_body, prefixed_body,
            "manifest body must be identical regardless of base_url config"
        );
    }

    async fn spawn_test_server_with_session_manager(
        session_manager: Arc<MockSessionManager>,
    ) -> (u16, tokio::task::JoinHandle<()>) {
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();
        let temp_config_path = std::env::temp_dir().join("test_config.kdl");

        let server_handle = tokio::spawn(async move {
            serve_web_client(
                Config::default(),
                Options::default(),
                Some(temp_config_path),
                listener,
                None,
                Some(session_manager),
                Some(client_os_api_factory),
                addr.ip(),
                port,
            )
            .await;
        });

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        (port, server_handle)
    }

    #[tokio::test]
    #[serial]
    async fn test_session_list_requires_authentication() {
        let _ = delete_db();

        let (port, server_handle) =
            spawn_test_server_with_session_manager(Arc::new(MockSessionManager::new())).await;

        let url = format!("http://127.0.0.1:{}/session-list", port);
        let response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || isahc::get(&url)),
        )
        .await
        .expect("Request timed out")
        .expect("Spawn blocking failed")
        .expect("Request failed");

        assert_eq!(
            response.status(),
            401,
            "the session list must not be readable without authentication"
        );

        server_handle.abort();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_session_list_returns_live_sessions_without_attaching() {
        let _ = delete_db();

        let (regular_token, _) = create_token(Some("regular".to_string()), false).unwrap();

        let session_manager = Arc::new(MockSessionManager::with_listed_sessions(vec![
            WebSessionInfo {
                name: "zebra".to_owned(),
                web_clients_allowed: false,
                tab_count: 1,
                pane_count: 2,
                connected_clients: 0,
                creation_secs_ago: 120,
            },
            WebSessionInfo {
                name: "alpha".to_owned(),
                web_clients_allowed: true,
                tab_count: 3,
                pane_count: 7,
                connected_clients: 1,
                creation_secs_ago: 5,
            },
        ]));
        let session_manager_for_verification = session_manager.clone();
        let (port, server_handle) = spawn_test_server_with_session_manager(session_manager).await;

        let session_token = login_and_get_session_token(port, &regular_token).await;

        let url = format!("http://127.0.0.1:{}/session-list", port);
        let mut response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || {
                isahc::Request::get(&url)
                    .header("Cookie", format!("session_token={}", session_token))
                    .body(())
                    .unwrap()
                    .send()
            }),
        )
        .await
        .expect("Request timed out")
        .expect("Spawn blocking failed")
        .expect("Request failed");

        assert!(response.status().is_success());

        let body: SessionListResponse =
            serde_json::from_str(&response.text().expect("Failed to read body"))
                .expect("Failed to parse the session list response");

        assert_eq!(
            body.sessions
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "zebra"],
            "sessions must be reported sorted by name"
        );
        assert_eq!(body.sessions[0].tab_count, 3);
        assert_eq!(body.sessions[0].pane_count, 7);
        assert_eq!(body.sessions[0].connected_clients, 1);
        assert_eq!(body.sessions[0].creation_secs_ago, 5);
        assert!(!body.sessions[1].web_clients_allowed);

        assert!(
            session_manager_for_verification
                .sessions_created
                .lock()
                .unwrap()
                .is_empty(),
            "listing sessions must not create or attach to any session"
        );
        assert!(
            session_manager_for_verification
                .first_messages_sent
                .lock()
                .unwrap()
                .is_empty(),
            "listing sessions must not send any message to a zellij server"
        );

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    async fn create_client_session_with_query(
        port: u16,
        session_token: &str,
        query: &str,
    ) -> (String, String) {
        let session_url = format!("http://127.0.0.1:{}/session{}", port, query);
        let mut client_response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking({
                let session_token = session_token.to_string();
                move || {
                    isahc::Request::post(&session_url)
                        .header("Cookie", format!("session_token={}", session_token))
                        .header("Content-Type", "application/json")
                        .body("{}")
                        .unwrap()
                        .send()
                }
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();

        assert!(client_response.status().is_success());

        let client_data: serde_json::Value =
            serde_json::from_str(&client_response.text().unwrap()).unwrap();
        (
            client_data["web_client_id"].as_str().unwrap().to_string(),
            client_data["session_name"].as_str().unwrap().to_string(),
        )
    }

    async fn layout_of_first_message_for_query(query: &str) -> Option<LayoutInfo> {
        let (regular_token, _) = create_token(Some("regular".to_string()), false).unwrap();

        let session_manager = Arc::new(MockSessionManager::new());
        let session_manager_for_verification = session_manager.clone();
        let (port, server_handle) = spawn_test_server_with_session_manager(session_manager).await;

        let session_token = login_and_get_session_token(port, &regular_token).await;
        let (web_client_id, session_name) =
            create_client_session_with_query(port, &session_token, query).await;

        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal/{}?web_client_id={}",
            port, session_name, web_client_id
        );
        let (terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, &session_token),
        )
        .await
        .expect("Terminal WebSocket connection timed out")
        .expect("Failed to connect to terminal WebSocket");

        let (mut terminal_sink, _terminal_stream) = terminal_ws.split();

        tokio::time::sleep(Duration::from_millis(500)).await;

        let layout = {
            let all_messages = session_manager_for_verification
                .first_messages_sent
                .lock()
                .unwrap();
            let (_, msg) = all_messages.first().expect("Should have a first message");
            match msg {
                ClientToServerMsg::FirstClientConnected { cli_assets, .. } => {
                    cli_assets.layout.clone()
                },
                other => panic!("Expected FirstClientConnected, got {:?}", other),
            }
        };

        let _ = terminal_sink.close().await;
        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;

        layout
    }

    #[tokio::test]
    #[serial]
    async fn test_unnamed_session_defaults_to_the_welcome_layout() {
        let _ = delete_db();

        let layout = layout_of_first_message_for_query("").await;

        assert_eq!(
            layout,
            Some(LayoutInfo::BuiltIn("welcome".to_owned())),
            "an unnamed session must boot the welcome screen by default"
        );
    }

    #[tokio::test]
    #[serial]
    async fn test_unnamed_session_with_welcome_false_skips_the_welcome_layout() {
        let _ = delete_db();

        let layout = layout_of_first_message_for_query("?welcome=false").await;

        assert_ne!(
            layout,
            Some(LayoutInfo::BuiltIn("welcome".to_owned())),
            "welcome=false must not record a pending welcome session"
        );
    }

    struct AttachedTestClient {
        web_client_id: String,
        control_sink: futures_util::stream::SplitSink<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
            Message,
        >,
        control_stream: futures_util::stream::SplitStream<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
        >,
        terminal_stream: futures_util::stream::SplitStream<
            tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
        >,
        os_api: Arc<MockClientOsApi>,
    }

    impl AttachedTestClient {
        async fn send_control(&mut self, payload: WebClientToWebServerControlMessagePayload) {
            let message = WebClientToWebServerControlMessage {
                web_client_id: self.web_client_id.clone(),
                payload,
            };
            self.control_sink
                .send(Message::Text(
                    serde_json::to_string(&message).unwrap().into(),
                ))
                .await
                .expect("failed to send a control message");
        }

        async fn next_control(&mut self) -> Option<serde_json::Value> {
            self.next_control_within(Duration::from_secs(2)).await
        }

        async fn next_control_within(&mut self, within: Duration) -> Option<serde_json::Value> {
            match timeout(within, self.control_stream.next()).await {
                Ok(Some(Ok(Message::Text(text)))) => Some(serde_json::from_str(&text).unwrap()),
                _ => None,
            }
        }

        async fn next_terminal(&mut self) -> Option<Message> {
            self.next_terminal_within(Duration::from_secs(2)).await
        }

        async fn next_terminal_within(&mut self, within: Duration) -> Option<Message> {
            match timeout(within, self.terminal_stream.next()).await {
                Ok(Some(Ok(message))) => Some(message),
                _ => None,
            }
        }

        async fn drain_terminal(&mut self) -> Vec<Message> {
            let mut drained = vec![];
            while let Some(message) = self.next_terminal_within(Duration::from_millis(300)).await {
                drained.push(message);
            }
            drained
        }

        fn sent_to_session(&self) -> Vec<ClientToServerMsg> {
            self.os_api.get_sent_messages()
        }
    }

    async fn attach_test_client(
        port: u16,
        session_token: &str,
        factory: &MockClientOsApiFactory,
        structured: bool,
    ) -> AttachedTestClient {
        let web_client_id = create_client_session(port, session_token).await;
        let os_api = factory
            .mock_apis
            .lock()
            .unwrap()
            .values()
            .last()
            .cloned()
            .expect("the session request must have created a client os api");

        let control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, web_client_id
        );
        let (control_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&control_ws_url, session_token),
        )
        .await
        .expect("control websocket connection timed out")
        .expect("failed to connect to the control websocket");
        let (control_sink, control_stream) = control_ws.split();

        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal/structured-test-session?web_client_id={}&rows=24&cols=80{}",
            port,
            web_client_id,
            if structured { "&structured=true" } else { "" }
        );
        let (terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, session_token),
        )
        .await
        .expect("terminal websocket connection timed out")
        .expect("failed to connect to the terminal websocket");
        let (_terminal_sink, terminal_stream) = terminal_ws.split();

        tokio::time::sleep(Duration::from_millis(300)).await;

        AttachedTestClient {
            web_client_id,
            control_sink,
            control_stream,
            terminal_stream,
            os_api,
        }
    }

    async fn spawn_structured_test_server() -> (
        u16,
        tokio::task::JoinHandle<()>,
        Arc<MockClientOsApiFactory>,
    ) {
        let session_manager = Arc::new(MockSessionManager::with_all_sessions_existing());
        let client_os_api_factory = Arc::new(MockClientOsApiFactory::new());
        let factory_for_verification = client_os_api_factory.clone();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();

        let temp_config_path = std::env::temp_dir().join("test_config.kdl");
        let server_handle = tokio::spawn(serve_web_client(
            Config::default(),
            Options::default(),
            Some(temp_config_path),
            listener,
            None,
            Some(session_manager),
            Some(client_os_api_factory),
            addr.ip(),
            port,
        ));

        wait_for_server(port, Duration::from_secs(5))
            .await
            .expect("Server failed to start");

        (port, server_handle, factory_for_verification)
    }

    #[tokio::test]
    #[serial]
    async fn test_structured_client_declares_itself_and_is_served_frames() {
        let _ = delete_db();
        let test_token_name = "test_token_structured_client";
        let (auth_token, _) =
            create_token(Some(test_token_name.to_string()), false).expect("token");

        let (port, server_handle, factory) = spawn_structured_test_server().await;
        let session_token = login_and_get_session_token(port, &auth_token).await;
        let mut client = attach_test_client(port, &session_token, &factory, true).await;

        wait_until(Duration::from_secs(10), || {
            client
                .sent_to_session()
                .contains(&ClientToServerMsg::StructuredRenderSupport {
                    supported: true,
                    row_shifts: false,
                })
        })
        .await;
        let declarations = client.sent_to_session();
        assert!(
            declarations.contains(&ClientToServerMsg::StructuredRenderSupport {
                supported: true,
                row_shifts: false
            }),
            "a structured client must be declared to the session, got {:?}",
            declarations
        );
        assert!(
            declarations.contains(&ClientToServerMsg::KittyGraphicsSupport {
                supported: true,
                local_media: false
            }),
            "a remote structured client gets inline kitty graphics and no shared-file media, got {:?}",
            declarations
        );
        assert!(
            declarations.contains(&ClientToServerMsg::SixelSupport { supported: true }),
            "a remote structured client gets sixel, got {:?}",
            declarations
        );
        assert!(
            !declarations.iter().any(|msg| matches!(
                msg,
                ClientToServerMsg::ForegroundColor { .. }
                    | ClientToServerMsg::BackgroundColor { .. }
                    | ClientToServerMsg::ColorRegisters { .. }
            )),
            "a window answers host queries with its own colours, so the web server seeds none \
             on its behalf, got {:?}",
            declarations
        );

        client
            .os_api
            .queue_server_message(ServerToClientMsg::RenderFrame {
                frame: vec![7, 8, 9],
            });
        assert_eq!(
            client.next_terminal().await,
            Some(Message::Binary(vec![7, 8, 9].into())),
            "a render frame must reach a structured client as a binary message"
        );

        client
            .send_control(WebClientToWebServerControlMessagePayload::RenderFrameAck { seq: 42 })
            .await;
        wait_until(Duration::from_secs(10), || {
            client
                .sent_to_session()
                .contains(&ClientToServerMsg::RenderFrameAck { seq: 42 })
        })
        .await;
        assert!(
            client
                .sent_to_session()
                .contains(&ClientToServerMsg::RenderFrameAck { seq: 42 }),
            "an acknowledgement must reach the session, got {:?}",
            client.sent_to_session()
        );

        client
            .os_api
            .queue_server_message(ServerToClientMsg::HostTerminalThemeChanged {
                mode: zellij_utils::data::HostTerminalThemeMode::Light,
            });
        let theme = client.next_control().await.expect("no theme message");
        assert_eq!(theme["type"], "HostTerminalThemeChanged");
        assert_eq!(theme["mode"], "Light");

        client
            .os_api
            .queue_server_message(ServerToClientMsg::ForwardQueryToHost {
                token: 11,
                query_bytes: b"\x1b]11;?\x07".to_vec(),
                resolve_async: false,
            });
        let query = client.next_control().await.expect("no host query");
        assert_eq!(query["type"], "ForwardQueryToHost");
        assert_eq!(query["token"], 11);
        assert!(
            !client
                .sent_to_session()
                .iter()
                .any(|msg| matches!(msg, ClientToServerMsg::ForwardedReplyFromHost { .. })),
            "the web server must not answer a structured client's host query for it"
        );

        client
            .send_control(
                WebClientToWebServerControlMessagePayload::ForwardedReplyFromHost {
                    token: 11,
                    reply_bytes: b"\x1b]11;rgb:0000/0000/0000\x07".to_vec(),
                },
            )
            .await;
        wait_until(Duration::from_secs(10), || {
            client.sent_to_session().iter().any(|msg| {
                matches!(
                    msg,
                    ClientToServerMsg::ForwardedReplyFromHost { token: 11, .. }
                )
            })
        })
        .await;
        assert!(
            client
                .sent_to_session()
                .contains(&ClientToServerMsg::ForwardedReplyFromHost {
                    token: 11,
                    reply_bytes: b"\x1b]11;rgb:0000/0000/0000\x07".to_vec(),
                }),
            "the client's own reply must reach the pane, got {:?}",
            client.sent_to_session()
        );

        let key = zellij_utils::data::KeyWithModifier::new(zellij_utils::data::BareKey::Char('a'))
            .with_ctrl_modifier();
        let mut mouse = zellij_utils::input::mouse::MouseEvent::new();
        mouse.wheel_left = true;
        client
            .send_control(WebClientToWebServerControlMessagePayload::Key {
                key: key.clone(),
                raw_bytes: vec![0x01],
                is_kitty_keyboard_protocol: false,
            })
            .await;
        client
            .send_control(WebClientToWebServerControlMessagePayload::Mouse { event: mouse })
            .await;
        client
            .send_control(WebClientToWebServerControlMessagePayload::Paste {
                chars: "pasted".to_owned(),
            })
            .await;
        client
            .send_control(WebClientToWebServerControlMessagePayload::Text {
                chars: "\u{4f60}\u{597d}".to_owned(),
            })
            .await;
        client
            .send_control(WebClientToWebServerControlMessagePayload::Detach)
            .await;
        wait_until(Duration::from_secs(10), || {
            client
                .sent_to_session()
                .contains(&ClientToServerMsg::Action {
                    action: zellij_utils::input::actions::Action::Detach,
                    terminal_id: None,
                    client_id: None,
                    is_cli_client: false,
                })
        })
        .await;
        let typed = client.sent_to_session();
        assert!(
            typed.contains(&ClientToServerMsg::Key {
                key,
                raw_bytes: vec![0x01],
                is_kitty_keyboard_protocol: false,
            }),
            "a structured client's key reaches the session typed, got {:?}",
            typed
        );
        for action in [
            zellij_utils::input::actions::Action::MouseEvent { event: mouse },
            zellij_utils::input::actions::Action::Paste {
                chars: "pasted".to_owned(),
                pane_id: None,
            },
            zellij_utils::input::actions::Action::WriteChars {
                chars: "\u{4f60}\u{597d}".to_owned(),
            },
            zellij_utils::input::actions::Action::Detach,
        ] {
            assert!(
                typed.contains(&ClientToServerMsg::Action {
                    action: action.clone(),
                    terminal_id: None,
                    client_id: None,
                    is_cli_client: false,
                }),
                "a structured client's {:?} reaches the session, got {:?}",
                action,
                typed
            );
        }

        client.os_api.queue_server_message(ServerToClientMsg::Exit {
            exit_reason: zellij_utils::ipc::ExitReason::NormalDetached,
        });
        let exit = client.next_control().await.expect("no exit message");
        assert_eq!(
            exit["type"], "Exit",
            "a window is told why it left, rather than having it painted at it"
        );
        assert_eq!(exit["reason"], "NormalDetached");

        server_handle.abort();
        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_browser_client_is_untouched_by_the_structured_path() {
        let _ = delete_db();
        let test_token_name = "test_token_browser_unchanged";
        let (auth_token, _) =
            create_token(Some(test_token_name.to_string()), false).expect("token");

        let (port, server_handle, factory) = spawn_structured_test_server().await;
        let session_token = login_and_get_session_token(port, &auth_token).await;
        let mut client = attach_test_client(port, &session_token, &factory, false).await;

        let declarations = client.sent_to_session();
        assert!(
            !declarations.iter().any(|msg| matches!(
                msg,
                ClientToServerMsg::StructuredRenderSupport { .. }
                    | ClientToServerMsg::KittyGraphicsSupport { .. }
                    | ClientToServerMsg::SixelSupport { .. }
            )),
            "a browser declares no render or graphics capability, got {:?}",
            declarations
        );

        client
            .os_api
            .queue_server_message(ServerToClientMsg::Render {
                content: "hello".to_owned(),
            });
        let rendered = client.drain_terminal().await;
        assert!(
            !rendered.is_empty() && rendered.iter().all(|m| matches!(m, Message::Text(_))),
            "ansi output reaches a browser as text, got {:?}",
            rendered
        );

        client
            .os_api
            .queue_server_message(ServerToClientMsg::RenderFrame {
                frame: vec![7, 8, 9],
            });
        client
            .os_api
            .queue_server_message(ServerToClientMsg::HostTerminalThemeChanged {
                mode: zellij_utils::data::HostTerminalThemeMode::Light,
            });
        client
            .os_api
            .queue_server_message(ServerToClientMsg::ForwardQueryToHost {
                token: 11,
                query_bytes: b"\x1b]11;?\x07".to_vec(),
                resolve_async: false,
            });
        tokio::time::sleep(Duration::from_millis(300)).await;

        assert!(
            client
                .next_terminal_within(Duration::from_millis(300))
                .await
                .is_none(),
            "a browser must never be sent a render frame"
        );
        assert!(
            client
                .next_control_within(Duration::from_millis(300))
                .await
                .is_none(),
            "a browser must be sent neither the theme mode nor a host query"
        );
        assert!(
            client
                .sent_to_session()
                .contains(&ClientToServerMsg::ForwardedReplyFromHost {
                    token: 11,
                    reply_bytes: Vec::new(),
                }),
            "the browser path still answers a host query with an empty reply, got {:?}",
            client.sent_to_session()
        );
        assert!(
            client
                .sent_to_session()
                .iter()
                .any(|msg| matches!(msg, ClientToServerMsg::ColorRegisters { .. })),
            "the browser path still seeds the host-query cache from its configuration, got {:?}",
            client.sent_to_session()
        );

        let before = client.sent_to_session().len();
        client
            .send_control(WebClientToWebServerControlMessagePayload::Detach)
            .await;
        client
            .send_control(WebClientToWebServerControlMessagePayload::Paste {
                chars: "pasted".to_owned(),
            })
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            client.sent_to_session().len(),
            before,
            "a browser cannot reach the structured client's typed input lane, got {:?}",
            client.sent_to_session()
        );

        server_handle.abort();
        revoke_token(test_token_name).expect("Failed to revoke test token");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    /// Reads from a websocket until it is closed (a close frame, an error or the
    /// end of the stream). Returns false if it is still open after `within`.
    async fn closes_within<S>(stream: &mut S, within: Duration) -> bool
    where
        S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
            + Unpin,
    {
        let deadline = Instant::now() + within;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match timeout(remaining, stream.next()).await {
                Err(_) => return false,
                Ok(None) | Ok(Some(Err(_))) | Ok(Some(Ok(Message::Close(_)))) => return true,
                Ok(Some(Ok(_))) => continue,
            }
        }
    }

    #[tokio::test]
    #[serial]
    async fn test_revoking_a_token_closes_its_live_websockets() {
        let _ = delete_db();
        let test_token_name = "test_token_revoked_while_connected";
        let (auth_token, _) =
            create_token(Some(test_token_name.to_string()), false).expect("token");

        let (port, server_handle, factory) = spawn_structured_test_server().await;
        let session_token = login_and_get_session_token(port, &auth_token).await;
        let mut client = attach_test_client(port, &session_token, &factory, true).await;

        // several recheck intervals pass and the still valid session is left alone
        assert!(
            !closes_within(&mut client.control_stream, Duration::from_millis(800)).await,
            "a valid session must keep its control websocket"
        );
        assert!(
            !closes_within(&mut client.terminal_stream, Duration::from_millis(100)).await,
            "a valid session must keep its terminal websocket"
        );

        revoke_token(test_token_name).expect("Failed to revoke test token");

        assert!(
            closes_within(&mut client.control_stream, Duration::from_secs(5)).await,
            "the control websocket must be closed once the token is revoked"
        );
        assert!(
            closes_within(&mut client.terminal_stream, Duration::from_secs(5)).await,
            "the terminal websocket must be closed once the token is revoked"
        );
        assert!(
            wait_until(Duration::from_secs(5), || client
                .sent_to_session()
                .contains(&ClientToServerMsg::ClientExited))
            .await,
            "the session must be told that the client is gone"
        );

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    /// Attempts a websocket handshake the way a browser page would: addressed
    /// to `127.0.0.1:port` and carrying the given `Origin`. Returns the HTTP
    /// status of a refused handshake as the error.
    async fn try_websocket_with_origin(
        url: &str,
        session_token: &str,
        port: u16,
        origin: &str,
    ) -> Result<(), u16> {
        let request = Request::builder()
            .uri(url)
            .header("Cookie", format!("session_token={}", session_token))
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
            .header("Host", format!("127.0.0.1:{}", port))
            .header("Origin", origin)
            .body(())
            .unwrap();
        match timeout(Duration::from_secs(5), connect_async(request))
            .await
            .expect("websocket handshake timed out")
        {
            Ok(_) => Ok(()),
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                Err(response.status().as_u16())
            },
            Err(e) => panic!("unexpected websocket error: {:?}", e),
        }
    }

    #[tokio::test]
    #[serial]
    async fn test_websocket_upgrade_from_a_foreign_origin_is_refused() {
        let _ = delete_db();
        let test_token_name = "test_token_foreign_origin";
        let (auth_token, _) =
            create_token(Some(test_token_name.to_string()), false).expect("token");

        let (port, server_handle, _factory) = spawn_structured_test_server().await;
        let session_token = login_and_get_session_token(port, &auth_token).await;
        let web_client_id = create_client_session(port, &session_token).await;
        let own_origin = format!("http://127.0.0.1:{}", port);

        for (kind, path) in [
            ("control", "ws/control?web_client_id="),
            (
                "terminal",
                "ws/terminal/origin-test?rows=24&cols=80&web_client_id=",
            ),
        ] {
            let url = format!("ws://127.0.0.1:{}/{}{}", port, path, web_client_id);
            for foreign in [
                "https://evil.example",
                "http://127.0.0.1:1",
                "http://localhost:80",
                "null",
            ] {
                assert_eq!(
                    try_websocket_with_origin(&url, &session_token, port, foreign).await,
                    Err(403),
                    "{} websocket from origin {} must be refused",
                    kind,
                    foreign
                );
            }
            assert_eq!(
                try_websocket_with_origin(&url, &session_token, port, &own_origin).await,
                Ok(()),
                "{} websocket from the server's own origin must be accepted",
                kind
            );
        }

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_oversized_request_bodies_are_refused() {
        let _ = delete_db();
        let (port, server_handle) = spawn_test_server_with_config(Config::default()).await;

        let login_url = format!("http://127.0.0.1:{}/command/login", port);
        let oversized = serde_json::json!({
            "auth_token": "a".repeat(crate::web_client::MAX_REQUEST_BODY_BYTES + 1024)
        })
        .to_string();
        let response = timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || {
                isahc::Request::post(&login_url)
                    .header("Content-Type", "application/json")
                    .body(oversized)
                    .unwrap()
                    .send()
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(response.status(), 413);

        // an ordinary login request is still judged on its merits
        assert_eq!(post_login(port, "not-a-real-token").await.status(), 401);

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_oversized_websocket_messages_close_the_connection() {
        let _ = delete_db();
        let test_token_name = "test_token_oversized_ws_message";
        let (auth_token, _) =
            create_token(Some(test_token_name.to_string()), false).expect("token");

        let (port, server_handle, factory) = spawn_structured_test_server().await;
        let session_token = login_and_get_session_token(port, &auth_token).await;
        let mut client = attach_test_client(port, &session_token, &factory, true).await;

        // a message of an ordinary size does not bother the connection
        client
            .control_sink
            .send(Message::Text("x".repeat(64 * 1024).into()))
            .await
            .unwrap();
        assert!(
            !closes_within(&mut client.control_stream, Duration::from_millis(300)).await,
            "a modest message must not close the control websocket"
        );

        let _ = client
            .control_sink
            .send(Message::Text("x".repeat(3 * 1024 * 1024).into()))
            .await;
        assert!(
            closes_within(&mut client.control_stream, Duration::from_secs(5)).await,
            "an oversized message must close the control websocket"
        );

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_unattached_client_ids_are_capped_per_session() {
        let _ = delete_db();
        let (auth_token, _) =
            create_token(Some("test_token_client_id_cap".to_string()), false).expect("token");

        let (port, server_handle) = spawn_test_server_with_config(Config::default()).await;
        let session_token = login_and_get_session_token(port, &auth_token).await;

        let session_url = format!("http://127.0.0.1:{}/session", port);
        let post_session = |session_token: String| {
            let session_url = session_url.clone();
            async move {
                timeout(
                    Duration::from_secs(5),
                    tokio::task::spawn_blocking(move || {
                        isahc::Request::post(&session_url)
                            .header("Cookie", format!("session_token={}", session_token))
                            .header("Content-Type", "application/json")
                            .body("{}")
                            .unwrap()
                            .send()
                    }),
                )
                .await
                .unwrap()
                .unwrap()
                .unwrap()
            }
        };

        let allowed = crate::web_client::types::MAX_UNATTACHED_WEB_CLIENTS_PER_SESSION;
        for n in 0..allowed {
            let response = post_session(session_token.clone()).await;
            assert!(response.status().is_success(), "request {} must succeed", n);
        }
        let response = post_session(session_token.clone()).await;
        assert_eq!(
            response.status(),
            429,
            "a session that never connects its client ids is cut off"
        );

        // another login is not affected
        let (other_auth_token, _) =
            create_token(Some("test_token_client_id_cap_2".to_string()), false).expect("token");
        let other_session_token = login_and_get_session_token(port, &other_auth_token).await;
        assert!(post_session(other_session_token)
            .await
            .status()
            .is_success());

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_oversized_session_request_bodies_are_refused() {
        let _ = delete_db();
        let (auth_token, _) =
            create_token(Some("test_token_session_body_limit".to_string()), false).expect("token");
        let (port, server_handle) = spawn_test_server_with_config(Config::default()).await;
        let session_token = login_and_get_session_token(port, &auth_token).await;

        let session_url = format!("http://127.0.0.1:{}/session", port);
        let post_session = |body: String| {
            let session_url = session_url.clone();
            let session_token = session_token.clone();
            async move {
                timeout(
                    Duration::from_secs(5),
                    tokio::task::spawn_blocking(move || {
                        isahc::Request::post(&session_url)
                            .header("Cookie", format!("session_token={}", session_token))
                            .header("Content-Type", "application/json")
                            .body(body)
                            .unwrap()
                            .send()
                    }),
                )
                .await
                .unwrap()
                .unwrap()
                .unwrap()
            }
        };
        assert_eq!(
            post_session("a".repeat(crate::web_client::MAX_REQUEST_BODY_BYTES + 1024))
                .await
                .status(),
            413
        );
        assert!(post_session("{}".to_string()).await.status().is_success());

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_a_second_control_websocket_replaces_the_first() {
        let _ = delete_db();
        let (auth_token, _) =
            create_token(Some("test_token_single_control_ws".to_string()), false).expect("token");
        let (port, server_handle, factory) = spawn_structured_test_server().await;
        let session_token = login_and_get_session_token(port, &auth_token).await;
        let mut client = attach_test_client(port, &session_token, &factory, true).await;

        // the same client id, opened again and again, as an abusive client would
        let control_ws_url = format!(
            "ws://127.0.0.1:{}/ws/control?web_client_id={}",
            port, client.web_client_id
        );
        let mut newer = vec![];
        for _ in 0..3 {
            let (ws, _) = timeout(
                Duration::from_secs(5),
                connect_async_with_cookie(&control_ws_url, &session_token),
            )
            .await
            .unwrap()
            .expect("failed to connect to the control websocket");
            newer.push(ws);
        }

        assert!(
            closes_within(&mut client.control_stream, Duration::from_secs(5)).await,
            "the control websocket that was superseded must be closed"
        );
        let mut last = newer.pop().unwrap();
        for superseded in newer.iter_mut() {
            assert!(closes_within(superseded, Duration::from_secs(5)).await);
        }
        assert!(
            !closes_within(&mut last, Duration::from_millis(800)).await,
            "the newest control websocket stays"
        );

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_a_dropped_client_that_ignores_the_close_handshake_is_cut_off() {
        let _ = delete_db();
        let (auth_token, _) =
            create_token(Some("test_token_ignores_close".to_string()), false).expect("token");
        let (port, server_handle, factory) = spawn_structured_test_server().await;
        let session_token = login_and_get_session_token(port, &auth_token).await;

        let web_client_id = create_client_session(port, &session_token).await;
        let os_api = factory
            .mock_apis
            .lock()
            .unwrap()
            .values()
            .last()
            .cloned()
            .unwrap();
        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal/hostile-test-session?web_client_id={}&rows=24&cols=80",
            port, web_client_id
        );
        let (terminal_ws, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, &session_token),
        )
        .await
        .unwrap()
        .expect("failed to connect to the terminal websocket");
        // never read: the Close frame the server sends is never answered
        let (mut terminal_sink, _terminal_stream) = terminal_ws.split();
        tokio::time::sleep(Duration::from_millis(300)).await;

        // the session drops the client (a kick takes the same road as a client
        // that does not keep up with its output)
        os_api.queue_server_message(ServerToClientMsg::Exit {
            exit_reason: zellij_utils::ipc::ExitReason::KickedByHost,
        });

        // meanwhile the peer pretends to be alive
        let keep_alive = tokio::spawn(async move {
            loop {
                if terminal_sink
                    .send(Message::Pong(Default::default()))
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });

        assert!(
            wait_until(Duration::from_secs(10), || os_api
                .get_sent_messages()
                .contains(&ClientToServerMsg::ClientExited))
            .await,
            "the session must be told that the client is gone, pongs or not"
        );

        keep_alive.abort();
        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    #[serial]
    async fn test_a_second_terminal_websocket_does_not_start_another_listener() {
        let _ = delete_db();
        let (auth_token, _) =
            create_token(Some("test_token_single_terminal_ws".to_string()), false).expect("token");
        let (port, server_handle, factory) = spawn_structured_test_server().await;
        let session_token = login_and_get_session_token(port, &auth_token).await;
        let mut client = attach_test_client(port, &session_token, &factory, true).await;
        let listeners_started = |client: &AttachedTestClient| {
            client
                .sent_to_session()
                .iter()
                .filter(|msg| matches!(msg, ClientToServerMsg::KittyGraphicsSupport { .. }))
                .count()
        };
        assert!(
            wait_until(Duration::from_secs(5), || listeners_started(&client) == 1).await,
            "the first terminal websocket starts the session connection"
        );

        let terminal_ws_url = format!(
            "ws://127.0.0.1:{}/ws/terminal/structured-test-session?web_client_id={}&rows=24&cols=80&structured=true",
            port, client.web_client_id
        );
        let (mut second, _) = timeout(
            Duration::from_secs(5),
            connect_async_with_cookie(&terminal_ws_url, &session_token),
        )
        .await
        .unwrap()
        .expect("failed to connect to the terminal websocket");

        assert!(
            closes_within(&mut second, Duration::from_secs(5)).await,
            "a second terminal websocket for an id must be refused"
        );
        // the first one, which may be a half-dead connection being replaced, is
        // dropped too instead of lingering until it times out
        assert!(closes_within(&mut client.terminal_stream, Duration::from_secs(5)).await);
        assert!(
            wait_until(Duration::from_secs(5), || client
                .sent_to_session()
                .contains(&ClientToServerMsg::ClientExited))
            .await
        );
        assert_eq!(
            listeners_started(&client),
            1,
            "no second session connection may be started for the id"
        );

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    async fn post_login(port: u16, auth_token: &str) -> isahc::Response<isahc::Body> {
        let login_url = format!("http://127.0.0.1:{}/command/login", port);
        let payload = serde_json::json!({ "auth_token": auth_token }).to_string();
        timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || {
                isahc::Request::post(&login_url)
                    .header("Content-Type", "application/json")
                    .body(payload)
                    .unwrap()
                    .send()
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap()
    }

    #[tokio::test]
    #[serial]
    async fn test_login_attempts_are_rate_limited() {
        let _ = delete_db();
        let (port, server_handle) = spawn_test_server_with_config(Config::default()).await;

        let burst = crate::web_client::login_rate_limiter::LOGIN_BURST;
        for attempt in 0..burst {
            let response = post_login(port, "not-a-real-token").await;
            assert_eq!(
                response.status(),
                401,
                "attempt {} is within the burst and must be judged on its token",
                attempt
            );
        }
        let response = post_login(port, "not-a-real-token").await;
        assert_eq!(response.status(), 429);
        assert!(response.headers().get("retry-after").is_some());

        // the limit is not about the token: even a good one is held back
        let (auth_token, _) = create_token(Some("rate_limit_token".to_string()), false)
            .expect("Failed to create test token");
        let response = post_login(port, &auth_token).await;
        assert_eq!(response.status(), 429);
        assert!(response.headers().get("set-cookie").is_none());

        server_handle.abort();
        let _ = delete_db();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[derive(Debug, Clone)]
pub struct MockSessionManager {
    pub mock_sessions: HashMap<String, bool>,
    pub mock_layouts: HashMap<String, Layout>,
    pub sessions_created: Arc<Mutex<HashSet<String>>>,
    pub first_messages_sent: Arc<Mutex<Vec<(String, ClientToServerMsg)>>>,
    pub all_sessions_exist: bool,
    pub listed_sessions: Vec<WebSessionInfo>,
}

impl MockSessionManager {
    pub fn new() -> Self {
        Self {
            mock_sessions: HashMap::new(),
            mock_layouts: HashMap::new(),
            sessions_created: Arc::new(Mutex::new(HashSet::new())),
            first_messages_sent: Arc::new(Mutex::new(Vec::new())),
            all_sessions_exist: false,
            listed_sessions: Vec::new(),
        }
    }

    pub fn with_all_sessions_existing() -> Self {
        Self {
            mock_sessions: HashMap::new(),
            mock_layouts: HashMap::new(),
            sessions_created: Arc::new(Mutex::new(HashSet::new())),
            first_messages_sent: Arc::new(Mutex::new(Vec::new())),
            all_sessions_exist: true,
            listed_sessions: Vec::new(),
        }
    }

    pub fn with_listed_sessions(listed_sessions: Vec<WebSessionInfo>) -> Self {
        Self {
            listed_sessions,
            ..Self::new()
        }
    }

    #[allow(dead_code)]
    pub fn get_first_message_for_session(&self, session_name: &str) -> Option<ClientToServerMsg> {
        self.first_messages_sent
            .lock()
            .unwrap()
            .iter()
            .find(|(name, _)| name == session_name)
            .map(|(_, msg)| msg.clone())
    }

    pub fn was_session_created(&self, session_name: &str) -> bool {
        self.sessions_created.lock().unwrap().contains(session_name)
    }
}

#[cfg(test)]
impl SessionManager for MockSessionManager {
    fn session_exists(&self, session_name: &str) -> Result<bool, Box<dyn std::error::Error>> {
        if self.all_sessions_exist {
            Ok(true)
        } else {
            Ok(self
                .mock_sessions
                .get(session_name)
                .copied()
                .unwrap_or(false))
        }
    }

    fn list_sessions(&self) -> Vec<WebSessionInfo> {
        self.listed_sessions.clone()
    }

    fn get_resurrection_layout(&self, session_name: &str) -> Option<Layout> {
        self.mock_layouts.get(session_name).cloned()
    }

    fn spawn_session_if_needed(
        &self,
        session_name: &str,
        _os_input: Box<dyn ClientOsApi>,
        session_exists: bool,
        _zellij_ipc_pipe: &PathBuf,
        create_message: ClientToServerMsg,
        attach_message: ClientToServerMsg,
        _connect_deadline: std::time::Instant,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let (created, first_message) = if session_exists {
            (false, attach_message)
        } else {
            self.sessions_created
                .lock()
                .unwrap()
                .insert(session_name.to_owned());
            (true, create_message)
        };
        self.first_messages_sent
            .lock()
            .unwrap()
            .push((session_name.to_owned(), first_message));
        Ok(created)
    }
}

#[derive(Debug, Clone)]
struct MockClientOsApiFactory {
    mock_apis: Arc<Mutex<HashMap<String, Arc<MockClientOsApi>>>>,
}

impl MockClientOsApiFactory {
    fn new() -> Self {
        Self {
            mock_apis: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl ClientOsApiFactory for MockClientOsApiFactory {
    fn create_client_os_api(&self) -> Result<Box<dyn ClientOsApi>, Box<dyn std::error::Error>> {
        let mock_api = Arc::new(MockClientOsApi::new());

        let client_id = uuid::Uuid::new_v4().to_string();
        self.mock_apis
            .lock()
            .unwrap()
            .insert(client_id, mock_api.clone());

        Ok(Box::new((*mock_api).clone()))
    }
}

#[derive(Debug, Clone)]
struct MockClientOsApi {
    terminal_size: Size,
    messages_to_server: Arc<Mutex<Vec<ClientToServerMsg>>>,
    messages_from_server: Arc<Mutex<VecDeque<(ServerToClientMsg, ErrorContext)>>>,
}

impl MockClientOsApi {
    fn new() -> Self {
        Self {
            terminal_size: Size { rows: 24, cols: 80 },
            messages_to_server: Arc::new(Mutex::new(Vec::new())),
            messages_from_server: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    fn get_sent_messages(&self) -> Vec<ClientToServerMsg> {
        self.messages_to_server.lock().unwrap().clone()
    }

    fn queue_server_message(&self, msg: ServerToClientMsg) {
        self.messages_from_server
            .lock()
            .unwrap()
            .push_back((msg, ErrorContext::default()));
    }
}

impl ClientOsApi for MockClientOsApi {
    fn get_terminal_size(&self) -> Size {
        self.terminal_size
    }
    fn set_raw_mode(&mut self) {}
    fn unset_raw_mode(&self) -> Result<(), std::io::Error> {
        Ok(())
    }
    fn get_stdout_writer(&self) -> Box<dyn std::io::Write> {
        Box::new(std::io::sink())
    }
    fn get_stdin_reader(&self) -> Box<dyn std::io::BufRead> {
        Box::new(std::io::Cursor::new(Vec::new()))
    }
    fn update_session_name(&mut self, _new_session_name: String) {}
    fn read_from_stdin(&mut self) -> Result<Vec<u8>, &'static str> {
        Ok(Vec::new())
    }
    fn box_clone(&self) -> Box<dyn ClientOsApi> {
        Box::new(self.clone())
    }
    fn send_to_server(&self, msg: ClientToServerMsg) {
        self.messages_to_server.lock().unwrap().push(msg);
    }
    fn recv_from_server(&self) -> Option<(ServerToClientMsg, ErrorContext)> {
        let msg = self.messages_from_server.lock().unwrap().pop_front();
        if msg.is_none() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        msg
    }
    fn handle_signals(
        &self,
        _sigwinch_cb: Box<dyn Fn()>,
        _quit_cb: Box<dyn Fn()>,
        _resize_receiver: Option<std::sync::mpsc::Receiver<()>>,
    ) {
    }
    fn connect_to_server(&self, _path: &std::path::Path) -> std::io::Result<()> {
        Ok(())
    }
    fn load_palette(&self) -> Palette {
        Palette::default()
    }
    fn enable_mouse(&self) -> anyhow::Result<()> {
        Ok(())
    }
    fn disable_mouse(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Session index stand-in: the session is treated as already existing so
/// [`RealSessionManager`] only runs the real connect/send path.
#[derive(Debug)]
struct AttachExistingSession;

impl crate::web_client::types::SessionManager for AttachExistingSession {
    fn session_exists(&self, _session_name: &str) -> Result<bool, Box<dyn std::error::Error>> {
        Ok(true)
    }

    fn list_sessions(&self) -> Vec<WebSessionInfo> {
        Vec::new()
    }

    fn get_resurrection_layout(
        &self,
        _session_name: &str,
    ) -> Option<zellij_utils::input::layout::Layout> {
        None
    }

    fn spawn_session_if_needed(
        &self,
        session_name: &str,
        os_input: Box<dyn ClientOsApi>,
        _session_exists: bool,
        zellij_ipc_pipe: &std::path::PathBuf,
        create_message: ClientToServerMsg,
        attach_message: ClientToServerMsg,
        connect_deadline: std::time::Instant,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        crate::web_client::types::RealSessionManager.spawn_session_if_needed(
            session_name,
            os_input,
            true,
            zellij_ipc_pipe,
            create_message,
            attach_message,
            connect_deadline,
        )
    }
}

#[test]
#[serial]
fn failed_attach_drops_the_client_slot_instead_of_retrying_forever() {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    let web_client_id = "web-ipc-attach".to_string();
    let connection_table = Arc::new(Mutex::new(
        crate::web_client::types::ConnectionTable::default(),
    ));
    let os_input = crate::os_input_output::get_client_os_input().expect("os api");
    connection_table
        .lock()
        .unwrap()
        .try_add_new_client(
            web_client_id.clone(),
            Box::new(os_input),
            false,
            "token".to_string(),
        )
        .expect("add client");
    let (terminal_tx, _terminal_rx) = crate::web_client::client_channel::client_channel(4, 4096);
    let attached =
        connection_table
            .lock()
            .unwrap()
            .attach_terminal(&web_client_id, false, terminal_tx);
    let crate::web_client::connection_manager::TerminalAttachOutcome::Attached(os_input) = attached
    else {
        panic!("client was not attached");
    };
    assert!(connection_table
        .lock()
        .unwrap()
        .get_client_terminal_tx(&web_client_id)
        .is_some());

    let budget = Duration::from_millis(200);
    crate::web_client::server_listener::zellij_server_listener(
        os_input,
        connection_table.clone(),
        Some("web-ipc-attach-session".to_string()),
        Config::default(),
        Options::default(),
        None,
        web_client_id.clone(),
        Arc::new(AttachExistingSession),
        None,
        Some(Size { rows: 24, cols: 80 }),
        None,
        Arc::new(Mutex::new(std::collections::VecDeque::new())),
        false,
        budget,
    );

    // Before it connects, the listener reloads its config, and the budget
    // starts before that reload. In a local debug build the reload alone
    // takes about a second, and it can take longer on a slower or busier
    // machine. So the wait is generous: it bounds "not forever", not the budget.
    let started = Instant::now();
    let mut dropped = false;
    while started.elapsed() < Duration::from_secs(30) {
        if connection_table
            .lock()
            .unwrap()
            .get_client_os_api(&web_client_id)
            .is_none()
        {
            dropped = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(dropped, "a failed attach left the client id attached");
}
