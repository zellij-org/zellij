//! DevTools: diagnostics for Zellij sessions, from the Diagnostics API
//! (`request_diagnostics`) and the plugin API trace.

mod health;
mod memory;
mod plugins;
mod session;
mod table;
mod tabs;
mod threads;
mod ui;

use std::collections::BTreeMap;
use std::ops::Range;

use zellij_tile::prelude::*;

use table::{MouseResult, TableState};
use tabs::{PluginsPage, Tab};
use ui::Hint;

/// Every permission DevTools uses, requested in one call: a second
/// `request_permission` replaces the first set.
const PERMISSIONS: [PermissionType; 2] = [
    PermissionType::ReadApplicationState,
    PermissionType::ReadDiagnostics,
];

/// The events DevTools always needs. `PluginApiTrace` comes and goes with
/// the views that show it.
const SUBSCRIPTIONS: [EventType; 8] = [
    EventType::PermissionRequestResult,
    EventType::TabUpdate,
    EventType::PaneUpdate,
    EventType::Visible,
    EventType::Timer,
    EventType::Key,
    EventType::Mouse,
    EventType::Diagnostics,
];

/// Diagnostics are pulled, so they're polled on this timer while DevTools is
/// visible.
const POLL_SECS: f64 = 2.0;

/// A trace batch arrives every 250 ms, and redrawing the live views for each
/// one cost more than recording the trace. A new batch redraws them only this
/// long after the last redraw; one held back shows at the next redraw, which
/// the diagnostics report brings every `POLL_SECS` at the latest.
const TRACE_REDRAW_MS: u64 = 1_000;

/// A table that takes the cursor keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableId {
    /// The health checks or the panes.
    Overview(usize),
    Scrollback,
    Plugins,
    Errors,
    Trace,
    Summary,
    /// Queues, clients or plugin executor threads.
    Threads(usize),
}

/// Each table's cursor, scroll position, sort and filter, kept while other
/// views are open.
#[derive(Default)]
struct Tables {
    /// The health checks and the panes.
    overview: [TableState; 2],
    scrollback: TableState,
    plugins: TableState,
    errors: TableState,
    trace: TableState,
    summary: TableState,
    /// Queues, clients and plugin executor threads.
    threads: [TableState; 3],
}

impl Tables {
    fn get(&self, id: TableId) -> &TableState {
        match id {
            TableId::Overview(table) => &self.overview[table.min(self.overview.len() - 1)],
            TableId::Scrollback => &self.scrollback,
            TableId::Plugins => &self.plugins,
            TableId::Errors => &self.errors,
            TableId::Trace => &self.trace,
            TableId::Summary => &self.summary,
            TableId::Threads(table) => &self.threads[table.min(self.threads.len() - 1)],
        }
    }

    fn get_mut(&mut self, id: TableId) -> &mut TableState {
        match id {
            TableId::Overview(table) => {
                let last = self.overview.len() - 1;
                &mut self.overview[table.min(last)]
            },
            TableId::Scrollback => &mut self.scrollback,
            TableId::Plugins => &mut self.plugins,
            TableId::Errors => &mut self.errors,
            TableId::Trace => &mut self.trace,
            TableId::Summary => &mut self.summary,
            TableId::Threads(table) => {
                let last = self.threads.len() - 1;
                &mut self.threads[table.min(last)]
            },
        }
    }
}

#[derive(Default)]
struct DevTools {
    tab: Tab,
    plugins_page: PluginsPage,
    /// `None` while the permission prompt is open.
    permission: Option<PermissionStatus>,
    zellij_version: String,
    ids: Option<PluginIds>,
    tabs: Vec<TabInfo>,
    panes: PaneManifest,
    /// Its floating panes are hidden, or another tab is shown. Diagnostics
    /// aren't polled meanwhile, since nothing shows them; the trace keeps
    /// recording, so it covers what ran while DevTools was out of sight.
    hidden: bool,
    poll_timer: PollTimer,
    events_received: u64,
    tables: Tables,
    /// The Overview table with the cursor: the health checks or the panes.
    overview_focus: usize,
    /// The line of the open health check details' `Go to` link.
    check_link: Option<usize>,
    /// The Threads & Clients table with the cursor.
    threads_focus: usize,
    /// The details panel is open, under every table.
    details: bool,
    /// The focused table's filter, while it's being typed.
    filter_input: Option<TextInput>,
    /// The Trace view shows only commands that didn't succeed.
    trace_failures_only: bool,
    /// The Trace view shows only this plugin's commands.
    trace_plugin: Option<u32>,
    /// Where the last render drew each tab, and each Plugins view.
    tab_hits: Vec<(Tab, Range<usize>)>,
    page_hits: Vec<(PluginsPage, Range<usize>)>,
    diagnostics: Option<DiagnosticsReport>,
    /// The latest report or trace batch said `redact_diagnostics` is off.
    /// Until one does, DevTools shows the session as it is redacted.
    unredacted: bool,
    /// Shown again while unredacted: the policy may have changed while
    /// DevTools was out of sight, so nothing it holds is drawn until the
    /// next report or trace batch says.
    confirming_redaction: bool,
    trace: plugins::TraceLog,
    load: plugins::LoadLog,
    /// Subscribed to `PluginApiTrace`: only while the Trace or Summary view
    /// is open.
    trace_subscribed: bool,
    /// When the last render ran, on `monotonic_ms`.
    rendered_at_ms: u64,
}

