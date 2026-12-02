//! How a plugin's load ends, and what a reload waits for, on the bridge
//! itself: the orders these depend on are hard to hold in a fixture.

use super::*;
use crate::plugins::plugin_tests::e2e_plugin_path;
use std::path::Path;
use std::time::{Duration, Instant};
use tempfile::tempdir;
use zellij_utils::channels::{self, Receiver, SenderWithContext};
use zellij_utils::errors::ErrorContext;

fn bridge(plugin_dir: &Path) -> (WasmBridge, Receiver<(PluginInstruction, ErrorContext)>) {
    let (to_plugin, plugin_receiver) = channels::unbounded();
    let senders = ThreadSenders {
        to_plugin: Some(SenderWithContext::new(to_plugin)),
        should_silently_fail: true,
        ..Default::default()
    };
    let mut config = wasmi::Config::default();
    config.set_max_stack_height(1024 * 1024);
    config.set_max_recursion_depth(1000);
    let bridge = WasmBridge::new(
        senders,
        wasmi::Engine::new(&config),
        plugin_dir.to_path_buf(),
        "/bin/sh".into(),
        plugin_dir.to_path_buf(),
        Default::default(),
        None,
        None,
        vec![],
        vec![],
        Default::default(),
        Default::default(),
    );
    (bridge, plugin_receiver)
}

fn shutdown_sender() -> Sender<()> {
    tokio::sync::mpsc::channel(1).0
}

/// The same file, in a configuration of its own.
fn profile(name: &str) -> RunPlugin {
    let mut run_plugin = RunPlugin::from_url("file:/tmp/profiled-plugin.wasm").unwrap();
    run_plugin.configuration =
        PluginUserConfiguration::new(BTreeMap::from([("profile".to_owned(), name.to_owned())]));
    run_plugin
}

#[test]
fn a_load_that_fails_while_its_plugin_waits_on_a_permission_answer_ends_with_the_answer() {
    // As before the failure was reported: what waited for the plugin, and a
    // retry, are the answer's to let go, for the instances that wait on it.
    let plugin_dir = tempdir().unwrap();
    let (mut bridge, _plugin_receiver) = bridge(plugin_dir.path());
    let run_plugin = profile("held");
    let plugin_id = 7;
    bridge
        .loading_plugins
        .insert((plugin_id, run_plugin.clone()));
    bridge.cache_plugin_events(plugin_id);
    bridge
        .cached_events_for_pending_plugins
        .get_mut(&plugin_id)
        .unwrap()
        .push(EventOrPipeMessage::Event(Event::InputReceived, None));
    bridge.pending_plugin_reloads.insert(run_plugin.clone());
    // The failure's report, then the end every load gets.
    bridge.load_failed(plugin_id);
    bridge
        .apply_cached_events(vec![plugin_id], false, shutdown_sender())
        .unwrap();
    assert_eq!(
        bridge
            .cached_events_for_pending_plugins
            .get(&plugin_id)
            .map(Vec::len),
        Some(1),
        "kept for the answer"
    );
    assert!(bridge.run_plugin_of_loading_plugin_id(plugin_id).is_some());
    assert!(
        bridge.pending_plugin_reloads.contains(&run_plugin),
        "no retry before the answer"
    );
    // The answer ends the load.
    bridge
        .apply_cached_events(vec![plugin_id], true, shutdown_sender())
        .unwrap();
    assert!(!bridge
        .cached_events_for_pending_plugins
        .contains_key(&plugin_id));
    assert!(bridge.run_plugin_of_loading_plugin_id(plugin_id).is_none());
}

#[test]
#[ignore]
fn a_reload_with_no_client_to_load_for_leaves_the_plugin_as_it_was() {
    let plugin_dir = tempdir().unwrap();
    let (mut bridge, plugin_receiver) = bridge(plugin_dir.path());
    let run = RunPlugin::from_url(&format!(
        "file:{}",
        e2e_plugin_path("fixture-plugin-for-tests").display()
    ))
    .unwrap();
    // Loaded for a client that has since left: no client is connected.
    let (plugin_id, _) = bridge
        .load_plugin_with_kind(
            &Some(run),
            None,
            Size { rows: 5, cols: 80 },
            None,
            false,
            Some(1),
            true,
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match plugin_receiver.recv_deadline(deadline).unwrap().0 {
            PluginInstruction::ApplyCachedEvents { plugin_ids, .. }
                if plugin_ids.contains(&plugin_id) =>
            {
                break
            },
            _ => {},
        }
    }
    bridge
        .apply_cached_events(vec![plugin_id], true, shutdown_sender())
        .unwrap();
    assert!(bridge.run_plugin_of_plugin_id(plugin_id).is_some());
    assert!(bridge.get_first_client_id().is_none());
    bridge.reload_plugin_with_id(plugin_id).unwrap();
    assert!(
        bridge.run_plugin_of_loading_plugin_id(plugin_id).is_none(),
        "a reload that never starts leaves the plugin loading for good"
    );
    assert!(!bridge
        .cached_events_for_pending_plugins
        .contains_key(&plugin_id));
}

#[test]
fn a_closed_pane_takes_the_reload_queued_for_its_configuration() {
    let plugin_dir = tempdir().unwrap();
    let (mut bridge, _plugin_receiver) = bridge(plugin_dir.path());
    let (a, b) = (profile("a"), profile("b"));
    bridge.loading_plugins.insert((1, a.clone()));
    bridge.loading_plugins.insert((2, b.clone()));
    bridge.pending_plugin_reloads.insert(a.clone());
    bridge.unload_plugin(1).unwrap();
    assert!(
        !bridge.pending_plugin_reloads.contains(&a),
        "another configuration still loading is no reason to keep it"
    );
}

#[test]
fn a_reload_waits_only_for_a_load_of_its_own_configuration() {
    let plugin_dir = tempdir().unwrap();
    let (mut bridge, _plugin_receiver) = bridge(plugin_dir.path());
    let (a, b) = (profile("a"), profile("b"));
    bridge.loading_plugins.insert((2, b.clone()));
    let _ = bridge.reload_plugin(&a);
    assert!(
        !bridge.pending_plugin_reloads.contains(&a),
        "queued behind another configuration's load"
    );
    let _ = bridge.reload_plugin(&b);
    assert!(bridge.pending_plugin_reloads.contains(&b));
}
