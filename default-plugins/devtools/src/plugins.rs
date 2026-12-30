//! Plugins tab: the diagnostics report's Plugins and Plugin errors sections,
//! and the live API trace.

use std::collections::{BTreeMap, VecDeque};

use zellij_tile::prelude::*;

/// A plugin's memory alarms from here: growing past the limit traps it.
pub const MEMORY_ALARM_PERCENT: u64 = 90;

/// The sections the Plugins tab asks for.
pub const SECTIONS: [DiagnosticsSection; 2] = [
    DiagnosticsSection::Plugins,
    DiagnosticsSection::PluginErrors,
];

#[derive(Debug, PartialEq, Eq)]
pub struct PluginRow {
    pub id: u32,
    pub name: String,
    /// Where it was loaded from: `zellij:tab-bar`, a file or a URL.
    pub location: String,
    /// For a shared plugin, how many panes and background slots it serves.
    pub shared_slots: Option<usize>,
    pub instances: u32,
    pub workers: u32,
    pub bytes: u64,
    /// The largest instance or worker, which meets the limit first.
    pub largest: u64,
    pub limit: u64,
    /// `largest` against `limit`, 0 to 100.
    pub fill_percent: u64,
    pub thread: Option<u32>,
    /// This is DevTools itself.
    pub is_self: bool,
}

