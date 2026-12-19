use super::plugin_tests::create_plugin_thread;
use crate::panes::PaneId;
use crate::plugins::{PluginId, PluginInstruction};
use crate::screen::ScreenInstruction;
use crate::session_layout_metadata::{PaneLayoutMetadata, SessionLayoutMetadata};
use crate::ClientId;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tempfile::tempdir;
use zellij_utils::channels::{Receiver, SenderWithContext};
use zellij_utils::data::{BareKey, Event, KeyWithModifier, OutsideClick, PermissionStatus};
use zellij_utils::errors::ErrorContext;
use zellij_utils::input::command::RunCommand;
use zellij_utils::input::layout::{
    PluginUserConfiguration, Run, RunPlugin, RunPluginLocation, RunPluginOrAlias,
};
use zellij_utils::pane_size::{Dimension, PaneGeom, Size};

type Renders = HashMap<(PluginId, ClientId), String>;

fn fixture_path(name: &str) -> PathBuf {
    super::plugin_tests::e2e_plugin_path(name)
}

fn shared_fixture(configuration: &[(&str, &str)]) -> RunPluginOrAlias {
    let configuration: BTreeMap<String, String> = configuration
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    RunPluginOrAlias::RunPlugin(RunPlugin {
        _allow_exec_host_cmd: false,
        location: RunPluginLocation::File(fixture_path("fixture-shared-plugin-for-tests")),
        configuration: PluginUserConfiguration::new(configuration),
        ..Default::default()
    })
}

fn legacy_fixture() -> RunPluginOrAlias {
    RunPluginOrAlias::RunPlugin(RunPlugin {
        _allow_exec_host_cmd: false,
        location: RunPluginLocation::File(fixture_path("fixture-plugin-for-tests")),
        configuration: Default::default(),
        ..Default::default()
    })
}

fn load(
    plugin_thread_sender: &SenderWithContext<PluginInstruction>,
    run_plugin: RunPluginOrAlias,
    tab_index: usize,
    client_id: ClientId,
) {
    let _ = plugin_thread_sender.send(PluginInstruction::Load(
        Some(false),
        false,
        false,
        None,
        run_plugin,
        Some(tab_index),
        None,
        client_id,
        Size { cols: 80, rows: 5 },
        None,
        None,
        false,
        None,
        None,
        None,
    ));
}

fn key_event() -> Event {
    Event::Key(KeyWithModifier::new(BareKey::Char('!')))
}

struct ScreenLog {
    receiver: Receiver<(ScreenInstruction, ErrorContext)>,
    plugin_thread_sender: SenderWithContext<PluginInstruction>,
    cache_path: PathBuf,
    renders: Renders,
    render_log: Vec<(PluginId, ClientId, String)>,
    collapsed: HashSet<PaneId>,
    granted: Vec<PluginId>,
    /// The plugin panes the session has, for a plugin's layout dump.
    dump_slots: Vec<PluginId>,
}