register_plugin!(DevTools);

impl ZellijPlugin for DevTools {
    fn load(&mut self, _configuration: BTreeMap<String, String>) {
        self.zellij_version = get_zellij_version();
        self.ids = Some(get_plugin_ids());
        request_permission(&PERMISSIONS);
        subscribe(&SUBSCRIPTIONS);
    }

    fn update(&mut self, event: Event) -> bool {
        self.events_received += 1;
        let on_overview = self.tab == Tab::Overview;
        match event {
            Event::PermissionRequestResult(status) => {
                self.permission = Some(status);
                // Hidden, the poll waits until DevTools is shown again.
                if self.polls() {
                    self.poll_diagnostics();
                    self.arm_timer();
                }
                self.update_trace_subscription();
                !self.hidden
            },
            // Hidden, DevTools keeps what it hears up to date, but draws
            // nothing: showing it again draws it.
            Event::TabUpdate(tabs) => {
                self.tabs = tabs;
                on_overview && !self.hidden
            },
            Event::PaneUpdate(panes) => {
                self.panes = panes;
                on_overview && !self.hidden
            },
            Event::Visible(visible) => {
                self.hidden = !visible;
                if visible && self.unredacted {
                    self.confirming_redaction = true;
                }
                if self.polls() {
                    // Fresh numbers right away, then on the timer again.
                    self.poll_diagnostics();
                    self.arm_timer();
                }
                visible
            },
            Event::Timer(_) => {
                if !self.poll_timer.fired(monotonic_ms()) {
                    return false;
                }
                if self.polls() {
                    self.poll_diagnostics();
                    self.arm_timer();
                }
                false
            },
            Event::Diagnostics(report) => {
                self.follow_redaction(report.redacted);
                self.diagnostics = Some(report);
                !self.hidden
            },
            Event::PluginApiTrace(batch) => {
                if self.follow_redaction(batch.redacted) && self.polls() {
                    // The report it forgot, again, redacted.
                    self.poll_diagnostics();
                }
                self.load.push(&batch, monotonic_ms());
                self.trace.push(batch);
                // Hidden, it keeps the records, but draws nothing.
                !self.hidden
                    && self.watches_trace()
                    && trace_redraw_due(monotonic_ms(), self.rendered_at_ms)
            },
            Event::Key(key) => self.handle_key(key),
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            _ => false,
        }
    }

    fn render(&mut self, rows: usize, cols: usize) {
        self.rendered_at_ms = monotonic_ms();
        match self.permission {
            None => return ui::message("Waiting for permission to read session state…", cols),
            Some(PermissionStatus::Denied) => {
                return ui::message(
                    "Permission denied: DevTools can't read session state without it.",
                    cols,
                );
            },
            Some(PermissionStatus::Granted) => {},
        }

        self.tab_hits = ui::tab_bar(self.tab, cols);
        self.page_hits = if self.tab == Tab::Plugins {
            ui::plugins_pages(
                self.plugins_page,
                &PluginsPage::ALL,
                self.error_count(),
                cols,
            )
        } else {
            vec![]
        };
        // Line 0 is the tab bar, line 1 the Plugins tab's views, the last
        // line the footer.
        let (body_y, body_rows) = (2, rows.saturating_sub(3));
        self.check_link = None;
        if self.confirming_redaction {
            ui::body_message("Checking whether diagnostics are redacted…", body_y, cols);
        } else {
            self.render_body(body_y, body_rows, cols);
        }
        let shown = self.focused().len();
        match &mut self.filter_input {
            Some(input) => {
                input.set_match_count(Some(shown));
                ui::filter_footer(input, rows, cols);
            },
            None => ui::footer(&self.hints(), self.status().as_deref(), rows, cols),
        }
    }
}

impl DevTools {
    /// The open tab, and the Plugins tab's open view.
    fn render_body(&mut self, body_y: usize, body_rows: usize, cols: usize) {
        match self.tab {
            Tab::Overview => self.render_overview(body_y, body_rows, cols),
            Tab::Memory => self.render_memory(body_y, body_rows, cols),
            Tab::Plugins => match self.plugins_page {
                PluginsPage::Memory => self.render_plugins(body_y, body_rows, cols),
                PluginsPage::Errors => self.render_plugin_errors(body_y, body_rows, cols),
                PluginsPage::Trace => self.render_plugin_trace(body_y, body_rows, cols),
                PluginsPage::Summary => self.render_plugin_summary(body_y, body_rows, cols),
            },
            Tab::Threads => self.render_threads(body_y, body_rows, cols),
        }
    }

