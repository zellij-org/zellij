#![cfg(unix)]

use std::thread::sleep;
use std::time::Duration;

use zellij_integration_tests::{
    claim_first_terminal_and_wait_for_prompt, keys, start_zellij, HostTerminal, TestClient,
    TestRunner, TestSession, TERMINAL_SIZE,
};

const IDLE_BEYOND_SHORT_FLUSH: Duration = Duration::from_millis(150);
const EXIT_QUERY: &[u8] = b"\x1b[?1004l\x1b[c";
const EXIT_ALTERNATE_SCREEN: &[u8] = b"\x1b[?1049l";
const PRIMARY_DA_REPLY: &[u8] = b"\x1b[?62;22c";
const FOREGROUND_COLOR_QUERY: &[u8] = b"\x1b]10;?\x1b\\";
const FOREGROUND_QUERY_WITH_BARRIER: &[u8] = b"\x1b]10;?\x1b\\\x1b[c";
// Deliberately not stable under Zellij's 16-bit -> 8-bit cache conversion, so
// an empty forward followed by cache synthesis cannot make this test pass
const FORWARDED_FOREGROUND_REPLY: &[u8] = b"\x1b]10;rgb:3456/4567/5678\x1b\\";

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn start_zellij_with_a_silent_host() -> TestSession {
    TestRunner::new(TERMINAL_SIZE)
        .with_host_terminal(HostTerminal::Manual)
        .start()
}

fn lock_interface(zellij: &TestSession) {
    zellij.send_stdin(&keys::ctrl('g'));
    zellij.wait_until("interface locked", |grid_snapshot| {
        grid_snapshot.contains("LOCK") && !grid_snapshot.contains("PANE")
    });
}

fn unlock_interface(zellij: &TestSession) {
    zellij.send_stdin(&keys::ctrl('g'));
    zellij.wait_until("interface unlocked", |grid_snapshot| {
        grid_snapshot.contains("PANE")
    });
}

fn lock_attached_interface(client: &TestClient) {
    client.send_stdin(&keys::ctrl('g'));
    client.wait_until("reattached interface locked", |grid_snapshot| {
        grid_snapshot.contains("LOCK") && !grid_snapshot.contains("PANE")
    });
}

fn unlock_attached_interface(client: &TestClient) {
    client.send_stdin(&keys::ctrl('g'));
    client.wait_until("reattached interface unlocked", |grid_snapshot| {
        grid_snapshot.contains("PANE")
    });
}

#[test]
fn fragmented_attach_reply_burst_does_not_leak_into_focused_pane() {
    let mut zellij = start_zellij();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    lock_interface(&zellij);

    zellij.send_stdin(b"\x1b]4;1;rgb:abcd");
    sleep(IDLE_BEYOND_SHORT_FLUSH);
    zellij.send_stdin(b"/ef01/2345\x1b\\");

    zellij.send_stdin(b"Z");
    let stdin = terminal.wait_for_stdin("sentinel keystroke reached the pane", |stdin_bytes| {
        stdin_bytes.contains(&b'Z')
    });

    assert!(
        !stdin.windows(4).any(|window| window == b"rgb:"),
        "host reply bytes leaked into the pane: {:?}",
        stdin
    );
    assert!(
        !stdin.contains(&b'/'),
        "host reply payload leaked into the pane: {:?}",
        stdin
    );
    assert!(
        !stdin.contains(&b';'),
        "host reply payload leaked into the pane: {:?}",
        stdin
    );

    unlock_interface(&zellij);
    zellij.quit();
}

#[test]
fn pixel_reply_split_after_the_introducer_does_not_leak_into_focused_pane() {
    let mut zellij = start_zellij_with_a_silent_host();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    terminal.disable_echo();

    // Startup batches can expire while plugins load, so open a fresh own batch
    let stdout_baseline = zellij.raw_bytes().len();
    let pixel_query_with_barrier = b"\x1b[14t\x1b[16t\x1b[c";
    zellij.resize(TERMINAL_SIZE);
    zellij.wait_until_raw_output("fresh pixel query reached the host terminal", |bytes| {
        bytes.get(stdout_baseline..).is_some_and(|new_bytes| {
            new_bytes
                .windows(pixel_query_with_barrier.len())
                .any(|window| window == pixel_query_with_barrier)
        })
    });

    zellij.send_stdin(b"\x1b[4;600;800t\x1b[");
    sleep(IDLE_BEYOND_SHORT_FLUSH);
    zellij.send_stdin(b"6;25;12t");

    zellij.send_stdin(b"Z");
    let stdin = terminal.wait_for_stdin("sentinel keystroke reached the pane", |stdin_bytes| {
        stdin_bytes.contains(&b'Z')
    });

    assert_eq!(
        stdin,
        b"Z",
        "host reply bytes leaked into the pane: {:?}",
        String::from_utf8_lossy(&stdin)
    );

    zellij.quit();
}