impl ScreenLog {
    fn new(
        receiver: Receiver<(ScreenInstruction, ErrorContext)>,
        plugin_thread_sender: SenderWithContext<PluginInstruction>,
        cache_path: PathBuf,
    ) -> Self {
        ScreenLog {
            receiver,
            plugin_thread_sender,
            cache_path,
            renders: HashMap::new(),
            render_log: vec![],
            collapsed: HashSet::new(),
            granted: vec![],
            dump_slots: vec![],
        }
    }
    fn receive_one(&mut self, timeout: Duration) {
        let Ok((instruction, _)) = self.receiver.recv_timeout(timeout) else {
            return;
        };
        match instruction {
            ScreenInstruction::PluginBytes(assets) => {
                for asset in assets {
                    if asset.bytes.is_empty() {
                        continue;
                    }
                    let rendered = String::from_utf8_lossy(&asset.bytes).to_string();
                    self.render_log
                        .push((asset.plugin_id, asset.client_id, rendered.clone()));
                    self.renders
                        .insert((asset.plugin_id, asset.client_id), rendered);
                }
            },
            ScreenInstruction::RequestPluginPermissions(plugin_id, plugin_permission) => {
                self.granted.push(plugin_id);
                let _ = self
                    .plugin_thread_sender
                    .send(PluginInstruction::PermissionRequestResult(
                        plugin_id,
                        None,
                        plugin_permission.permissions,
                        PermissionStatus::Granted,
                        Some(self.cache_path.clone()),
                    ));
            },
            ScreenInstruction::SetPaneCollapsed(pane_id, true) => {
                self.collapsed.insert(pane_id);
            },
            // As the screen does, through the pty thread: the session's panes, here a command
            // pane and `dump_slots` stacked one under the other, for the plugin thread to dump.
            ScreenInstruction::DumpLayoutToPlugin {
                plugin_id,
                response_channel,
                ..
            } => {
                let mut row = 0;
                let mut pane = |id: PaneId, run: Run| {
                    let geom = PaneGeom {
                        y: row,
                        rows: Dimension::fixed(10),
                        cols: Dimension::fixed(80),
                        ..Default::default()
                    };
                    row += 10;
                    PaneLayoutMetadata::new(
                        id,
                        geom,
                        false,
                        Some(run),
                        None,
                        false,
                        None,
                        vec![],
                        None,
                        None,
                        Default::default(),
                    )
                };
                let mut panes = vec![pane(
                    PaneId::Terminal(1),
                    Run::Command(RunCommand::new(PathBuf::from("htop"))),
                )];
                for slot_id in &self.dump_slots {
                    let plugin = Run::Plugin(shared_fixture(&[("label", "a")]));
                    panes.push(pane(PaneId::Plugin(*slot_id), plugin));
                }
                let mut session_layout_metadata = SessionLayoutMetadata::default();
                session_layout_metadata.add_tab("tab".to_owned(), true, false, panes, vec![]);
                let _ = self
                    .plugin_thread_sender
                    .send(PluginInstruction::DumpLayoutToPlugin {
                        session_layout_metadata,
                        plugin_id,
                        response_channel,
                    });
            },
            _ => {},
        }
    }
    fn wait_until(&mut self, description: &str, condition: impl Fn(&Renders) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !condition(&self.renders) {
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for: {}, renders: {:#?}",
                    description, self.renders
                );
            }
            self.receive_one(Duration::from_millis(100));
        }
    }
    fn wait_for_grants(&mut self, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.granted.len() < count {
            if Instant::now() > deadline {
                panic!("timed out waiting for {} permission grants", count);
            }
            self.receive_one(Duration::from_millis(100));
        }
    }
    fn settle(&mut self, duration: Duration) {
        let deadline = Instant::now() + duration;
        while Instant::now() < deadline {
            self.receive_one(Duration::from_millis(50));
        }
    }
}

fn field<'a>(rendered: &'a str, name: &str) -> &'a str {
    let start = rendered
        .find(&format!("{}:", name))
        .map(|i| i + name.len() + 1)
        .unwrap_or(rendered.len());
    let rest = &rendered[start..];
    let end = if rest.starts_with('[') {
        rest.find(']').map(|i| i + 1).unwrap_or(rest.len())
    } else {
        rest.find(' ').unwrap_or(rest.len())
    };
    &rest[..end]
}

fn slots_of_client(renders: &Renders, client_id: ClientId) -> Vec<PluginId> {
    let mut slots: Vec<PluginId> = renders
        .keys()
        .filter(|(_, c)| *c == client_id)
        .map(|(slot_id, _)| *slot_id)
        .collect();
    slots.sort();
    slots
}

fn start() -> (
    SenderWithContext<PluginInstruction>,
    ScreenLog,
    Box<dyn FnOnce()>,
    tempfile::TempDir,
) {
    let temp_folder = tempdir().unwrap();
    let cache_path = PathBuf::from(temp_folder.path()).join("permissions_test.kdl");
    let (plugin_thread_sender, screen_receiver, teardown) = create_plugin_thread(None, None);
    let screen_log = ScreenLog::new(screen_receiver, plugin_thread_sender.clone(), cache_path);
    (plugin_thread_sender, screen_log, teardown, temp_folder)
}