    fn handle_key(&mut self, key: KeyWithModifier) -> bool {
        if let Some(handled) = self.handle_filter_key(&key) {
            return handled;
        }
        if key.is_key_with_shift_modifier(BareKey::Tab) {
            return self.select(self.tab.prev());
        }
        // Terminals send Shift+o either way.
        if key.bare_key == BareKey::Char('O') || key.is_key_with_shift_modifier(BareKey::Char('o'))
        {
            return self.focused_table().reverse_sort();
        }
        if !key.has_no_modifiers() {
            return false;
        }
        let on_plugins = self.tab == Tab::Plugins;
        match key.bare_key {
            BareKey::Tab => self.select(self.tab.next()),
            BareKey::Down | BareKey::Char('j') => self.move_cursor(1),
            BareKey::Up | BareKey::Char('k') => self.move_cursor(-1),
            BareKey::PageDown => {
                self.focused_table().page_by(1);
                true
            },
            BareKey::PageUp => {
                self.focused_table().page_by(-1);
                true
            },
            BareKey::Home => {
                self.focused_table().home();
                true
            },
            BareKey::End => {
                self.focused_table().end();
                true
            },
            BareKey::Enter => {
                self.details = !self.details;
                true
            },
            BareKey::Char('g') if self.selected_check().is_some() => self
                .selected_check()
                .is_some_and(|check| self.open_check(&check)),
            BareKey::Char('o') => self.focused_table().cycle_sort(),
            BareKey::Char('/') if self.filters() => {
                let filter = self.focused().filter().to_string();
                self.filter_input = Some(
                    TextInput::new(filter)
                        .label("Filter")
                        .placeholder("text in any column")
                        .search_mode()
                        .focused(),
                );
                true
            },
            BareKey::Char('f') if self.on_trace() => {
                self.trace_failures_only = !self.trace_failures_only;
                true
            },
            BareKey::Char('i') if self.on_trace() => self.toggle_trace_plugin(),
            BareKey::Right | BareKey::Char('l') if on_plugins => self.step_plugins_page(1),
            BareKey::Left | BareKey::Char('h') if on_plugins => self.step_plugins_page(-1),
            BareKey::Char('p') if self.on_trace() => {
                self.trace.paused = !self.trace.paused;
                true
            },
            BareKey::Char('c') if self.on_trace() => {
                self.trace.clear();
                self.tables.trace = TableState::default();
                true
            },
            BareKey::Char(c) if on_plugins && PluginsPage::from_key(c).is_some() => {
                PluginsPage::from_key(c).is_some_and(|page| self.show_plugins_page(page))
            },
            BareKey::Char(c) => Tab::from_digit(c).is_some_and(|tab| self.select(tab)),
            BareKey::Esc if self.details => {
                self.details = false;
                true
            },
            BareKey::Esc if !self.focused().filter().is_empty() => {
                self.focused_table().set_filter("");
                true
            },
            BareKey::Esc => {
                close_self();
                false
            },
            _ => false,
        }
    }

    /// Clicks on tabs, views and rows; double clicks on rows open or close
    /// the details; the wheel scrolls a table, or moves the cursor if the
    /// terminal doesn't say where the pointer is.
    fn handle_mouse(&mut self, mouse: Mouse) -> bool {
        if let Some(input) = &mut self.filter_input {
            if input.handle_mouse(mouse).is_handled() {
                return true;
            }
        }
        if let Mouse::LeftClick(line, column) = mouse {
            let tab = self
                .tab_hits
                .iter()
                .find(|(_, columns)| line == 0 && columns.contains(&column))
                .map(|(tab, _)| *tab);
            if let Some(tab) = tab {
                return self.select(tab);
            }
            let page = self
                .page_hits
                .iter()
                .find(|(_, columns)| line == 1 && columns.contains(&column))
                .map(|(page, _)| *page);
            if let Some(page) = page {
                return self.show_plugins_page(page);
            }
            if line >= 0 && self.check_link == Some(line as usize) {
                if let Some(check) = self.selected_check() {
                    return self.open_check(&check);
                }
            }
        }
        match self.table_mouse(mouse) {
            MouseResult::Clicked => {
                if matches!(mouse, Mouse::DoubleClick(..)) {
                    self.details = !self.details;
                }
                true
            },
            MouseResult::Handled => true,
            MouseResult::NotHandled => match mouse {
                Mouse::ScrollUp(lines) => self.move_cursor(-(lines.max(1) as isize)),
                Mouse::ScrollDown(lines) => self.move_cursor(lines.max(1) as isize),
                _ => false,
            },
        }
    }

    /// Hands a mouse event to the open view's tables.
    fn table_mouse(&mut self, mouse: Mouse) -> MouseResult {
        match self.tab {
            Tab::Overview => {
                mouse_across(&mut self.tables.overview, &mut self.overview_focus, mouse)
            },
            Tab::Threads => mouse_across(&mut self.tables.threads, &mut self.threads_focus, mouse),
            _ => self.focused_table().handle_mouse(mouse),
        }
    }

    /// Keys while a filter is being typed: the input takes them first, and
    /// the arrow and page keys still move the cursor. `None` when no filter
    /// is being typed, or for a key the input leaves to the table.
    fn handle_filter_key(&mut self, key: &KeyWithModifier) -> Option<bool> {
        let response = self.filter_input.as_mut()?.handle_key(key);
        match response {
            UiResponse::Changed(UiValue::Text(filter)) => self.focused_table().set_filter(&filter),
            UiResponse::Submitted(_) | UiResponse::Cancelled => self.filter_input = None,
            UiResponse::NotHandled => {
                let moves = matches!(
                    key.bare_key,
                    BareKey::Up | BareKey::Down | BareKey::PageUp | BareKey::PageDown
                );
                return if moves && key.has_no_modifiers() {
                    None
                } else {
                    Some(false)
                };
            },
            _ => {},
        }
        Some(true)
    }

