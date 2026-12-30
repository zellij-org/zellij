//! Threads & Clients tab: the server's queues, its clients, and
//! plugin executor threads.

use std::collections::BTreeMap;

use zellij_tile::prelude::*;

use crate::plugins::short_name;

/// The sections the Threads & Clients tab asks for. Plugins is there for the
/// executor threads.
pub const SECTIONS: [DiagnosticsSection; 3] = [
    DiagnosticsSection::Queues,
    DiagnosticsSection::Clients,
    DiagnosticsSection::Plugins,
];

#[derive(Debug, PartialEq, Eq)]
pub struct QueueRow {
    pub name: String,
    pub description: &'static str,
    pub depth: u64,
    pub capacity: Option<u64>,
}

impl QueueRow {
    /// A full bounded queue blocks whoever sends to it.
    pub fn is_full(&self) -> bool {
        self.capacity.is_some_and(|capacity| self.depth >= capacity)
    }
}

/// In the server's order.
pub fn queue_rows(report: &DiagnosticsReport) -> Vec<QueueRow> {
    report
        .queues
        .iter()
        .map(|queue| QueueRow {
            name: queue.name.clone(),
            description: describe_queue(&queue.name),
            depth: queue.depth,
            capacity: queue.capacity,
        })
        .collect()
}

/// What each queue carries. Newer servers may send names this doesn't know.
pub fn describe_queue(name: &str) -> &'static str {
    match name {
        "screen" => "Screen: layout, input, rendering",
        "screen_bounded" => "Screen, from the pty and plugin threads",
        "screen_priority" => "Screen, ahead of the rest: mouse, frame acks",
        "pty" => "Pty: opening and closing terminals",
        "plugin" => "Plugins: events and commands",
        "pty_writer" => "Pty writer: input to terminals",
        "background_jobs" => "Background jobs",
        "server" => "Server: clients and the session",
        _ => "",
    }
}

/// A client's backlog alarms from here: at 100% the server disconnects it.
pub const BACKLOG_ALARM_PERCENT: u64 = 50;

#[derive(Debug, PartialEq, Eq)]
pub struct ClientRow {
    pub id: u32,
    pub kind: String,
    /// The client this DevTools instance renders for. Each attached client
    /// gets its own instance. A watcher has none: it mirrors another
    /// client's screen, DevTools included, so it sees that client marked.
    pub is_you: bool,
    pub structured_frames: bool,
    pub backlog: Option<u64>,
    pub limit: u64,
    /// `backlog` against `limit`, 0 to 100.
    pub fill_percent: u64,
    pub last_frame_ack_us: Option<u64>,
    pub frame_awaiting_ack_us: Option<u64>,
}

/// In client id order. `own_client` is this plugin instance's client, from
/// `get_plugin_ids`. Not from `list_clients`: its reply to a plugin leaves out
/// every client focused on that plugin's pane, so the client using DevTools
/// is missing from it.
pub fn client_rows(report: &DiagnosticsReport, own_client: Option<ClientId>) -> Vec<ClientRow> {
    report
        .clients
        .iter()
        .map(|client| {
            let backlog = client.output_backlog;
            ClientRow {
                id: client.client_id,
                kind: match client.watching {
                    Some(followed) => format!("{} of client_{followed}", kind_name(client.kind)),
                    None => kind_name(client.kind),
                },
                is_you: own_client == Some(client.client_id),
                structured_frames: client.structured_frames,
                backlog,
                limit: client.output_backlog_limit,
                fill_percent: match (backlog, client.output_backlog_limit) {
                    (Some(backlog), limit) if limit > 0 => (backlog * 100 / limit).min(100),
                    _ => 0,
                },
                last_frame_ack_us: client.last_frame_ack_us,
                frame_awaiting_ack_us: client.frame_awaiting_ack_us,
            }
        })
        .collect()
}

pub fn kind_name(kind: ClientKind) -> String {
    match kind {
        ClientKind::Terminal => "terminal".to_string(),
        ClientKind::DesktopWindow => "desktop window".to_string(),
        ClientKind::WebBrowser => "web browser".to_string(),
        ClientKind::Watcher => "watcher".to_string(),
        ClientKind::Cli => "cli".to_string(),
        ClientKind::Unknown(n) => format!("kind {n}"),
        _ => "other".to_string(),
    }
}