#[test]
#[ignore]
pub fn shared_plugin_one_instance_many_slots() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    load(&sender, shared_fixture(&[("label", "a")]), 0, client_id);
    load(&sender, shared_fixture(&[("label", "b")]), 1, client_id);
    load(&sender, shared_fixture(&[("label", "c")]), 2, client_id);
    screen.wait_until("three slots rendered", |renders| {
        slots_of_client(renders, client_id).len() == 3
    });
    let first_slot = slots_of_client(&screen.renders, client_id)[0];
    let _ = sender.send(PluginInstruction::Update(vec![(
        Some(first_slot),
        Some(client_id),
        key_event(),
    )]));
    screen.wait_until("three slots rendered with all slots known", |renders| {
        let slots = slots_of_client(renders, client_id);
        slots.len() == 3
            && slots.iter().all(|slot_id| {
                field(&renders[&(*slot_id, client_id)], "slots") == format!("{:?}", slots)
            })
    });
    teardown();
    let slots = slots_of_client(&screen.renders, client_id);
    let instances: HashSet<&str> = slots
        .iter()
        .map(|slot_id| field(&screen.renders[&(*slot_id, client_id)], "instance"))
        .collect();
    assert_eq!(instances.len(), 1, "all slots are served by one instance");
    for slot_id in &slots {
        let rendered = &screen.renders[&(*slot_id, client_id)];
        assert_eq!(
            field(rendered, "loads"),
            "1",
            "load runs once: {}",
            rendered
        );
        assert_eq!(field(rendered, "slot"), slot_id.to_string());
    }
    let names: HashSet<&str> = slots
        .iter()
        .map(|slot_id| field(&screen.renders[&(*slot_id, client_id)], "label"))
        .collect();
    assert_eq!(
        names,
        HashSet::from(["a", "b", "c"]),
        "each slot keeps its own configuration"
    );
}

#[test]
#[ignore]
pub fn shared_plugin_instance_key_creates_separate_instances() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    load(
        &sender,
        shared_fixture(&[("instance", "one"), ("label", "a")]),
        0,
        client_id,
    );
    load(
        &sender,
        shared_fixture(&[("instance", "two"), ("label", "b")]),
        0,
        client_id,
    );
    load(
        &sender,
        shared_fixture(&[("instance", "one"), ("label", "c")]),
        1,
        client_id,
    );
    screen.wait_until("three slots rendered", |renders| {
        slots_of_client(renders, client_id).len() == 3
    });
    for slot_id in slots_of_client(&screen.renders, client_id) {
        let _ = sender.send(PluginInstruction::Update(vec![(
            Some(slot_id),
            Some(client_id),
            key_event(),
        )]));
    }
    screen.wait_until(
        "instance one has two slots and instance two has one",
        |renders| {
            let slots = slots_of_client(renders, client_id);
            slots.len() == 3 && {
                let mut slot_list_lengths: Vec<usize> = slots
                    .iter()
                    .map(|slot_id| {
                        field(&renders[&(*slot_id, client_id)], "slots")
                            .split(',')
                            .count()
                    })
                    .collect();
                slot_list_lengths.sort();
                slot_list_lengths == vec![1, 2, 2]
            }
        },
    );
    teardown();
    let by_name: HashMap<&str, &str> = screen
        .renders
        .values()
        .map(|rendered| (field(rendered, "label"), field(rendered, "instance")))
        .collect();
    assert_eq!(
        by_name["a"], by_name["c"],
        "same instance name shares an instance"
    );
    assert_ne!(
        by_name["a"], by_name["b"],
        "different instance names do not share"
    );
}

#[test]
#[ignore]
pub fn shared_plugin_renders_per_client() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let _ = sender.send(PluginInstruction::AddClient(1));
    let _ = sender.send(PluginInstruction::AddClient(2));
    load(&sender, shared_fixture(&[("label", "a")]), 0, 1);
    screen.wait_until("the slot rendered for both clients", |renders| {
        slots_of_client(renders, 1).len() == 1 && slots_of_client(renders, 2).len() == 1
    });
    let slot_id = slots_of_client(&screen.renders, 1)[0];
    assert_eq!(field(&screen.renders[&(slot_id, 1)], "client"), "1");
    assert_eq!(field(&screen.renders[&(slot_id, 2)], "client"), "2");
    let renders_before_key = screen.render_log.len();
    let _ = sender.send(PluginInstruction::Update(vec![(
        Some(slot_id),
        Some(2),
        key_event(),
    )]));
    screen.wait_until("client 2 re-rendered after its key", |renders| {
        field(&renders[&(slot_id, 2)], "keys") == format!("[(Some({}), Some(2))]", slot_id)
    });
    screen.settle(Duration::from_millis(300));
    teardown();
    let clients_rendered_after_key: HashSet<ClientId> = screen.render_log[renders_before_key..]
        .iter()
        .map(|(_, client_id, _)| *client_id)
        .collect();
    assert_eq!(
        clients_rendered_after_key,
        HashSet::from([2]),
        "RenderResponse::Client only re-renders the named client"
    );
}

