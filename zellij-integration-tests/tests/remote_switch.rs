#![cfg(unix)]

use std::time::Duration;
use zellij_integration_tests::inbox::{ATTENTION_CONFIG, SESSIONS_HELP};
use zellij_integration_tests::{keys, BackgroundTestSession, Size, TestRunner, TestSession};
use zellij_utils::web_authentication_tokens::create_token;

const SIZE: Size = Size {
    cols: 140,
    rows: 40,
};
const MACHINE: &str = "machine-B";
const HOME: &str = "A-laptop";
const REMOTE: &str = "B-main";
const SHARED: &str = "web_sharing \"on\"\ndisable_session_metadata false";

struct RemoteMachine {
    session: BackgroundTestSession,
    _runtime: tokio::runtime::Runtime,
}

fn remote_config() -> String {
    format!("{}\n{}", ATTENTION_CONFIG, SHARED)
}

fn start_remote_machine() -> RemoteMachine {
    let session = TestRunner::new(SIZE)
        .with_session_name(REMOTE)
        .with_config(&remote_config())
        .skip_concurrency_slot()
        .start_in_background();
    session.expect_pty_spawn().output(b"$ ");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    runtime.spawn(zellij_client::web_client::serve_web_client(
        zellij_utils::input::config::Config::default(),
        zellij_utils::input::options::Options::default(),
        Some(zellij_integration_tests::test_env::write_config(
            "remote-web-server",
            &remote_config(),
        )),
        listener,
        None,
        None,
        None,
        address.ip(),
        address.port(),
    ));
    let url = format!("http://127.0.0.1:{}", address.port());
    wait_for_web_server(&url);
    let (auth_token, _) = create_token(Some("A-laptop".to_owned()), false).unwrap();
    let prepared = zellij_utils::remote_servers::prepare_server(&url, None, false).unwrap();
    zellij_utils::remote_servers::finish_server(&prepared, MACHINE, &auth_token, true).unwrap();
    RemoteMachine {
        session,
        _runtime: runtime,
    }
}

fn wait_for_web_server(url: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if std::net::TcpStream::connect(url.trim_start_matches("http://")).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the web server did not come up at {}", url);
}

fn start_home() -> TestSession {
    let zellij = TestRunner::new(SIZE)
        .with_session_name(HOME)
        .with_config(ATTENTION_CONFIG)
        .start();
    zellij.expect_pty_spawn().output(b"$ ");
    zellij.wait_until("the home session is drawn", |grid_snapshot| {
        grid_snapshot.contains(&format!("Zellij ({})", HOME))
    });
    zellij
}

fn remote_key() -> String {
    format!("{}/{}", MACHINE, REMOTE)
}

fn open_the_remote_session_from_the_sessions_list(zellij: &TestSession) {
    show_the_sessions_list(zellij);
    zellij.send_stdin(remote_key().as_bytes());
    zellij.wait_until(
        "the search finds only the remote session",
        |grid_snapshot| grid_snapshot.contains(&format!("Session: {}", remote_key())),
    );
    zellij.send_stdin(&keys::DOWN);
    zellij.wait_until("the remote session is previewed", |grid_snapshot| {
        grid_snapshot.contains(&format!("┌ {}", REMOTE))
            || grid_snapshot.contains(&format!("┌ {}", remote_key()))
    });
    zellij.send_stdin(&keys::ENTER);
}

fn show_the_sessions_list(zellij: &TestSession) {
    zellij.send_stdin(&keys::INBOX_KEY);
    let opened = zellij.wait_until("the session manager shows a tab", |grid_snapshot| {
        grid_snapshot.contains(SESSIONS_HELP) || grid_snapshot.contains("Nothing in the inbox")
    });
    if !opened.contains(SESSIONS_HELP) {
        zellij.send_stdin(&keys::TAB);
    }
    zellij.wait_until_quiet_for_up_to(
        "the sessions list shows the remote session",
        REMOTE_POLLING_QUIET,
        |grid_snapshot| grid_snapshot.contains("Session:") && grid_snapshot.contains(&remote_key()),
    );
}

fn follow_into_the_remote_session(zellij: &mut TestSession) {
    let target = zellij.follow_switch_with(|fake_client_os_api, target| {
        zellij_client::start_remote_client_switch(Box::new(fake_client_os_api), &target, None, true)
            .ok()
            .flatten()
    });
    assert_eq!(target.name.as_deref(), Some(REMOTE));
    assert!(
        target.remote_url.is_some(),
        "the switch went to a local session"
    );
    zellij.wait_until(
        "the remote session shows where the client came from",
        |grid_snapshot| {
            grid_snapshot.contains(&format!("Zellij ({})", REMOTE))
                && grid_snapshot.contains(&format!("↩ {} on", HOME))
        },
    );
}

