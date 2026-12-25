use super::Screen;
use crate::attention::peers::PeerAttentionJob;
use crate::attention::{now_ms, AttentionEvent};
use crate::background_jobs::BackgroundJob;
use crate::panes::PaneId;
use crate::plugins::PluginInstruction;
use crate::route::NotificationEnd;
use crate::screen::SessionPaneCommand;
use crate::tab::Tab;
use crate::{ClientId, ServerInstruction};
use std::collections::HashSet;
use zellij_utils::attention::{
    sanitize_display_text, AttentionSource, AttentionStatus, BlockedKind, GlobalAttention,
    HostProgramStatus, SessionAttention, TabAttention,
};
use zellij_utils::data::{
    ClickedPaneAction, ClickedTabAction, ConnectToSession, ContextMenuAction, ContextMenuContext,
    ContextMenuEntry, Event, KeyWithModifier, PaneInfo,
};
use zellij_utils::session_history::{
    SessionArrival, SessionHistory, SessionHistoryInfo, SwitchContext,
};

#[derive(Debug, Clone, Default)]
pub struct ClientSessionHistory {
    pub history: SessionHistory,
    pub arrival: Option<SessionArrival>,
    pub arrived_from: Option<String>,
    pub arrived_at_ms: u64,
}
use zellij_utils::input::actions::Action;

impl Screen {
    fn attention_pane_ids(tab: &Tab) -> Vec<zellij_utils::data::PaneId> {
        tab.get_all_pane_ids()
            .into_iter()
            .filter(|p| matches!(p, PaneId::Terminal(_)))
            .map(|p| p.into())
            .collect()
    }

    pub(crate) fn wait_for_pane_exit(&mut self, pane_id: PaneId, waiter: NotificationEnd) {
        let mut waiter = Some(waiter);
        for tab in self.tabs.values_mut() {
            if let Some(pane) = tab.get_pane_with_id_mut(pane_id) {
                if let Some(mut refused) = waiter.take().and_then(|w| pane.attach_exit_waiter(w)) {
                    refused.set_error_message(format!(
                        "Something else is already waiting for pane {:?}",
                        pane_id
                    ));
                }
                return;
            }
        }
        if let Some(mut waiter) = waiter {
            waiter.set_error_message(format!("There is no pane {:?} in this session", pane_id));
        }
    }

    pub(super) fn tab_attention(&self, tab: &Tab) -> TabAttention {
        let attention = self
            .attention
            .tab_attention(tab.id, &Self::attention_pane_ids(tab));
        if self.attention.config().tab_markers() {
            attention
        } else {
            TabAttention {
                muted: attention.muted,
                ..TabAttention::default()
            }
        }
    }

    pub(super) fn decorate_pane_infos(&self, pane_infos: &mut Vec<PaneInfo>) {
        for pane_info in pane_infos.iter_mut() {
            if pane_info.is_plugin {
                continue;
            }
            let pane_id = zellij_utils::data::PaneId::Terminal(pane_info.id);
            if let Some(attention) = self.attention.attention(&pane_id) {
                pane_info.attention = attention.clone();
            }
            if let Some(command_state) = self.attention.command_state(&pane_id) {
                pane_info.command_state = command_state.clone();
            }
            pane_info.program_status = self.attention.program_status_records(&pane_id);
        }
    }

    fn attention_visibility(
        &self,
    ) -> (
        Vec<(zellij_utils::data::PaneId, usize)>,
        HashSet<zellij_utils::data::PaneId>,
        HashSet<zellij_utils::data::PaneId>,
    ) {
        let mut panes = vec![];
        for tab in self.tabs.values() {
            for pane_id in Self::attention_pane_ids(tab) {
                panes.push((pane_id, tab.id));
            }
        }
        let mut visible = HashSet::new();
        let mut focused = HashSet::new();
        for (client_id, tab_id) in &self.active_tab_ids {
            if self.watcher_clients.contains_key(client_id)
                || !self.client_host_is_focused(client_id)
            {
                continue;
            }
            if let Some(tab) = self.tabs.get(tab_id) {
                visible.extend(
                    tab.kitty_visible_pane_ids()
                        .into_iter()
                        .map(Into::<zellij_utils::data::PaneId>::into),
                );
                if let Some(active) = tab.get_active_pane_id(*client_id) {
                    focused.insert(active.into());
                }
            }
        }
        (panes, visible, focused)
    }