#[test]
#[ignore]
pub fn shared_plugin_slot_removed_when_pane_closes() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    load(&sender, shared_fixture(&[("label", "a")]), 0, client_id);
    load(&sender, shared_fixture(&[("label", "b")]), 1, client_id);
    screen.wait_until("both slots rendered", |renders| {
        slots_of_client(renders, client_id).len() == 2
    });
    let slots = slots_of_client(&screen.renders, client_id);
    let (closed_slot, remaining_slot) = (slots[0], slots[1]);
    let _ = sender.send(PluginInstruction::Unload(closed_slot));
    let renders_before_key = screen.render_log.len();
    let _ = sender.send(PluginInstruction::Update(vec![(
        Some(remaining_slot),
        Some(client_id),
        key_event(),
    )]));
    screen.wait_until(
        "remaining slot knows the other slot was removed",
        |renders| {
            let rendered = &renders[&(remaining_slot, client_id)];
            field(rendered, "removed") == format!("[{}]", closed_slot)
                && field(rendered, "slots") == format!("[{}]", remaining_slot)
        },
    );
    screen.settle(Duration::from_millis(300));
    teardown();
    assert!(
        screen.render_log[renders_before_key..]
            .iter()
            .all(|(slot_id, _, _)| *slot_id != closed_slot),
        "a removed slot is not rendered"
    );
    assert_eq!(
        field(&screen.renders[&(remaining_slot, client_id)], "loads"),
        "1"
    );
}

#[test]
#[ignore]
pub fn shared_plugin_client_connect_and_disconnect() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let _ = sender.send(PluginInstruction::AddClient(1));
    load(&sender, shared_fixture(&[("label", "a")]), 0, 1);
    screen.wait_until("slot rendered for client 1", |renders| {
        slots_of_client(renders, 1).len() == 1
    });
    let slot_id = slots_of_client(&screen.renders, 1)[0];
    assert_eq!(field(&screen.renders[&(slot_id, 1)], "clients"), "[1]");
    let _ = sender.send(PluginInstruction::AddClient(2));
    screen.wait_until("new client is rendered without a new instance", |renders| {
        renders
            .get(&(slot_id, 2))
            .map(|rendered| field(rendered, "clients") == "[1, 2]")
            .unwrap_or(false)
    });
    let _ = sender.send(PluginInstruction::RemoveClient(2));
    let _ = sender.send(PluginInstruction::Update(vec![(
        Some(slot_id),
        Some(1),
        key_event(),
    )]));
    screen.wait_until("client 2 is gone", |renders| {
        let rendered = &renders[&(slot_id, 1)];
        field(rendered, "clients") == "[1]" && field(rendered, "disconnected") == "[2]"
    });
    teardown();
    let instances: HashSet<&str> = screen
        .renders
        .values()
        .map(|rendered| field(rendered, "instance"))
        .collect();
    assert_eq!(instances.len(), 1);
    assert!(screen
        .renders
        .values()
        .all(|rendered| field(rendered, "loads") == "1"));
}

#[test]
#[ignore]
pub fn shared_plugin_slot_commands_are_checked() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    load(&sender, shared_fixture(&[("label", "a")]), 0, client_id);
    screen.wait_until("slot rendered", |renders| {
        slots_of_client(renders, client_id).len() == 1
    });
    let slot_id = slots_of_client(&screen.renders, client_id)[0];
    let _ = sender.send(PluginInstruction::KeybindPipe {
        name: "selectable_slot".to_owned(),
        payload: None,
        plugin: None,
        args: None,
        configuration: None,
        floating: None,
        pane_id_to_replace: None,
        pane_title: None,
        cwd: None,
        skip_cache: false,
        cli_client_id: client_id,
        plugin_and_client_id: Some((slot_id, client_id)),
        notification_end: None,
        client_local: false,
    });
    screen.wait_until("slot command results rendered", |renders| {
        field(&renders[&(slot_id, client_id)], "self_commands").contains("Err")
    });
    teardown();
    let rendered = &screen.renders[&(slot_id, client_id)];
    let results = field(rendered, "self_commands");
    assert!(
        results.starts_with("[\"Ok(())\""),
        "own slot is accepted: {}",
        results
    );
    assert!(
        results.contains("does not belong"),
        "foreign slot is rejected: {}",
        results
    );
}

