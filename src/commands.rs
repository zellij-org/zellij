use dialoguer::Confirm;
use std::net::IpAddr;
use std::{path::PathBuf, process, time::Duration};

#[cfg(feature = "web_server_capability")]
use isahc::{config::RedirectPolicy, prelude::*, HttpClient, Request};

use zellij_client::session_resolution::{self, AttachTarget, Resolved};
use zellij_client::{
    os_input_output::get_client_os_input, start_client as start_client_impl, ClientInfo,
};

use zellij_utils::sessions::{
    assert_dead_session, assert_session, assert_session_ne, delete_session as delete_session_impl,
    generate_unique_session_name, get_active_session, get_resurrectable_sessions, get_sessions,
    kill_session as kill_session_impl, this_panes_session, ActiveSession, PaneSession,
};

#[cfg(feature = "web_server_capability")]
use zellij_client::web_client::start_web_client as start_web_client_impl;

#[cfg(feature = "web_server_capability")]
use zellij_utils::web_server_commands::shutdown_all_webserver_instances;

#[cfg(feature = "web_server_capability")]
use zellij_utils::web_authentication_tokens::{
    create_token, list_tokens, revoke_all_tokens, revoke_token,
};

use miette::{Report, Result};
use zellij_server::{os_input_output::get_server_os_input, start_server as start_server_impl};
use zellij_utils::{
    cli::{AttachArgs, CliArgs, Command, Sessions},
    data::ConnectToSession,
    envs,
    input::{
        actions::{initial_panes_from_cli, Action},
        config::{Config, ConfigError},
        options::Options,
    },
    setup::Setup,
};

pub(crate) use zellij_utils::sessions::list_sessions;

pub(crate) fn kill_all_sessions(yes: bool) {
    match get_sessions() {
        Ok(sessions) if sessions.is_empty() => {
            eprintln!("No active zellij sessions found.");
            process::exit(1);
        },
        Ok(sessions) => {
            if !yes {
                println!("WARNING: this action will kill all sessions.");
                if !Confirm::new()
                    .with_prompt("Do you want to continue?")
                    .interact()
                    .unwrap()
                {
                    println!("Abort.");
                    process::exit(1);
                }
            }
            for session in &sessions {
                kill_session_impl(&session.0);
            }
            process::exit(0);
        },
        Err(e) => {
            eprintln!("Error occurred: {:?}", e);
            process::exit(1);
        },
    }
}

pub(crate) fn delete_all_sessions(yes: bool, force: bool) {
    use std::collections::BTreeMap;
    use zellij_server::background_jobs::scan_session_list_default_dirs;

    let active_sessions: Vec<String> = get_sessions()
        .unwrap_or_default()
        .iter()
        .map(|s| s.0.clone())
        .collect();
    let (_live_sessions, resurrectable_map) =
        scan_session_list_default_dirs(&String::new(), &[], &BTreeMap::new());
    let mut resurrectable_sessions: Vec<(String, Duration)> =
        resurrectable_map.into_iter().collect();
    if force {
        for entry in get_resurrectable_sessions() {
            if !resurrectable_sessions.iter().any(|(n, _)| *n == entry.0) {
                resurrectable_sessions.push(entry);
            }
        }
    }
    let dead_sessions: Vec<_> = if force {
        resurrectable_sessions
    } else {
        resurrectable_sessions
            .into_iter()
            .filter(|(name, _)| !active_sessions.contains(name))
            .collect()
    };
    if !yes {
        println!("WARNING: this action will delete all resurrectable sessions.");
        if !Confirm::new()
            .with_prompt("Do you want to continue?")
            .interact()
            .unwrap()
        {
            println!("Abort.");
            process::exit(1);
        }
    }
    for session in &dead_sessions {
        delete_session_impl(&session.0, force);
    }
    process::exit(0);
}

pub(crate) fn kill_session(target_session: &Option<String>) {
    match target_session {
        Some(target_session) => {
            assert_session(target_session);
            kill_session_impl(target_session);
            process::exit(0);
        },
        None => {
            println!("Please specify the session name to kill.");
            process::exit(1);
        },
    }
}

pub(crate) fn delete_session(target_session: &Option<String>, force: bool) {
    match target_session {
        Some(target_session) => {
            assert_dead_session(target_session, force);
            delete_session_impl(target_session, force);
            process::exit(0);
        },
        None => {
            println!("Please specify the session name to delete.");
            process::exit(1);
        },
    }
}

fn get_os_input<OsInputOutput>(
    fn_get_os_input: fn() -> Result<OsInputOutput, std::io::Error>,
) -> OsInputOutput {
    match fn_get_os_input() {
        Ok(os_input) => os_input,
        Err(e) => {
            eprintln!("failed to open terminal:\n{}", e);
            process::exit(1);
        },
    }
}

pub(crate) fn start_server(path: PathBuf, debug: bool) {
    // Set instance-wide debug mode
    zellij_utils::consts::DEBUG_MODE.set(debug).unwrap();
    register_app_starter();
    let os_input = get_os_input(get_server_os_input);
    start_server_impl(Box::new(os_input), path);
}

#[cfg(feature = "terminal")]
fn register_app_starter() {
    if zellij_terminal::OPENS_WINDOWS {
        zellij_server::set_app_starter(Box::new(start_terminal_app));
    }
}

#[cfg(not(feature = "terminal"))]
fn register_app_starter() {}