#[test]
fn startup_replies_arriving_while_a_pane_query_is_forwarded_are_not_handed_to_the_pane() {
    let mut zellij = start_zellij_with_a_silent_host();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    terminal.disable_echo();

    terminal.output(b"\x1b]11;?\x1b\\");
    zellij.wait_until_raw_output("the pane query reached the host terminal", |bytes| {
        bytes
            .windows(11)
            .any(|window| window == b"\x1b]11;?\x1b\\\x1b[c")
    });

    zellij.send_stdin(
        b"\x1b[4;600;800t\x1b[6;25;12t\x1b]11;rgb:1111/1313/1313\x1b\\\x1b]10;rgb:ffff/ffff/ffff\x1b\\\x1b[?2026;2$y\x1b[?62;22c",
    );
    zellij.send_stdin(b"\x1b]11;rgb:1111/1313/1313\x1b\\\x1b[?62;22c");

    terminal.wait_for_stdin("the forwarded reply reached the pane", |stdin_bytes| {
        stdin_bytes.windows(4).any(|window| window == b"11;r")
    });
    sleep(IDLE_BEYOND_SHORT_FLUSH);
    let stdin = terminal.stdin_bytes();

    assert!(
        !stdin.windows(3).any(|window| window == b"25;"),
        "a startup pixel reply was handed to the pane: {:?}",
        String::from_utf8_lossy(&stdin)
    );
    assert!(
        !stdin.windows(4).any(|window| window == b"2026"),
        "a startup DECRPM reply was handed to the pane: {:?}",
        String::from_utf8_lossy(&stdin)
    );

    zellij.quit();
}

#[test]
fn theme_query_from_pane_is_answered_when_host_mode_is_unknown() {
    let mut zellij = start_zellij();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);

    terminal.output(b"\x1b[?996n");

    terminal.wait_for_stdin("theme mode reply reached the pane", |stdin_bytes| {
        stdin_bytes
            .windows(9)
            .any(|window| window == b"\x1b[?997;1n")
    });

    zellij.quit();
}

#[test]
fn attach_startup_replies_are_not_forwarded_into_pane_query() {
    let mut zellij = start_zellij();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    terminal.disable_echo();

    zellij.detach_main_client();
    let reattached = zellij.attach_client_with_host_terminal(TERMINAL_SIZE, HostTerminal::Manual);
    reattached.wait_until("reattached client loaded", |grid_snapshot| {
        grid_snapshot.status_bar_appears() && grid_snapshot.contains("$ ")
    });
    lock_attached_interface(&reattached);

    let baseline_len = terminal.stdin_bytes().len();
    let stdout_baseline = reattached.raw_bytes().len();
    // The focused pane asks for the host foreground colour. Waiting for the
    // query immediately followed by Zellij's Primary-DA barrier proves the
    // client's forwarding window is open; the startup OSC 10 query is followed
    // by DECRPM instead and cannot satisfy this predicate
    terminal.output(FOREGROUND_COLOR_QUERY);
    reattached.wait_until_raw_output("pane host-query forward opened", |bytes| {
        bytes.get(stdout_baseline..).is_some_and(|new_bytes| {
            new_bytes
                .windows(FOREGROUND_QUERY_WITH_BARRIER.len())
                .any(|window| window == FOREGROUND_QUERY_WITH_BARRIER)
        })
    });

    // Close the startup batch with its own barrier, then inject unrelated
    // reports while the pane batch is collecting replies to verify both batch
    // ownership and query matching before the pane's answer and barrier
    reattached.send_stdin(
        b"\x1b[4;1160;2220t\
          \x1b[6;20;10t\
          \x1b]11;rgb:1111/1111/1111\x1b\\\
          \x1b]10;rgb:2222/2222/2222\x1b\\\
          \x1b[?2026;2$y\
          \x1b[?2027;2$y\
          \x1b[?65;1c\
          \x1b[4;1160;2220t\
          \x1b[6;20;10t\
          \x1b]11;rgb:1111/1111/1111\x1b\\\
          \x1b]10;rgb:2222/2222/2222\x1b\\\
          \x1b[?2026;2$y\
          \x1b[?2027;1$y\
          \x1b]10;rgb:3456/4567/5678\x1b\\\
          \x1b[?65;1c",
    );

    let stdin = terminal.wait_for_stdin("filtered host reply reached pane", |stdin_bytes| {
        stdin_bytes.len() > baseline_len
    });
    assert_eq!(
        stdin.get(baseline_len..),
        Some(FORWARDED_FOREGROUND_REPLY),
        "attach startup replies contaminated the pane's host-query response"
    );

    reattached.send_stdin(b"x");
    let mut expected = FORWARDED_FOREGROUND_REPLY.to_vec();
    expected.push(b'x');
    let stdin = terminal.wait_for_stdin(
        "ordinary input remained usable after filtered replies",
        |stdin_bytes| stdin_bytes.get(baseline_len..) == Some(expected.as_slice()),
    );
    assert_eq!(
        stdin.get(baseline_len..),
        Some(expected.as_slice()),
        "ordinary input was lost or altered after attach reply filtering"
    );

    unlock_attached_interface(&reattached);
    reattached.quit();
    zellij.quit();
}

