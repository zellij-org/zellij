//! The Overview's health checks: what in the other tabs deserves a look,
//! from one report with every section they use.

use zellij_tile::prelude::*;

use crate::memory::{bytes, thousands};
use crate::plugins::{self, age, error_kind_name, short_name, PluginRow};
use crate::tabs::{PluginsPage, Tab};
use crate::threads::{self, duration, ClientRow};

/// The sections the Overview asks for: every one the other tabs use, so its
/// report answers them all.
pub const SECTIONS: [DiagnosticsSection; 6] = [
    DiagnosticsSection::Panes,
    DiagnosticsSection::Memory,
    DiagnosticsSection::Plugins,
    DiagnosticsSection::Queues,
    DiagnosticsSection::Clients,
    DiagnosticsSection::PluginErrors,
];

/// How much a check needs a look, least first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    /// Worth knowing, nothing wrong.
    Info,
    Warning,
    Alarm,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    /// Names the check: `Plugin errors`.
    pub area: &'static str,
    pub level: Level,
    pub summary: String,
    /// What the summary has no room for, for the details panel.
    pub details: Vec<(&'static str, String)>,
    /// Where to look closer.
    pub tab: Tab,
    pub page: Option<PluginsPage>,
}

impl Check {
    fn new(area: &'static str, tab: Tab, page: Option<PluginsPage>) -> Self {
        Check {
            area,
            level: Level::Ok,
            summary: String::new(),
            details: vec![],
            tab,
            page,
        }
    }

    fn is(mut self, level: Level, summary: impl Into<String>) -> Self {
        self.level = level;
        self.summary = summary.into();
        self
    }

    fn detail(mut self, label: &'static str, value: impl Into<String>) -> Self {
        self.details.push((label, value.into()));
        self
    }
}

/// Errors this recent alarm; older ones only warn.
const RECENT_ERROR_MS: u64 = 60_000;

/// A client that hasn't acknowledged a frame for this long is falling behind.
const SLOW_ACK_US: u64 = 1_000_000;