#[cfg(feature = "terminal")]
fn start_terminal_app(
    request: &zellij_utils::app_control::OpenWindowRequest,
) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let program = zellij_utils::shared::current_program()
        .map_err(|e| format!("Zellij could not find its own program file: {}", e))?;
    let mut command = Command::new(program);
    command.arg("terminal");
    if let Some(session) = &request.session {
        command.arg(session);
        if request.create {
            command.arg("--create");
        }
    }
    if let Some(cwd) = &request.cwd {
        command.arg("--working-directory").arg(cwd);
    }
    command
        .env_remove(zellij_utils::envs::ZELLIJ_ENV_KEY)
        .env_remove(zellij_utils::envs::SESSION_NAME_ENV_KEY)
        .env_remove("ZELLIJ_PANE_ID")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|e| format!("The desktop app could not be started: {}", e))?;
    let _ = std::thread::Builder::new()
        .name("desktop_app_child".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

#[cfg(feature = "terminal")]
pub(crate) fn start_terminal(args: zellij_utils::cli::TerminalArgs, opts: CliArgs) {
    if let Err(e) = zellij_terminal::run(args, opts) {
        eprintln!("{:?}", e);
        process::exit(1);
    }
}

#[cfg(not(feature = "terminal"))]
pub(crate) fn start_terminal(_args: zellij_utils::cli::TerminalArgs, _opts: CliArgs) {
    eprintln!("This Zellij was built without the window feature.");
    process::exit(1);
}

pub(crate) fn run_setup_actions(setup: &zellij_utils::setup::Setup, opts: &CliArgs) {
    use zellij_utils::desktop_integration::{plan_setup, platform};
    let mut failed = false;
    if let Some(preset) = &setup.keybinding_preset {
        match set_keybinding_preset(opts, preset) {
            Ok(message) => println!("✓ {}", message),
            Err(e) => {
                eprintln!("✗ {}", e);
                failed = true;
            },
        }
    }
    let actions = setup.desktop_actions();
    if actions != zellij_utils::desktop_integration::SetupActions::default() {
        let plan = plan_setup(&platform::status(), actions);
        for note in &plan.notes {
            println!("- {}", note);
        }
        for refused in &plan.refused {
            eprintln!("✗ {}", refused);
            failed = true;
        }
        if !plan.install.is_empty() || !plan.remove.is_empty() {
            for outcome in platform::apply(&plan.install, &plan.remove, setup.replace_existing) {
                let verb = if outcome.install { "" } else { "Removed: " };
                let mark = if outcome.succeeded { "✓" } else { "✗" };
                let line = format!("{} {}{}", mark, verb, outcome.item.label());
                if outcome.succeeded {
                    println!("{}", line);
                } else {
                    eprintln!("{}", line);
                    failed = true;
                }
                for message_line in outcome.message.lines() {
                    if outcome.succeeded {
                        println!("  {}", message_line);
                    } else {
                        eprintln!("  {}", message_line);
                    }
                }
                if !outcome.succeeded && outcome.message.contains("Confirm to replace it.") {
                    eprintln!("  Run again with --replace-existing to replace it.");
                }
            }
        }
        #[cfg(windows)]
        if actions.uninstall_desktop_entry {
            for line in platform::forget_app() {
                println!("  {}", line);
            }
        }
    }
    if failed {
        process::exit(1);
    }
}

fn set_keybinding_preset(opts: &CliArgs, preset: &str) -> Result<String, String> {
    let config_file = Config::config_file_path(opts)
        .ok_or_else(|| "There is no config folder to save the keybinding preset in".to_owned())?;
    let keybinds_dir = config_file.parent().map(|dir| dir.join("keybinds"));
    zellij_utils::input::keybind_presets::find_keybind_preset(
        preset,
        keybinds_dir.as_deref(),
        config_file.parent(),
    )?;
    if !config_file.exists() {
        let defaults = Config::try_from(opts).map_err(|e| e.to_string())?;
        Config::write_config_to_disk_if_it_does_not_exist(
            defaults.to_string(true),
            &Some(config_file.clone()),
        );
    }
    zellij_utils::input::config_file_edit::set_keybinding_preset_in(&config_file, preset)?;
    Ok(format!(
        "Keybinding preset \"{}\" saved to {}",
        preset,
        config_file.display()
    ))
}

#[cfg(feature = "web_server_capability")]
pub(crate) fn start_web_server(
    opts: CliArgs,
    run_daemonized: bool,
    ip: Option<IpAddr>,
    port: Option<u16>,
    cert: Option<PathBuf>,
    key: Option<PathBuf>,
    startup_timeout: Option<u64>,
) {
    // TODO: move this outside of this function
    let (config, _layout, config_options, _config_without_layout, _config_options_without_layout) =
        match Setup::from_cli_args(&opts) {
            Ok(results) => results,
            Err(e) => {
                if let ConfigError::KdlError(error) = e {
                    let report: Report = error.into();
                    eprintln!("{:?}", report);
                } else {
                    eprintln!("{}", e);
                }
                process::exit(1);
            },
        };
    let (config_file_path, config_dir) = web_server_config_paths(&opts);
    start_web_client_impl(
        config,
        config_options,
        config_file_path,
        config_dir,
        run_daemonized,
        ip,
        port,
        cert,
        key,
        startup_timeout,
    );
}

#[cfg(feature = "web_server_capability")]
fn web_server_config_paths(opts: &CliArgs) -> (Option<PathBuf>, Option<PathBuf>) {
    (
        Config::config_file_path(opts).filter(|path| path.exists()),
        opts.config_dir.clone(),
    )
}

fn self_attach_refusal(
    client: &ClientInfo,
    is_a_reconnect: bool,
    current_session: Option<&str>,
) -> Option<String> {
    if is_a_reconnect {
        return None;
    }
    session_resolution::refuse_attaching_from(client, current_session)
        .err()
        .map(|failure| failure.message)
}

#[cfg(not(feature = "web_server_capability"))]
pub(crate) fn start_web_server(
    _opts: CliArgs,
    _run_daemonized: bool,
    _ip: Option<IpAddr>,
    _port: Option<u16>,
    _cert: Option<PathBuf>,
    _key: Option<PathBuf>,
    _startup_timeout: Option<u64>,
) {
    log::error!(
        "This version of Zellij was compiled without web server support, cannot run web server!"
    );
    eprintln!(
        "This version of Zellij was compiled without web server support, cannot run web server!"
    );
    std::process::exit(2);
}

#[cfg(feature = "web_server_capability")]
pub(crate) fn stop_web_server() -> Result<(), String> {
    shutdown_all_webserver_instances().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(not(feature = "web_server_capability"))]
pub(crate) fn stop_web_server() -> Result<(), String> {
    log::error!(
        "This version of Zellij was compiled without web server support, cannot stop web server!"
    );
    eprintln!(
        "This version of Zellij was compiled without web server support, cannot stop web server!"
    );
    std::process::exit(2);
}

#[cfg(feature = "web_server_capability")]
pub(crate) fn create_auth_token(name: Option<String>, read_only: bool) -> Result<String, String> {
    // returns the token and it's name
    create_token(name, read_only)
        .map(|(token, token_name)| {
            let access_type = if read_only { " (read-only)" } else { "" };
            format!("{}: {}{}", token_name, token, access_type)
        })
        .map_err(|e| e.to_string())
}

#[cfg(not(feature = "web_server_capability"))]
pub(crate) fn create_auth_token(_name: Option<String>, _read_only: bool) -> Result<String, String> {
    log::error!(
        "This version of Zellij was compiled without web server support, cannot create auth token!"
    );
    eprintln!(
        "This version of Zellij was compiled without web server support, cannot create auth token!"
    );
    std::process::exit(2);
}

#[cfg(feature = "web_server_capability")]
pub(crate) fn revoke_auth_token(token_name: &str) -> Result<bool, String> {
    let revoked = revoke_token(token_name).map_err(|e| e.to_string())?;
    zellij_utils::web_server_commands::disconnect_everywhere(
        zellij_utils::web_server_commands::InstructionForWebServer::DisconnectToken(
            token_name.to_owned(),
        ),
    );
    Ok(revoked)
}

#[cfg(not(feature = "web_server_capability"))]
pub(crate) fn revoke_auth_token(_token_name: &str) -> Result<bool, String> {
    log::error!(
        "This version of Zellij was compiled without web server support, cannot revoke auth token!"
    );
    eprintln!(
        "This version of Zellij was compiled without web server support, cannot revoke auth token!"
    );
    std::process::exit(2);
}

#[cfg(feature = "web_server_capability")]
pub(crate) fn revoke_all_auth_tokens() -> Result<usize, String> {
    // returns the revoked count
    revoke_all_tokens().map_err(|e| e.to_string())
}

#[cfg(not(feature = "web_server_capability"))]
pub(crate) fn revoke_all_auth_tokens() -> Result<usize, String> {
    log::error!(
        "This version of Zellij was compiled without web server support, cannot revoke all tokens!"
    );
    eprintln!(
        "This version of Zellij was compiled without web server support, cannot revoke all tokens!"
    );
    std::process::exit(2);
}

#[cfg(feature = "web_server_capability")]
pub(crate) fn list_auth_tokens() -> Result<Vec<String>, String> {
    // returns the token list line by line
    list_tokens()
        .map(|tokens| {
            let mut res = vec![];
            for t in tokens {
                let access_type = if t.read_only { " [READ-ONLY]" } else { "" };
                res.push(format!(
                    "{}: created at {}{}",
                    t.name, t.created_at, access_type
                ))
            }
            res
        })
        .map_err(|e| e.to_string())
}

#[cfg(not(feature = "web_server_capability"))]
pub(crate) fn list_auth_tokens() -> Result<Vec<String>, String> {
    log::error!(
        "This version of Zellij was compiled without web server support, cannot list tokens!"
    );
    eprintln!(
        "This version of Zellij was compiled without web server support, cannot list tokens!"
    );
    std::process::exit(2);
}

/// Default timeout for web server status check (in seconds)
#[cfg(feature = "web_server_capability")]
pub const DEFAULT_WEB_SERVER_STATUS_TIMEOUT_SECS: u64 = 30;

#[cfg(feature = "web_server_capability")]
pub(crate) fn web_server_status(
    web_server_base_url: &str,
    timeout_secs: Option<u64>,
) -> Result<String, String> {
    let timeout =
        Duration::from_secs(timeout_secs.unwrap_or(DEFAULT_WEB_SERVER_STATUS_TIMEOUT_SECS));
    let http_client = HttpClient::builder()
        .timeout(timeout)
        .redirect_policy(RedirectPolicy::Follow)
        .build()
        .map_err(|e| e.to_string())?;
    let request = Request::get(format!("{}/info/version", web_server_base_url,));
    let req = request.body(()).map_err(|e| e.to_string())?;
    let mut res = http_client.send(req).map_err(|e| e.to_string())?;
    let status_code = res.status();
    if status_code == 200 {
        let body = res.bytes().map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&body).to_string())
    } else {
        Err(format!(
            "Failed to stop web server, got status code: {}",
            status_code
        ))
    }
}