#[test]
#[ignore]
pub fn shared_plugin_collapses_the_slot_it_renders() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    load(
        &sender,
        shared_fixture(&[("label", "a"), ("collapse_on_render", "true")]),
        0,
        client_id,
    );
    load(
        &sender,
        shared_fixture(&[("label", "b"), ("collapse_on_render", "true")]),
        1,
        client_id,
    );
    screen.wait_until("two slots rendered", |renders| {
        slots_of_client(renders, client_id).len() == 2
    });
    let slots = slots_of_client(&screen.renders, client_id);
    let expected: HashSet<PaneId> = slots
        .iter()
        .map(|slot_id| PaneId::Plugin(*slot_id))
        .collect();
    let deadline = Instant::now() + Duration::from_secs(30);
    while screen.collapsed != expected && Instant::now() < deadline {
        screen.receive_one(Duration::from_millis(100));
    }
    teardown();
    assert_eq!(
        screen.collapsed, expected,
        "each slot collapses its own pane, not the instance's"
    );
}

#[test]
#[ignore]
pub fn shared_plugin_collapses_a_slot_by_id() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    load(&sender, shared_fixture(&[("label", "a")]), 0, client_id);
    load(&sender, shared_fixture(&[("label", "b")]), 1, client_id);
    screen.wait_until("two slots rendered", |renders| {
        slots_of_client(renders, client_id).len() == 2
    });
    let slots = slots_of_client(&screen.renders, client_id);
    let _ = sender.send(PluginInstruction::KeybindPipe {
        name: "collapse_slots".to_owned(),
        payload: None,
        plugin: None,
        args: None,
        configuration: None,
        floating: None,
        pane_id_to_replace: None,
        pane_title: None,
        cwd: None,
        skip_cache: false,
        cli_client_id: client_id,
        plugin_and_client_id: Some((slots[0], client_id)),
        notification_end: None,
        client_local: false,
    });
    screen.wait_until("slot command results rendered", |renders| {
        field(&renders[&(slots[0], client_id)], "self_commands").contains("Err")
    });
    let expected: HashSet<PaneId> = slots
        .iter()
        .map(|slot_id| PaneId::Plugin(*slot_id))
        .collect();
    let deadline = Instant::now() + Duration::from_secs(30);
    while screen.collapsed != expected && Instant::now() < deadline {
        screen.receive_one(Duration::from_millis(100));
    }
    teardown();
    assert_eq!(
        screen.collapsed, expected,
        "every slot of the plugin is collapsed, from outside of render"
    );
    let results = field(&screen.renders[&(slots[0], client_id)], "self_commands");
    assert!(
        results.starts_with("[\"Ok(())\", \"Ok(())\""),
        "own slots are accepted: {}",
        results
    );
    assert!(
        results.contains("does not belong"),
        "foreign slot is rejected: {}",
        results
    );
}

#[test]
#[ignore]
pub fn legacy_plugin_keeps_one_instance_per_client() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let _ = sender.send(PluginInstruction::AddClient(1));
    let _ = sender.send(PluginInstruction::AddClient(2));
    load(&sender, legacy_fixture(), 0, 1);
    let _ = sender.send(PluginInstruction::Update(vec![(
        None,
        None,
        Event::InputReceived,
    )]));
    screen.wait_until("legacy plugin rendered for both clients", |renders| {
        slots_of_client(renders, 1).len() == 1 && slots_of_client(renders, 2).len() == 1
    });
    let plugin_id = slots_of_client(&screen.renders, 1)[0];
    let _ = sender.send(PluginInstruction::Update(vec![(
        Some(plugin_id),
        Some(1),
        key_event(),
    )]));
    screen.wait_until("client 1 instance received the key", |renders| {
        renders[&(plugin_id, 1)].contains("Key(")
    });
    screen.settle(Duration::from_millis(300));
    teardown();
    assert!(
        !screen.renders[&(plugin_id, 2)].contains("Key("),
        "the other client's instance did not receive the key"
    );
    assert!(screen.renders[&(plugin_id, 1)].starts_with("Rows: "));
}