    /// The table that takes the cursor keys in the open view.
    fn focus(&self) -> TableId {
        match (self.tab, self.plugins_page) {
            (Tab::Memory, _) => TableId::Scrollback,
            (Tab::Plugins, PluginsPage::Memory) => TableId::Plugins,
            (Tab::Plugins, PluginsPage::Errors) => TableId::Errors,
            (Tab::Plugins, PluginsPage::Trace) => TableId::Trace,
            (Tab::Plugins, PluginsPage::Summary) => TableId::Summary,
            (Tab::Threads, _) => TableId::Threads(self.threads_focus),
            (Tab::Overview, _) => TableId::Overview(self.overview_focus),
        }
    }

    /// The health check under the cursor, on the Overview.
    fn selected_check(&self) -> Option<health::Check> {
        if self.tab != Tab::Overview || self.overview_focus != 0 {
            return None;
        }
        let area = self.tables.overview[0].selected_key()?;
        self.health_checks()
            .into_iter()
            .find(|check| check.area == area)
    }

    /// Opens the view a health check comes from.
    fn open_check(&mut self, check: &health::Check) -> bool {
        self.select(check.tab);
        if let Some(page) = check.page {
            self.show_plugins_page(page);
        }
        true
    }

    /// The health checks from the Overview's latest report.
    fn health_checks(&self) -> Vec<health::Check> {
        let Some(report) = report_for(self.diagnostics.as_ref(), Tab::Overview) else {
            return vec![];
        };
        let own_plugin = self.ids.as_ref().map(|ids| ids.plugin_id);
        let own_client = self.ids.as_ref().map(|ids| ids.client_id);
        health::checks(report, own_plugin, own_client, now_ms())
    }

    fn focused(&self) -> &TableState {
        self.tables.get(self.focus())
    }

    fn focused_table(&mut self) -> &mut TableState {
        let focus = self.focus();
        self.tables.get_mut(focus)
    }

    /// The Threads & Clients tables share the space, so they don't filter.
    fn filters(&self) -> bool {
        self.tab != Tab::Threads
    }

    /// Shows only the selected command's plugin in the Trace view, or every
    /// plugin again.
    fn toggle_trace_plugin(&mut self) -> bool {
        if self.trace_plugin.take().is_some() {
            return true;
        }
        let seq = self
            .tables
            .trace
            .selected_key()
            .and_then(|key| key.parse::<u64>().ok());
        self.trace_plugin = seq.and_then(|seq| self.trace.plugin_of(seq));
        self.trace_plugin.is_some()
    }

    fn move_cursor(&mut self, delta: isize) -> bool {
        match self.tab {
            Tab::Overview => {
                move_across(&mut self.tables.overview, &mut self.overview_focus, delta)
            },
            Tab::Threads => move_across(&mut self.tables.threads, &mut self.threads_focus, delta),
            _ => {
                self.focused_table().move_by(delta);
                true
            },
        }
    }

    /// The keys that do something on the open view, for the footer.
    fn hints(&self) -> Vec<Hint> {
        let mut hints = vec![];
        let tabs = Tab::ALL.len();
        hints.push(Hint::new(format!("1-{tabs}/Tab"), "tabs", 0));
        if self.tab == Tab::Plugins {
            hints.push(Hint::new("←→", "views", 0));
        }
        hints.push(Hint::new("j/k", "select", 1));
        let enter = if self.details {
            "hide details"
        } else {
            "details"
        };
        hints.push(Hint::new("Enter", enter, 1));
        if let Some(check) = self.selected_check() {
            let view = tabs::view_title(check.tab, check.page);
            hints.push(Hint::new("g", format!("go to {view}"), 1));
        }
        hints.push(Hint::new("PgUp/PgDn", "page", 3));
        if self.focused().sorts() {
            hints.push(Hint::new("o/O", "sort", 2));
        }
        if self.filters() {
            hints.push(Hint::new("/", "filter", 2));
        }
        if self.on_trace() {
            let pause = if self.trace.paused { "resume" } else { "pause" };
            hints.push(Hint::new("p", pause, 1));
            let failures = if self.trace_failures_only {
                "all results"
            } else {
                "failures"
            };
            hints.push(Hint::new("f", failures, 2));
            let plugin = if self.trace_plugin.is_some() {
                "all plugins"
            } else {
                "this plugin"
            };
            hints.push(Hint::new("i", plugin, 2));
            hints.push(Hint::new("c", "clear", 3));
        }
        let esc = if self.details {
            "back"
        } else if !self.focused().filter().is_empty() {
            "clear filter"
        } else {
            "close"
        };
        hints.push(Hint::new("Esc", esc, 1));
        hints
    }

    /// The focused table's filter, or how fresh the open view is, for the
    /// footer.
    fn status(&self) -> Option<String> {
        let table = self.focused();
        if !table.filter().is_empty() {
            return Some(format!(
                "/{} · {} of {}",
                table.filter(),
                table.len(),
                table.total()
            ));
        }
        match (self.tab, self.plugins_page) {
            (Tab::Plugins, PluginsPage::Trace) if self.trace.paused => Some("paused".to_string()),
            (Tab::Plugins, PluginsPage::Trace | PluginsPage::Summary) => Some("live".to_string()),
            _ => Some(format!("refreshed every {POLL_SECS} s")),
        }
    }

    /// Errors logged since the plugins loaded, from the Plugins tab's latest
    /// report: 0 until one with the Plugin errors section arrives.
    fn error_count(&self) -> u64 {
        report_for(self.diagnostics.as_ref(), Tab::Plugins)
            .filter(|report| report.sections.contains(&DiagnosticsSection::PluginErrors))
            .map_or(0, |report| plugins::error_totals(report).1)
    }

