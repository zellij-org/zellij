use super::*;
use std::path::Path;
use tempfile::tempdir;
use zellij_utils::channels::{self, Receiver, SenderWithContext};
use zellij_utils::errors::ErrorContext;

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

fn profile(name: &str) -> RunPlugin {
    let mut run_plugin = RunPlugin::from_url("file:/tmp/profiled-plugin.wasm").unwrap();
    run_plugin.configuration =
        PluginUserConfiguration::new(BTreeMap::from([("profile".to_owned(), name.to_owned())]));
    run_plugin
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
fn a_pipe_for_every_instance_waits_only_for_those_that_exist() {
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