fn settings_entries_observer() -> RunPluginOrAlias {
    let mut configuration = BTreeMap::new();
    configuration.insert("subscribe_settings_entries".to_owned(), "true".to_owned());
    RunPluginOrAlias::RunPlugin(RunPlugin {
        _allow_exec_host_cmd: false,
        location: RunPluginLocation::File(fixture_path("fixture-plugin-for-tests")),
        configuration: PluginUserConfiguration::new(configuration),
        ..Default::default()
    })
}

fn observed_settings_entries(renders: &Renders) -> Option<String> {
    let rendered = renders
        .values()
        .find(|rendered| rendered.starts_with("Rows: "))?;
    let start = rendered.rfind("PluginSettingsEntries(")?;
    let end = start + rendered[start..].find("])")? + 2;
    Some(rendered[start..end].to_owned())
}

fn pipe_to_slot(
    sender: &SenderWithContext<PluginInstruction>,
    name: &str,
    slot_id: PluginId,
    client_id: ClientId,
) {
    let _ = sender.send(PluginInstruction::KeybindPipe {
        name: name.to_owned(),
        payload: None,
        plugin: None,
        args: None,
        configuration: None,
        floating: None,
        pane_id_to_replace: None,
        pane_title: None,
        cwd: None,
        skip_cache: false,
        cli_client_id: client_id,
        plugin_and_client_id: Some((slot_id, client_id)),
        notification_end: None,
        client_local: false,
    });
}

fn shared_slot_with_settings_entry(
    sender: &SenderWithContext<PluginInstruction>,
    screen: &mut ScreenLog,
    client_id: ClientId,
) -> PluginId {
    load(sender, settings_entries_observer(), 0, client_id);
    screen.wait_for_grants(1);
    load(
        sender,
        shared_fixture(&[("label", "a"), ("settings_entries", "true")]),
        1,
        client_id,
    );
    screen.wait_until("the shared slot was granted its permission", |renders| {
        renders
            .values()
            .any(|rendered| field(rendered, "permissions") == "Granted")
    });
    let slot_id = *screen
        .renders
        .iter()
        .find(|(_, rendered)| field(rendered, "permissions") == "Granted")
        .map(|((slot_id, _), _)| slot_id)
        .unwrap();
    pipe_to_slot(sender, "register_settings_entry", slot_id, client_id);
    screen.wait_until("the observer lists the shared plugin's entry", |renders| {
        observed_settings_entries(renders)
            .map(|entries| entries.contains("Shared settings"))
            .unwrap_or(false)
    });
    slot_id
}

#[test]
#[ignore]
pub fn a_crashed_shared_plugin_loses_its_settings_entry() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    let slot_id = shared_slot_with_settings_entry(&sender, &mut screen, client_id);
    pipe_to_slot(&sender, "panic", slot_id, client_id);
    screen.wait_until("the observer no longer lists the entry", |renders| {
        observed_settings_entries(renders).as_deref() == Some("PluginSettingsEntries([])")
    });
    teardown();
}

#[test]
#[ignore]
pub fn a_shared_plugin_reloaded_by_url_loses_its_settings_entry() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    shared_slot_with_settings_entry(&sender, &mut screen, client_id);
    let _ = sender.send(PluginInstruction::Reload(
        Some(false),
        None,
        shared_fixture(&[("label", "a"), ("settings_entries", "true")]),
        1,
        Size { cols: 80, rows: 5 },
        None,
    ));
    screen.wait_until("the observer no longer lists the entry", |renders| {
        observed_settings_entries(renders).as_deref() == Some("PluginSettingsEntries([])")
    });
    teardown();
}

fn fixture_url() -> String {
    RunPluginLocation::File(fixture_path("fixture-shared-plugin-for-tests")).display()
}

fn labelled(label: &str) -> Option<BTreeMap<String, String>> {
    Some(BTreeMap::from([("label".to_owned(), label.to_owned())]))
}