    fn on_trace(&self) -> bool {
        self.tab == Tab::Plugins && self.plugins_page == PluginsPage::Trace
    }

    /// The views built from the API trace.
    fn watches_trace(&self) -> bool {
        self.tab == Tab::Plugins
            && matches!(self.plugins_page, PluginsPage::Trace | PluginsPage::Summary)
    }

    fn step_plugins_page(&mut self, delta: isize) -> bool {
        self.show_plugins_page(tabs::step(&PluginsPage::ALL, self.plugins_page, delta))
    }

    fn show_plugins_page(&mut self, page: PluginsPage) -> bool {
        if page == self.plugins_page {
            return false;
        }
        self.plugins_page = page;
        self.update_trace_subscription();
        true
    }

    fn select(&mut self, tab: Tab) -> bool {
        if tab == self.tab {
            return false;
        }
        self.tab = tab;
        self.poll_diagnostics();
        self.update_trace_subscription();
        true
    }

    /// The server traces plugin commands only while some plugin subscribes,
    /// so DevTools subscribes only while its Trace view is open.
    fn update_trace_subscription(&mut self) {
        let wanted = self.permission == Some(PermissionStatus::Granted) && self.watches_trace();
        if wanted == self.trace_subscribed {
            return;
        }
        if wanted {
            subscribe(&[EventType::PluginApiTrace]);
        } else {
            unsubscribe(&[EventType::PluginApiTrace]);
            // Rates over a gap would be wrong; start over next time.
            self.load.clear();
        }
        self.trace_subscribed = wanted;
    }

    /// Diagnostics are polled while DevTools may read them and shows them.
    fn polls(&self) -> bool {
        self.permission == Some(PermissionStatus::Granted) && !self.hidden
    }

    /// Sets the poll timer, unless one is pending or nothing is polled.
    fn arm_timer(&mut self) {
        if self.polls() && self.poll_timer.arm(monotonic_ms()) {
            set_timeout(POLL_SECS);
        }
    }

    /// The session's `redact_diagnostics`, as a report or a trace batch
    /// tells it. When redaction comes back on, everything kept from before,
    /// which can be full, goes: the report every view but the Summary draws
    /// from, and the trace records. Returns whether it did.
    fn follow_redaction(&mut self, redacted: bool) -> bool {
        let forget = redacted && self.unredacted;
        if forget {
            self.diagnostics = None;
            self.trace.clear();
            self.tables.trace = TableState::default();
        }
        self.unredacted = !redacted;
        self.confirming_redaction = false;
        forget
    }

    /// Asks for the report the open tab shows. Called on the poll timer and
    /// when switching tabs, so a tab never waits a full period.
    fn poll_diagnostics(&self) {
        if self.permission == Some(PermissionStatus::Granted) {
            request_diagnostics_with(diagnostics_request(self.tab));
        }
    }

    fn render_overview(&mut self, y: usize, rows: usize, cols: usize) {
        let panes = session::pane_rows(&self.tabs, &self.panes, !self.unredacted);
        let checks = self.health_checks();
        let report = report_for(self.diagnostics.as_ref(), Tab::Overview);
        let unsupported = report.and_then(memory::unsupported_sections);
        let overview = ui::Overview {
            zellij_version: &self.zellij_version,
            ids: self.ids.as_ref(),
            tab_count: self.tabs.len(),
            counts: session::count_panes(&self.panes),
            // Attached clients: `zellij action` and the like connect too.
            client_count: report.map(|report| {
                report
                    .clients
                    .iter()
                    .filter(|client| client.kind != ClientKind::Cli)
                    .count()
            }),
            events_received: self.events_received,
            redacted: !self.unredacted,
            panes: &panes,
            health: &checks,
            waiting_for_report: report.is_none(),
            unsupported: unsupported.as_deref(),
        };
        (self.overview_focus, self.check_link) = ui::overview(
            &overview,
            &mut self.tables.overview,
            self.overview_focus,
            self.details,
            y,
            rows,
            cols,
        );
    }

    fn render_memory(&mut self, y: usize, rows: usize, cols: usize) {
        let report = report_for(self.diagnostics.as_ref(), self.tab);
        let redact = !self.unredacted;
        let panes = report.map(|report| memory::scrollback_rows(report, &self.tabs, redact));
        let unsupported = report.and_then(memory::unsupported_sections);
        let view = report
            .zip(panes.as_deref())
            .map(|(report, panes)| ui::MemoryView {
                summary: report.memory.as_ref().map(memory::summary),
                panes,
                unsupported: unsupported.as_deref(),
            });
        ui::memory(
            view.as_ref(),
            &mut self.tables.scrollback,
            self.details,
            y,
            rows,
            cols,
        );
    }

    fn render_plugins(&mut self, y: usize, rows: usize, cols: usize) {
        let own_id = self.ids.as_ref().map(|ids| ids.plugin_id);
        let report = report_for(self.diagnostics.as_ref(), self.tab);
        let rows_of_plugins = report.map(|report| plugins::plugin_rows(report, own_id));
        let executor =
            report.map(|report| plugins::executor_summary(&report.plugin_executor_threads));
        let unsupported = report.and_then(memory::unsupported_sections);
        let view = rows_of_plugins.as_deref().zip(executor.as_ref()).map(
            |(plugins, (executor, contended))| ui::PluginsView {
                plugins,
                executor,
                contended: *contended,
                unsupported: unsupported.as_deref(),
            },
        );
        ui::plugins(
            view.as_ref(),
            &mut self.tables.plugins,
            self.details,
            y,
            rows,
            cols,
        );
    }