#[cfg(not(feature = "web_server_capability"))]
pub(crate) fn web_server_status(
    _web_server_base_url: &str,
    _timeout_secs: Option<u64>,
) -> Result<String, String> {
    log::error!(
        "This version of Zellij was compiled without web server support, cannot get web server status!"
    );
    eprintln!(
        "This version of Zellij was compiled without web server support, cannot get web server status!"
    );
    std::process::exit(2);
}

pub(crate) fn toggle_tray_icon_at(socket: &std::path::Path) -> Result<(), String> {
    match zellij_utils::app_control::send_app_request_to(
        socket,
        &zellij_utils::app_control::AppRequest::ToggleTrayIcon,
    ) {
        Ok(zellij_utils::app_control::AppReply::Refused(reason)) => Err(reason),
        Ok(_) => Ok(()),
        Err(_) => Err("The Zellij desktop app is not running.".to_owned()),
    }
}

/// Client entrypoint for all [`zellij_utils::cli::CliAction`]
///
/// Checks session to send the action to and attaches with client
pub(crate) fn send_action_to_session(
    cli_action: zellij_utils::cli::CliAction,
    requested_session_name: Option<String>,
    config: Option<Config>,
) {
    if matches!(cli_action, zellij_utils::cli::CliAction::ToggleTrayIcon) {
        match toggle_tray_icon_at(&zellij_utils::consts::app_control_socket()) {
            Ok(()) => std::process::exit(0),
            Err(reason) => {
                eprintln!("{}", reason);
                std::process::exit(1);
            },
        }
    }
    if requested_session_name.is_none() {
        if let Some(session_name) = session_of_this_pane(1) {
            attach_with_cli_client(cli_action, &session_name, config);
            return;
        }
    }
    match get_active_session() {
        ActiveSession::None => {
            eprintln!("There is no active session!");
            std::process::exit(1);
        },
        ActiveSession::One(session_name) => {
            if let Some(requested_session_name) = requested_session_name {
                if requested_session_name != session_name {
                    eprintln!(
                        "Session '{}' not found. The following sessions are active:",
                        requested_session_name
                    );
                    eprintln!("{}", session_name);
                    std::process::exit(1);
                }
            }
            attach_with_cli_client(cli_action, &session_name, config);
        },
        ActiveSession::Many => {
            let existing_sessions: Vec<String> = get_sessions()
                .unwrap_or_default()
                .iter()
                .map(|s| s.0.clone())
                .collect();
            if let Some(session_name) = requested_session_name {
                if existing_sessions.contains(&session_name) {
                    attach_with_cli_client(cli_action, &session_name, config);
                } else {
                    eprintln!(
                        "Session '{}' not found. The following sessions are active:",
                        session_name
                    );
                    list_sessions(false, false, true);
                    std::process::exit(1);
                }
            } else if let Ok(session_name) = envs::get_session_name() {
                attach_with_cli_client(cli_action, &session_name, config);
            } else {
                eprintln!("Please specify the session name to send actions to. The following sessions are active:");
                list_sessions(false, false, true);
                std::process::exit(1);
            }
        },
    };
}
pub(crate) fn subscribe_to_session(
    subscribe_cli: zellij_utils::cli::SubscribeCli,
    requested_session_name: Option<String>,
    _config: Option<Config>,
) {
    let session_name = session_to_subscribe_from_here(requested_session_name);
    let os_input = get_os_input(zellij_client::os_input_output::get_cli_client_os_input);
    zellij_client::cli_client::start_subscribe_client(
        Box::new(os_input),
        &session_name,
        subscribe_cli,
    );
}