/// Plugins closest to the limit first, then the largest.
pub fn plugin_rows(report: &DiagnosticsReport, own_id: Option<u32>) -> Vec<PluginRow> {
    let mut rows: Vec<PluginRow> = report
        .plugins
        .iter()
        .map(|plugin| PluginRow {
            id: plugin.plugin_id,
            name: short_name(&plugin.location),
            location: plugin.location.clone(),
            shared_slots: plugin.is_shared.then_some(plugin.slot_ids.len()),
            instances: plugin.instances,
            workers: plugin.workers,
            bytes: plugin.linear_memory_bytes,
            largest: plugin.largest_linear_memory_bytes,
            limit: plugin.linear_memory_limit_bytes,
            fill_percent: fill_percent(
                plugin.largest_linear_memory_bytes,
                plugin.linear_memory_limit_bytes,
            ),
            thread: plugin.executor_thread,
            is_self: own_id == Some(plugin.plugin_id),
        })
        .collect();
    rows.sort_by(|a, b| {
        b.fill_percent
            .cmp(&a.fill_percent)
            .then_with(|| b.bytes.cmp(&a.bytes))
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

fn fill_percent(bytes: u64, limit: u64) -> u64 {
    if limit == 0 {
        return 0;
    }
    (bytes.saturating_mul(100) / limit).min(100)
}

/// One error, from any plugin, for the Errors view.
#[derive(Debug, PartialEq, Eq)]
pub struct ErrorRow {
    pub plugin_id: u32,
    pub plugin: String,
    /// This is DevTools itself.
    pub is_self: bool,
    pub kind: PluginErrorKind,
    /// The command, and for a denial the permission it needs.
    pub what: String,
    pub repeats: u32,
    pub message: String,
    pub unix_time_ms: u64,
}

/// Every plugin's logged errors, newest first.
pub fn error_rows(report: &DiagnosticsReport, own_id: Option<u32>) -> Vec<ErrorRow> {
    let mut rows: Vec<ErrorRow> = report
        .plugin_errors
        .iter()
        .flat_map(|log| {
            log.records.iter().map(move |record| {
                let mut what = record.command.clone().unwrap_or_default();
                if let Some(permission) = &record.permission {
                    what.push_str(&format!(" (needs {permission})"));
                }
                ErrorRow {
                    plugin_id: log.plugin_id,
                    plugin: short_name(&log.location),
                    is_self: own_id == Some(log.plugin_id),
                    kind: record.kind,
                    what,
                    repeats: record.repeats,
                    message: record.message.clone(),
                    unix_time_ms: record.unix_time_ms,
                }
            })
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.unix_time_ms));
    rows
}

/// `(plugins with errors, errors since they loaded)`.
pub fn error_totals(report: &DiagnosticsReport) -> (usize, u64) {
    let total = report.plugin_errors.iter().map(|log| log.total).sum();
    (report.plugin_errors.len(), total)
}

pub fn error_kind_name(kind: PluginErrorKind) -> String {
    match kind {
        PluginErrorKind::Failed => "failed".to_string(),
        PluginErrorKind::Denied => "denied".to_string(),
        PluginErrorKind::Forbidden => "forbidden".to_string(),
        PluginErrorKind::Undecodable => "unreadable".to_string(),
        PluginErrorKind::Crashed => "crashed".to_string(),
        PluginErrorKind::LoadFailed => "load failed".to_string(),
        PluginErrorKind::Unknown(number) => format!("kind {number}"),
        _ => "other".to_string(),
    }
}

/// How long ago, roughly: `now`, `42s`, `5m`, `3h`, `2d`.
pub fn age(now_ms: u64, then_ms: u64) -> String {
    let secs = now_ms.saturating_sub(then_ms) / 1_000;
    match secs {
        0 => "now".to_string(),
        1..=59 => format!("{secs}s"),
        60..=3_599 => format!("{}m", secs / 60),
        3_600..=86_399 => format!("{}h", secs / 3_600),
        _ => format!("{}d", secs / 86_400),
    }
}

/// The time of day in UTC: `14:03:27 UTC`. Plugins don't know the local
/// time zone.
pub fn utc_clock(unix_ms: u64) -> String {
    let secs = unix_ms / 1_000 % 86_400;
    format!(
        "{:02}:{:02}:{:02} UTC",
        secs / 3_600,
        secs / 60 % 60,
        secs % 60
    )
}

/// `zellij:tab-bar` → `tab-bar`; a file or URL → its file name without
/// `.wasm`.
pub fn short_name(location: &str) -> String {
    if let Some(tag) = location.strip_prefix("zellij:") {
        return tag.to_string();
    }
    let path = location.split(['?', '#']).next().unwrap_or(location);
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let file = file.strip_prefix("file:").unwrap_or(file);
    let name = file.strip_suffix(".wasm").unwrap_or(file);
    if name.is_empty() {
        location.to_string()
    } else {
        name.to_string()
    }
}

/// One line per executor thread would crowd the tab, so they share one:
/// `#0 5 plugins, 0 jobs · #1 1 plugin, 2 jobs`. Also says whether plugins
/// on some thread are waiting for each other.
pub fn executor_summary(threads: &[ExecutorThreadDiagnostics]) -> (String, bool) {
    if threads.is_empty() {
        return ("no executor threads".to_string(), false);
    }
    let parts: Vec<String> = threads
        .iter()
        .map(|thread| {
            let plugins = thread.plugin_ids.len();
            format!(
                "#{} {} plugin{}, {} job{} in flight",
                thread.index,
                plugins,
                if plugins == 1 { "" } else { "s" },
                thread.jobs_in_flight,
                if thread.jobs_in_flight == 1 { "" } else { "s" },
            )
        })
        .collect();
    let contended = threads
        .iter()
        .any(|thread| thread.jobs_in_flight > 1 && thread.plugin_ids.len() > 1);
    (parts.join(" · "), contended)
}

/// Records the Trace view keeps; older ones scroll away. Bounded, since the
/// plugin lives under the 16 MiB limit too.
pub const TRACE_KEEP: usize = 2000;

/// The Trace view's records. They arrive only while the view is open: that
/// is when DevTools subscribes to `PluginApiTrace`.
#[derive(Debug, Default)]
pub struct TraceLog {
    /// Oldest first.
    records: VecDeque<ApiTraceRecord>,
    /// Records the server's buffer dropped before sending them.
    pub dropped_by_server: u64,
    pub paused: bool,
    /// Records that arrived while paused, and weren't kept.
    pub missed: u64,
    /// The first kept record's time, in microseconds since the epoch: times
    /// are shown from here.
    pub since_us: Option<u64>,
}

impl TraceLog {
    pub fn push(&mut self, batch: ApiTraceBatch) {
        self.dropped_by_server += batch.dropped;
        if self.paused {
            self.missed += batch.records.len() as u64;
            return;
        }
        if self.since_us.is_none() {
            self.since_us = batch.records.first().map(|record| record.unix_time_us);
        }
        self.records.extend(batch.records);
        while self.records.len() > TRACE_KEEP {
            self.records.pop_front();
        }
    }

    pub fn clear(&mut self) {
        self.records.clear();
        self.dropped_by_server = 0;
        self.missed = 0;
        self.since_us = None;
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// The plugin that sent record `seq`, if it's still kept.
    pub fn plugin_of(&self, seq: u64) -> Option<u32> {
        self.records
            .iter()
            .find(|record| record.seq == seq)
            .map(|record| record.plugin_id)
    }

    /// Newest first. `names` gives plugin names by id; others show as
    /// `plugin_<id>`.
    pub fn rows(&self, names: &BTreeMap<u32, String>) -> Vec<TraceRow> {
        let since_us = self.since_us.unwrap_or(0);
        self.records
            .iter()
            .rev()
            .map(|record| TraceRow {
                seq: record.seq,
                plugin_id: record.plugin_id,
                time: format!(
                    "+{:.3}",
                    record.unix_time_us.saturating_sub(since_us) as f64 / 1_000_000.0
                ),
                plugin: names
                    .get(&record.plugin_id)
                    .cloned()
                    .unwrap_or_else(|| format!("plugin_{}", record.plugin_id)),
                command: record.command.clone().unwrap_or_else(|| "?".to_string()),
                outcome: record.outcome,
                details: details(record),
                summary: record.summary.clone(),
                permission: record.permission.clone(),
                message: record.message.clone(),
                duration_us: record.duration_us,
            })
            .collect()
    }
}

/// The command's summary, then what went wrong: `git (+3 args) · needs
/// RunCommands`.
fn details(record: &ApiTraceRecord) -> String {
    let problem = match record.outcome {
        ApiCommandOutcome::Denied => record
            .permission
            .as_ref()
            .map(|permission| format!("needs {permission}")),
        _ => record.message.clone(),
    };
    [record.summary.clone(), problem]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// One traced command, for the Trace view.
#[derive(Debug, PartialEq, Eq)]
pub struct TraceRow {
    /// The server's sequence number: names the record.
    pub seq: u64,
    pub plugin_id: u32,
    /// Seconds since the first kept record: `+12.004`.
    pub time: String,
    pub plugin: String,
    pub command: String,
    pub outcome: ApiCommandOutcome,
    /// The command's summary, and the permission a denied command needs or
    /// why a command failed.
    pub details: String,
    /// What the command was about: `git (+3 args)` while diagnostics are
    /// redacted, as they are by default.
    pub summary: Option<String>,
    /// The permission a denied command needs.
    pub permission: Option<String>,
    /// Why the command failed.
    pub message: Option<String>,
    pub duration_us: u64,
}

pub fn outcome_name(outcome: ApiCommandOutcome) -> String {
    match outcome {
        ApiCommandOutcome::Ok => "ok".to_string(),
        ApiCommandOutcome::Failed => "failed".to_string(),
        ApiCommandOutcome::Denied => "denied".to_string(),
        ApiCommandOutcome::Forbidden => "forbidden".to_string(),
        ApiCommandOutcome::Undecodable => "unreadable".to_string(),
        ApiCommandOutcome::Unknown(number) => format!("outcome {number}"),
        _ => "other".to_string(),
    }
}

/// How far back the Summary view looks.
pub const SUMMARY_WINDOW_US: u64 = 10_000_000;

/// The shortest time rates are over.
const MIN_RATE_WINDOW_US: u64 = 1_000_000;

/// The trace's batches over the last `SUMMARY_WINDOW_US`, for the Summary
/// view's per-plugin rates.
///
/// The server sends no batch while nothing happens, and the next one covers
/// that quiet time. Until it comes, the quiet time since the newest batch
/// counts in the window, so rates fade instead of showing the last burst.
///
/// Time DevTools missed batches for, while it was busy or loading, takes
/// its place in the window, pushing older batches out, but rates are over
/// the time it saw: what it missed is unknown, not quiet.
///
/// A batch is placed by when DevTools got it: one that waited on its way
/// counts as newer than it is. Its failures count in full while any of it
/// is in the window: each one happened.
#[derive(Debug, Default)]
pub struct LoadLog {
    /// Oldest first.
    batches: VecDeque<BatchTally>,
    /// When the newest batch arrived, in milliseconds on a monotonic clock.
    newest_at_ms: Option<u64>,
}

#[derive(Debug, Default)]
struct BatchTally {
    window_us: u64,
    /// Missed just before it.
    missed_us: u64,
    plugins: BTreeMap<u32, PluginTally>,
}

impl BatchTally {
    /// Its place in the window: its own time and the time missed before it.
    fn span_us(&self) -> u64 {
        self.window_us + self.missed_us
    }
}

/// What the window holds.
struct Covered<'a> {
    /// The batches it reaches, newest first, each with the share of its own
    /// time inside the window.
    batches: Vec<(&'a BatchTally, f64)>,
    /// Time seen: quiet time and batches' own time.
    seen_us: u64,
    missed_us: u64,
}

/// Counts, as floats: a batch only partly in the window counts in part.
#[derive(Debug, Default, Clone)]
struct PluginTally {
    commands: f64,
    /// Commands that didn't succeed: failed, denied, forbidden, unreadable.
    failures: f64,
    events: BTreeMap<String, f64>,
    update_us: f64,
    renders: f64,
    render_us: f64,
}

impl PluginTally {
    /// Adds `other`, the share `weight` of it, but its failures in full:
    /// each one happened, and DevTools heard of it.
    fn add(&mut self, other: &PluginTally, weight: f64) {
        self.commands += other.commands * weight;
        self.failures += other.failures;
        for (event, count) in &other.events {
            *self.events.entry(event.clone()).or_default() += count * weight;
        }
        self.update_us += other.update_us * weight;
        self.renders += other.renders * weight;
        self.render_us += other.render_us * weight;
    }
}

impl LoadLog {
    pub fn push(&mut self, batch: &ApiTraceBatch, now_ms: u64) {
        self.newest_at_ms = Some(now_ms);
        let mut tally = BatchTally {
            window_us: batch.window_us,
            missed_us: batch.missed_us,
            plugins: BTreeMap::new(),
        };
        // Commands come from the counts, not the records: a full buffer on
        // the server can drop records, never counts.
        for load in &batch.events {
            let plugin = tally.plugins.entry(load.plugin_id).or_default();
            plugin.commands += f64::from(load.commands);
            plugin.failures += f64::from(load.failed_commands);
            for count in &load.events {
                *plugin.events.entry(count.event.clone()).or_default() += f64::from(count.count);
            }
            plugin.update_us += load.update_time_us as f64;
            plugin.renders += f64::from(load.renders);
            plugin.render_us += load.render_time_us as f64;
        }
        self.batches.push_back(tally);
        // Keep the batches the window reaches: the oldest one can stick out
        // of it, and counts in part.
        while self.batches.len() > 1
            && self.span_us() - self.batches[0].span_us() >= SUMMARY_WINDOW_US
        {
            self.batches.pop_front();
        }
    }

    pub fn clear(&mut self) {
        self.batches.clear();
        self.newest_at_ms = None;
    }

    fn span_us(&self) -> u64 {
        self.batches.iter().map(BatchTally::span_us).sum()
    }

    /// What the window holds at `now_ms`. Back from now: the quiet time
    /// since the newest batch, then each batch's own time and the time
    /// missed before it, until the window starts. A batch the window's
    /// start cuts through counts in part, so rates fade smoothly as quiet
    /// time pushes old batches out.
    fn covered(&self, now_ms: u64) -> Covered<'_> {
        let quiet_us = self
            .newest_at_ms
            .map_or(0, |at| now_ms.saturating_sub(at).saturating_mul(1_000));
        let mut covered = Covered {
            batches: vec![],
            seen_us: quiet_us.min(SUMMARY_WINDOW_US),
            missed_us: 0,
        };
        let room_us = |covered: &Covered| {
            SUMMARY_WINDOW_US.saturating_sub(covered.seen_us + covered.missed_us)
        };
        for batch in self.batches.iter().rev() {
            let room = room_us(&covered);
            if room == 0 {
                break;
            }
            if batch.window_us <= room {
                covered.seen_us += batch.window_us;
                covered.batches.push((batch, 1.0));
            } else {
                covered.seen_us += room;
                covered
                    .batches
                    .push((batch, room as f64 / batch.window_us as f64));
                break;
            }
            covered.missed_us += batch.missed_us.min(room_us(&covered));
        }
        covered
    }

    /// The time the Summary's rates are over at `now_ms`: the time seen, at
    /// least `MIN_RATE_WINDOW_US`, so a short first batch doesn't make a
    /// burst of a rate, and rates only fade while the trace is quiet.
    #[cfg(test)]
    pub fn window_us(&self, now_ms: u64) -> u64 {
        self.covered(now_ms).seen_us.max(MIN_RATE_WINDOW_US)
    }

    /// The time in the window DevTools missed batches for, at `now_ms`.
    pub fn missed_us(&self, now_ms: u64) -> u64 {
        self.covered(now_ms).missed_us
    }

    /// The time in the window DevTools saw, quiet time included, at
    /// `now_ms`: what the window covers but for the time it missed.
    pub fn seen_us(&self, now_ms: u64) -> u64 {
        self.covered(now_ms).seen_us
    }

    /// Busiest first.
    pub fn rows(&self, names: &BTreeMap<u32, String>, now_ms: u64) -> Vec<SummaryRow> {
        let Covered {
            batches, seen_us, ..
        } = self.covered(now_ms);
        let window_us = seen_us.max(MIN_RATE_WINDOW_US);
        let mut totals: BTreeMap<u32, PluginTally> = BTreeMap::new();
        for (batch, weight) in batches {
            for (plugin_id, tally) in &batch.plugins {
                totals.entry(*plugin_id).or_default().add(tally, weight);
            }
        }
        let secs = window_us as f64 / 1_000_000.0;
        let per_sec = |n: f64| if secs > 0.0 { n / secs } else { 0.0 };
        let mut rows: Vec<SummaryRow> = totals
            .into_iter()
            .map(|(plugin_id, tally)| {
                let mut events: Vec<(String, f64)> = tally.events.clone().into_iter().collect();
                events.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                let events: Vec<(String, f64)> = events
                    .into_iter()
                    .map(|(event, count)| (event, per_sec(count)))
                    .collect();
                let top_events = events
                    .iter()
                    .take(3)
                    .map(|(event, per_sec)| format!("{event} {}", rate(*per_sec)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let busy_us = tally.update_us + tally.render_us;
                SummaryRow {
                    plugin_id,
                    plugin: names
                        .get(&plugin_id)
                        .cloned()
                        .unwrap_or_else(|| format!("plugin_{plugin_id}")),
                    busy_percent: if secs > 0.0 {
                        busy_us / (secs * 1_000_000.0) * 100.0
                    } else {
                        0.0
                    },
                    events_per_sec: per_sec(tally.events.values().sum()),
                    renders_per_sec: per_sec(tally.renders),
                    commands_per_sec: per_sec(tally.commands),
                    failures: tally.failures.round() as u64,
                    top_events,
                    events,
                }
            })
            .collect();
        rows.sort_by(|a, b| {
            b.busy_percent
                .total_cmp(&a.busy_percent)
                .then_with(|| b.events_per_sec.total_cmp(&a.events_per_sec))
                .then_with(|| a.plugin.cmp(&b.plugin))
        });
        rows
    }
}

/// One plugin's load, for the Summary view.
#[derive(Debug, Default, PartialEq)]
pub struct SummaryRow {
    pub plugin_id: u32,
    pub plugin: String,
    /// Time handling events and render requests, as a share of one thread.
    pub busy_percent: f64,
    pub events_per_sec: f64,
    pub renders_per_sec: f64,
    pub commands_per_sec: f64,
    /// Commands that didn't succeed, in the batches the window reaches.
    pub failures: u64,
    /// The busiest event types: `Timer 40/s, TabUpdate 0.2/s`.
    pub top_events: String,
    /// Every event type and its rate, busiest first.
    pub events: Vec<(String, f64)>,
}

/// `40/s`, `2.5/s`, `0.2/s`.
pub fn rate(per_sec: f64) -> String {
    if per_sec >= 10.0 {
        format!("{per_sec:.0}/s")
    } else {
        format!("{per_sec:.1}/s")
    }
}

/// Plugin names by id, from the report's Plugins section.
pub fn plugin_names(report: Option<&DiagnosticsReport>) -> BTreeMap<u32, String> {
    report
        .map(|report| {
            report
                .plugins
                .iter()
                .map(|plugin| (plugin.plugin_id, short_name(&plugin.location)))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn traced(seq: u64, at_us: u64, plugin_id: u32, outcome: ApiCommandOutcome) -> ApiTraceRecord {
        ApiTraceRecord {
            seq,
            unix_time_us: at_us,
            plugin_id,
            command: Some("RunCommand".to_string()),
            outcome,
            permission: (outcome == ApiCommandOutcome::Denied).then(|| "RunCommands".to_string()),
            message: (outcome == ApiCommandOutcome::Failed).then(|| "boom".to_string()),
            duration_us: 40,
            summary: None,
        }
    }

    #[test]
    fn details_put_the_summary_before_the_problem() {
        let denied = ApiTraceRecord {
            summary: Some("git (+3 args)".to_string()),
            ..traced(0, 0, 1, ApiCommandOutcome::Denied)
        };
        assert_eq!(details(&denied), "git (+3 args) · needs RunCommands");
        let ok = ApiTraceRecord {
            summary: Some("GET api.github.com".to_string()),
            ..traced(1, 0, 1, ApiCommandOutcome::Ok)
        };
        assert_eq!(details(&ok), "GET api.github.com");
        assert_eq!(details(&traced(2, 0, 1, ApiCommandOutcome::Failed)), "boom");
        assert_eq!(details(&traced(3, 0, 1, ApiCommandOutcome::Ok)), "");
    }

    fn load(plugin_id: u32, events: &[(&str, u32)], update_us: u64) -> PluginEventLoad {
        PluginEventLoad {
            plugin_id,
            events: events
                .iter()
                .map(|(event, count)| EventCount {
                    event: event.to_string(),
                    count: *count,
                })
                .collect(),
            update_time_us: update_us,
            ..Default::default()
        }
    }

    fn with_commands(load: PluginEventLoad, commands: u32, failed: u32) -> PluginEventLoad {
        PluginEventLoad {
            commands,
            failed_commands: failed,
            ..load
        }
    }

    #[test]
    fn commands_count_though_the_server_dropped_their_records() {
        // A plugin flooding failing commands: the buffer kept none of their
        // records, but every one is counted.
        let mut log = LoadLog::default();
        log.push(
            &ApiTraceBatch {
                window_us: 1_000_000,
                dropped: 10_000,
                events: vec![with_commands(load(3, &[], 0), 10_000, 10_000)],
                ..Default::default()
            },
            1_000,
        );
        let rows = log.rows(&BTreeMap::new(), 1_000);
        assert_eq!(rows[0].commands_per_sec, 10_000.0);
        assert_eq!(rows[0].failures, 10_000);
    }

    #[test]
    fn the_summary_gives_each_plugin_rates_over_the_window() {
        let mut log = LoadLog::default();
        log.push(
            &ApiTraceBatch {
                window_us: 1_000_000,
                events: vec![with_commands(
                    load(7, &[("Timer", 40), ("TabUpdate", 2)], 50_000),
                    2,
                    1,
                )],
                ..Default::default()
            },
            0,
        );
        log.push(
            &ApiTraceBatch {
                window_us: 1_000_000,
                events: vec![
                    load(7, &[("Timer", 40)], 50_000),
                    load(3, &[("Key", 1)], 1_000),
                ],
                ..Default::default()
            },
            1_000,
        );
        let names = BTreeMap::from([(7, "zjstatus".to_string())]);
        let rows = log.rows(&names, 1_000);
        assert_eq!(rows[0].plugin, "zjstatus", "the busiest first");
        assert_eq!(rows[0].events_per_sec, 41.0);
        assert_eq!(rows[0].busy_percent, 5.0);
        assert_eq!(rows[0].commands_per_sec, 1.0);
        assert_eq!(rows[0].failures, 1);
        assert_eq!(rows[0].top_events, "Timer 40/s, TabUpdate 1.0/s");
        assert_eq!(rows[1].plugin, "plugin_3");
    }

    #[test]
    fn the_summary_forgets_batches_older_than_its_window() {
        let mut log = LoadLog::default();
        for second in 0..30 {
            log.push(
                &ApiTraceBatch {
                    window_us: 1_000_000,
                    events: vec![load(1, &[("Timer", 1)], 0)],
                    ..Default::default()
                },
                second * 1_000,
            );
        }
        assert_eq!(log.window_us(29_000), SUMMARY_WINDOW_US);
        log.clear();
        assert!(log.rows(&BTreeMap::new(), 29_000).is_empty());
    }

    #[test]
    fn the_summary_fades_once_the_trace_goes_quiet() {
        let mut log = LoadLog::default();
        log.push(
            &ApiTraceBatch {
                window_us: 1_000_000,
                events: vec![load(1, &[("Timer", 10)], 0)],
                ..Default::default()
            },
            5_000,
        );
        let rate_at = |now_ms| {
            log.rows(&BTreeMap::new(), now_ms)
                .first()
                .map(|row| row.events_per_sec)
        };
        assert_eq!(rate_at(5_000), Some(10.0));
        assert_eq!(rate_at(6_000), Some(5.0), "a quiet second halves the rate");
        assert_eq!(rate_at(15_000), None, "quiet for the whole window");
    }

    #[test]
    fn the_oldest_batch_counts_for_its_part_in_the_window() {
        // Nine seconds, then two: eight of the nine are in the window.
        let mut log = LoadLog::default();
        log.push(
            &ApiTraceBatch {
                window_us: 9_000_000,
                events: vec![load(1, &[("Timer", 90)], 0)],
                ..Default::default()
            },
            9_000,
        );
        log.push(
            &ApiTraceBatch {
                window_us: 2_000_000,
                events: vec![load(2, &[("Key", 20)], 0)],
                ..Default::default()
            },
            11_000,
        );
        let rows = log.rows(&BTreeMap::new(), 11_000);
        let rate_of = |plugin: &str| {
            rows.iter()
                .find(|row| row.plugin == plugin)
                .map(|row| row.events_per_sec)
        };
        assert_eq!(rate_of("plugin_1"), Some(8.0));
        assert_eq!(rate_of("plugin_2"), Some(2.0));
    }

    #[test]
    fn a_batch_with_no_window_rates_over_a_second_and_then_fades() {
        let mut log = LoadLog::default();
        log.push(
            &ApiTraceBatch {
                window_us: 0,
                events: vec![load(1, &[("Timer", 1)], 0)],
                ..Default::default()
            },
            1_000,
        );
        let rate_at = |now_ms| {
            log.rows(&BTreeMap::new(), now_ms)
                .first()
                .map_or(0.0, |row| row.events_per_sec)
        };
        assert_eq!(rate_at(1_000), 1.0);
        assert_eq!(rate_at(1_500), 1.0, "no rise while quiet");
        assert_eq!(rate_at(3_000), 0.5);
        assert_eq!(log.window_us(1_000), MIN_RATE_WINDOW_US);
    }

    #[test]
    fn a_batch_after_a_stall_pushes_what_came_before_it_out() {
        // After batches it missed, a reader's next batch says how long it
        // missed, so activity from before the stall stays before it.
        let mut log = LoadLog::default();
        log.push(
            &ApiTraceBatch {
                window_us: 1_000_000,
                events: vec![load(1, &[("Timer", 50)], 0)],
                ..Default::default()
            },
            1_000,
        );
        // Twenty seconds missed, then a quarter of one seen: plugin 2 busy
        // in it, and failing once.
        log.push(
            &ApiTraceBatch {
                window_us: 250_000,
                missed_us: 20_000_000,
                dropped: 40,
                events: vec![with_commands(load(2, &[("Key", 5)], 0), 1, 1)],
                ..Default::default()
            },
            21_250,
        );
        let rows = log.rows(&BTreeMap::new(), 21_250);
        let plugins: Vec<&str> = rows.iter().map(|row| row.plugin.as_str()).collect();
        assert_eq!(plugins, vec!["plugin_2"]);
        assert_eq!(rows[0].failures, 1, "a failure DevTools got shows");
        assert_eq!(
            rows[0].events_per_sec, 5.0,
            "over the time seen, a second at least: what it missed is unknown"
        );
        assert_eq!(log.missed_us(21_250), 9_750_000);
        // Quiet since: the missed time moves back out of the window.
        assert_eq!(log.missed_us(26_250), 4_750_000);
        assert_eq!(log.missed_us(31_250), 0);
    }

    #[test]
    fn a_failure_counts_in_full_while_its_batch_is_in_the_window() {
        let mut log = LoadLog::default();
        log.push(
            &ApiTraceBatch {
                window_us: 2_000_000,
                events: vec![with_commands(load(7, &[], 0), 1, 1)],
                ..Default::default()
            },
            2_000,
        );
        let failures_at = |now_ms| {
            log.rows(&BTreeMap::new(), now_ms)
                .first()
                .map_or(0, |row| row.failures)
        };
        assert_eq!(failures_at(2_000), 1);
        assert_eq!(failures_at(11_500), 1, "half of its batch is in the window");
        assert_eq!(failures_at(12_000), 0, "out of the window");
    }

    #[test]
    fn rates_only_fade_while_quiet() {
        // One event over nine seconds, then a hundred in one.
        let mut log = LoadLog::default();
        log.push(
            &ApiTraceBatch {
                window_us: 9_000_000,
                events: vec![load(1, &[("Timer", 1)], 0)],
                ..Default::default()
            },
            9_000,
        );
        log.push(
            &ApiTraceBatch {
                window_us: 1_000_000,
                events: vec![load(1, &[("Timer", 100)], 0)],
                ..Default::default()
            },
            10_000,
        );
        let rate_at = |now_ms| {
            log.rows(&BTreeMap::new(), now_ms)
                .first()
                .map_or(0.0, |row| row.events_per_sec)
        };
        assert!((rate_at(10_000) - 10.1).abs() < 1e-9);
        let mut previous = rate_at(10_000);
        for now_ms in (10_500..=20_000).step_by(500) {
            let rate = rate_at(now_ms);
            assert!(rate <= previous, "{rate} after {previous} at {now_ms} ms");
            previous = rate;
        }
        assert_eq!(previous, 0.0);
    }

    #[test]
    fn rates_round_by_size() {
        assert_eq!(rate(40.4), "40/s");
        assert_eq!(rate(2.54), "2.5/s");
        assert_eq!(rate(0.0), "0.0/s");
    }

    #[test]
    fn the_trace_shows_newest_first_with_times_from_the_first_record() {
        let mut log = TraceLog::default();
        log.push(ApiTraceBatch {
            dropped: 2,
            records: vec![
                traced(0, 5_000_000, 7, ApiCommandOutcome::Ok),
                traced(1, 6_500_000, 9, ApiCommandOutcome::Denied),
            ],
            ..Default::default()
        });
        log.push(ApiTraceBatch {
            dropped: 1,
            records: vec![traced(2, 7_000_000, 7, ApiCommandOutcome::Failed)],
            ..Default::default()
        });
        let names = BTreeMap::from([(7, "zjstatus".to_string())]);
        let rows = log.rows(&names);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].time, "+2.000");
        assert_eq!(rows[0].details, "boom");
        assert_eq!(rows[1].plugin, "plugin_9");
        assert_eq!(rows[1].details, "needs RunCommands");
        assert_eq!(rows[2].plugin, "zjstatus");
        assert_eq!(log.dropped_by_server, 3);
    }

    #[test]
    fn a_paused_trace_counts_what_it_misses_and_keeps_a_bounded_tail() {
        let mut log = TraceLog {
            paused: true,
            ..Default::default()
        };
        log.push(ApiTraceBatch {
            dropped: 0,
            records: vec![traced(0, 1, 1, ApiCommandOutcome::Ok)],
            ..Default::default()
        });
        assert_eq!((log.len(), log.missed), (0, 1));
        log.paused = false;
        let many = (0..TRACE_KEEP as u64 + 5)
            .map(|seq| traced(seq, seq, 1, ApiCommandOutcome::Ok))
            .collect();
        log.push(ApiTraceBatch {
            dropped: 0,
            records: many,
            ..Default::default()
        });
        assert_eq!(log.len(), TRACE_KEEP);
        log.clear();
        assert_eq!((log.len(), log.missed, log.since_us), (0, 0, None));
    }

    const MIB: u64 = 1024 * 1024;

    fn plugin(id: u32, location: &str, bytes: u64, largest: u64) -> PluginDiagnostics {
        PluginDiagnostics {
            plugin_id: id,
            location: location.to_string(),
            instances: 1,
            linear_memory_bytes: bytes,
            largest_linear_memory_bytes: largest,
            linear_memory_limit_bytes: 16 * MIB,
            executor_thread: Some(0),
            ..Default::default()
        }
    }

    #[test]
    fn rows_put_the_plugin_closest_to_the_limit_first() {
        let report = DiagnosticsReport {
            sections: vec![DiagnosticsSection::Plugins],
            plugins: vec![
                plugin(1, "zellij:tab-bar", 2 * MIB, 2 * MIB),
                // Bigger in total, but split over three instances.
                plugin(2, "file:/p/many.wasm", 18 * MIB, 6 * MIB),
                plugin(3, "file:/p/leaky.wasm", 15 * MIB, 15 * MIB),
            ],
            ..Default::default()
        };
        let rows = plugin_rows(&report, Some(1));
        let order: Vec<u32> = rows.iter().map(|row| row.id).collect();
        assert_eq!(order, vec![3, 2, 1]);
        assert_eq!(rows[0].fill_percent, 93);
        assert_eq!(rows[0].name, "leaky");
        assert!(rows[2].is_self);
        assert_eq!(rows[2].shared_slots, None);
    }

    #[test]
    fn shared_plugins_count_their_slots() {
        let mut shared = plugin(7, "zellij:bars", MIB, MIB);
        shared.is_shared = true;
        shared.slot_ids = vec![8, 9, 10];
        let report = DiagnosticsReport {
            plugins: vec![shared],
            ..Default::default()
        };
        assert_eq!(plugin_rows(&report, None)[0].shared_slots, Some(3));
    }

    fn record(at: u64, kind: PluginErrorKind) -> PluginErrorRecord {
        PluginErrorRecord {
            unix_time_ms: at,
            kind,
            command: Some("OpenFile".to_string()),
            permission: (kind == PluginErrorKind::Denied).then(|| "OpenFiles".to_string()),
            message: "nope".to_string(),
            repeats: 1,
        }
    }

    #[test]
    fn errors_from_all_plugins_come_newest_first() {
        let report = DiagnosticsReport {
            plugin_errors: vec![
                PluginErrorLog {
                    plugin_id: 1,
                    location: "zellij:tab-bar".to_string(),
                    total: 5,
                    records: vec![
                        record(10, PluginErrorKind::Failed),
                        record(30, PluginErrorKind::Denied),
                    ],
                },
                PluginErrorLog {
                    plugin_id: 4,
                    location: "file:/p/zellij-devtools.wasm".to_string(),
                    total: 1,
                    records: vec![record(20, PluginErrorKind::Crashed)],
                },
            ],
            ..Default::default()
        };
        let rows = error_rows(&report, Some(4));
        let times: Vec<u64> = rows.iter().map(|row| row.unix_time_ms).collect();
        assert_eq!(times, vec![30, 20, 10]);
        assert_eq!(rows[0].what, "OpenFile (needs OpenFiles)");
        assert_eq!(rows[1].plugin, "zellij-devtools");
        assert!(rows[1].is_self);
        assert_eq!(error_totals(&report), (2, 6));
    }

    #[test]
    fn ages_are_rough() {
        assert_eq!(age(10_500, 10_000), "now");
        assert_eq!(age(52_000, 10_000), "42s");
        assert_eq!(age(10_000 + 5 * 60_000, 10_000), "5m");
        assert_eq!(age(10_000 + 3 * 3_600_000, 10_000), "3h");
        assert_eq!(age(10_000 + 2 * 86_400_000, 10_000), "2d");
        assert_eq!(age(5, 10), "now", "a clock that went back");
    }

    #[test]
    fn clock_times_are_utc() {
        assert_eq!(utc_clock(0), "00:00:00 UTC");
        let three_days = 3 * 86_400_000;
        let afternoon = (13 * 3_600 + 4 * 60 + 5) * 1_000;
        assert_eq!(utc_clock(three_days + afternoon + 999), "13:04:05 UTC");
    }

    #[test]
    fn names_are_short() {
        assert_eq!(short_name("zellij:status-bar"), "status-bar");
        assert_eq!(
            short_name("file:/home/me/plugins/zjstatus.wasm"),
            "zjstatus"
        );
        assert_eq!(
            short_name(r"file:C:\Users\me\target\wasm32-wasip1\debug\zellij-devtools.wasm"),
            "zellij-devtools"
        );
        assert_eq!(
            short_name("https://example.com/releases/room.wasm?v=2"),
            "room"
        );
        assert_eq!(short_name("file:plain.wasm"), "plain");
        assert_eq!(short_name("https://example.com/"), "https://example.com/");
    }

    #[test]
    fn the_executor_line_flags_plugins_waiting_on_each_other() {
        let threads = vec![
            ExecutorThreadDiagnostics {
                index: 0,
                jobs_in_flight: 0,
                plugin_ids: vec![1, 2],
            },
            ExecutorThreadDiagnostics {
                index: 1,
                jobs_in_flight: 1,
                plugin_ids: vec![3],
            },
        ];
        assert_eq!(
            executor_summary(&threads),
            (
                "#0 2 plugins, 0 jobs in flight · #1 1 plugin, 1 job in flight".to_string(),
                false
            )
        );
        let busy = vec![ExecutorThreadDiagnostics {
            index: 0,
            jobs_in_flight: 3,
            plugin_ids: vec![1, 2],
        }];
        assert!(executor_summary(&busy).1);
        assert!(!executor_summary(&[]).1);
    }
}
