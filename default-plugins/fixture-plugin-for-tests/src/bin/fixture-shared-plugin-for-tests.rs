use std::collections::{BTreeMap, BTreeSet};
use zellij_tile::prelude::*;

#[allow(dead_code)]
#[derive(Default)]
struct State {
    load_count: usize,
    instance_id: u32,
    configuration: BTreeMap<String, String>,
    slots: BTreeMap<SlotId, Slot>,
    removed_slots: Vec<SlotId>,
    clients: BTreeSet<ClientId>,
    disconnected_clients: Vec<ClientId>,
    key_events: Vec<(Option<SlotId>, Option<ClientId>)>,
    self_command_results: Vec<String>,
    permission_result: Option<String>,
    /// The client of each `record_client` message.
    pipe_clients: Vec<Option<ClientId>>,
    /// The client of each timer set by a `set_timer` message.
    timer_clients: Vec<Option<ClientId>>,
    /// The last dump's plugin and command panes, as `plugins/commands`.
    dump: Option<String>,
    /// What `get_focused_pane_info` answered, to `focused_pane`.
    focused: Option<String>,
    /// What `new_tabs_with_layout` answered, to `bad_layout`.
    new_tabs: Option<String>,
    /// What `run_action` returned for an action plugins can't run, to `unsendable_action`.
    action: Option<String>,
}

#[cfg(target_family = "wasm")]
register_shared_plugin!(State);

#[allow(dead_code)]
fn render_line(
    state: &State,
    rows: usize,
    cols: usize,
    slot_id: SlotId,
    client_id: ClientId,
) -> String {
    let slot_ids: Vec<SlotId> = state.slots.keys().copied().collect();
    let clients: Vec<ClientId> = state.clients.iter().copied().collect();
    let label = state
        .slots
        .get(&slot_id)
        .and_then(|slot| slot.configuration.get("label").cloned())
        .unwrap_or_default();
    format!(
        "instance:{} loads:{} slot:{} label:{} client:{} rows:{} cols:{} slots:{:?} removed:{:?} clients:{:?} disconnected:{:?} keys:{:?} self_commands:{:?} permissions:{} pipes:{:?} timers:{:?} dump:{} focused:{} new_tabs:{} action:{}",
        state.instance_id,
        state.load_count,
        slot_id,
        label,
        client_id,
        rows,
        cols,
        slot_ids,
        state.removed_slots,
        clients,
        state.disconnected_clients,
        state.key_events,
        state.self_command_results,
        state.permission_result.as_deref().unwrap_or("none"),
        state.pipe_clients,
        state.timer_clients,
        state.dump.as_deref().unwrap_or("none"),
        state.focused.as_deref().unwrap_or("none"),
        state.new_tabs.as_deref().unwrap_or("none"),
        state.action.as_deref().unwrap_or("none"),
    )
}