pub(crate) fn stream_session_events(
    events_cli: zellij_utils::cli::EventsCli,
    requested_session_name: Option<String>,
) {
    let session_name = session_to_subscribe_from_here(requested_session_name);
    let os_input = get_os_input(zellij_client::os_input_output::get_cli_client_os_input);
    zellij_client::cli_client::start_events_client(Box::new(os_input), &session_name, events_cli);
}

fn session_to_subscribe_from_here(requested_session_name: Option<String>) -> String {
    match requested_session_name
        .is_none()
        .then(|| session_of_this_pane(1))
        .flatten()
    {
        Some(session_name) => session_name,
        None => session_to_subscribe_to(requested_session_name),
    }
}

pub(crate) fn session_of_this_pane(exit_code: i32) -> Option<String> {
    match this_panes_session() {
        PaneSession::Running(session_name) => Some(session_name),
        PaneSession::Ended(session_name) => {
            eprintln!("{}", PaneSession::ended_message(&session_name));
            process::exit(exit_code);
        },
        PaneSession::Unknown => None,
    }
}

fn session_to_subscribe_to(requested_session_name: Option<String>) -> String {
    match get_active_session() {
        ActiveSession::None => {
            eprintln!("There is no active session!");
            std::process::exit(1);
        },
        ActiveSession::One(session_name) => {
            if let Some(ref requested) = requested_session_name {
                if *requested != session_name {
                    eprintln!(
                        "Session '{}' not found. The following sessions are active:",
                        requested
                    );
                    eprintln!("{}", session_name);
                    std::process::exit(1);
                }
            }
            session_name
        },
        ActiveSession::Many => {
            let existing_sessions: Vec<String> = get_sessions()
                .unwrap_or_default()
                .iter()
                .map(|s| s.0.clone())
                .collect();
            if let Some(session_name) = requested_session_name {
                if existing_sessions.contains(&session_name) {
                    session_name
                } else {
                    eprintln!(
                        "Session '{}' not found. The following sessions are active:",
                        session_name
                    );
                    list_sessions(false, false, true);
                    std::process::exit(1);
                }
            } else if let Ok(session_name) = envs::get_session_name() {
                session_name
            } else {
                eprintln!("Please specify the session name to subscribe to. The following sessions are active:");
                list_sessions(false, false, true);
                std::process::exit(1);
            }
        },
    }
}

