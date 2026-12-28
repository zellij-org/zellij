use crate::web_client::authentication::{ClientAddress, IsReadOnly, SessionTokenHash, TokenName};
use crate::web_client::control_message::SetConfigPayload;
use crate::web_client::types::{
    record_pending_welcome_session, AppState, ConnectionInfo, CreateClientIdResponse, LoginRequest,
    LoginResponse, SessionListResponse, SessionQuery,
};
use crate::web_client::utils::get_mime_type;
use axum::{
    extract::{Path as AxumPath, Query, State},
    http::{header, StatusCode},
    response::IntoResponse,
    Json,
};
use axum_extra::extract::cookie::{Cookie, SameSite};
use include_dir;
use uuid::Uuid;
use zellij_utils::{
    consts::VERSION, sessions::generate_unique_session_name,
    web_authentication_tokens::create_session_token,
};

static ASSETS_DIR: include_dir::Dir<'_> = include_dir::include_dir!("$CARGO_MANIFEST_DIR/assets");

#[cfg(feature = "regenerate_web_assets")]
fn generated_asset(path: &str) -> Option<&'static [u8]> {
    match path {
        "app.js" => Some(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/web_assets/app.js"
        ))),
        "integrity.json" => Some(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/web_assets/integrity.json"
        ))),
        "index.html" => Some(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/web_assets/index.html"
        ))),
        _ => None,
    }
}

#[cfg(not(feature = "regenerate_web_assets"))]
fn generated_asset(_path: &str) -> Option<&'static [u8]> {
    None
}

fn asset(path: &str) -> Option<&'static [u8]> {
    generated_asset(path).or_else(|| ASSETS_DIR.get_file(path).map(|file| file.contents()))
}

pub async fn serve_html() -> impl IntoResponse {
    match asset("index.html") {
        Some(contents) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html")],
            contents,
        ),
        None => (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "text/plain")],
            "index.html missing".as_bytes(),
        ),
    }
}

pub async fn login_handler(
    State(state): State<AppState>,
    Json(login_request): Json<LoginRequest>,
) -> impl IntoResponse {
    match create_session_token(
        &login_request.auth_token,
        login_request.remember_me.unwrap_or(false),
    ) {
        Ok(session_token) => {
            let is_https = state.is_https;
            let cookie = if login_request.remember_me.unwrap_or(false) {
                // Persistent cookie for remember_me
                Cookie::build(("session_token", session_token))
                    .http_only(true)
                    .secure(is_https)
                    .same_site(SameSite::Strict)
                    .path("/")
                    .max_age(time::Duration::weeks(4))
                    .build()
            } else {
                // Session cookie - NO max_age means it expires when browser closes/refreshes
                Cookie::build(("session_token", session_token))
                    .http_only(true)
                    .secure(is_https)
                    .same_site(SameSite::Strict)
                    .path("/")
                    .build()
            };

            let mut response = Json(LoginResponse {
                success: true,
                message: "Login successful".to_string(),
            })
            .into_response();

            if let Ok(cookie_header) = axum::http::HeaderValue::from_str(&cookie.to_string()) {
                response.headers_mut().insert("set-cookie", cookie_header);
            }

            response
        },
        Err(_) => (
            StatusCode::UNAUTHORIZED,
            Json(LoginResponse {
                success: false,
                message: "Invalid authentication token".to_string(),
            }),
        )
            .into_response(),
    }
}

pub async fn create_new_client(
    State(state): State<AppState>,
    Query(params): Query<SessionQuery>,
    request: axum::extract::Request,
) -> Result<Json<CreateClientIdResponse>, (StatusCode, impl IntoResponse)> {
    // Extract is_read_only from request extensions (set by auth middleware)
    let is_read_only = request
        .extensions()
        .get::<IsReadOnly>()
        .copied()
        .unwrap_or(IsReadOnly(true))
        .0
        || params.read_only.unwrap_or(false);
    let token_name = request
        .extensions()
        .get::<TokenName>()
        .map(|name| name.0.clone())
        .unwrap_or_default();
    let address = request
        .extensions()
        .get::<ClientAddress>()
        .map(|address| address.0.clone())
        .unwrap_or_default();
    let kind = client_kind(&request);
    let session_token_hash = request
        .extensions()
        .get::<SessionTokenHash>()
        .cloned()
        .ok_or((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json("Missing session info".to_string()),
        ))?;

    let session_name = match params.session.filter(|name| !name.is_empty()) {
        Some(session_name) => session_name,
        None => {
            let generated = generate_unique_session_name().ok_or((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json("Failed to generate unique session name".to_string()),
            ))?;
            if params.welcome.unwrap_or(true) {
                record_pending_welcome_session(&state.pending_welcome_sessions, &generated);
            }
            generated
        },
    };

    let web_client_id = String::from(Uuid::new_v4());
    let os_input = state
        .client_os_api_factory
        .create_client_os_api()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(e.to_string())))?;

    {
        let mut connection_table = state.connection_table.lock().unwrap();
        connection_table.add_new_client(
            web_client_id.to_owned(),
            os_input,
            is_read_only,
            session_token_hash.0,
        );
        connection_table.set_client_info(
            &web_client_id,
            ConnectionInfo {
                token_name,
                address,
                kind,
                session: Some(session_name.clone()),
                connected_at: std::time::Instant::now(),
            },
        );
    }

    let config = SetConfigPayload::from(&*state.config.lock().unwrap());

    Ok(Json(CreateClientIdResponse {
        web_client_id,
        is_read_only,
        session_name,
        config,
    }))
}