    fn render_plugin_trace(&mut self, y: usize, rows: usize, cols: usize) {
        let names = plugins::plugin_names(self.diagnostics.as_ref());
        let all = self.trace.rows(&names);
        let total = all.len();
        let trace_rows: Vec<plugins::TraceRow> = all
            .into_iter()
            .filter(|row| !self.trace_failures_only || row.outcome != ApiCommandOutcome::Ok)
            .filter(|row| self.trace_plugin.is_none_or(|id| row.plugin_id == id))
            .collect();
        let mut filters = vec![];
        if self.trace_failures_only {
            filters.push("failures only".to_string());
        }
        if let Some(id) = self.trace_plugin {
            let name = names
                .get(&id)
                .cloned()
                .unwrap_or_else(|| format!("plugin_{id}"));
            filters.push(format!("only {name}"));
        }
        let view = ui::TraceView {
            rows: &trace_rows,
            total,
            filters: &filters,
            dropped_by_server: self.trace.dropped_by_server,
            paused: self.trace.paused,
            missed: self.trace.missed,
        };
        ui::plugin_trace(&view, &mut self.tables.trace, self.details, y, rows, cols);
    }

    fn render_plugin_summary(&mut self, y: usize, rows: usize, cols: usize) {
        let names = plugins::plugin_names(self.diagnostics.as_ref());
        let summary_rows = self.load.rows(&names, monotonic_ms());
        let now_ms = monotonic_ms();
        let view = ui::SummaryView {
            rows: &summary_rows,
            seen_secs: self.load.seen_us(now_ms) as f64 / 1_000_000.0,
            missed_secs: self.load.missed_us(now_ms) as f64 / 1_000_000.0,
        };
        ui::plugin_summary(&view, &mut self.tables.summary, self.details, y, rows, cols);
    }

    fn render_plugin_errors(&mut self, y: usize, rows: usize, cols: usize) {
        let own_id = self.ids.as_ref().map(|ids| ids.plugin_id);
        let report = report_for(self.diagnostics.as_ref(), self.tab);
        let errors = report.map(|report| plugins::error_rows(report, own_id));
        let totals = report.map(plugins::error_totals);
        let unsupported = report.and_then(memory::unsupported_sections);
        let now_ms = now_ms();
        let view = errors
            .as_deref()
            .zip(totals)
            .map(|(errors, (plugins_with_errors, total))| ui::ErrorsView {
                errors,
                plugins_with_errors,
                total,
                rows_per_plugin: report.and_then(|report| report.error_records_per_plugin),
                now_ms,
                unsupported: unsupported.as_deref(),
            });
        ui::plugin_errors(
            view.as_ref(),
            &mut self.tables.errors,
            self.details,
            y,
            rows,
            cols,
        );
    }

    fn render_threads(&mut self, y: usize, rows: usize, cols: usize) {
        let own_id = self.ids.as_ref().map(|ids| ids.plugin_id);
        let report = report_for(self.diagnostics.as_ref(), self.tab);
        let queues = report.map(threads::queue_rows);
        let own_client = self.ids.as_ref().map(|ids| ids.client_id);
        let clients = report.map(|report| threads::client_rows(report, own_client));
        let executors = report.map(|report| threads::executor_rows(report, own_id));
        let unsupported = report.and_then(memory::unsupported_sections);
        let view = queues
            .as_deref()
            .zip(clients.as_deref())
            .zip(executors.as_deref())
            .map(|((queues, clients), executors)| ui::ThreadsView {
                queues,
                clients,
                executors,
                unsupported: unsupported.as_deref(),
            });
        self.threads_focus = ui::threads(
            view.as_ref(),
            &mut self.tables.threads,
            self.threads_focus,
            self.details,
            y,
            rows,
            cols,
        );
    }
}

/// `report`, if it has every section `tab` asks for. Right after switching
/// tabs, the latest report may still be the previous tab's; the Overview's
/// has every section, so it answers any tab.
fn report_for(report: Option<&DiagnosticsReport>, tab: Tab) -> Option<&DiagnosticsReport> {
    let sections = sections_for(tab);
    report.filter(|report| {
        sections.iter().all(|section| {
            report.sections.contains(section) || report.unsupported_sections.contains(section)
        })
    })
}

/// Milliseconds since the Unix epoch, for ages.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Milliseconds since DevTools started, on a clock that only moves forward:
/// for timing, where a wall-clock change would freeze or skip it.
fn monotonic_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// How early a poll timer may fire and still be the one set last.
const TIMER_SLACK_MS: u64 = 250;

/// The poll timer: one chain at a time. A timer that fires well before the
/// one set last is due is a stale one, such as a previous instance's, and is
/// ignored, since the one set last is still to come.
#[derive(Debug, Default)]
struct PollTimer {
    /// When the timer set last is due, on `monotonic_ms`.
    due_ms: Option<u64>,
}

impl PollTimer {
    /// Whether to set a timer at `now_ms`: none is pending. Its deadline is
    /// counted from before it's set, so it can only fire late, never early.
    fn arm(&mut self, now_ms: u64) -> bool {
        if self.due_ms.is_some() {
            return false;
        }
        self.due_ms = Some(now_ms + (POLL_SECS * 1_000.0) as u64);
        true
    }