pub(crate) fn prompt_in_session(
    prompt_cli: zellij_utils::cli::PromptCli,
    requested_session_name: Option<String>,
    config: Option<Config>,
) -> ! {
    let session_name = match requested_session_name
        .or_else(|| session_of_this_pane(zellij_utils::prompt::EXIT_ERROR))
        .or_else(|| envs::get_session_name().ok())
    {
        Some(session_name) => session_name,
        None => {
            eprintln!("zellij prompt must be run inside a Zellij session");
            process::exit(zellij_utils::prompt::EXIT_ERROR);
        },
    };
    let existing_sessions: Vec<String> = get_sessions()
        .unwrap_or_default()
        .iter()
        .map(|s| s.0.clone())
        .collect();
    if !existing_sessions.contains(&session_name) {
        eprintln!("Session '{}' not found", session_name);
        process::exit(zellij_utils::prompt::EXIT_ERROR);
    }
    let plugin_url = match &config {
        Some(config)
            if config
                .plugins
                .aliases
                .contains_key(zellij_utils::prompt::PROMPT_PLUGIN_ALIAS) =>
        {
            zellij_utils::prompt::PROMPT_PLUGIN_ALIAS.to_owned()
        },
        _ => zellij_utils::prompt::PROMPT_PLUGIN_URL.to_owned(),
    };
    let os_input = get_os_input(zellij_client::os_input_output::get_cli_client_os_input);
    let exit_status = zellij_client::cli_client::start_prompt_client(
        Box::new(os_input),
        &session_name,
        prompt_cli,
        plugin_url,
    );
    process::exit(exit_status);
}

fn attach_with_cli_client(
    cli_action: zellij_utils::cli::CliAction,
    session_name: &str,
    config: Option<Config>,
) {
    let os_input = get_os_input(zellij_client::os_input_output::get_cli_client_os_input);
    let get_current_dir = || std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match Action::actions_from_cli(cli_action, Box::new(get_current_dir), config) {
        Ok(actions) => {
            let exit_status = zellij_client::cli_client::start_cli_client(
                Box::new(os_input),
                session_name,
                actions,
            );
            std::process::exit(exit_status);
        },
        Err(e) => {
            eprintln!("{}", e);
            log::error!("Error sending action: {}", e);
            std::process::exit(2);
        },
    }
}