/// The fixture as zellij reads it from its URL (from a config file, a keybind), for tests that
/// then send to it by URL: the URL's path is normalized (`zellij-server/../target` becomes
/// `target`), so a message naming the fixture by URL only finds a fixture loaded the same way.
fn shared_fixture_from_url(label: &str) -> RunPluginOrAlias {
    RunPluginOrAlias::from_url(&fixture_url(), &labelled(label), None, None).unwrap()
}

/// A keybind's `MessagePlugin` to the fixture by its URL, pressed by `client_id`.
fn keybind_message(sender: &SenderWithContext<PluginInstruction>, name: &str, client_id: ClientId) {
    let _ = sender.send(PluginInstruction::KeybindPipe {
        name: name.to_owned(),
        payload: None,
        plugin: Some(fixture_url()),
        args: None,
        configuration: labelled("a"),
        floating: None,
        pane_id_to_replace: None,
        pane_title: None,
        cwd: None,
        skip_cache: false,
        cli_client_id: client_id,
        plugin_and_client_id: None,
        notification_end: None,
        client_local: false,
    });
}

/// `zellij pipe --plugin` to the fixture, from the CLI's own client `cli_client_id`.
fn cli_message(sender: &SenderWithContext<PluginInstruction>, name: &str, cli_client_id: ClientId) {
    let _ = sender.send(PluginInstruction::CliPipe {
        pipe_id: format!("{}_pipe", name),
        name: name.to_owned(),
        payload: None,
        plugin: Some(fixture_url()),
        args: None,
        configuration: labelled("a"),
        floating: None,
        pane_id_to_replace: None,
        pane_title: None,
        cwd: None,
        skip_cache: false,
        cli_client_id,
        caller_pane_id: None,
        popup: None,
        popup_focused: true,
        popup_capture_all_keys: false,
        popup_outside_click: OutsideClick::Block,
    });
}

/// The fixture's `name` field once it has `count` entries, in any render.
fn recorded(renders: &Renders, name: &str, count: usize) -> Option<String> {
    renders
        .values()
        .map(|rendered| field(rendered, name))
        .find(|list| *list != "[]" && list.matches(',').count() + 1 == count)
        .map(str::to_owned)
}

#[test]
#[ignore]
pub fn shared_plugin_gets_a_keybind_message_as_the_client_that_pressed_the_key() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let _ = sender.send(PluginInstruction::AddClient(1));
    let _ = sender.send(PluginInstruction::AddClient(2));
    load(&sender, shared_fixture_from_url("a"), 0, 1);
    screen.wait_until("slot rendered", |renders| {
        slots_of_client(renders, 1).len() == 1
    });
    keybind_message(&sender, "record_client", 2);
    screen.wait_until("the keybind's message recorded", |renders| {
        recorded(renders, "pipes", 1).is_some()
    });
    cli_message(&sender, "record_client", 3);
    screen.wait_until("the CLI's message recorded", |renders| {
        recorded(renders, "pipes", 2).is_some()
    });
    teardown();
    assert_eq!(
        recorded(&screen.renders, "pipes", 2).as_deref(),
        Some("[Some(2), None]"),
        "the keybind's message comes as the client that pressed the key, the CLI's as none"
    );
}

#[test]
#[ignore]
pub fn shared_plugin_gets_a_timer_as_the_client_that_set_it() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let _ = sender.send(PluginInstruction::AddClient(1));
    let _ = sender.send(PluginInstruction::AddClient(2));
    load(&sender, shared_fixture_from_url("a"), 0, 1);
    screen.wait_until("slot rendered", |renders| {
        slots_of_client(renders, 1).len() == 1
    });
    keybind_message(&sender, "set_timer", 2);
    screen.wait_until("the first timer fired", |renders| {
        recorded(renders, "timers", 1).is_some()
    });
    cli_message(&sender, "set_timer", 3);
    screen.wait_until("the second timer fired", |renders| {
        recorded(renders, "timers", 2).is_some()
    });
    teardown();
    assert_eq!(
        recorded(&screen.renders, "timers", 2).as_deref(),
        Some("[Some(2), None]"),
        "a timer set while acting for client 2 comes as client 2, one set as no client as none, \
         not as the client the plugin falls back to (1)"
    );
}

