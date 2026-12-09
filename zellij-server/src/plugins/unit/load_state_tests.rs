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
    (bridge_sending_to(plugin_dir, senders), plugin_receiver)
}

/// A bridge whose messages to the server, such as pipe releases, can be
/// read.
fn bridge_with_server(
    plugin_dir: &Path,
) -> (WasmBridge, Receiver<(ServerInstruction, ErrorContext)>) {
    let (to_server, server_receiver) = channels::unbounded();
    let senders = ThreadSenders {
        to_server: Some(SenderWithContext::new(to_server)),
        should_silently_fail: true,
        ..Default::default()
    };
    (bridge_sending_to(plugin_dir, senders), server_receiver)
}

fn released_pipes(server_receiver: &Receiver<(ServerInstruction, ErrorContext)>) -> Vec<String> {
    server_receiver
        .try_iter()
        .filter_map(|(instruction, _)| match instruction {
            ServerInstruction::UnblockCliPipeInput(pipe_id, _) => Some(pipe_id),
            _ => None,
        })
        .collect()
}

fn cli_pipe(pipe_id: &str) -> EventOrPipeMessage {
    EventOrPipeMessage::PipeMessage(
        PipeMessage::new(
            PipeSource::Cli(pipe_id.to_owned()),
            "message_name",
            &None,
            &None,
            true,
        ),
        None,
    )
}

fn bridge_sending_to(plugin_dir: &Path, senders: ThreadSenders) -> WasmBridge {
    let mut config = wasmi::Config::default();
    config.set_max_stack_height(1024 * 1024);
    config.set_max_recursion_depth(1000);
    WasmBridge::new(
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
    )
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

#[test]
fn a_cli_pipe_that_arrives_after_a_failure_is_reported_is_released_when_the_load_ends() {
    let plugin_dir = tempdir().unwrap();
    let (mut bridge, server_receiver) = bridge_with_server(plugin_dir.path());
    let plugin_id = 7;
    bridge
        .loading_plugins
        .insert((plugin_id, profile("failing")));
    bridge
        .cached_events_for_pending_plugins
        .insert(plugin_id, vec![]);
    bridge.load_failed(plugin_id);
    // Still loading until its load ends: a pipe sent now waits for it.
    bridge
        .cached_events_for_pending_plugins
        .get_mut(&plugin_id)
        .unwrap()
        .push(cli_pipe("late"));
    bridge
        .pending_pipes
        .mark_being_processed("late", &plugin_id, &1);
    bridge
        .apply_cached_events(vec![plugin_id], false, shutdown_sender())
        .unwrap();
    assert_eq!(released_pipes(&server_receiver), vec!["late".to_owned()]);
}

#[test]
fn a_cli_pipe_no_client_registered_is_released_when_nothing_can_answer_it() {
    // A session with no client attached: the pipe waits for the plugin, but
    // isn't registered for any client.
    let plugin_dir = tempdir().unwrap();
    let (mut bridge, server_receiver) = bridge_with_server(plugin_dir.path());
    let plugin_id = 8;
    bridge
        .loading_plugins
        .insert((plugin_id, profile("failing")));
    bridge
        .cached_events_for_pending_plugins
        .insert(plugin_id, vec![cli_pipe("first"), cli_pipe("second")]);
    bridge.load_failed(plugin_id);
    assert_eq!(
        released_pipes(&server_receiver),
        vec!["first".to_owned(), "second".to_owned()]
    );
}

#[test]
fn a_pane_that_closed_while_its_plugin_loaded_ends_the_load_though_it_waits_on_permission() {
    let plugin_dir = tempdir().unwrap();
    let (mut bridge, server_receiver) = bridge_with_server(plugin_dir.path());
    let plugin_id = 9;
    bridge
        .loading_plugins
        .insert((plugin_id, profile("closed")));
    bridge
        .cached_events_for_pending_plugins
        .insert(plugin_id, vec![]);
    bridge.unload_plugin(plugin_id).unwrap();
    // Then its guest asks for a permission, which no one will answer for a
    // pane that's gone, and a pipe waits for it.
    bridge.cache_plugin_events(plugin_id);
    bridge
        .cached_events_for_pending_plugins
        .get_mut(&plugin_id)
        .unwrap()
        .push(cli_pipe("held"));
    bridge
        .apply_cached_events(vec![plugin_id], false, shutdown_sender())
        .unwrap();
    assert!(!bridge
        .plugin_ids_waiting_for_permission_request
        .contains(&plugin_id));
    assert!(!bridge
        .cached_events_for_pending_plugins
        .contains_key(&plugin_id));
    assert!(!bridge.plugins_to_unload_once_loaded.contains(&plugin_id));
    assert!(released_pipes(&server_receiver).contains(&"held".to_owned()));
}

#[test]
#[ignore]
fn a_reload_queued_for_a_closed_pane_goes_to_the_same_plugin_still_running() {
    let plugin_dir = tempdir().unwrap();
    let (mut bridge, plugin_receiver) = bridge(plugin_dir.path());
    let run = RunPlugin::from_url(&format!(
        "file:{}",
        e2e_plugin_path("fixture-plugin-for-tests").display()
    ))
    .unwrap();
    let (running_id, _) = bridge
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
                if plugin_ids.contains(&running_id) =>
            {
                break
            },
            _ => {},
        }
    }
    bridge
        .apply_cached_events(vec![running_id], true, shutdown_sender())
        .unwrap();
    bridge.connected_clients.lock().unwrap().push(1);
    // The same plugin in another pane, loading, with a reload queued for
    // when it's loaded; then that pane closes.
    let run = bridge.run_plugin_of_plugin_id(running_id).unwrap();
    let closed_id = 99;
    bridge.loading_plugins.insert((closed_id, run.clone()));
    bridge.pending_plugin_reloads.insert(run.clone());
    bridge.unload_plugin(closed_id).unwrap();
    assert!(bridge.pending_plugin_reloads.is_empty());
    assert!(
        bridge.run_plugin_of_loading_plugin_id(running_id).is_some(),
        "the one still running is reloaded"
    );
}