    /// A timer fired at `now_ms`. Returns whether it's the one set last,
    /// which then isn't pending anymore, whatever comes of it: a deadline
    /// never outlives its timer.
    fn fired(&mut self, now_ms: u64) -> bool {
        if self.due_ms.is_some_and(|due| now_ms + TIMER_SLACK_MS < due) {
            return false;
        }
        self.due_ms = None;
        true
    }
}

/// Whether a trace batch arriving at `now_ms` should redraw the live views.
fn trace_redraw_due(now_ms: u64, rendered_at_ms: u64) -> bool {
    now_ms.saturating_sub(rendered_at_ms) >= TRACE_REDRAW_MS
}

/// Tables shown one under another are one list to the cursor: moving past
/// the end of one goes on in the next one with rows. `focus` is the table
/// with the cursor.
fn move_across(tables: &mut [TableState], focus: &mut usize, delta: isize) -> bool {
    let current = (*focus).min(tables.len() - 1);
    let (index, len) = (tables[current].index(), tables[current].len());
    if delta > 0 && index + 1 >= len {
        let Some(next) = (current + 1..tables.len()).find(|table| tables[*table].len() > 0) else {
            return false;
        };
        tables[next].home();
        *focus = next;
    } else if delta < 0 && index == 0 {
        let Some(previous) = (0..current).rev().find(|table| tables[*table].len() > 0) else {
            return false;
        };
        tables[previous].end();
        *focus = previous;
    } else {
        tables[current].move_by(delta);
    }
    true
}

/// Hands a mouse event to tables shown one under another. A click or a
/// scroll in one moves the cursor there.
fn mouse_across(tables: &mut [TableState], focus: &mut usize, mouse: Mouse) -> MouseResult {
    // Each table tracks whether the pointer is over it, so they all see
    // where it moved.
    if matches!(mouse, Mouse::Hover(..)) {
        let mut result = MouseResult::NotHandled;
        for table in tables.iter_mut() {
            if table.handle_mouse(mouse) != MouseResult::NotHandled {
                result = MouseResult::Handled;
            }
        }
        return result;
    }
    for (index, table) in tables.iter_mut().enumerate() {
        let result = table.handle_mouse(mouse);
        if result != MouseResult::NotHandled {
            *focus = index;
            return result;
        }
    }
    MouseResult::NotHandled
}

/// The diagnostics sections a tab shows.
/// Each plugin's latest error rows the Errors view shows. The server keeps
/// more, which `zellij action dump-diagnostics` lists: all of them, from
/// many failing plugins, could outgrow this plugin's memory.
const ERROR_ROWS_SHOWN: u32 = 16;

/// What a tab polls for. Errors come capped, per plugin, to the latest few:
/// the counts still cover them all.
fn diagnostics_request(tab: Tab) -> DiagnosticsRequest {
    let request = DiagnosticsRequest::new(sections_for(tab));
    match tab {
        // Each plugin's latest error, for the Overview's check.
        Tab::Overview => request.with_error_records_per_plugin(1),
        Tab::Plugins => request.with_error_records_per_plugin(ERROR_ROWS_SHOWN),
        Tab::Memory | Tab::Threads => request,
    }
}