pub(crate) fn start_client(opts: CliArgs) {
    let (
        config,
        client_layout_info,
        config_options,
        mut config_without_layout,
        mut config_options_without_layout,
    ) = match Setup::from_cli_args(&opts) {
        Ok(results) => results,
        Err(e) => {
            if let ConfigError::KdlError(error) = e {
                let report: Report = error.into();
                eprintln!("{:?}", report);
            } else {
                eprintln!("{}", e);
            }
            process::exit(1);
        },
    };

    let mut reconnect_to_session: Option<ConnectToSession> = None;
    let os_input = get_os_input(get_client_os_input);
    loop {
        let os_input = os_input.clone();
        let mut config = config.clone();
        let mut config_options = config_options.clone();
        let mut opts = opts.clone();
        let mut is_a_reconnect = false;
        let mut should_create_detached = false;
        let mut layout_info = client_layout_info.clone();
        let mut new_session_cwd = None;

        if let Some(remote_target) = reconnect_to_session
            .as_ref()
            .filter(|target| target.remote_url.is_some())
            .cloned()
        {
            #[cfg(feature = "web_server_capability")]
            {
                reconnect_to_session = match zellij_client::start_remote_client_switch(
                    Box::new(os_input.clone()),
                    &remote_target,
                    config_options.client_async_worker_tasks,
                    config_options.nested_session_host_check.unwrap_or(true),
                ) {
                    Ok(next) => next,
                    Err(e) => {
                        log::error!("{}", e);
                        None
                    },
                };
            }
            #[cfg(not(feature = "web_server_capability"))]
            {
                let _ = remote_target;
                reconnect_to_session = None;
            }
            if reconnect_to_session.is_none() {
                break;
            }
            continue;
        }
        if let Some(reconnect_to_session) = &reconnect_to_session {
            // this is integration code to make session reconnects work with this existing,
            // untested and pretty involved function
            //
            // ideally, we should write tests for this whole function and refctor it
            reload_config_from_disk(
                &mut config_without_layout,
                &mut config_options_without_layout,
                &opts,
            );
            if reconnect_to_session.name.is_some() {
                opts.command = Some(Command::Sessions(Sessions::Attach {
                    args: AttachArgs {
                        session_name: reconnect_to_session.name.clone(),
                        create: true,
                        ..AttachArgs::default()
                    },
                    create_background: false,
                }));
            } else {
                opts.command = None;
                opts.session = None;
                config_options.attach_to_session = None;
            }

            if let Some(reconnect_layout) = &reconnect_to_session.layout {
                layout_info = Some(reconnect_layout.clone());
            }
            if let Some(cwd) = &reconnect_to_session.cwd {
                new_session_cwd = Some(cwd.clone());
            }
            config = config_without_layout.clone();
            config_options = config_options_without_layout.clone();
            is_a_reconnect = true;
        }
        let switch_context = reconnect_to_session
            .as_ref()
            .and_then(|r| r.switch_context.clone());

        let start_client_plan = |session_name: std::string::String| {
            assert_session_ne(&session_name);
        };

        #[cfg_attr(not(feature = "web_server_capability"), allow(unused_variables))]
        if let Some(Command::Sessions(Sessions::Attach {
            args,
            create_background,
        })) = opts.command.clone()
        {
            if let Some(remote_session_url) = args.remote_url() {
                if !cfg!(feature = "web_server_capability") {
                    eprintln!("This version of Zellij was compiled without web/remote-attach capabilities.");
                    std::process::exit(2);
                }

                if args.options.is_some()
                    || args.create
                    || create_background
                    || args.force_run_commands
                {
                    eprintln!("Cannot attach to remote session with options.");
                    std::process::exit(2);
                }

                if !args.initial_command.is_empty() {
                    eprintln!("Cannot run an initial command on a remote session.");
                    std::process::exit(2);
                }

                #[cfg(feature = "web_server_capability")]
                if let Err(e) = zellij_client::start_remote_client(
                    Box::new(os_input.clone()),
                    remote_session_url,
                    args.token.clone(),
                    args.remember,
                    args.forget,
                    args.ca_cert.clone(),
                    args.insecure,
                    config_options.client_async_worker_tasks,
                    config_options.nested_session_host_check.unwrap_or(true),
                ) {
                    eprintln!("{}", e);
                    std::process::exit(2);
                }
            } else {
                should_create_detached = create_background;

                let Resolved {
                    mut client,
                    config_options,
                } = match session_resolution::resolve_attach(
                    AttachTarget {
                        create: args.create || should_create_detached,
                        ..AttachTarget::from(&args)
                    },
                    config_options,
                    new_session_cwd.clone(),
                ) {
                    Ok(resolved) => resolved,
                    Err(failure) => failure.report_and_exit(),
                };

                let current_session = std::env::var(envs::SESSION_NAME_ENV_KEY).ok();
                if let Some(refusal) =
                    self_attach_refusal(&client, is_a_reconnect, current_session.as_deref())
                {
                    panic!("{}", refusal);
                }

                if let Some(layout_info) = layout_info {
                    client.set_layout_info(layout_info);
                }

                if let Some(new_session_cwd) = new_session_cwd {
                    client.set_cwd(new_session_cwd);
                }

                let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                if let Some(initial_panes) = initial_panes_from_cli(
                    args.initial_command.clone(),
                    None,
                    Some(current_dir.clone()),
                    current_dir,
                    args.close_on_exit,
                    args.start_suspended,
                ) {
                    client.set_initial_panes(initial_panes);
                }

                let tab_position_to_focus = reconnect_to_session
                    .as_ref()
                    .and_then(|r| r.tab_position.clone());
                let pane_id_to_focus = reconnect_to_session
                    .as_ref()
                    .and_then(|r| r.pane_id.clone());
                reconnect_to_session = start_client_impl(
                    Box::new(os_input),
                    opts,
                    config,
                    config_options,
                    client,
                    tab_position_to_focus,
                    pane_id_to_focus,
                    is_a_reconnect,
                    should_create_detached,
                    switch_context.clone(),
                );
            }
        } else {
            if let Some(session_name) = opts.session.clone() {
                start_client_plan(session_name.clone());
                reconnect_to_session = start_client_impl(
                    Box::new(os_input),
                    opts,
                    config,
                    config_options,
                    ClientInfo::New(session_name, layout_info, new_session_cwd, None),
                    None,
                    None,
                    is_a_reconnect,
                    should_create_detached,
                    switch_context.clone(),
                );
            } else {
                if let Some(session_name) = config_options.session_name.as_ref() {
                    if let Ok(val) = envs::get_session_name() {
                        // This prevents the same type of recursion as above, only that here we
                        // don't get the command to "attach", but to start a new session instead.
                        // This occurs for example when declaring the session name inside a layout
                        // file and then, from within this session, trying to open a new zellij
                        // session with the same layout. This causes an infinite recursion in the
                        // `zellij_server::terminal_bytes::listen` task, flooding the server and
                        // clients with infinite `Render` requests.
                        if *session_name == val {
                            eprintln!("You are trying to attach to the current session (\"{}\"). Zellij does not support nesting a session in itself.", session_name);
                            process::exit(1);
                        }
                    }
                    match config_options.attach_to_session {
                        Some(true) => {
                            let client = match session_resolution::resolve_configured_session(
                                session_name,
                                config_options.clone(),
                                new_session_cwd.clone(),
                            ) {
                                Ok(client) => client,
                                Err(failure) => failure.report_and_exit(),
                            };
                            reconnect_to_session = start_client_impl(
                                Box::new(os_input),
                                opts,
                                config,
                                config_options,
                                client,
                                None,
                                None,
                                is_a_reconnect,
                                should_create_detached,
                                switch_context.clone(),
                            );
                        },
                        _ => {
                            start_client_plan(session_name.clone());
                            reconnect_to_session = start_client_impl(
                                Box::new(os_input),
                                opts,
                                config,
                                config_options.clone(),
                                ClientInfo::New(
                                    session_name.clone(),
                                    layout_info,
                                    new_session_cwd,
                                    None,
                                ),
                                None,
                                None,
                                is_a_reconnect,
                                should_create_detached,
                                switch_context.clone(),
                            );
                        },
                    }
                    if reconnect_to_session.is_some() {
                        continue;
                    }
                    // after we detach, this happens and so we need to exit before the rest of the
                    // function happens
                    process::exit(0);
                }

                let session_name = generate_unique_session_name_or_exit();
                start_client_plan(session_name.clone());
                reconnect_to_session = start_client_impl(
                    Box::new(os_input),
                    opts,
                    config,
                    config_options,
                    ClientInfo::New(session_name, layout_info, new_session_cwd, None),
                    None,
                    None,
                    is_a_reconnect,
                    should_create_detached,
                    switch_context.clone(),
                );
            }
        }
        if reconnect_to_session.is_none() {
            break;
        }
    }
}