#[test]
fn fragmented_function_key_arrives_intact() {
    let mut zellij = start_zellij();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    lock_interface(&zellij);

    zellij.send_stdin(b"\x1b[1;5");
    sleep(IDLE_BEYOND_SHORT_FLUSH);
    zellij.send_stdin(b"C");

    terminal.wait_for_stdin("ctrl-right reached the pane intact", |stdin_bytes| {
        stdin_bytes.windows(6).any(|window| window == b"\x1b[1;5C")
    });

    unlock_interface(&zellij);
    zellij.quit();
}

#[test]
fn normal_typing_is_not_delayed_or_duplicated() {
    let mut zellij = start_zellij();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    lock_interface(&zellij);

    zellij.send_stdin(b"hello");
    let stdin = terminal.wait_for_stdin("typed keys reached the pane", |stdin_bytes| {
        stdin_bytes.windows(5).any(|window| window == b"hello")
    });

    let occurrences = stdin
        .windows(5)
        .filter(|window| *window == b"hello")
        .count();
    assert_eq!(
        occurrences, 1,
        "typed keys must reach the pane exactly once: {:?}",
        stdin
    );

    unlock_interface(&zellij);
    zellij.quit();
}

#[test]
fn a_detaching_client_waits_for_the_host_to_stop_reporting_and_drops_input_meanwhile() {
    let mut zellij = start_zellij_with_a_silent_host();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    terminal.disable_echo();
    zellij.send_stdin(PRIMARY_DA_REPLY);

    zellij.send_stdin(&keys::ctrl('o'));
    zellij.send_stdin(&keys::key('d'));
    zellij.wait_until_raw_output(
        "the client turned host reporting off and asked the host to confirm",
        |bytes| contains_bytes(bytes, EXIT_QUERY),
    );

    zellij.send_stdin(b"leak\x1b[<35;10;5M\x1b[I");
    sleep(IDLE_BEYOND_SHORT_FLUSH);
    assert!(
        !contains_bytes(&zellij.raw_bytes(), EXIT_ALTERNATE_SCREEN),
        "the client restored the terminal before the host confirmed it stopped reporting"
    );

    zellij.send_stdin(PRIMARY_DA_REPLY);
    zellij.wait_until_raw_output("the client left the alternate screen", |bytes| {
        contains_bytes(bytes, EXIT_ALTERNATE_SCREEN)
    });
    zellij.wait_for_main_client_to_exit();

    let stdin = terminal.stdin_bytes();
    assert!(
        !contains_bytes(&stdin, b"leak"),
        "input that arrived while the client was exiting reached the pane: {:?}",
        String::from_utf8_lossy(&stdin)
    );
    zellij.kill_session();
}

#[test]
fn the_nested_session_announcement_is_not_written_to_a_host_that_is_not_zellij() {
    let mut zellij = start_zellij_with_a_silent_host();
    claim_first_terminal_and_wait_for_prompt(&zellij);
    zellij.send_stdin(b"\x1bP>|iTerm2 3.5.0\x1b\\");
    zellij.send_stdin(PRIMARY_DA_REPLY);
    sleep(IDLE_BEYOND_SHORT_FLUSH);
    let raw_output = zellij.raw_bytes();
    assert!(
        !contains_bytes(
            &raw_output,
            zellij_utils::nested_session::NESTED_FRAME_HEADER
        ),
        "a nested-session announcement was written to a host that is not zellij"
    );
    assert!(
        contains_bytes(&raw_output, b"\x1b[>q"),
        "the host terminal was not asked for its name"
    );
    zellij.quit();
}

#[test]
fn with_the_host_check_off_the_announcement_is_sent_at_startup() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_host_terminal(HostTerminal::Manual)
        .with_config("nested_session_host_check false")
        .start();
    claim_first_terminal_and_wait_for_prompt(&zellij);
    zellij.wait_until_raw_output("the nested-session announcement was sent", |bytes| {
        contains_bytes(bytes, zellij_utils::nested_session::NESTED_FRAME_HEADER)
    });
    zellij.send_stdin(PRIMARY_DA_REPLY);
    sleep(IDLE_BEYOND_SHORT_FLUSH);
    assert!(
        !contains_bytes(&zellij.raw_bytes(), b"\x1b[>q"),
        "the host terminal was asked for its name although the host check is off"
    );
    zellij.quit();
}

#[test]
fn alt_p_followed_by_greater_than_reaches_the_pane_without_a_stall() {
    let mut zellij = start_zellij();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    lock_interface(&zellij);
    terminal.disable_echo();

    let sent_at = std::time::Instant::now();
    zellij.send_stdin(b"\x1bP>");
    terminal.wait_for_stdin("alt p and greater-than reached the pane", |stdin_bytes| {
        contains_bytes(stdin_bytes, b"\x1bP>")
    });
    let elapsed = sent_at.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "alt p followed by greater-than was held back for {:?}",
        elapsed
    );

    unlock_interface(&zellij);
    zellij.quit();
}
