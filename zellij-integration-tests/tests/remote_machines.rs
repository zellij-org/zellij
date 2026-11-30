#![cfg(unix)]

use zellij_integration_tests::inbox::{open_inbox, ATTENTION_CONFIG};
use zellij_integration_tests::{col, keys, Size, TestRunner, TestSession};

const TALL: Size = Size {
    cols: 140,
    rows: 44,
};
const TAB_LINE_ENTRY: &str = "+ Connect another machine  Ctrl e";
const DIALOG_TITLE: &str = "Remote machines";
const ADD_SERVER: &str = "+ Add a server…";
const FORM_TITLE: &str = "Add a remote server";

fn session() -> TestSession {
    let zellij = TestRunner::new(TALL).with_config(ATTENTION_CONFIG).start();
    let terminal = zellij.expect_pty_spawn();
    terminal.disable_echo();
    terminal.output(b"$ ");
    zellij.wait_until("the session is drawn", |grid_snapshot| {
        grid_snapshot.cursor_is_at(col(2).row(1))
    });
    zellij
}

fn open_dialog(zellij: &TestSession) {
    open_inbox(zellij);
    zellij.wait_until("the tab line offers remote machines", |grid_snapshot| {
        grid_snapshot.contains(TAB_LINE_ENTRY)
    });
    zellij.send_stdin(&keys::ctrl('e'));
    zellij.wait_until("the remote machines dialog opens", |grid_snapshot| {
        grid_snapshot.contains(DIALOG_TITLE)
            && grid_snapshot.contains("Remote servers (0)")
            && grid_snapshot.contains("Share this machine")
            && grid_snapshot.contains(ADD_SERVER)
            && grid_snapshot.contains("<→> - open")
    });
    zellij.send_stdin(&keys::RIGHT);
    zellij.wait_until(
        "right moves from the pages into the page",
        |grid_snapshot| grid_snapshot.contains("<Enter> - add"),
    );
}

#[test]
fn the_tab_line_entry_and_ctrl_e_open_the_remote_machines_dialog() {
    let zellij = session();
    open_dialog(&zellij);
    zellij.send_stdin(&keys::TAB);
    zellij.wait_until("tab shows the share page", |grid_snapshot| {
        grid_snapshot.contains("+ New login token") && grid_snapshot.contains("Web server")
    });
    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("escape closes the dialog", |grid_snapshot| {
        !grid_snapshot.contains("+ New login token") && grid_snapshot.contains(TAB_LINE_ENTRY)
    });
}

#[test]
fn escape_clears_the_typed_address_before_it_cancels_the_form() {
    let zellij = session();
    open_dialog(&zellij);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("enter opens the add form", |grid_snapshot| {
        grid_snapshot.contains(FORM_TITLE) && grid_snapshot.contains("Test connection")
    });
    zellij.send_stdin(b"myhost");
    zellij.wait_until("the address is typed", |grid_snapshot| {
        grid_snapshot.contains("myhost") && grid_snapshot.contains("<Esc> - clear")
    });
    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("escape clears the address", |grid_snapshot| {
        grid_snapshot.contains(FORM_TITLE)
            && !grid_snapshot.contains("myhost")
            && grid_snapshot.contains("<Esc> - cancel")
    });
    zellij.send_stdin(&keys::ESC);
    zellij.wait_until(
        "escape on the empty field cancels the form",
        |grid_snapshot| !grid_snapshot.contains(FORM_TITLE) && grid_snapshot.contains(ADD_SERVER),
    );
}

#[test]
fn a_new_login_token_is_named_first_and_then_shown_once_with_copy_buttons() {
    let zellij = session();
    open_dialog(&zellij);
    zellij.send_stdin(&keys::TAB);
    zellij.wait_until("tab shows the share page", |grid_snapshot| {
        grid_snapshot.contains("+ New login token")
    });
    zellij.send_stdin(&keys::DOWN);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("enter asks for the token name", |grid_snapshot| {
        grid_snapshot.contains("New login token")
            && grid_snapshot.contains("[ Create ]")
            && grid_snapshot.contains("<Enter> - create")
    });
    zellij.send_stdin(b"work-laptop");
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("the token is shown once", |grid_snapshot| {
        grid_snapshot.contains("Login token created")
            && grid_snapshot.contains("Shown only once")
            && grid_snapshot.contains("work-laptop")
            && grid_snapshot.contains("[ Copy token ]")
    });
    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("escape closes the token", |grid_snapshot| {
        !grid_snapshot.contains("Login token created")
            && grid_snapshot.contains("+ New login token")
    });
}