fn follow_back_home(zellij: &mut TestSession) {
    zellij.follow_switch_back_here();
    zellij.wait_until("the client is back home", |grid_snapshot| {
        grid_snapshot.contains(&format!("Zellij ({})", HOME))
    });
}

fn sgr_left_click(column: usize, line: usize) -> Vec<u8> {
    format!(
        "\u{1b}[<0;{};{}M\u{1b}[<0;{};{}m",
        column, line, column, line
    )
    .into_bytes()
}

#[test]
fn switching_to_a_remote_session_and_toggling_back_and_forth_with_the_history_keys() {
    let remote = start_remote_machine();
    let mut zellij = start_home();

    open_the_remote_session_from_the_sessions_list(&zellij);
    follow_into_the_remote_session(&mut zellij);

    zellij.send_stdin(&keys::ctrl('o'));
    zellij.wait_until("session mode offers the way home", |grid_snapshot| {
        grid_snapshot.contains("SESSION")
            && (grid_snapshot.contains(&format!("back to {}", HOME))
                || grid_snapshot.contains("Back"))
    });
    zellij.send_stdin(&keys::TAB);
    follow_back_home(&mut zellij);

    zellij.send_stdin(&keys::ctrl('o'));
    zellij.wait_until("session mode offers the remote session", |grid_snapshot| {
        grid_snapshot.contains("SESSION")
            && (grid_snapshot.contains(&format!("back to {}", REMOTE))
                || grid_snapshot.contains("Back"))
    });
    zellij.send_stdin(&keys::TAB);
    follow_into_the_remote_session(&mut zellij);

    let grid_snapshot = zellij.snapshot();
    let (column, line) = grid_snapshot
        .position_of("↩")
        .expect("the indicator shows the way home");
    zellij.send_stdin(&sgr_left_click(column + 1, line + 1));
    follow_back_home(&mut zellij);

    assert_eq!(remote.session.session_name(), REMOTE);
    zellij.quit();
}

#[test]
fn remote_sessions_are_counted_and_their_machine_is_set_apart_in_the_sessions_list() {
    let _remote = start_remote_machine();
    let mut zellij = start_home();
    show_the_sessions_list(&zellij);
    let grid_snapshot = zellij.wait_until_quiet_for_up_to(
        "both machines' sessions are counted",
        REMOTE_POLLING_QUIET,
        |grid_snapshot| grid_snapshot.contains("Sessions (3)"),
    );
    let (column, line) = grid_snapshot.position_of(&remote_key()).unwrap();
    let machine = grid_snapshot.cell_foreground(column, line);
    let session = grid_snapshot.cell_foreground(column + MACHINE.len() + 1, line);
    assert_ne!(
        machine, session,
        "the machine name is coloured apart from the session name"
    );
    zellij.quit();
}

#[test]
fn detaching_inside_the_remote_session_returns_to_the_session_it_was_opened_from() {
    let _remote = start_remote_machine();
    let mut zellij = start_home();
    open_the_remote_session_from_the_sessions_list(&zellij);
    follow_into_the_remote_session(&mut zellij);
    zellij.send_stdin(&keys::ctrl('o'));
    zellij.wait_until("session mode", |grid_snapshot| {
        grid_snapshot.contains("SESSION")
    });
    zellij.send_stdin(&keys::key('d'));
    follow_back_home(&mut zellij);
    zellij.quit();
}

const QUESTION: &str = "Continue the deploy?";
const REMOTE_PANE_TEXT: &str = "deploying to production";

fn start_web_server_for_this_machine() -> tokio::runtime::Runtime {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    runtime.spawn(zellij_client::web_client::serve_web_client(
        zellij_utils::input::config::Config::default(),
        zellij_utils::input::options::Options::default(),
        Some(zellij_integration_tests::test_env::write_config(
            "shared-web-server",
            &remote_config(),
        )),
        listener,
        None,
        None,
        None,
        address.ip(),
        address.port(),
    ));
    wait_for_web_server(&format!("http://127.0.0.1:{}", address.port()));
    runtime
}