#[test]
fn a_pipe_for_every_instance_waits_only_for_those_that_exist() {
    // A load ends with an instance for client 1, but none for client 2,
    // whose instance was never made.
    let plugin_dir = tempdir().unwrap();
    let (mut bridge, server_receiver) = bridge_with_server(plugin_dir.path());
    bridge.connected_clients.lock().unwrap().extend([1, 2]);
    let plugin_id = 5;
    bridge
        .cached_events_for_pending_plugins
        .insert(plugin_id, vec![cli_pipe("everyone")]);
    // Registered for both clients, as a pipe for every instance is.
    bridge
        .pending_pipes
        .mark_being_processed("everyone", &plugin_id, &1);
    bridge
        .pending_pipes
        .mark_being_processed("everyone", &plugin_id, &2);
    bridge.release_unanswerable_cli_pipes(plugin_id, &HashSet::from([1]));
    assert!(
        released_pipes(&server_receiver).is_empty(),
        "client 1's instance still answers it"
    );
    assert_eq!(
        bridge.cached_events_for_pending_plugins[&plugin_id].len(),
        1,
        "it still goes to the instance there is"
    );
    // That instance answers it: nothing else is left to.
    let releases = bridge.pending_pipes.update_pipe_state_change(
        "everyone",
        crate::plugins::pipes::PipeStateChange::Unblock,
        &plugin_id,
        &1,
    );
    assert!(
        releases.iter().any(|release| release.pipe_id == "everyone"),
        "it waits for client 2's instance, never made: {releases:?}"
    );
}

#[test]
fn a_pipe_for_every_instance_waits_for_none_whose_client_left_without_one() {
    // As above, but client 2, whose instance was never made, leaves before
    // the load ends: its registration stays, with no instance to clear it.
    let plugin_dir = tempdir().unwrap();
    let (mut bridge, server_receiver) = bridge_with_server(plugin_dir.path());
    bridge.connected_clients.lock().unwrap().extend([1, 2]);
    let plugin_id = 5;
    bridge
        .cached_events_for_pending_plugins
        .insert(plugin_id, vec![cli_pipe("everyone")]);
    bridge
        .pending_pipes
        .mark_being_processed("everyone", &plugin_id, &1);
    bridge
        .pending_pipes
        .mark_being_processed("everyone", &plugin_id, &2);
    bridge.remove_client(2);
    bridge.release_unanswerable_cli_pipes(plugin_id, &HashSet::from([1]));
    assert!(released_pipes(&server_receiver).is_empty());
    let releases = bridge.pending_pipes.update_pipe_state_change(
        "everyone",
        crate::plugins::pipes::PipeStateChange::Unblock,
        &plugin_id,
        &1,
    );
    assert!(
        releases.iter().any(|release| release.pipe_id == "everyone"),
        "it waits for the instance of a client that left without one: {releases:?}"
    );
}
