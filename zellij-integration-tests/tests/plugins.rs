#![cfg(unix)]

use insta::assert_snapshot;
use zellij_integration_tests::{normalized, TestRunner, TERMINAL_SIZE};

fn load_background_plugin_config() -> String {
    background_plugin_config("fixture-plugin-for-tests")
}

fn background_plugin_config(plugin_name: &str) -> String {
    let plugin_path = plugin_path(plugin_name);
    format!(
        "plugins {{\n  permission-requester location=\"file:{}\"\n}}\nload_plugins {{\n  \"permission-requester\"\n}}\n",
        plugin_path
    )
}

#[test]
fn load_plugins_in_background_on_startup() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_config(&load_background_plugin_config())
        .start();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(b"$ ");

    let grid_snapshot =
        zellij.wait_until("background plugin requests permissions", |grid_snapshot| {
            grid_snapshot.contains("Allow? (y/n)")
                && grid_snapshot.tab_bar_appears()
                && grid_snapshot.status_bar_appears()
        });
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.send_stdin(b"y");
    zellij.wait_until(
        "permission prompt dismissed after granting",
        |grid_snapshot| !grid_snapshot.contains("Allow? (y/n)"),
    );
    zellij.quit();
}

fn plugin_path(plugin_name: &str) -> String {
    format!(
        "{}/../zellij-utils/assets/plugins/{}.wasm",
        env!("CARGO_MANIFEST_DIR"),
        plugin_name
    )
}

fn exports_start(plugin_name: &str) -> bool {
    let bytes = std::fs::read(plugin_path(plugin_name)).expect("plugin asset");
    for payload in wasmparser::Parser::new(0).parse_all(&bytes) {
        if let Ok(wasmparser::Payload::ExportSection(exports)) = payload {
            return exports
                .into_iter()
                .any(|export| export.map(|e| e.name == "_start").unwrap_or(false));
        }
    }
    false
}

#[test]
fn a_plugin_built_as_a_library_loads() {
    let plugin_name = "fixture_library_plugin_for_tests";
    assert!(
        !exports_start(plugin_name),
        "the library build of the fixture has a _start export, so this test no longer covers plugins without one"
    );
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_config(&background_plugin_config(plugin_name))
        .start();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(b"$ ");
    zellij.wait_until("the library plugin requests permissions", |grid_snapshot| {
        grid_snapshot.contains("Allow? (y/n)")
    });
    zellij.send_stdin(b"y");
    zellij.wait_until(
        "permission prompt dismissed after granting",
        |grid_snapshot| !grid_snapshot.contains("Allow? (y/n)"),
    );
    zellij.quit();
}