/// The checks the report has sections for, in a fixed order.
/// `own_plugin` and `own_client` are this DevTools instance's.
pub fn checks(
    report: &DiagnosticsReport,
    own_plugin: Option<u32>,
    own_client: Option<ClientId>,
    now_ms: u64,
) -> Vec<Check> {
    let has = |section: DiagnosticsSection| report.sections.contains(&section);
    let mut checks = vec![];
    if has(DiagnosticsSection::PluginErrors) {
        checks.push(plugin_errors(report, own_plugin, now_ms));
    }
    if has(DiagnosticsSection::Plugins) {
        checks.push(plugin_memory(report, own_plugin));
        checks.push(plugin_threads(report));
    }
    if has(DiagnosticsSection::Queues) {
        checks.push(queues(report));
    }
    if has(DiagnosticsSection::Clients) {
        checks.push(clients(report, own_client));
    }
    if let Some(memory) = report
        .memory
        .as_ref()
        .filter(|_| has(DiagnosticsSection::Memory))
    {
        checks.push(memory_use(report, memory));
    }
    checks
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn plugin_errors(report: &DiagnosticsReport, own_plugin: Option<u32>, now_ms: u64) -> Check {
    let check = Check::new("Plugin errors", Tab::Plugins, Some(PluginsPage::Errors));
    let (plugins_with_errors, total) = plugins::error_totals(report);
    let rows = plugins::error_rows(report, own_plugin);
    let Some(latest) = rows.first().filter(|_| total > 0) else {
        return check.is(Level::Ok, "none since the plugins loaded");
    };
    let ago = match age(now_ms, latest.unix_time_ms).as_str() {
        "now" => "just now".to_string(),
        age => format!("{age} ago"),
    };
    let level = if now_ms.saturating_sub(latest.unix_time_ms) < RECENT_ERROR_MS {
        Level::Alarm
    } else {
        Level::Warning
    };
    let per_plugin: Vec<String> = report
        .plugin_errors
        .iter()
        .map(|log| format!("{} {}", short_name(&log.location), thousands(log.total)))
        .collect();
    check
        .is(
            level,
            format!(
                "{} in {plugins_with_errors} plugin{} · latest {ago}: {} {} {}",
                thousands(total),
                plural(plugins_with_errors),
                latest.plugin,
                error_kind_name(latest.kind),
                latest.what
            ),
        )
        .detail("By plugin", per_plugin.join(", "))
        .detail("Latest", latest.message.clone())
}

fn plugin_memory(report: &DiagnosticsReport, own_plugin: Option<u32>) -> Check {
    let check = Check::new("Plugin memory", Tab::Plugins, Some(PluginsPage::Memory));
    // Fullest first.
    let rows = plugins::plugin_rows(report, own_plugin);
    let Some(fullest) = rows.first() else {
        return check.is(Level::Info, "no plugins loaded");
    };
    let total: u64 = rows.iter().map(|row| row.bytes).sum();
    let near: Vec<&PluginRow> = rows
        .iter()
        .filter(|row| row.fill_percent >= plugins::MEMORY_ALARM_PERCENT)
        .collect();
    let fullest_three: Vec<String> = rows
        .iter()
        .take(3)
        .map(|row| {
            format!(
                "{} {}% ({})",
                row.name,
                row.fill_percent,
                bytes(row.largest)
            )
        })
        .collect();
    let check = if near.is_empty() {
        check.is(
            Level::Ok,
            format!(
                "{} plugin{}, {} · the fullest, {}, at {}% of its limit",
                rows.len(),
                plural(rows.len()),
                bytes(total),
                fullest.name,
                fullest.fill_percent
            ),
        )
    } else {
        let more = match near.len() {
            1 => String::new(),
            n => format!(", and {} more", n - 1),
        };
        check.is(
            Level::Alarm,
            format!(
                "{} at {}% of its {} limit{more}",
                fullest.name,
                fullest.fill_percent,
                bytes(fullest.limit)
            ),
        )
    };
    check.detail("Fullest", fullest_three.join(", ")).detail(
        "Limit",
        format!(
            "{} per wasm memory: a plugin whose memory grows past it traps",
            bytes(fullest.limit)
        ),
    )
}

fn plugin_threads(report: &DiagnosticsReport) -> Check {
    let check = Check::new("Plugin threads", Tab::Threads, None);
    let threads = &report.plugin_executor_threads;
    if threads.is_empty() {
        return check.is(Level::Info, "no plugin executor threads");
    }
    let (summary, _) = plugins::executor_summary(threads);
    let waiting: Vec<&ExecutorThreadDiagnostics> = threads
        .iter()
        .filter(|thread| thread.jobs_in_flight > 1 && thread.plugin_ids.len() > 1)
        .collect();
    let check = match waiting.first() {
        None => check.is(
            Level::Ok,
            format!(
                "{} thread{} · no jobs queued on a thread plugins share",
                threads.len(),
                plural(threads.len())
            ),
        ),
        // In flight counts the job running, and those waiting behind it.
        // Whose jobs they are isn't known: one plugin's can wait behind its
        // own. On a shared thread, they delay the others all the same.
        Some(thread) => check.is(
            Level::Warning,
            format!(
                "{} jobs in flight on thread #{}, shared by {} plugins ({} waiting)",
                thread.jobs_in_flight,
                thread.index,
                thread.plugin_ids.len(),
                thread.jobs_in_flight - 1
            ),
        ),
    };
    check.detail("Threads", summary)
}

fn queues(report: &DiagnosticsReport) -> Check {
    let check = Check::new("Queues", Tab::Threads, None);
    let mut rows = threads::queue_rows(report);
    let full: Vec<&str> = rows
        .iter()
        .filter(|queue| queue.is_full())
        .map(|queue| queue.name.as_str())
        .collect();
    let check = if full.is_empty() {
        let waiting: u64 = rows.iter().map(|queue| queue.depth).sum();
        check.is(
            Level::Ok,
            format!(
                "{} message{} waiting in {} queue{}",
                thousands(waiting),
                plural(waiting as usize),
                rows.len(),
                plural(rows.len())
            ),
        )
    } else {
        check.is(
            Level::Alarm,
            format!("{} full: their senders are blocked", full.join(", ")),
        )
    };
    rows.sort_by_key(|queue| std::cmp::Reverse(queue.depth));
    let busiest: Vec<String> = rows
        .iter()
        .take(3)
        .filter(|queue| queue.depth > 0)
        .map(|queue| format!("{} {}", queue.name, thousands(queue.depth)))
        .collect();
    check.detail("Busiest", busiest.join(", "))
}

fn clients(report: &DiagnosticsReport, own_client: Option<ClientId>) -> Check {
    let check = Check::new("Clients", Tab::Threads, None);
    let rows = threads::client_rows(report, own_client);
    if rows.is_empty() {
        return check.is(Level::Info, "no clients");
    }
    let name = |client: &ClientRow| format!("client_{} ({})", client.id, client.kind);
    let backlogged = rows.iter().find(|client| {
        client.backlog.is_some() && client.fill_percent >= threads::BACKLOG_ALARM_PERCENT
    });
    let slow = rows.iter().find(|client| {
        client
            .frame_awaiting_ack_us
            .is_some_and(|us| us >= SLOW_ACK_US)
    });
    let all: Vec<String> = rows.iter().map(name).collect();
    let check = if let Some(client) = backlogged {
        check.is(
            Level::Alarm,
            format!(
                "{} output backlog at {}%: the server disconnects it when full",
                name(client),
                client.fill_percent
            ),
        )
    } else if let Some(client) = slow {
        check.is(
            Level::Warning,
            format!(
                "{} hasn't acknowledged a frame for {}",
                name(client),
                duration(client.frame_awaiting_ack_us.unwrap_or_default())
            ),
        )
    } else {
        check.is(
            Level::Ok,
            format!("{} client{} keeping up", rows.len(), plural(rows.len())),
        )
    };
    check.detail("Clients", all.join(", "))
}

fn memory_use(report: &DiagnosticsReport, memory: &MemoryDiagnostics) -> Check {
    let check = Check::new("Memory", Tab::Memory, None);
    let process = memory
        .process_rss_bytes
        .map(bytes)
        .unwrap_or_else(|| "unknown".to_string());
    // At the limit now, by its lines; having dropped lines is history: a
    // cleared pane has dropped some, and has room again.
    let grids = || report.panes.iter().filter_map(|pane| pane.grid.as_ref());
    let at_limit = grids()
        .filter(|grid| grid.scrollback_limit > 0 && grid.scrollback_lines >= grid.scrollback_limit)
        .count();
    let dropped_lines = grids().filter(|grid| grid.lines_discarded > 0).count();
    let mut summary = format!(
        "process {process} · scrollback {} · plugins {}",
        bytes(memory.scrollback_bytes_estimate),
        bytes(memory.plugin_linear_memory_bytes)
    );
    if at_limit > 0 {
        summary.push_str(&format!(
            " · {at_limit} pane{} at the scrollback limit",
            plural(at_limit)
        ));
    }
    let check = if dropped_lines > 0 {
        check.detail(
            "Scrollback",
            format!(
                "{dropped_lines} pane{} dropped lines at the limit since opened",
                plural(dropped_lines)
            ),
        )
    } else {
        check
    };
    check
        .is(Level::Info, summary)
        .detail(
            "Images",
            format!(
                "{} of {} ({})",
                bytes(memory.kitty_image_bytes),
                bytes(memory.kitty_image_quota_bytes),
                memory.kitty_image_count
            ),
        )
        .detail(
            "Clusters",
            format!(
                "{} of {}",
                bytes(memory.grapheme_cluster_bytes),
                bytes(memory.grapheme_cluster_limit_bytes)
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn plugin(id: u32, location: &str, largest: u64) -> PluginDiagnostics {
        PluginDiagnostics {
            plugin_id: id,
            location: location.to_string(),
            instances: 1,
            linear_memory_bytes: largest,
            largest_linear_memory_bytes: largest,
            linear_memory_limit_bytes: 16 * MIB,
            executor_thread: Some(0),
            ..Default::default()
        }
    }

    fn report(sections: &[DiagnosticsSection]) -> DiagnosticsReport {
        DiagnosticsReport {
            sections: sections.to_vec(),
            plugins: vec![
                plugin(1, "zellij:tab-bar", 2 * MIB),
                plugin(2, "file:/p/zjstatus.wasm", 4 * MIB),
            ],
            plugin_executor_threads: vec![ExecutorThreadDiagnostics {
                index: 0,
                jobs_in_flight: 0,
                plugin_ids: vec![1, 2],
            }],
            queues: vec![QueueDiagnostics {
                name: "screen".to_string(),
                depth: 3,
                capacity: None,
            }],
            clients: vec![ClientDiagnostics {
                client_id: 1,
                kind: ClientKind::Terminal,
                output_backlog: Some(10),
                output_backlog_limit: 5_000,
                ..Default::default()
            }],
            memory: Some(MemoryDiagnostics {
                process_rss_bytes: Some(200 * MIB),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn levels(checks: &[Check]) -> Vec<(&str, Level)> {
        checks
            .iter()
            .map(|check| (check.area, check.level))
            .collect()
    }

    #[test]
    fn a_quiet_session_is_all_clear() {
        let report = report(&SECTIONS);
        let checks = checks(&report, None, Some(1), 0);
        assert_eq!(
            levels(&checks),
            vec![
                ("Plugin errors", Level::Ok),
                ("Plugin memory", Level::Ok),
                ("Plugin threads", Level::Ok),
                ("Queues", Level::Ok),
                ("Clients", Level::Ok),
                ("Memory", Level::Info),
            ]
        );
        assert_eq!(
            checks[1].summary,
            "2 plugins, 6.0 MiB · the fullest, zjstatus, at 25% of its limit"
        );
        assert_eq!(checks[3].summary, "3 messages waiting in 1 queue");
        assert_eq!(checks[4].summary, "1 client keeping up");
    }

    #[test]
    fn only_sections_in_the_report_are_checked() {
        let no_error_log = report(&SECTIONS[..5]);
        let areas: Vec<&str> = checks(&no_error_log, None, None, 0)
            .iter()
            .map(|check| check.area)
            .collect();
        assert!(!areas.contains(&"Plugin errors"), "{areas:?}");
        let queues_only = report(&[DiagnosticsSection::Queues]);
        assert_eq!(levels(&checks(&queues_only, None, None, 0)).len(), 1);
    }

    #[test]
    fn trouble_raises_the_level_and_names_it() {
        let mut report = report(&SECTIONS);
        report
            .plugins
            .push(plugin(3, "file:/p/leaky.wasm", 15 * MIB));
        report.queues.push(QueueDiagnostics {
            name: "screen_bounded".to_string(),
            depth: 50,
            capacity: Some(50),
        });
        report.clients[0].output_backlog = Some(4_000);
        report.plugin_executor_threads[0].jobs_in_flight = 2;
        report.plugin_errors = vec![PluginErrorLog {
            plugin_id: 2,
            location: "file:/p/zjstatus.wasm".to_string(),
            total: 3,
            records: vec![PluginErrorRecord {
                unix_time_ms: 100_000,
                kind: PluginErrorKind::Denied,
                command: Some("RunCommand".to_string()),
                permission: Some("RunCommands".to_string()),
                message: "not granted".to_string(),
                repeats: 1,
            }],
        }];
        let checks = checks(&report, None, Some(1), 130_000);
        assert_eq!(
            levels(&checks)[..5],
            [
                ("Plugin errors", Level::Alarm),
                ("Plugin memory", Level::Alarm),
                ("Plugin threads", Level::Warning),
                ("Queues", Level::Alarm),
                ("Clients", Level::Alarm),
            ]
        );
        assert_eq!(
            checks[0].summary,
            "3 in 1 plugin · latest 30s ago: zjstatus denied RunCommand (needs RunCommands)"
        );
        assert_eq!(checks[1].summary, "leaky at 93% of its 16.0 MiB limit");
        assert_eq!(
            checks[3].summary,
            "screen_bounded full: their senders are blocked"
        );
        assert!(checks[4]
            .summary
            .starts_with("client_1 (terminal) output backlog at 80%"));
        assert_eq!(
            (checks[0].tab, checks[0].page),
            (Tab::Plugins, Some(PluginsPage::Errors))
        );
        let later = super::checks(&report, None, Some(1), 400_000);
        assert_eq!(later[0].level, Level::Warning, "an old error only warns");
    }

    #[test]
    fn checks_claim_only_what_their_counters_show() {
        let mut report = report(&SECTIONS);
        report.plugin_executor_threads[0].jobs_in_flight = 2;
        let pane = |id, lines, discarded| PaneDiagnostics {
            pane_id: PaneId::Terminal(id),
            tab_position: 0,
            grid_count: 1,
            grid: Some(GridDiagnostics {
                scrollback_lines: lines,
                scrollback_limit: 10_000,
                lines_discarded: discarded,
                ..Default::default()
            }),
        };
        // One full now; one cleared since it dropped lines.
        report.panes = vec![pane(1, 10_000, 5), pane(2, 30, 9_000)];
        let checks = checks(&report, None, Some(1), 0);
        let named = |area: &str| checks.iter().find(|check| check.area == area).unwrap();
        assert_eq!(
            named("Plugin threads").summary,
            "2 jobs in flight on thread #0, shared by 2 plugins (1 waiting)",
            "one runs, one waits; whose they are isn't known"
        );
        let memory = named("Memory");
        assert!(
            memory.summary.ends_with("1 pane at the scrollback limit"),
            "{}",
            memory.summary
        );
        assert!(memory
            .details
            .iter()
            .any(|(label, value)| *label == "Scrollback"
                && value.starts_with("2 panes dropped lines")));
    }

    #[test]
    fn a_slow_client_warns() {
        let mut report = report(&SECTIONS);
        report.clients[0].frame_awaiting_ack_us = Some(1_500_000);
        let clients = checks(&report, None, None, 0)
            .into_iter()
            .find(|check| check.area == "Clients")
            .unwrap();
        assert_eq!(clients.level, Level::Warning);
        assert_eq!(
            clients.summary,
            "client_1 (terminal) hasn't acknowledged a frame for 1.5 s"
        );
    }
}