#[test]
#[ignore]
pub fn shared_plugin_is_left_out_of_its_own_layout_dump() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    load(
        &sender,
        shared_fixture(&[("label", "a"), ("read_state", "true")]),
        0,
        client_id,
    );
    load(
        &sender,
        shared_fixture(&[("label", "b"), ("read_state", "true")]),
        1,
        client_id,
    );
    screen.wait_until("two slots rendered, the permission granted", |renders| {
        let slots = slots_of_client(renders, client_id);
        slots.len() == 2
            && slots
                .iter()
                .all(|slot_id| field(&renders[&(*slot_id, client_id)], "permissions") == "Granted")
    });
    let slots = slots_of_client(&screen.renders, client_id);
    screen.dump_slots = slots.clone();
    let _ = sender.send(PluginInstruction::KeybindPipe {
        name: "dump_layout".to_owned(),
        payload: None,
        plugin: None,
        args: None,
        configuration: None,
        floating: None,
        pane_id_to_replace: None,
        pane_title: None,
        cwd: None,
        skip_cache: false,
        cli_client_id: client_id,
        plugin_and_client_id: Some((slots[0], client_id)),
        notification_end: None,
        client_local: false,
    });
    screen.wait_until("the dump recorded", |renders| {
        field(&renders[&(slots[0], client_id)], "dump") != "none"
    });
    teardown();
    assert_eq!(
        field(&screen.renders[&(slots[0], client_id)], "dump"),
        "0/1",
        "none of the plugin's own panes is in its dump, the command pane is"
    );
}

#[test]
#[ignore]
pub fn a_command_the_plugin_has_no_permission_for_answers_its_failure() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    load(&sender, shared_fixture(&[("label", "a")]), 0, client_id);
    screen.wait_until("slot rendered", |renders| {
        slots_of_client(renders, client_id).len() == 1
    });
    let slot_id = slots_of_client(&screen.renders, client_id)[0];
    pipe_to_slot(&sender, "focused_pane", slot_id, client_id);
    screen.wait_until("the answer recorded", |renders| {
        field(&renders[&(slot_id, client_id)], "focused") != "none"
    });
    teardown();
    let answer = field(&screen.renders[&(slot_id, client_id)], "focused");
    assert!(
        answer.starts_with("Err(") && answer.contains("permission"),
        "without the permission, the plugin gets an error, and doesn't panic: {answer}"
    );
}

#[test]
#[ignore]
pub fn a_layout_that_doesnt_parse_answers_no_tabs() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    load(
        &sender,
        shared_fixture(&[("label", "a"), ("change_state", "true")]),
        0,
        client_id,
    );
    screen.wait_until("slot rendered, the permission granted", |renders| {
        let slots = slots_of_client(renders, client_id);
        slots.len() == 1 && field(&renders[&(slots[0], client_id)], "permissions") == "Granted"
    });
    let slot_id = slots_of_client(&screen.renders, client_id)[0];
    pipe_to_slot(&sender, "bad_layout", slot_id, client_id);
    screen.wait_until("the answer recorded", |renders| {
        field(&renders[&(slot_id, client_id)], "new_tabs") != "none"
    });
    teardown();
    assert_eq!(
        field(&screen.renders[&(slot_id, client_id)], "new_tabs"),
        "[]",
        "the plugin gets no tabs, and doesn't panic"
    );
}

#[test]
#[ignore]
pub fn an_action_a_plugin_cant_run_is_an_error() {
    let (sender, mut screen, teardown, _temp_folder) = start();
    let client_id = 1;
    let _ = sender.send(PluginInstruction::AddClient(client_id));
    load(&sender, shared_fixture(&[("label", "a")]), 0, client_id);
    screen.wait_until("slot rendered", |renders| {
        slots_of_client(renders, client_id).len() == 1
    });
    let slot_id = slots_of_client(&screen.renders, client_id)[0];
    pipe_to_slot(&sender, "unsendable_action", slot_id, client_id);
    screen.wait_until("the result recorded", |renders| {
        field(&renders[&(slot_id, client_id)], "action") != "none"
    });
    teardown();
    assert_eq!(
        field(&screen.renders[&(slot_id, client_id)], "action"),
        "Err(\"zellij_can't_run_ListClients_from_a_plugin:_Unsupported_action\")",
        "the plugin gets an error, and doesn't panic"
    );
}
