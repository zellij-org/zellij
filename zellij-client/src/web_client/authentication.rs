use crate::web_client::utils::parse_cookies;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::header::SET_COOKIE;
use axum::{extract::Request, http::StatusCode, middleware::Next, response::Response};
use axum_extra::extract::cookie::{Cookie, SameSite};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use zellij_utils::web_authentication_tokens::{
    hash_token, is_session_token_read_only, token_name_for_session_token, touch_token,
    validate_session_token,
};

const TOKEN_TOUCH_INTERVAL: Duration = Duration::from_secs(60);

lazy_static::lazy_static! {
    static ref LAST_TOUCHED: Mutex<HashMap<String, Instant>> = Mutex::new(HashMap::new());
}

#[derive(Clone)]
pub struct SessionTokenHash(pub String);

#[derive(Clone, Copy)]
pub struct IsReadOnly(pub bool);

#[derive(Clone)]
pub struct TokenName(pub String);

#[derive(Clone)]
pub struct ClientAddress(pub String);

fn note_token_activity(token_name: &str) {
    let should_touch = match LAST_TOUCHED.lock() {
        Ok(mut last_touched) => {
            let now = Instant::now();
            let due = last_touched
                .get(token_name)
                .map(|at| now.duration_since(*at) >= TOKEN_TOUCH_INTERVAL)
                .unwrap_or(true);
            if due {
                last_touched.insert(token_name.to_owned(), now);
            }
            due
        },
        Err(_) => false,
    };
    if should_touch {
        let _ = touch_token(token_name);
    }
}

pub fn client_address(request: &Request) -> String {
    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().to_string())
        .unwrap_or_default()
}

pub async fn auth_middleware(request: Request, next: Next) -> Result<Response, StatusCode> {
    let cookies = parse_cookies(&request);

    let session_token = match cookies.get("session_token") {
        Some(token) => token.clone(),
        None => return Err(StatusCode::UNAUTHORIZED),
    };

    match validate_session_token(&session_token) {
        Ok(true) => {
            // Check if this is a read-only token
            let is_read_only = is_session_token_read_only(&session_token).unwrap_or(true);

            // Compute session token hash for client ownership verification
            let session_token_hash = hash_token(&session_token);
            let token_name = token_name_for_session_token(&session_token)
                .ok()
                .flatten()
                .unwrap_or_default();
            if !token_name.is_empty() {
                note_token_activity(&token_name);
            }
            let address = client_address(&request);

            // Store in request extensions for downstream handlers
            let mut request = request;
            request.extensions_mut().insert(IsReadOnly(is_read_only));
            request
                .extensions_mut()
                .insert(SessionTokenHash(session_token_hash));
            request.extensions_mut().insert(TokenName(token_name));
            request.extensions_mut().insert(ClientAddress(address));

            let response = next.run(request).await;
            Ok(response)
        },
        Ok(false) | Err(_) => {
            // revoke session_token as if it exists it's no longer valid
            let mut response = Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .body(Body::empty())
                .unwrap();

            // Clear both secure and non-secure versions
            // in case the user was on http before and is now on https
            // or vice versa
            let clear_cookies = [
                Cookie::build(("session_token", ""))
                    .http_only(true)
                    .secure(false)
                    .same_site(SameSite::Strict)
                    .path("/")
                    .max_age(time::Duration::seconds(0))
                    .build(),
                Cookie::build(("session_token", ""))
                    .http_only(true)
                    .secure(true)
                    .same_site(SameSite::Strict)
                    .path("/")
                    .max_age(time::Duration::seconds(0))
                    .build(),
            ];

            for cookie in clear_cookies {
                response
                    .headers_mut()
                    .append(SET_COOKIE, cookie.to_string().parse().unwrap());
            }

            Ok(response)
        },
    }
}