fn sections_for(tab: Tab) -> &'static [DiagnosticsSection] {
    match tab {
        Tab::Overview => &health::SECTIONS,
        Tab::Memory => &memory::SECTIONS,
        Tab::Plugins => &plugins::SECTIONS,
        Tab::Threads => &threads::SECTIONS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_ask_for_few_error_rows_of_each_plugin() {
        let rows = |tab| diagnostics_request(tab).error_records_per_plugin;
        assert_eq!(rows(Tab::Overview), Some(1));
        assert_eq!(rows(Tab::Plugins), Some(ERROR_ROWS_SHOWN));
        for tab in [Tab::Memory, Tab::Threads] {
            assert!(
                !diagnostics_request(tab)
                    .sections
                    .contains(&DiagnosticsSection::PluginErrors),
                "{tab:?} asks for no errors at all"
            );
        }
    }

    #[test]
    fn a_permission_granted_while_hidden_waits_to_be_shown() {
        let mut devtools = DevTools {
            hidden: true,
            ..Default::default()
        };
        let redraw = devtools.update(Event::PermissionRequestResult(PermissionStatus::Granted));
        assert!(!redraw, "nothing is drawn while hidden");
        assert_eq!(devtools.permission, Some(PermissionStatus::Granted));
        assert!(
            devtools.poll_timer.arm(0),
            "no poll timer was set while hidden"
        );
    }

    fn report_with_a_url(redacted: bool) -> DiagnosticsReport {
        DiagnosticsReport {
            redacted,
            plugins: vec![PluginDiagnostics {
                location: "https://example.test/plugin.wasm".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_redacted_batch_forgets_the_full_report_too() {
        let mut devtools = DevTools::default();
        devtools.update(Event::Diagnostics(report_with_a_url(false)));
        assert!(devtools.diagnostics.is_some());
        devtools.update(Event::PluginApiTrace(ApiTraceBatch {
            redacted: true,
            ..Default::default()
        }));
        assert!(
            devtools.diagnostics.is_none(),
            "no view draws the full report under a redacted header"
        );
        // A redacted report is kept as any other.
        devtools.update(Event::Diagnostics(report_with_a_url(true)));
        assert!(devtools.diagnostics.is_some());
    }

    #[test]
    fn shown_again_while_unredacted_it_draws_nothing_held_until_told() {
        let mut devtools = DevTools {
            permission: Some(PermissionStatus::Granted),
            ..Default::default()
        };
        devtools.update(Event::Diagnostics(report_with_a_url(false)));
        devtools.update(Event::Visible(false));
        devtools.update(Event::Visible(true));
        assert!(
            devtools.confirming_redaction,
            "it may have changed meanwhile"
        );
        devtools.update(Event::Diagnostics(report_with_a_url(false)));
        assert!(!devtools.confirming_redaction, "still off: as it was");
        devtools.update(Event::Visible(false));
        devtools.update(Event::Visible(true));
        devtools.update(Event::Diagnostics(report_with_a_url(true)));
        assert!(!devtools.confirming_redaction);
        assert!(!devtools.unredacted);
        // Shown again while redacted, nothing held is full.
        devtools.update(Event::Visible(false));
        devtools.update(Event::Visible(true));
        assert!(!devtools.confirming_redaction);
    }

    #[test]
    fn records_kept_from_before_redaction_came_back_on_go() {
        let mut devtools = DevTools::default();
        let batch = |seq, redacted| ApiTraceBatch {
            records: vec![ApiTraceRecord {
                seq,
                ..Default::default()
            }],
            redacted,
            ..Default::default()
        };
        devtools.update(Event::PluginApiTrace(batch(1, true)));
        assert!(!devtools.unredacted, "redacted until told otherwise");
        devtools.update(Event::PluginApiTrace(batch(2, false)));
        devtools.update(Event::PluginApiTrace(batch(3, false)));
        assert!(devtools.unredacted);
        assert_eq!(devtools.trace.len(), 3, "kept while it stays off");
        devtools.update(Event::PluginApiTrace(batch(4, true)));
        assert_eq!(devtools.trace.len(), 1, "only the redacted batch's");
        assert!(!devtools.unredacted);
        devtools.update(Event::PluginApiTrace(batch(5, false)));
        devtools.update(Event::Diagnostics(DiagnosticsReport {
            redacted: true,
            ..Default::default()
        }));
        assert_eq!(devtools.trace.len(), 0, "a report tells it too");
    }

    #[test]
    fn one_poll_timer_is_pending_at_a_time() {
        let mut timer = PollTimer::default();
        assert!(timer.arm(1_000), "none pending: set one");
        assert!(!timer.arm(1_100), "one is pending");
        assert!(!timer.fired(1_500), "an early one is a stale one");
        assert!(!timer.arm(1_600), "the one set last is still pending");
        assert!(timer.fired(2_900), "within the slack: the one set last");
        assert!(timer.arm(2_900), "it fired: the next one can be set");
    }

    #[test]
    fn a_timer_that_fired_never_leaves_a_deadline_behind() {
        // Fired while DevTools couldn't poll, such as before permission was
        // granted: it's handled all the same, so a timer can be set later.
        let mut timer = PollTimer::default();
        timer.arm(0);
        assert!(timer.fired(5_000), "late is fine");
        assert!(timer.arm(5_000));
        // A stray timer with none pending, such as a previous chain's, is
        // taken as the chain's: polling goes on, one chain at a time.
        let mut idle = PollTimer::default();
        assert!(idle.fired(100));
        assert!(idle.arm(100));
    }

    fn report(
        sections: &[DiagnosticsSection],
        unsupported: &[DiagnosticsSection],
    ) -> DiagnosticsReport {
        DiagnosticsReport {
            sections: sections.to_vec(),
            unsupported_sections: unsupported.to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn a_tab_ignores_the_report_the_previous_tab_asked_for() {
        let memory = report(&memory::SECTIONS, &[]);
        let plugins = report(&plugins::SECTIONS, &[]);
        assert!(report_for(Some(&memory), Tab::Memory).is_some());
        assert!(report_for(Some(&memory), Tab::Plugins).is_none());
        assert!(report_for(Some(&plugins), Tab::Plugins).is_some());
        assert!(report_for(Some(&plugins), Tab::Overview).is_none());
    }

    #[test]
    fn a_server_without_a_section_still_answers_the_tab() {
        let no_error_log = report(
            &[DiagnosticsSection::Plugins],
            &[DiagnosticsSection::PluginErrors],
        );
        assert!(report_for(Some(&no_error_log), Tab::Plugins).is_some());
    }

    #[test]
    fn the_overview_report_answers_every_tab_but_not_the_reverse() {
        let overview = report(&health::SECTIONS, &[]);
        for tab in Tab::ALL {
            assert!(report_for(Some(&overview), tab).is_some(), "{tab:?}");
        }
        let plugins = report(sections_for(Tab::Plugins), &[]);
        assert!(report_for(Some(&plugins), Tab::Overview).is_none());
    }

    #[test]
    fn trace_batches_redraw_at_most_once_a_second() {
        assert!(!trace_redraw_due(10_250, 10_000));
        assert!(!trace_redraw_due(10_999, 10_000));
        assert!(trace_redraw_due(11_000, 10_000));
        assert!(
            !trace_redraw_due(9_000, 10_000),
            "after the clock goes back, the next redraw resets it"
        );
    }
}
