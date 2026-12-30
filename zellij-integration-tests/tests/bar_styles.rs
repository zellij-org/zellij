#![cfg(unix)]

use insta::assert_snapshot;
use std::time::Duration;
use zellij_integration_tests::{
    claim_first_terminal_and_wait_for_prompt, keys, AnsiCode, GridSnapshot, LayoutInfo, Size,
    TestRunner, TestSession, PROMPT,
};

const BAR_TERMINAL_SIZE: Size = Size {
    cols: 160,
    rows: 12,
};

const QUIET: Duration = Duration::from_millis(400);

const COMPACT_LAYOUT_WITH_TOOLTIP_KEY: &str = r#"
layout {
    pane
    pane size=1 borderless=true {
        plugin location="compact-bar" {
            tooltip "F1"
        }
    }
}
"#;

const CLASSIC_STATUS_BAR_LAYOUT: &str = r#"
layout {
    pane size=1 borderless=true {
        plugin location="tab-bar"
    }
    pane
    pane size=2 borderless=true {
        plugin location="status-bar" {
            classic true
        }
    }
}
"#;

fn start(config: &str) -> TestSession {
    TestRunner::new(BAR_TERMINAL_SIZE)
        .with_session_name("bars")
        .with_config(config)
        .start()
}

fn start_with_layout(config: &str, layout: &str) -> TestSession {
    TestRunner::new(BAR_TERMINAL_SIZE)
        .with_session_name("bars")
        .with_config(config)
        .with_layout(LayoutInfo::Stringified(layout.to_owned()))
        .start()
}

fn settled(
    zellij: &TestSession,
    what: &str,
    predicate: impl Fn(&GridSnapshot) -> bool,
) -> GridSnapshot {
    zellij.wait_until_quiet_for_up_to(what, QUIET, predicate)
}

fn first_and_last_rows(grid_snapshot: &GridSnapshot) -> String {
    let last = grid_snapshot.styled_cells.len().saturating_sub(1);
    grid_snapshot.styled_rows(&[0, last])
}

#[test]
fn default_bars_in_normal_mode() {
    let mut zellij = start("");
    claim_first_terminal_and_wait_for_prompt(&zellij);
    let grid_snapshot = settled(&zellij, "bars drawn", |grid_snapshot| {
        grid_snapshot.tab_bar_appears() && grid_snapshot.status_bar_appears()
    });
    assert_snapshot!(first_and_last_rows(&grid_snapshot));
    zellij.quit();
}

#[test]
fn default_bars_in_pane_mode() {
    let mut zellij = start("");
    claim_first_terminal_and_wait_for_prompt(&zellij);
    zellij.send_stdin(&keys::ctrl('p'));
    let grid_snapshot = settled(&zellij, "pane mode shown", |grid_snapshot| {
        grid_snapshot.contains("PANE") && grid_snapshot.contains("Fullscreen")
    });
    assert_snapshot!(first_and_last_rows(&grid_snapshot));
    zellij.quit();
}

#[test]
fn default_bars_in_locked_mode() {
    let mut zellij = start("");
    claim_first_terminal_and_wait_for_prompt(&zellij);
    zellij.send_stdin(&keys::ctrl('g'));
    let grid_snapshot = settled(&zellij, "locked mode shown", |grid_snapshot| {
        grid_snapshot
            .position_of("LOCK")
            .map(|(x, y)| {
                grid_snapshot.cell_style(x, y).background == Some(AnsiCode::RgbCode((150, 220, 90)))
            })
            .unwrap_or(false)
    });
    assert_snapshot!(first_and_last_rows(&grid_snapshot));
    zellij.send_stdin(&keys::ctrl('g'));
    zellij.wait_until("interface unlocked", |grid_snapshot| {
        grid_snapshot.contains("PANE")
    });
    zellij.quit();
}

#[test]
fn default_bars_with_simplified_ui() {
    let mut zellij = start("simplified_ui true");
    claim_first_terminal_and_wait_for_prompt(&zellij);
    let grid_snapshot = settled(&zellij, "bars drawn", |grid_snapshot| {
        grid_snapshot.tab_bar_appears() && grid_snapshot.status_bar_appears()
    });
    assert_snapshot!(first_and_last_rows(&grid_snapshot));
    zellij.quit();
}