fn generate_unique_session_name_or_exit() -> String {
    let Some(unique_session_name) = generate_unique_session_name() else {
        eprintln!("Failed to generate a unique session name, giving up");
        process::exit(1);
    };
    unique_session_name
}

pub(crate) fn list_aliases(opts: CliArgs) {
    let (config, _layout, _config_options, _config_without_layout, _config_options_without_layout) =
        match Setup::from_cli_args(&opts) {
            Ok(results) => results,
            Err(e) => {
                if let ConfigError::KdlError(error) = e {
                    let report: Report = error.into();
                    eprintln!("{:?}", report);
                } else {
                    eprintln!("{}", e);
                }
                process::exit(1);
            },
        };
    for alias in config.plugins.list() {
        println!("{}", alias);
    }
    process::exit(0);
}

pub(crate) fn watch_session(session_name: Option<String>, opts: CliArgs) {
    let (config, _, config_options, _, _) = match Setup::from_cli_args(&opts) {
        Ok(results) => results,
        Err(e) => {
            if let ConfigError::KdlError(error) = e {
                let report: Report = error.into();
                eprintln!("{:?}", report);
            } else {
                eprintln!("{}", e);
            }
            process::exit(1);
        },
    };

    let client_info = match session_resolution::resolve_watch(session_name, config_options.clone())
    {
        Ok(client_info) => client_info,
        Err(failure) => failure.report_and_exit(),
    };

    let mut opts = opts.clone();
    opts.session = Some(client_info.get_session_name().to_string());

    let os_input = get_os_input(get_client_os_input);

    // Start the watcher client
    start_client_impl(
        Box::new(os_input),
        opts,
        config,
        config_options,
        client_info,
        None,  // tab_position_to_focus
        None,  // pane_id_to_focus
        false, // is_a_reconnect
        false, // should_create_detached
        None,
    );
}

fn reload_config_from_disk(
    config_without_layout: &mut Config,
    config_options_without_layout: &mut Options,
    opts: &CliArgs,
) {
    match Setup::from_cli_args(&opts) {
        Ok((_, _, _, reloaded_config_without_layout, reloaded_config_options_without_layout)) => {
            *config_without_layout = reloaded_config_without_layout;
            *config_options_without_layout = reloaded_config_options_without_layout;
        },
        Err(e) => {
            log::error!("Failed to reload config: {}", e);
        },
    };
}

pub fn get_config_options_from_cli_args(opts: &CliArgs) -> Result<Options, String> {
    Setup::from_cli_args(&opts)
        .map(|(_, _, config_options, _, _)| config_options)
        .map_err(|e| e.to_string())
}

fn prompt_for_token(prompt: &str) -> String {
    dialoguer::Password::new()
        .with_prompt(prompt)
        .interact()
        .unwrap_or_else(|e| {
            eprintln!("{}", e);
            process::exit(2);
        })
}

fn confirm_fingerprint(
    prepared: &zellij_utils::remote_servers::PreparedServer,
    expected: Option<&str>,
) {
    if !prepared.needs_confirmation {
        return;
    }
    let found = prepared.fingerprint.clone().unwrap_or_default();
    if let Some(expected) = expected {
        if zellij_utils::remote_http::normalize_fingerprint(expected) != found {
            eprintln!("The server certificate fingerprint is {}", found);
            eprintln!("It does not match the expected fingerprint. Not adding the server.");
            process::exit(2);
        }
        return;
    }
    println!(
        "The certificate of {} is not signed by an authority this machine trusts.",
        prepared.url
    );
    println!("Its fingerprint is:");
    println!("  {}", found);
    println!("Compare it with the fingerprint printed by `zellij web --status` on that machine.");
    let confirmed = Confirm::new()
        .with_prompt("Trust this certificate?")
        .default(false)
        .interact()
        .unwrap_or(false);
    if !confirmed {
        eprintln!("Not adding the server.");
        process::exit(2);
    }
}