fn share_this_machine_and_copy_the_connection_line(machine: &TestSession) -> String {
    machine.send_stdin(&keys::INBOX_KEY);
    machine.wait_until("the session manager opens", |grid_snapshot| {
        grid_snapshot.contains("Sessions (")
    });
    machine.send_stdin(&keys::ctrl('e'));
    machine.wait_until("the remote machines dialog opens", |grid_snapshot| {
        grid_snapshot.contains("Share this machine")
    });
    machine.send_stdin(&keys::DOWN);
    machine.wait_until("the share page says the web server runs", |grid_snapshot| {
        grid_snapshot.contains("● running") && grid_snapshot.contains("+ New login token")
    });
    machine.send_stdin(&keys::RIGHT);
    machine.send_stdin(&keys::DOWN);
    machine.wait_until("the new token row is selected", |grid_snapshot| {
        grid_snapshot.contains("<Enter> - make token")
    });
    machine.send_stdin(&keys::ENTER);
    machine.wait_until("the token is named first", |grid_snapshot| {
        grid_snapshot.contains("[ Create ]")
    });
    machine.send_stdin(HOME.as_bytes());
    machine.send_stdin(&keys::ENTER);
    let shown = machine.wait_until(
        "the token and its connection line are shown",
        |grid_snapshot| {
            grid_snapshot.contains("Login token created")
                && grid_snapshot.contains("zellij-remote ")
        },
    );
    let line = shown
        .lines()
        .into_iter()
        .find_map(|line| {
            line.find("zellij-remote ")
                .map(|at| line[at..].trim().trim_end_matches('│').trim().to_owned())
        })
        .expect("no connection line on screen");
    machine.send_stdin(&keys::ESC_KEY);
    machine.wait_until("the token is dismissed", |grid_snapshot| {
        !grid_snapshot.contains("Login token created")
    });
    machine.send_stdin(&keys::ESC_KEY);
    machine.wait_until("the dialog closes", |grid_snapshot| {
        !grid_snapshot.contains("Share this machine")
    });
    machine.send_stdin(&keys::INBOX_KEY);
    machine.wait_until("the session manager closes", |grid_snapshot| {
        !grid_snapshot.contains("Sessions (")
    });
    line
}

fn add_the_other_machine_with_its_connection_line(zellij: &TestSession, line: &str) {
    zellij.send_stdin(&keys::INBOX_KEY);
    zellij.wait_until("the session manager opens", |grid_snapshot| {
        grid_snapshot.contains("Sessions (")
    });
    zellij.send_stdin(&keys::ctrl('e'));
    zellij.wait_until("the remote servers page opens", |grid_snapshot| {
        grid_snapshot.contains("+ Add a server…") && grid_snapshot.contains("<→> - open")
    });
    zellij.send_stdin(&keys::RIGHT);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("the add form opens", |grid_snapshot| {
        grid_snapshot.contains("Add a remote server")
    });
    let mut paste = keys::BRACKETED_PASTE_START.to_vec();
    paste.extend_from_slice(line.as_bytes());
    paste.extend_from_slice(&keys::BRACKETED_PASTE_END);
    zellij.send_stdin(&paste);
    zellij.wait_until("the pasted line fills address and token", |grid_snapshot| {
        grid_snapshot.contains("http://127.0.0.1:") && grid_snapshot.contains("A short name shown")
    });
    zellij.send_stdin(MACHINE.as_bytes());
    zellij.send_stdin(&keys::ENTER);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("the server is added and online", |grid_snapshot| {
        !grid_snapshot.contains("Add a remote server")
            && grid_snapshot.contains(MACHINE)
            && grid_snapshot.contains("● online")
    });
    zellij.send_stdin(&keys::ESC_KEY);
    zellij.wait_until("the dialog closes", |grid_snapshot| {
        !grid_snapshot.contains("Remote servers (")
    });
}