/// `850 µs`, `1.9 ms`, `2.4 s`.
pub fn duration(us: u64) -> String {
    if us < 1_000 {
        format!("{us} µs")
    } else if us < 1_000_000 {
        format!("{:.1} ms", us as f64 / 1_000.0)
    } else {
        format!("{:.1} s", us as f64 / 1_000_000.0)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ExecutorRow {
    pub index: u32,
    pub jobs: u32,
    /// Names of the plugins pinned to the thread.
    pub plugins: Vec<String>,
}

/// Plugin names come from the report's Plugins section; an id without a
/// row (a plugin still loading) shows as `plugin_<id>`.
pub fn executor_rows(report: &DiagnosticsReport, own_id: Option<u32>) -> Vec<ExecutorRow> {
    let names: BTreeMap<u32, String> = report
        .plugins
        .iter()
        .map(|plugin| (plugin.plugin_id, short_name(&plugin.location)))
        .collect();
    report
        .plugin_executor_threads
        .iter()
        .map(|thread| ExecutorRow {
            index: thread.index,
            jobs: thread.jobs_in_flight,
            plugins: thread
                .plugin_ids
                .iter()
                .map(|id| {
                    let name = names
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| format!("plugin_{id}"));
                    if own_id == Some(*id) {
                        format!("{name} (this)")
                    } else {
                        name
                    }
                })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(name: &str, depth: u64, capacity: Option<u64>) -> QueueDiagnostics {
        QueueDiagnostics {
            name: name.to_string(),
            depth,
            capacity,
        }
    }

    #[test]
    fn queues_keep_the_server_order_and_flag_full_bounded_ones() {
        let report = DiagnosticsReport {
            queues: vec![
                queue("screen", 120, None),
                queue("screen_bounded", 50, Some(50)),
                queue("from_the_future", 1, None),
            ],
            ..Default::default()
        };
        let rows = queue_rows(&report);
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, vec!["screen", "screen_bounded", "from_the_future"]);
        assert!(!rows[0].is_full(), "an unbounded queue is never full");
        assert!(rows[1].is_full());
        assert_eq!(rows[2].description, "");
    }

    #[test]
    fn clients_are_marked_and_measured_against_the_limit() {
        let report = DiagnosticsReport {
            clients: vec![
                ClientDiagnostics {
                    client_id: 1,
                    kind: ClientKind::Terminal,
                    output_backlog: Some(4_000),
                    output_backlog_limit: 5_000,
                    ..Default::default()
                },
                ClientDiagnostics {
                    client_id: 3,
                    kind: ClientKind::Watcher,
                    watching: Some(1),
                    ..Default::default()
                },
                ClientDiagnostics {
                    client_id: 2,
                    kind: ClientKind::Unknown(9),
                    output_backlog: None,
                    output_backlog_limit: 5_000,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let rows = client_rows(&report, Some(2));
        assert_eq!(rows[0].fill_percent, 80);
        assert!(!rows[0].is_you);
        assert!(rows[2].is_you);
        assert_eq!(rows[1].kind, "watcher of client_1");
        assert!(!rows[1].is_you);
        assert_eq!(rows[2].kind, "kind 9");
        assert_eq!(rows[2].fill_percent, 0);
    }

    #[test]
    fn durations_pick_a_unit() {
        assert_eq!(duration(850), "850 µs");
        assert_eq!(duration(1_850), "1.9 ms");
        assert_eq!(duration(2_400_000), "2.4 s");
    }

    #[test]
    fn executor_threads_name_their_plugins() {
        let report = DiagnosticsReport {
            plugins: vec![
                PluginDiagnostics {
                    plugin_id: 1,
                    location: "zellij:tab-bar".to_string(),
                    ..Default::default()
                },
                PluginDiagnostics {
                    plugin_id: 4,
                    location: "file:/p/zellij-devtools.wasm".to_string(),
                    ..Default::default()
                },
            ],
            plugin_executor_threads: vec![ExecutorThreadDiagnostics {
                index: 0,
                jobs_in_flight: 2,
                plugin_ids: vec![1, 4, 9],
            }],
            ..Default::default()
        };
        assert_eq!(
            executor_rows(&report, Some(4)),
            vec![ExecutorRow {
                index: 0,
                jobs: 2,
                plugins: vec![
                    "tab-bar".to_string(),
                    "zellij-devtools (this)".to_string(),
                    "plugin_9".to_string(),
                ],
            }]
        );
    }
}