pub(crate) fn remote_command(command: zellij_utils::cli::RemoteCli) {
    use zellij_utils::cli::RemoteCli;
    use zellij_utils::remote_servers;
    match command {
        RemoteCli::Add {
            url,
            name,
            token,
            ca_cert,
            insecure,
            fingerprint,
        } => {
            if insecure {
                eprintln!("WARNING: this connection will not verify the server. It is NOT secure.");
            }
            let prepared =
                remote_servers::prepare_server(&url, ca_cert, insecure).unwrap_or_else(|e| {
                    eprintln!("{}", e);
                    process::exit(2);
                });
            confirm_fingerprint(&prepared, fingerprint.as_deref());
            let token = token.unwrap_or_else(|| prompt_for_token("Login token"));
            match remote_servers::finish_server(
                &prepared,
                name.as_deref().unwrap_or(""),
                &token,
                true,
            ) {
                Ok(server) => println!("Added {} ({})", server.name, server.url),
                Err(e) => {
                    eprintln!("{}", e);
                    process::exit(2);
                },
            }
        },
        RemoteCli::List => match remote_servers::list_servers() {
            Ok(servers) => {
                for server in servers {
                    let trust = match server.trust() {
                        zellij_utils::remote_http::Trust::Pinned(fingerprint) => {
                            format!("pinned {}", fingerprint)
                        },
                        zellij_utils::remote_http::Trust::CaFile(path) => {
                            format!("ca {}", path.display())
                        },
                        zellij_utils::remote_http::Trust::System => "system".to_owned(),
                        zellij_utils::remote_http::Trust::Insecure => "INSECURE".to_owned(),
                    };
                    let logged_in =
                        zellij_utils::remote_session_tokens::get_session_token(&server.url)
                            .ok()
                            .flatten()
                            .is_some();
                    println!(
                        "{}\t{}\t{}\t{}{}",
                        server.name,
                        server.url,
                        trust,
                        if logged_in {
                            "logged in"
                        } else {
                            "login needed"
                        },
                        if server.polling { "" } else { "\tpaused" }
                    );
                }
            },
            Err(e) => {
                eprintln!("{}", e);
                process::exit(2);
            },
        },
        RemoteCli::Remove { url } => {
            let url = zellij_utils::remote::normalize_server_url(&url).unwrap_or(url);
            match remote_servers::forget_server(&url) {
                Ok(true) => println!("Forgot {}", url),
                Ok(false) => {
                    eprintln!("No remote server {}", url);
                    process::exit(2);
                },
                Err(e) => {
                    eprintln!("{}", e);
                    process::exit(2);
                },
            }
        },
        RemoteCli::Login {
            url,
            token,
            fingerprint,
        } => {
            let url = zellij_utils::remote::normalize_server_url(&url).unwrap_or(url);
            let Some(existing) = remote_servers::get_server(&url).ok().flatten() else {
                eprintln!("No remote server {}, add it with `zellij remote add`", url);
                process::exit(2);
            };
            let prepared =
                remote_servers::prepare_server(&url, existing.ca_cert.clone(), existing.insecure)
                    .unwrap_or_else(|e| {
                        eprintln!("{}", e);
                        process::exit(2);
                    });
            if prepared.fingerprint != existing.fingerprint && existing.fingerprint.is_some() {
                println!("The server certificate changed since it was added.");
            }
            confirm_fingerprint(&prepared, fingerprint.as_deref());
            let token = token.unwrap_or_else(|| prompt_for_token("Login token"));
            match remote_servers::finish_server(&prepared, &existing.name, &token, existing.polling)
            {
                Ok(server) => println!("Logged in to {} ({})", server.name, server.url),
                Err(e) => {
                    eprintln!("{}", e);
                    process::exit(2);
                },
            }
        },
        RemoteCli::Rename { url, name } => {
            let url = zellij_utils::remote::normalize_server_url(&url).unwrap_or(url);
            match remote_servers::rename_server(&url, &name) {
                Ok(true) => println!("Renamed {} to {}", url, name),
                Ok(false) => {
                    eprintln!("No remote server {}", url);
                    process::exit(2);
                },
                Err(e) => {
                    eprintln!("{}", e);
                    process::exit(2);
                },
            }
        },
    }
}

pub(crate) fn print_web_server_fingerprint(config_options: &Options) {
    if let Some(cert) = config_options.web_server_cert.as_ref() {
        match zellij_utils::remote_http::fingerprint_of_pem_file(cert) {
            Ok(fingerprint) => println!("Certificate fingerprint: {}", fingerprint),
            Err(e) => log::error!("Could not read the certificate {}: {}", cert.display(), e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "web_server_capability")]
    #[test]
    fn the_web_server_uses_the_config_file_in_the_config_folder_it_was_given() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("config.kdl"), "").unwrap();
        let opts = CliArgs {
            config_dir: Some(folder.path().to_path_buf()),
            ..Default::default()
        };
        assert_eq!(
            web_server_config_paths(&opts),
            (
                Some(folder.path().join("config.kdl")),
                Some(folder.path().to_path_buf())
            )
        );
        let explicit = folder.path().join("other.kdl");
        std::fs::write(&explicit, "").unwrap();
        let opts = CliArgs {
            config: Some(explicit.clone()),
            config_dir: Some(folder.path().to_path_buf()),
            ..Default::default()
        };
        assert_eq!(web_server_config_paths(&opts).0, Some(explicit));
        let missing = CliArgs {
            config: Some(folder.path().join("gone.kdl")),
            ..Default::default()
        };
        assert_eq!(web_server_config_paths(&missing).0, None);
    }

    #[test]
    fn coming_back_to_the_session_a_client_left_is_not_refused_as_attaching_to_itself() {
        let client = ClientInfo::Attach("home-session".to_owned(), Options::default());
        let refusal = self_attach_refusal(&client, false, Some("home-session"));
        assert!(refusal.is_some_and(|text| text.contains("current session")));
        assert_eq!(
            self_attach_refusal(&client, true, Some("home-session")),
            None
        );
        assert_eq!(self_attach_refusal(&client, false, Some("elsewhere")), None);
    }
}