#[test]
fn a_shared_machine_is_added_its_notification_previewed_typed_into_and_switched_to() {
    let _web_server = start_web_server_for_this_machine();
    let mut machine = TestRunner::new(SIZE)
        .with_session_name(REMOTE)
        .with_config(&remote_config())
        .skip_concurrency_slot()
        .start();
    let remote_terminal = machine.expect_pty_spawn();
    remote_terminal.output(format!("$ {}\r\n", REMOTE_PANE_TEXT).as_bytes());
    machine.wait_until("the shared machine is drawn", |grid_snapshot| {
        grid_snapshot.contains(REMOTE_PANE_TEXT)
    });
    let line = share_this_machine_and_copy_the_connection_line(&machine);

    let mut zellij = start_home();
    add_the_other_machine_with_its_connection_line(&zellij, &line);

    remote_terminal.output(
        format!(
            "\u{1b}]7501;state=blocked:kind=question:msg={}\u{7}",
            base64_of(QUESTION)
        )
        .as_bytes(),
    );
    let reached = zellij.wait_until_quiet_for_up_to(
        "the notification reaches this machine",
        REMOTE_POLLING_QUIET,
        |grid_snapshot| {
            grid_snapshot.contains(&format!("● {}", remote_key()))
                || grid_snapshot.contains(&format!("● {}:", MACHINE))
        },
    );
    if reached.contains(SESSIONS_HELP) {
        zellij.send_stdin(&keys::TAB);
    }
    zellij.wait_until_quiet_for_up_to(
        "the other machine's notification is in the inbox with its pane live beside it",
        REMOTE_POLLING_QUIET,
        |grid_snapshot| {
            grid_snapshot.contains(QUESTION)
                && grid_snapshot.contains(REMOTE)
                && grid_snapshot.contains(REMOTE_PANE_TEXT)
        },
    );

    select_the_other_machines_item(&zellij);
    zellij.send_stdin(&keys::ALT_ENTER);
    zellij.wait_until("typing into the remote pane", |grid_snapshot| {
        grid_snapshot.contains(zellij_integration_tests::inbox::TYPING_INTO)
    });
    zellij.send_stdin(b"yes");
    remote_terminal.wait_for_stdin("the typed text reaches the remote pane", |stdin| {
        stdin.windows(3).any(|window| window == b"yes")
    });
    see_this_machine_connected_on_the_other_one(&machine);
    zellij.send_stdin(&keys::INBOX_KEY);
    zellij.wait_until("typing stops", |grid_snapshot| {
        grid_snapshot.contains(zellij_integration_tests::inbox::GO_KEY)
    });

    zellij.send_stdin(&keys::ENTER);
    follow_into_the_remote_session(&mut zellij);
    zellij.quit();
    machine.quit();
}

const REMOTE_POLLING_QUIET: Duration = Duration::from_secs(30);

fn select_the_other_machines_item(zellij: &TestSession) {
    let remote_item = format!("● {}:", MACHINE);
    let local_item = format!("● {} ", REMOTE);
    let shown = zellij.snapshot();
    if !row_is_selected(&shown, &remote_item) {
        let line_of = |needle: &str| shown.position_of(needle).map(|(_, line)| line);
        let below = line_of(&remote_item) > line_of(&local_item);
        zellij.send_stdin(if below { &keys::DOWN } else { &keys::UP });
    }
    zellij.wait_until("the other machine's item is selected", |grid_snapshot| {
        row_is_selected(grid_snapshot, &remote_item)
    });
}

fn row_is_selected(grid_snapshot: &zellij_integration_tests::GridSnapshot, needle: &str) -> bool {
    grid_snapshot
        .position_of(needle)
        .map(|(column, line)| {
            !matches!(
                grid_snapshot.cell_style(column + 3, line).background,
                None | Some(zellij_integration_tests::AnsiCode::Reset)
            )
        })
        .unwrap_or(false)
}

fn see_this_machine_connected_on_the_other_one(machine: &TestSession) {
    machine.send_stdin(&keys::INBOX_KEY);
    machine.wait_until("the session manager opens", |grid_snapshot| {
        grid_snapshot.contains("Sessions (")
    });
    machine.send_stdin(&keys::ctrl('e'));
    machine.wait_until("the remote machines dialog opens", |grid_snapshot| {
        grid_snapshot.contains("Connected machines (")
    });
    machine.send_stdin(&keys::DOWN);
    machine.send_stdin(&keys::DOWN);
    machine.wait_until(
        "the live view from this machine is one of its connections",
        |grid_snapshot| {
            grid_snapshot.contains(HOME)
                && grid_snapshot.contains(" connection")
                && !grid_snapshot.contains("not connected")
        },
    );
    machine.send_stdin(&keys::ESC_KEY);
    machine.wait_until("the dialog closes", |grid_snapshot| {
        !grid_snapshot.contains("Connected machines (")
    });
    machine.send_stdin(&keys::INBOX_KEY);
    machine.wait_until("the session manager closes", |grid_snapshot| {
        !grid_snapshot.contains("Sessions (")
    });
}

fn base64_of(text: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(text)
}
