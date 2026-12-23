// `session_name` + `attach_to_session true` in the config must resurrect a dead session the way
// `zellij attach -c <name>` does, instead of starting a new, empty one in its place.
//
// The cache folder is a lazily computed static derived from the environment, so this lives in
// its own test binary and points the cache at a temporary folder before anything reads it.
#![cfg(target_os = "linux")]

use zellij_client::session_resolution::resolve_configured_session;
use zellij_client::ClientInfo;
use zellij_utils::consts::session_layout_cache_file_name;
use zellij_utils::input::options::Options;

#[test]
fn a_configured_session_that_is_dead_is_resurrected() {
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", home.path());
    std::env::set_var("XDG_CACHE_HOME", home.path().join("cache"));
    std::env::set_var("ZELLIJ_SOCKET_DIR", home.path().join("sockets"));

    let name = "configured-session-resurrection-test";
    let layout_file = session_layout_cache_file_name(name);
    assert!(
        layout_file.starts_with(home.path()),
        "the session cache must be in the temporary folder, not {}",
        layout_file.display()
    );
    std::fs::create_dir_all(layout_file.parent().unwrap()).unwrap();
    std::fs::write(
        &layout_file,
        "layout {\n    tab {\n        pane\n    }\n}\n",
    )
    .unwrap();

    let client = resolve_configured_session(name, Options::default(), None)
        .unwrap_or_else(|failure| panic!("{}", failure.message));

    assert!(
        matches!(client, ClientInfo::Resurrect(ref session, ..) if session == name),
        "expected the dead session to be resurrected, got {:?}",
        client
    );
}