pub async fn list_sessions_handler(
    State(state): State<AppState>,
    request: axum::extract::Request,
) -> Json<SessionListResponse> {
    let read_only = request
        .extensions()
        .get::<IsReadOnly>()
        .copied()
        .unwrap_or(IsReadOnly(true))
        .0;
    let mut sessions: Vec<_> = state
        .session_manager
        .list_sessions()
        .into_iter()
        .filter(|session| session.reachable_by(read_only))
        .map(|mut session| {
            session.web_clients_allowed = true;
            session
        })
        .collect();
    sessions.sort_by(|a, b| a.name.cmp(&b.name));
    Json(SessionListResponse {
        sessions,
        read_only,
    })
}

fn client_kind(request: &axum::extract::Request) -> String {
    let kind = request
        .headers()
        .get(zellij_utils::remote_http::CLIENT_KIND_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(|value| zellij_utils::remote::clean_remote_text(value))
        .unwrap_or_default();
    if kind.is_empty() {
        "browser".to_owned()
    } else {
        kind.chars().take(32).collect()
    }
}

const ATTENTION_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(1);
const ATTENTION_REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(700);

lazy_static::lazy_static! {
    static ref ATTENTION_CACHE: std::sync::Mutex<Option<(std::time::Instant, Vec<(String, zellij_utils::attention::SessionAttention)>)>> =
        std::sync::Mutex::new(None);
}

fn cached_attention() -> Vec<(String, zellij_utils::attention::SessionAttention)> {
    if let Ok(cache) = ATTENTION_CACHE.lock() {
        if let Some((at, sessions)) = cache.as_ref() {
            if at.elapsed() < ATTENTION_CACHE_TTL {
                return sessions.clone();
            }
        }
    }
    let sessions = zellij_utils::session_link::all_session_attention(ATTENTION_REPLY_TIMEOUT);
    if let Ok(mut cache) = ATTENTION_CACHE.lock() {
        *cache = Some((std::time::Instant::now(), sessions.clone()));
    }
    sessions
}

fn forget_cached_attention() {
    if let Ok(mut cache) = ATTENTION_CACHE.lock() {
        *cache = None;
    }
}

fn reachable_sessions(state: &AppState, read_only: bool) -> std::collections::BTreeSet<String> {
    state
        .session_manager
        .list_sessions()
        .into_iter()
        .filter(|session| session.reachable_by(read_only))
        .map(|session| session.name)
        .collect()
}

pub async fn attention_handler(
    State(state): State<AppState>,
    request: axum::extract::Request,
) -> Result<Json<zellij_utils::remote::RemoteAttentionResponse>, StatusCode> {
    let read_only = request
        .extensions()
        .get::<IsReadOnly>()
        .copied()
        .unwrap_or(IsReadOnly(true))
        .0;
    let reachable = reachable_sessions(&state, read_only);
    let sessions = tokio::task::spawn_blocking(cached_attention)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .into_iter()
        .filter(|(name, _)| reachable.contains(name))
        .collect();
    Ok(Json(zellij_utils::remote::RemoteAttentionResponse {
        read_only,
        sessions,
    }))
}

pub async fn attention_action_handler(
    State(state): State<AppState>,
    axum::Extension(is_read_only): axum::Extension<IsReadOnly>,
    Json(action): Json<zellij_utils::remote::RemoteAttentionAction>,
) -> StatusCode {
    if is_read_only.0 {
        return StatusCode::FORBIDDEN;
    }
    let reachable = reachable_sessions(&state, false);
    let outcome = tokio::task::spawn_blocking(move || {
        let running = zellij_utils::session_link::running_session_names();
        let mut batches = zellij_utils::session_link::remote_attention_actions(&action);
        if matches!(
            action,
            zellij_utils::remote::RemoteAttentionAction::MarkAllSeen { session: None }
        ) {
            batches.retain(|(session, _)| reachable.contains(session));
        }
        if batches
            .iter()
            .any(|(session, _)| !running.contains(session))
        {
            return StatusCode::NOT_FOUND;
        }
        if batches
            .iter()
            .any(|(session, _)| !reachable.contains(session))
        {
            return StatusCode::FORBIDDEN;
        }
        for (session, actions) in batches {
            if let Err(e) = zellij_utils::session_link::send_actions_to_session(&session, actions) {
                log::error!(
                    "Failed to apply a remote inbox action to {}: {}",
                    session,
                    e
                );
                return StatusCode::BAD_GATEWAY;
            }
        }
        forget_cached_attention();
        StatusCode::OK
    })
    .await;
    outcome.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

pub async fn get_static_asset(AxumPath(path): AxumPath<String>) -> impl IntoResponse {
    let path = path.trim_start_matches('/');

    match asset(path) {
        None => (
            [(header::CONTENT_TYPE, "text/html")],
            "Not Found".as_bytes(),
        ),
        Some(contents) => {
            let ext = std::path::Path::new(path)
                .extension()
                .and_then(|ext| ext.to_str());
            let mime_type = get_mime_type(ext);
            ([(header::CONTENT_TYPE, mime_type)], contents)
        },
    }
}

pub async fn version_handler() -> &'static str {
    VERSION
}