    fn apply_initial_attention_flags(&mut self, now: u64) {
        let mut flags = vec![];
        for tab in self.tabs.values_mut() {
            for pane_id in tab.get_all_pane_ids() {
                if let Some(pane) = tab.get_pane_with_id_mut(pane_id) {
                    if let Some(initial) = pane.take_initial_attention_flags() {
                        flags.push((pane_id, initial));
                    }
                }
            }
            if let Some(muted) = tab.take_initial_attention_muted() {
                if muted {
                    self.attention.set_tab_muted(tab.id, true, now);
                }
            }
        }
        for (pane_id, (muted, ignore_output)) in flags {
            let pane_id: zellij_utils::data::PaneId = pane_id.into();
            if muted {
                self.attention.set_pane_muted(pane_id, true, now);
            }
            if ignore_output {
                self.attention.set_pane_ignore_output(pane_id, true, now);
            }
        }
    }

    pub(super) fn sync_attention_visibility(&mut self) {
        let now = now_ms();
        self.apply_initial_attention_flags(now);
        let (panes, visible, focused) = self.attention_visibility();
        self.attention.sync_panes(&panes, &visible, &focused, now);
        self.flush_attention(false);
    }

    pub(super) fn process_attention(&mut self) {
        let now = now_ms();
        let mut signals = vec![];
        let mut typed = vec![];
        for tab in self.tabs.values_mut() {
            signals.extend(tab.pending_pane_signals.drain(..));
            typed.extend(tab.take_typed_into());
        }
        for pane_id in typed {
            self.attention.on_user_input(pane_id.into(), now);
        }
        for (pane_id, pane_signals) in signals {
            self.attention.on_signals(pane_id.into(), pane_signals, now);
        }
        self.flush_attention(true);
    }

    pub(crate) fn note_attention_input(&mut self) {
        let typed: Vec<PaneId> = self
            .tabs
            .values_mut()
            .flat_map(|tab| tab.take_typed_into())
            .collect();
        if typed.is_empty() {
            return;
        }
        let now = now_ms();
        for pane_id in typed {
            self.attention.on_user_input(pane_id.into(), now);
        }
        self.flush_attention(true);
    }

    pub(super) fn attention_output(&mut self, pid: u32) {
        let pane_id = zellij_utils::data::PaneId::Terminal(pid);
        if self.attention.has_pane(&pane_id) {
            let was_unseen = self.attention.unseen_output_since(&pane_id).is_some();
            let redraw = self
                .tabs
                .values()
                .find_map(|tab| tab.get_pane_with_id(PaneId::Terminal(pid)))
                .and_then(|pane| pane.program_resized_at())
                .map(|at| {
                    at.elapsed()
                        < std::time::Duration::from_millis(
                            crate::attention::tracker::RESIZE_OUTPUT_GRACE_MS,
                        )
                })
                .unwrap_or(false);
            self.attention
                .on_output_after_resize(pane_id, now_ms(), redraw);
            if !was_unseen && self.attention.unseen_output_since(&pane_id).is_some() {
                let server_pane_id = PaneId::Terminal(pid);
                for tab in self.tabs.values_mut() {
                    if let Some(pane) = tab.get_pane_with_id_mut(server_pane_id) {
                        pane.mark_unseen_output_start();
                        break;
                    }
                }
            }
        }
    }

    fn apply_attention_markers(&mut self, changed: Vec<zellij_utils::data::PaneId>) {
        let enabled = self.attention.config().frame_markers();
        for pane_id in changed {
            let marker = self.attention.frame_marker(&pane_id);
            let server_pane_id: PaneId = pane_id.into();
            for tab in self.tabs.values_mut() {
                if let Some(pane) = tab.get_pane_with_id_mut(server_pane_id) {
                    pane.set_attention_marker(marker, enabled);
                    break;
                }
            }
        }
    }

    pub(super) fn flush_attention(&mut self, request_render: bool) {
        for (pane_id, delay_ms) in self.attention.take_idle_checks() {
            let _ = self
                .bus
                .senders
                .send_to_background_jobs(BackgroundJob::AttentionIdleCheck(
                    pane_id.into(),
                    delay_ms,
                ));
        }
        let changed: Vec<zellij_utils::data::PaneId> =
            self.attention.take_changed().into_iter().collect();
        let events = self.attention.take_events();
        let has_changes = !changed.is_empty();
        let summary_stale = self.attention.take_summary_stale();
        if has_changes {
            self.apply_attention_markers(changed);
        }
        if !events.is_empty() {
            self.send_attention_events(events);
        }
        if has_changes || summary_stale {
            let _ = self.generate_and_report_pane_state();
            let _ = self.generate_and_report_tab_state();
            self.report_session_attention();
            if request_render {
                let _ = self
                    .bus
                    .senders
                    .send_to_background_jobs(BackgroundJob::RenderToClients);
            }
        }
    }