#[test]
fn tab_bar_with_three_tabs() {
    let mut zellij = start("");
    let first_terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    first_terminal.output(b"ONE");
    for (tab, marker) in [("Tab #2", "TWO"), ("Tab #3", "THREE")] {
        zellij.send_stdin(&keys::ctrl('t'));
        zellij.send_stdin(&keys::key('n'));
        let terminal = zellij.expect_pty_spawn();
        terminal.output(PROMPT);
        terminal.output(marker.as_bytes());
        let tab = tab.to_owned();
        zellij.wait_until("new tab opened", move |grid_snapshot| {
            grid_snapshot.contains(&tab) && grid_snapshot.status_bar_appears()
        });
    }
    zellij.send_stdin(&keys::ctrl('t'));
    zellij.send_stdin(&keys::key('h'));
    zellij.send_stdin(&keys::key('\r'));
    let grid_snapshot = settled(&zellij, "second tab focused", |grid_snapshot| {
        grid_snapshot.contains("TWO") && grid_snapshot.status_bar_appears()
    });
    assert_snapshot!(first_and_last_rows(&grid_snapshot));
    zellij.quit();
}

#[test]
fn compact_bar_with_a_tooltip_key() {
    let mut zellij = start_with_layout("", COMPACT_LAYOUT_WITH_TOOLTIP_KEY);
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    let grid_snapshot = settled(&zellij, "compact bar drawn", |grid_snapshot| {
        grid_snapshot.contains("Tooltip") && grid_snapshot.contains("NORMAL")
    });
    let last = grid_snapshot.styled_cells.len().saturating_sub(1);
    assert_snapshot!(grid_snapshot.styled_rows(&[last]));
    zellij.quit();
}

#[test]
fn compact_bar_in_pane_mode() {
    let mut zellij = start_with_layout("", COMPACT_LAYOUT_WITH_TOOLTIP_KEY);
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    settled(&zellij, "compact bar drawn", |grid_snapshot| {
        grid_snapshot.contains("NORMAL")
    });
    zellij.send_stdin(&keys::ctrl('p'));
    let grid_snapshot = settled(&zellij, "pane mode shown", |grid_snapshot| {
        grid_snapshot.contains(" PANE ")
    });
    let last = grid_snapshot.styled_cells.len().saturating_sub(1);
    assert_snapshot!(grid_snapshot.styled_rows(&[last]));
    zellij.quit();
}

#[test]
fn classic_status_bar_in_normal_and_pane_mode() {
    let mut zellij = start_with_layout("", CLASSIC_STATUS_BAR_LAYOUT);
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    let normal = settled(&zellij, "classic bar drawn", |grid_snapshot| {
        grid_snapshot.tab_bar_appears() && grid_snapshot.contains("LOCK")
    });
    zellij.send_stdin(&keys::ctrl('p'));
    let pane = settled(&zellij, "pane mode shown", |grid_snapshot| {
        grid_snapshot.contains("Fullscreen")
    });
    let rows = |grid_snapshot: &GridSnapshot| {
        let last = grid_snapshot.styled_cells.len().saturating_sub(1);
        grid_snapshot.styled_rows(&[last - 1, last])
    };
    assert_snapshot!(format!(
        "== normal\n{}\n== pane\n{}",
        rows(&normal),
        rows(&pane)
    ));
    zellij.quit();
}

#[test]
fn bars_with_a_hidden_session_name() {
    let mut zellij = start("ui { pane_frames { hide_session_name true; }; }");
    claim_first_terminal_and_wait_for_prompt(&zellij);
    let grid_snapshot = settled(&zellij, "bars drawn", |grid_snapshot| {
        grid_snapshot.tab_bar_appears() && grid_snapshot.status_bar_appears()
    });
    assert_snapshot!(first_and_last_rows(&grid_snapshot));
    zellij.quit();
}

#[test]
fn tab_bar_while_hovering_the_new_tab_button() {
    let mut zellij = start("mouse_mode true");
    claim_first_terminal_and_wait_for_prompt(&zellij);
    let grid_snapshot = settled(&zellij, "bars drawn", |grid_snapshot| {
        grid_snapshot.tab_bar_appears() && grid_snapshot.status_bar_appears()
    });
    let first_row = grid_snapshot.lines()[0].clone();
    let tab_end = first_row.find("Tab #1").unwrap() + "Tab #1".len();
    let plus_offset = first_row[tab_end..].find('+').unwrap();
    let plus_column = first_row[..tab_end + plus_offset].chars().count();
    let resting = grid_snapshot.cell_style(plus_column, 0);
    zellij.send_stdin(format!("\u{1b}[<35;{};1M", plus_column + 1).as_bytes());
    let hovered = settled(&zellij, "hover drawn", move |grid_snapshot| {
        grid_snapshot.cell_style(plus_column, 0) != resting
    });
    assert_snapshot!(hovered.styled_rows(&[0]));
    zellij.quit();
}