#[cfg(target_family = "wasm")]
impl ZellijSharedPlugin for State {
    fn load(&mut self, configuration: BTreeMap<String, String>) {
        self.load_count += 1;
        self.configuration = configuration;
        self.instance_id = get_plugin_ids().plugin_id;
        subscribe(&[EventType::Key, EventType::Timer]);
        if self
            .configuration
            .get("settings_entries")
            .map(|v| v == "true")
            == Some(true)
        {
            subscribe(&[EventType::PermissionRequestResult]);
            request_permission(&[PermissionType::ChangeApplicationState]);
        }
        if self.configuration.get("read_state").map(|v| v == "true") == Some(true) {
            subscribe(&[EventType::PermissionRequestResult]);
            request_permission(&[PermissionType::ReadApplicationState]);
        }
        if self.configuration.get("change_state").map(|v| v == "true") == Some(true) {
            subscribe(&[EventType::PermissionRequestResult]);
            request_permission(&[PermissionType::ChangeApplicationState]);
        }
    }
    fn slot_added(&mut self, slot: Slot) {
        if slot.kind == SlotKind::Pane {
            set_selectable(true);
        }
        self.slots.insert(slot.id, slot);
    }
    fn slot_removed(&mut self, slot_id: SlotId) {
        self.slots.remove(&slot_id);
        self.removed_slots.push(slot_id);
    }
    fn client_connected(&mut self, client_id: ClientId) {
        self.clients.insert(client_id);
    }
    fn client_disconnected(&mut self, client_id: ClientId) {
        self.clients.remove(&client_id);
        self.disconnected_clients.push(client_id);
    }
    fn update(&mut self, event: Event, context: EventContext) -> RenderResponse {
        match event {
            Event::Key(_) => {
                self.key_events.push((context.slot_id, context.client_id));
                match context.client_id {
                    Some(client_id) => RenderResponse::Client(client_id),
                    None => RenderResponse::All,
                }
            },
            Event::PermissionRequestResult(status) => {
                self.permission_result = Some(format!("{:?}", status));
                RenderResponse::All
            },
            Event::Timer(_) => {
                self.timer_clients.push(context.client_id);
                RenderResponse::All
            },
            _ => RenderResponse::Nothing,
        }
    }
    fn pipe(&mut self, pipe_message: PipeMessage, context: EventContext) -> RenderResponse {
        match pipe_message.name.as_str() {
            "render_all" => RenderResponse::All,
            "render_slot" => match pipe_message.payload.and_then(|p| p.parse::<SlotId>().ok()) {
                Some(slot_id) => RenderResponse::Slots(vec![slot_id]),
                None => RenderResponse::Nothing,
            },
            "selectable_slot" => {
                let results: Vec<String> = self
                    .slots
                    .keys()
                    .copied()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|slot_id| format!("{:?}", set_selectable_slot(slot_id, false)))
                    .collect();
                self.self_command_results.extend(results);
                self.self_command_results
                    .push(format!("{:?}", set_selectable_slot(u32::MAX, false)));
                RenderResponse::All
            },
            "collapse_slots" => {
                let results: Vec<String> = self
                    .slots
                    .keys()
                    .copied()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|slot_id| format!("{:?}", set_collapsed_slot(slot_id, true)))
                    .collect();
                self.self_command_results.extend(results);
                self.self_command_results
                    .push(format!("{:?}", set_collapsed_slot(u32::MAX, true)));
                RenderResponse::All
            },
            "register_settings_entry" => {
                register_settings_entry("Shared settings");
                RenderResponse::Nothing
            },
            "panic" => panic!("the shared fixture was asked to panic"),
            "record_client" => {
                self.pipe_clients.push(context.client_id);
                RenderResponse::All
            },
            "set_timer" => {
                set_timeout(0.0);
                RenderResponse::Nothing
            },
            "focused_pane" => {
                let answer = format!("{:?}", get_focused_pane_info());
                self.focused = Some(answer.replace(' ', "_"));
                RenderResponse::All
            },
            "unsendable_action" => {
                let result = run_action(actions::Action::ListClients, BTreeMap::new());
                self.action = Some(format!("{result:?}").replace(' ', "_"));
                RenderResponse::All
            },
            "bad_layout" => {
                self.new_tabs = Some(format!("{:?}", new_tabs_with_layout("layout {")));
                RenderResponse::All
            },
            "dump_layout" => {
                self.dump = Some(match dump_session_layout() {
                    Ok((layout, _)) => format!(
                        "{}/{}",
                        layout.matches("plugin location=").count(),
                        layout.matches("command=").count()
                    ),
                    Err(error) => format!("Err({})", error.replace(' ', "_")),
                });
                RenderResponse::All
            },
            "close_first_slot" => {
                if let Some(slot_id) = self.slots.keys().next().copied() {
                    let result = close_slot(slot_id);
                    self.self_command_results.push(format!("{:?}", result));
                }
                RenderResponse::All
            },
            _ => {
                let _ = context;
                RenderResponse::Nothing
            },
        }
    }
    fn render(&mut self, rows: usize, cols: usize, slot_id: SlotId, client_id: ClientId) {
        let collapse = self
            .slots
            .get(&slot_id)
            .and_then(|slot| slot.configuration.get("collapse_on_render"))
            .is_some();
        if collapse {
            set_self_collapsed(true);
        }
        print!("{}", render_line(self, rows, cols, slot_id, client_id));
    }
}
