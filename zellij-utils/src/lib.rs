pub mod attention;
pub mod cli;
pub mod client_server_contract;
pub mod consts;
pub mod data;
pub mod desktop_integration;
pub mod diagnostics;
pub mod distribution;
pub mod envs;
pub mod errors;
pub mod graphemes;
pub mod home;
#[cfg(not(windows))]
mod home_unix;
#[cfg(windows)]
mod home_windows;
pub mod input;
pub mod kdl;
pub mod nested_session_contract;
pub mod pane_size;
pub mod plugin_api;
pub mod position;
pub mod prompt;
pub mod remote;
pub mod session_events;
pub mod session_history;
pub mod session_serialization;
pub mod setup;
pub mod shared;
pub mod structured_render;

// The following modules can't be used when targeting wasm
#[cfg(not(target_family = "wasm"))]
pub mod app_control;
#[cfg(not(target_family = "wasm"))]
pub mod channels; // Requires tokio
#[cfg(not(target_family = "wasm"))]
pub mod common_path;
#[cfg(not(target_family = "wasm"))]
pub mod downloader; // Requires tokio
#[cfg(not(target_family = "wasm"))]
pub mod ipc; // Requires interprocess
#[cfg(not(target_family = "wasm"))]
pub mod logging; // Requires log4rs
#[cfg(not(target_family = "wasm"))]
pub mod nested_session;
#[cfg(not(target_family = "wasm"))]
pub mod pane_mirror;
#[cfg(windows)]
pub mod pipe_access;
#[cfg(windows)]
pub mod pipe_pairs;
#[cfg(not(target_family = "wasm"))]
pub mod remote_http;
#[cfg(not(target_family = "wasm"))]
pub mod remote_mirror;
#[cfg(not(target_family = "wasm"))]
pub mod remote_servers;
#[cfg(not(target_family = "wasm"))]
pub mod remote_session_tokens;
#[cfg(not(target_family = "wasm"))]
pub mod session_index;
#[cfg(not(target_family = "wasm"))]
pub mod session_link;
#[cfg(not(target_family = "wasm"))]
pub mod sessions;
#[cfg(not(target_family = "wasm"))]
pub mod web_authentication_tokens;
#[cfg(not(target_family = "wasm"))]
pub mod web_server_commands;
#[cfg(not(target_family = "wasm"))]
pub mod web_server_contract;
#[cfg(not(target_family = "wasm"))]
pub mod working_directory;

// TODO(hartan): Remove this re-export for the next minor release.
pub use ::prost;

// Vendored libraries
pub mod vendored;