    fn send_attention_events(&mut self, events: Vec<AttentionEvent>) {
        let updates = events
            .into_iter()
            .map(|event| {
                let event = match event {
                    AttentionEvent::StatusChanged(pane_id, attention) => {
                        Event::PaneAttentionChanged(pane_id, attention)
                    },
                    AttentionEvent::PromptShown(pane_id) => Event::PromptShown(pane_id),
                    AttentionEvent::CommandStarted(pane_id, command) => {
                        Event::CommandStarted(pane_id, command)
                    },
                    AttentionEvent::CommandFinished(pane_id, outcome) => {
                        Event::CommandFinished(pane_id, outcome)
                    },
                };
                (None, None, event)
            })
            .collect();
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::Update(updates));
    }

    pub(super) fn session_attention(&self) -> SessionAttention {
        let mut tabs: Vec<&Tab> = self.tabs.values().collect();
        tabs.sort_by_key(|t| t.position);
        let tabs: Vec<(usize, String, Vec<(zellij_utils::data::PaneId, String)>)> = tabs
            .into_iter()
            .map(|tab| {
                let panes = Self::attention_pane_ids(tab)
                    .into_iter()
                    .map(|pane_id| {
                        let title = tab
                            .get_pane_with_id(pane_id.into())
                            .map(|p| p.current_title())
                            .unwrap_or_default();
                        (pane_id, title)
                    })
                    .collect();
                (tab.id, tab.name.clone(), panes)
            })
            .collect();
        self.attention.session_attention(&tabs)
    }

    pub(super) fn report_session_attention(&mut self) {
        let summary = self.session_attention();
        if self.last_session_attention.as_ref() == Some(&summary) {
            return;
        }
        let host_status = if self.attention.config().host_status() {
            Some(host_program_status(&summary))
        } else {
            None
        };
        self.last_session_attention = Some(summary.clone());
        let _ = self
            .bus
            .senders
            .send_to_background_jobs(BackgroundJob::ReportHostProgramStatus(host_status));
        let _ = self
            .bus
            .senders
            .send_to_background_jobs(BackgroundJob::PeerAttention(
                PeerAttentionJob::LocalChanged(summary),
            ));
    }

    pub(crate) fn set_remote_attention(
        &mut self,
        remote: Vec<(zellij_utils::remote::RemoteHost, String, SessionAttention)>,
    ) {
        self.remote_attention = remote;
        if let Some(global) = self.global_attention.clone() {
            self.set_global_attention(global);
        }
    }

    pub(crate) fn report_client_count_to_remote_service(&self) {
        let count = self.connected_clients.borrow().len();
        let _ = self
            .bus
            .senders
            .send_to_background_jobs(BackgroundJob::Remote(
                crate::remote_service::RemoteJob::Clients(count),
            ));
    }

    pub(crate) fn set_global_attention(&mut self, mut global: GlobalAttention) {
        global = global.with_remote(self.remote_attention.clone());
        global.remote_problems = self.remote_problems.clone();
        let colors = &self.attention.config().tray_badge_colors;
        global.badge_colors = zellij_utils::input::attention::BADGE_STATUSES
            .iter()
            .filter_map(|status| colors.get(*status).map(|rgb| (*status, rgb)))
            .collect();
        if !self.attention.config().enabled() {
            global = global.without_attention();
        }
        if self.global_attention.as_ref() == Some(&global) {
            return;
        }
        self.global_attention = Some(global.clone());
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::GlobalAttentionUpdate(global));
        self.report_session_histories();
    }

    fn fresh_global_attention(&self) -> GlobalAttention {
        let own = self.session_name.clone();
        let mut sessions: Vec<(String, SessionAttention)> = self
            .global_attention
            .as_ref()
            .map(|global| {
                global
                    .local_sessions()
                    .filter(|s| s.name != own)
                    .map(|s| (s.name.clone(), s.attention.clone()))
                    .collect()
            })
            .unwrap_or_default();
        sessions.push((own.clone(), self.session_attention()));
        GlobalAttention::build_with_remote(&own, sessions, self.remote_attention.clone())
    }

    pub(crate) fn set_client_session_history(
        &mut self,
        client_id: ClientId,
        history: SessionHistory,
        arrival: Option<SessionArrival>,
        arrived_from: Option<String>,
    ) {
        self.client_session_histories.insert(
            client_id,
            ClientSessionHistory {
                history,
                arrival,
                arrived_from,
                arrived_at_ms: now_ms(),
            },
        );
        self.report_session_histories();
    }

    pub(crate) fn update_client_session_history(
        &mut self,
        client_id: ClientId,
        history: SessionHistory,
    ) {
        if let Some(entry) = self.client_session_histories.get_mut(&client_id) {
            entry.history = history;
        }
        self.report_session_histories();
    }

    pub(crate) fn session_history_info(&self, client_id: ClientId) -> Option<SessionHistoryInfo> {
        let entry = self.client_session_histories.get(&client_id)?;
        let mut history = entry.history.clone();
        if let Some(global) = self.global_attention.as_ref() {
            history.retain_sessions(|name| {
                !zellij_utils::session_history::is_local(name) || global.has_session(name)
            });
        }
        let mut info = history.info(&self.session_name);
        info.arrived_from = entry.arrived_from.clone();
        info.arrival = entry.arrival.clone();
        info.arrived_at_ms = entry.arrived_at_ms;
        Some(info.for_display())
    }

    pub(crate) fn report_session_histories(&mut self) {
        let client_ids: Vec<ClientId> = self.client_session_histories.keys().copied().collect();
        let mut updates = vec![];
        for client_id in client_ids {
            let Some(info) = self.session_history_info(client_id) else {
                continue;
            };
            if self.last_session_history_infos.get(&client_id) != Some(&info) {
                self.last_session_history_infos
                    .insert(client_id, info.clone());
                updates.push((client_id, info));
            }
        }
        for (client_id, info) in updates {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::SessionHistoryUpdate(client_id, info));
        }
    }

    fn is_this_session(&self, session: Option<&str>) -> bool {
        match session {
            None => true,
            Some(name) => name == self.session_name,
        }
    }

    pub(crate) fn go_to_session_pane(
        &mut self,
        client_id: ClientId,
        session: &str,
        pane_id: zellij_utils::data::PaneId,
    ) -> bool {
        if self.is_this_session(Some(session)) {
            return self
                .focus_pane_with_id(pane_id.into(), true, false, client_id)
                .is_ok();
        }
        let (id, is_plugin) = match pane_id {
            PaneIdUtils::Terminal(id) => (id, false),
            PaneIdUtils::Plugin(id) => (id, true),
        };
        let connect_to_session = ConnectToSession {
            name: Some(session.to_owned()),
            pane_id: Some((id, is_plugin)),
            switch_context: Some(SwitchContext {
                arrival: Some(SessionArrival::Attention { pane_id }),
                ..Default::default()
            }),
            ..Default::default()
        };
        self.bus
            .senders
            .send_to_server(ServerInstruction::SwitchSession(
                connect_to_session,
                client_id,
                None,
            ))
            .is_ok()
    }

    pub(crate) fn go_to_next_attention(&mut self, client_id: ClientId) -> bool {
        let global = self.fresh_global_attention();
        let focused: Option<zellij_utils::data::PaneId> = self
            .get_active_tab(client_id)
            .ok()
            .and_then(|tab| tab.get_active_pane_id(client_id))
            .map(|p| p.into());
        let Some(next) = global
            .next_counted_after(&self.session_name, focused.as_ref())
            .cloned()
        else {
            return false;
        };
        if let Some(host) = next.host.as_ref() {
            return self
                .bus
                .senders
                .send_to_background_jobs(BackgroundJob::Remote(
                    crate::remote_service::RemoteJob::Command {
                        client_id,
                        command: zellij_utils::remote::RemoteCommand::Switch {
                            url: host.url.clone(),
                            session: next.session.clone(),
                            pane_id: Some(next.item.pane_id),
                        },
                    },
                ))
                .is_ok();
        }
        self.go_to_session_pane(client_id, &next.session, next.item.pane_id)
    }

    pub(crate) fn mark_pane_seen(
        &mut self,
        session: Option<String>,
        pane_id: Option<zellij_utils::data::PaneId>,
        client_id: ClientId,
    ) -> bool {
        if self.is_this_session(session.as_deref()) {
            let Some(pane_id) = self.attention_target_pane(pane_id, client_id) else {
                return false;
            };
            let marked = self.attention.mark_seen(pane_id, now_ms());
            self.flush_attention(true);
            return marked;
        }
        let (Some(session), Some(pane_id)) = (session, pane_id) else {
            return false;
        };
        self.remote_actions.send(
            &session,
            vec![Action::MarkPaneSeen {
                session: Some(session.clone()),
                pane_id: Some(pane_id),
            }],
        );
        true
    }

    pub(crate) fn mark_all_seen(&mut self, session: Option<String>, this_session: bool) {
        let session = if this_session {
            Some(self.session_name.clone())
        } else {
            session
        };
        match session {
            Some(session) if !self.is_this_session(Some(&session)) => {
                self.remote_actions.send(
                    &session,
                    vec![Action::MarkAllSeen {
                        session: Some(session.clone()),
                        this_session: false,
                    }],
                );
            },
            Some(_) => {
                self.attention.mark_all_seen(now_ms());
                self.flush_attention(true);
            },
            None => {
                self.attention.mark_all_seen(now_ms());
                self.flush_attention(true);
                let own = self.session_name.clone();
                let others: Vec<String> = self
                    .global_attention
                    .as_ref()
                    .map(|global| {
                        global
                            .local_sessions()
                            .filter(|s| s.name != own)
                            .map(|s| s.name.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                for other in others {
                    self.remote_actions.send(
                        &other,
                        vec![Action::MarkAllSeen {
                            session: Some(other.clone()),
                            this_session: false,
                        }],
                    );
                }
            },
        }
    }

    fn write_to_local_pane(
        &mut self,
        pane_id: zellij_utils::data::PaneId,
        key: Option<KeyWithModifier>,
        bytes: Vec<u8>,
    ) -> bool {
        let server_pane_id: PaneId = pane_id.into();
        let is_kitty = key.is_some();
        for tab in self.tabs.values_mut() {
            if tab.has_pane_with_pid(&server_pane_id) {
                return tab
                    .write_to_pane_id(&key, bytes, is_kitty, server_pane_id, None, None)
                    .is_ok();
            }
        }
        false
    }

    pub(crate) fn session_pane_command(
        &mut self,
        session_name: Option<String>,
        command: SessionPaneCommand,
        client_id: ClientId,
    ) -> bool {
        if self.is_this_session(session_name.as_deref()) {
            let handled = match command {
                SessionPaneCommand::MarkSeen(pane_id) => {
                    self.mark_pane_seen(None, Some(pane_id), client_id)
                },
                SessionPaneCommand::Write(pane_id, bytes) => {
                    self.write_to_local_pane(pane_id, None, bytes)
                },
                SessionPaneCommand::Key(pane_id, key) => {
                    let bytes = key
                        .serialize_kitty()
                        .map(|s| s.into_bytes())
                        .unwrap_or_default();
                    self.write_to_local_pane(pane_id, Some(key), bytes)
                },
                SessionPaneCommand::ToggleMute(pane_id) => {
                    self.toggle_pane_mute(Some(pane_id), client_id)
                },
                SessionPaneCommand::ToggleIgnoreOutput(pane_id) => {
                    self.toggle_pane_ignore_output(Some(pane_id), client_id)
                },
                SessionPaneCommand::ToggleWatch(pane_id) => {
                    self.toggle_pane_watch(Some(pane_id), client_id)
                },
                SessionPaneCommand::Focus(pane_id) => {
                    let own = self.session_name.clone();
                    self.go_to_session_pane(client_id, &own, pane_id)
                },
            };
            let _ = self.log_and_report_session_state();
            return handled;
        }
        let Some(session_name) = session_name else {
            return false;
        };
        let action = match command {
            SessionPaneCommand::MarkSeen(pane_id) => Action::MarkPaneSeen {
                session: Some(session_name.clone()),
                pane_id: Some(pane_id),
            },
            SessionPaneCommand::Write(pane_id, bytes) => Action::WriteToPaneId { bytes, pane_id },
            SessionPaneCommand::Key(pane_id, key_with_modifier) => Action::WriteKeyToPaneId {
                key_with_modifier: Some(key_with_modifier),
                pane_id,
            },
            SessionPaneCommand::ToggleMute(pane_id) => Action::MutePaneByPaneId { pane_id },
            SessionPaneCommand::ToggleIgnoreOutput(pane_id) => {
                Action::IgnorePaneOutputByPaneId { pane_id }
            },
            SessionPaneCommand::ToggleWatch(pane_id) => Action::WatchPaneByPaneId { pane_id },
            SessionPaneCommand::Focus(pane_id) => {
                return self.go_to_session_pane(client_id, &session_name, pane_id);
            },
        };
        self.remote_actions.send(&session_name, vec![action]);
        true
    }

    pub(super) fn resolve_session_history_context_menu_entries(
        &self,
        entries: Vec<ContextMenuEntry>,
        client_id: ClientId,
    ) -> Vec<ContextMenuEntry> {
        let previous = self
            .session_history_info(client_id)
            .and_then(|info| info.previous);
        entries
            .into_iter()
            .filter_map(|entry| match entry {
                ContextMenuEntry::Item {
                    label,
                    actions,
                    toggled_label,
                } if actions
                    .iter()
                    .any(|a| matches!(a, ContextMenuAction::Action(Action::ToggleSession))) =>
                {
                    let previous = previous.as_ref()?;
                    let label = if label.contains("{}") {
                        label.replace("{}", &sanitize_display_text(previous))
                    } else {
                        format!("{} {}", label, sanitize_display_text(previous))
                    };
                    Some(ContextMenuEntry::Item {
                        label,
                        actions,
                        toggled_label,
                    })
                },
                other => Some(other),
            })
            .collect()
    }

    fn attention_target_pane(
        &self,
        pane_id: Option<zellij_utils::data::PaneId>,
        client_id: ClientId,
    ) -> Option<zellij_utils::data::PaneId> {
        match pane_id {
            Some(PaneIdUtils::Terminal(id)) => Some(PaneIdUtils::Terminal(id)),
            Some(PaneIdUtils::Plugin(_)) => None,
            None => self
                .get_active_tab(client_id)
                .ok()
                .and_then(|tab| tab.get_active_pane_id(client_id))
                .filter(|p| matches!(p, PaneId::Terminal(_)))
                .map(|p| p.into()),
        }
    }

    pub(super) fn toggle_pane_mute(
        &mut self,
        pane_id: Option<zellij_utils::data::PaneId>,
        client_id: ClientId,
    ) -> bool {
        let Some(pane_id) = self.attention_target_pane(pane_id, client_id) else {
            return false;
        };
        let muted = !self.attention.pane_is_muted(&pane_id);
        self.attention.set_pane_muted(pane_id, muted, now_ms());
        self.flush_attention(true);
        true
    }

    pub(super) fn toggle_pane_ignore_output(
        &mut self,
        pane_id: Option<zellij_utils::data::PaneId>,
        client_id: ClientId,
    ) -> bool {
        let Some(pane_id) = self.attention_target_pane(pane_id, client_id) else {
            return false;
        };
        let ignore = !self.attention.pane_ignores_output(&pane_id);
        self.attention
            .set_pane_ignore_output(pane_id, ignore, now_ms());
        self.flush_attention(true);
        true
    }

    pub(super) fn toggle_pane_watch(
        &mut self,
        pane_id: Option<zellij_utils::data::PaneId>,
        client_id: ClientId,
    ) -> bool {
        let Some(pane_id) = self.attention_target_pane(pane_id, client_id) else {
            return false;
        };
        let watched = !self.attention.pane_is_watched(&pane_id);
        self.attention.set_pane_watched(pane_id, watched, now_ms());
        self.flush_attention(true);
        true
    }

    pub(super) fn arm_pane_watch(&mut self, pane_id: zellij_utils::data::PaneId) {
        self.attention.add_pane(pane_id, now_ms());
        self.attention.set_pane_watched(pane_id, true, now_ms());
        self.flush_attention(true);
    }

    pub(super) fn toggle_tab_mute(&mut self, tab_id: Option<usize>, client_id: ClientId) -> bool {
        let tab_id = match tab_id {
            Some(tab_id) => self.tabs.get(&tab_id).map(|t| t.id),
            None => self.get_active_tab(client_id).ok().map(|t| t.id),
        };
        let Some(tab_id) = tab_id else {
            return false;
        };
        let muted = !self.attention.tab_is_muted(tab_id);
        self.attention.set_tab_muted(tab_id, muted, now_ms());
        self.flush_attention(true);
        true
    }

    pub(super) fn toggle_session_mute(&mut self) {
        let muted = !self.attention.session_is_muted();
        self.attention.set_session_muted(muted, now_ms());
        self.flush_attention(true);
    }

    pub(super) fn attention_idle_check(&mut self, pane_id: zellij_utils::data::PaneId) {
        self.attention.idle_check(pane_id, now_ms());
        self.flush_attention(true);
    }

    pub(super) fn attention_foreground_changed(
        &mut self,
        pane_id: zellij_utils::data::PaneId,
        command: Option<String>,
    ) {
        if !self.attention.has_pane(&pane_id) {
            return;
        }
        self.attention
            .foreground_changed(pane_id, command, now_ms());
        self.flush_attention(true);
    }

    pub(super) fn attention_notification(&mut self, pid: u32, title: String, body: String) {
        let pane_id = zellij_utils::data::PaneId::Terminal(pid);
        self.attention
            .on_notification(pane_id, title, body, now_ms());
        self.flush_attention(true);
    }

    pub(super) fn attention_command_pane_started(&mut self, pid: u32, command: Option<String>) {
        let pane_id = zellij_utils::data::PaneId::Terminal(pid);
        self.attention
            .command_pane_started(pane_id, command, now_ms());
        self.flush_attention(true);
    }

    pub(super) fn attention_pane_exited(&mut self, pane_id: PaneId, exit_status: Option<i32>) {
        if let PaneId::Terminal(_) = pane_id {
            self.attention
                .pane_exited(pane_id.into(), exit_status, now_ms());
            self.flush_attention(true);
        }
    }

    pub(super) fn reconfigure_attention(
        &mut self,
        config: zellij_utils::input::attention::AttentionConfig,
    ) {
        if self.attention.config() == &config {
            return;
        }
        let host_status_changed = self.attention.config().host_status() != config.host_status();
        self.attention.set_config(config, now_ms());
        let all: Vec<zellij_utils::data::PaneId> = self
            .tabs
            .values()
            .flat_map(|t| Self::attention_pane_ids(t))
            .collect();
        self.apply_attention_markers(all);
        if host_status_changed {
            self.last_session_attention = None;
        }
        self.flush_attention(true);
        self.report_session_attention();
        if let Some(global) = self.global_attention.clone() {
            self.set_global_attention(global);
        }
    }

    fn context_menu_toggle_is_on(
        &self,
        actions: &[ContextMenuAction],
        context: &ContextMenuContext,
    ) -> bool {
        let clicked_pane = context
            .target_pane_id()
            .filter(|p| matches!(p, PaneIdUtils::Terminal(_)));
        let clicked_tab = context.tab_id;
        let focused_pane = self
            .get_active_tab(context.client_id)
            .ok()
            .and_then(|tab| tab.get_active_pane_id(context.client_id))
            .map(|p| p.into());
        let active_tab = self
            .get_active_tab(context.client_id)
            .ok()
            .map(|tab| tab.id);
        let clicked_any_pane = context.target_pane_id().map(PaneId::from);
        let clicked_pane_is_fullscreen = || {
            let Some(pane_id) = clicked_any_pane else {
                return false;
            };
            self.tabs
                .values()
                .find(|tab| tab.get_pane_with_id(pane_id).is_some())
                .map(|tab| tab.fullscreen_pane_id() == Some(pane_id))
                .unwrap_or(false)
        };
        actions.iter().any(|action| match action {
            ContextMenuAction::ClickedPane(ClickedPaneAction::ToggleFocusFullscreen) => {
                clicked_pane_is_fullscreen()
            },
            ContextMenuAction::ClickedPane(ClickedPaneAction::ToggleEmbedOrFloating) => {
                context.pane_is_floating
            },
            ContextMenuAction::ClickedPane(ClickedPaneAction::ToggleMute) => clicked_pane
                .map(|p| self.attention.pane_is_muted(&p))
                .unwrap_or(false),
            ContextMenuAction::ClickedPane(ClickedPaneAction::ToggleIgnoreOutput) => clicked_pane
                .map(|p| self.attention.pane_ignores_output(&p))
                .unwrap_or(false),
            ContextMenuAction::ClickedPane(ClickedPaneAction::ToggleWatch) => clicked_pane
                .map(|p| self.attention.pane_is_watched(&p))
                .unwrap_or(false),
            ContextMenuAction::ClickedTab(ClickedTabAction::Mute) => clicked_tab
                .map(|t| self.attention.tab_is_muted(t))
                .unwrap_or(false),
            ContextMenuAction::Action(Action::MutePane) => focused_pane
                .map(|p| self.attention.pane_is_muted(&p))
                .unwrap_or(false),
            ContextMenuAction::Action(Action::MutePaneByPaneId { pane_id }) => {
                self.attention.pane_is_muted(pane_id)
            },
            ContextMenuAction::Action(Action::IgnorePaneOutput) => focused_pane
                .map(|p| self.attention.pane_ignores_output(&p))
                .unwrap_or(false),
            ContextMenuAction::Action(Action::IgnorePaneOutputByPaneId { pane_id }) => {
                self.attention.pane_ignores_output(pane_id)
            },
            ContextMenuAction::Action(Action::WatchPane) => focused_pane
                .map(|p| self.attention.pane_is_watched(&p))
                .unwrap_or(false),
            ContextMenuAction::Action(Action::WatchPaneByPaneId { pane_id }) => {
                self.attention.pane_is_watched(pane_id)
            },
            ContextMenuAction::Action(Action::MuteTab) => active_tab
                .map(|t| self.attention.tab_is_muted(t))
                .unwrap_or(false),
            ContextMenuAction::Action(Action::MuteTabByTabId { id }) => {
                self.attention.tab_is_muted(*id as usize)
            },
            ContextMenuAction::Action(Action::MuteSession) => self.attention.session_is_muted(),
            ContextMenuAction::ClickedPane(ClickedPaneAction::ToggleStackListOrientation) => {
                clicked_any_pane
                    .map(|pane_id| self.stack_titles_are_in_a_row(pane_id))
                    .unwrap_or(false)
            },
            ContextMenuAction::Action(Action::ToggleStackListOrientationByPaneId { pane_id }) => {
                self.stack_titles_are_in_a_row((*pane_id).into())
            },
            _ => false,
        })
    }

    fn stack_titles_are_in_a_row(&self, pane_id: PaneId) -> bool {
        self.tabs.values().any(|tab| {
            tab.stack_list_orientation_of_member(&pane_id)
                == Some(zellij_utils::input::options::StackListOrientation::Horizontal)
        })
    }

    pub(super) fn resolve_toggled_context_menu_labels(
        &self,
        entries: Vec<ContextMenuEntry>,
        context: &ContextMenuContext,
    ) -> Vec<ContextMenuEntry> {
        entries
            .into_iter()
            .map(|entry| match entry {
                ContextMenuEntry::Item {
                    label,
                    actions,
                    toggled_label: Some(toggled_label),
                } => {
                    let label = if self.context_menu_toggle_is_on(&actions, context) {
                        toggled_label
                    } else {
                        label
                    };
                    ContextMenuEntry::Item {
                        label,
                        actions,
                        toggled_label: None,
                    }
                },
                other => other,
            })
            .collect()
    }
}

use zellij_utils::data::PaneId as PaneIdUtils;

fn idle_host_status() -> HostProgramStatus {
    HostProgramStatus {
        state: "idle".to_owned(),
        kind: None,
        progress: None,
        msg: String::new(),
    }
}

pub fn host_program_status(summary: &SessionAttention) -> HostProgramStatus {
    let Some(top) = summary.items.iter().find(|item| {
        !item.attention.is_muted()
            && item.attention.status.is_counted()
            && (item.attention.status != AttentionStatus::Working
                || matches!(
                    item.attention.source,
                    Some(AttentionSource::ProgramStatus) | Some(AttentionSource::CommandPane)
                ))
    }) else {
        return idle_host_status();
    };
    let state = match top.attention.status {
        AttentionStatus::NeedsYou => "blocked",
        AttentionStatus::Failed => "error",
        AttentionStatus::Done => "done",
        AttentionStatus::Working => "working",
        _ => return idle_host_status(),
    };
    let kind = if top.attention.status == AttentionStatus::NeedsYou {
        top.attention
            .detail
            .kind
            .map(|k: BlockedKind| k.as_str().to_owned())
    } else {
        None
    };
    let progress = if matches!(
        top.attention.status,
        AttentionStatus::NeedsYou | AttentionStatus::Working
    ) {
        top.attention.detail.progress
    } else {
        None
    };
    let mut item = top.clone();
    item.attention = item.attention.without_command_text();
    HostProgramStatus {
        state: state.to_owned(),
        kind,
        progress,
        msg: item.label(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zellij_utils::attention::{AttentionItem, MuteScope, PaneAttention};

    fn item(status: AttentionStatus, source: AttentionSource, text: &str) -> AttentionItem {
        AttentionItem {
            pane_id: PaneIdUtils::Terminal(1),
            tab_id: 0,
            tab_name: "api".to_owned(),
            pane_title: "claude".to_owned(),
            attention: PaneAttention {
                status,
                source: Some(source),
                text: text.to_owned(),
                ..Default::default()
            },
        }
    }

    #[test]
    fn nothing_to_report_is_idle() {
        let status = host_program_status(&SessionAttention::default());
        assert_eq!(status.state, "idle");
        assert_eq!(status.msg, "");
    }

    #[test]
    fn the_highest_item_is_reported_without_command_text() {
        let summary = SessionAttention {
            items: vec![item(
                AttentionStatus::Failed,
                AttentionSource::ShellCommand,
                "exited 1: cargo build",
            )],
            ..Default::default()
        };
        let status = host_program_status(&summary);
        assert_eq!(status.state, "error");
        assert_eq!(status.msg, "api › claude: exited 1");
    }

    #[test]
    fn shell_commands_running_and_muted_items_are_not_reported() {
        let mut muted = item(
            AttentionStatus::NeedsYou,
            AttentionSource::ProgramStatus,
            "needs approval",
        );
        muted.attention.muted = Some(MuteScope::Pane);
        let summary = SessionAttention {
            items: vec![
                muted,
                item(
                    AttentionStatus::Working,
                    AttentionSource::ShellCommand,
                    "running: vim",
                ),
            ],
            ..Default::default()
        };
        assert_eq!(host_program_status(&summary).state, "idle");
    }

    #[test]
    fn blocked_programs_report_their_kind() {
        let mut blocked = item(
            AttentionStatus::NeedsYou,
            AttentionSource::ProgramStatus,
            "needs approval: Allow edit?",
        );
        blocked.attention.detail.kind = Some(BlockedKind::Permission);
        let summary = SessionAttention {
            items: vec![blocked],
            ..Default::default()
        };
        let status = host_program_status(&summary);
        assert_eq!(status.state, "blocked");
        assert_eq!(status.kind.as_deref(), Some("permission"));
        assert_eq!(status.msg, "api › claude: needs approval: Allow edit?");
    }
}
