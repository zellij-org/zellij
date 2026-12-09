pub use super::generated_api::api::diagnostics::{
    ApiCommandOutcome as ProtobufApiCommandOutcome, ApiTraceBatch as ProtobufApiTraceBatch,
    ApiTraceRecord as ProtobufApiTraceRecord, ClientDiagnostics as ProtobufClientDiagnostics,
    ClientKind as ProtobufClientKind, DiagnosticsPaneId as ProtobufDiagnosticsPaneId,
    DiagnosticsReport as ProtobufDiagnosticsReport,
    DiagnosticsRequest as ProtobufDiagnosticsRequest,
    DiagnosticsSection as ProtobufDiagnosticsSection, EventCount as ProtobufEventCount,
    ExecutorThreadDiagnostics as ProtobufExecutorThreadDiagnostics,
    GridDiagnostics as ProtobufGridDiagnostics, MemoryDiagnostics as ProtobufMemoryDiagnostics,
    PaneDiagnostics as ProtobufPaneDiagnostics, PluginDiagnostics as ProtobufPluginDiagnostics,
    PluginErrorKind as ProtobufPluginErrorKind, PluginErrorLog as ProtobufPluginErrorLog,
    PluginErrorRecord as ProtobufPluginErrorRecord, PluginEventLoad as ProtobufPluginEventLoad,
    QueueDiagnostics as ProtobufQueueDiagnostics,
};
use crate::data::PaneId;
use crate::diagnostics::{
    ApiCommandOutcome, ApiTraceBatch, ApiTraceRecord, ClientDiagnostics, ClientKind,
    DiagnosticsReport, DiagnosticsRequest, DiagnosticsSection, EventCount,
    ExecutorThreadDiagnostics, GridDiagnostics, MemoryDiagnostics, PaneDiagnostics,
    PluginDiagnostics, PluginErrorKind, PluginErrorLog, PluginErrorRecord, PluginEventLoad,
    QueueDiagnostics,
};

use std::convert::TryFrom;

/// Wire numbers this build doesn't know become `Unknown`, so a server can
/// report them back as unsupported and a peer can encode them unchanged.
/// The CLI's `dump-diagnostics` action uses the same numbers.
pub fn decode_section(value: i32) -> DiagnosticsSection {
    match ProtobufDiagnosticsSection::try_from(value) {
        Ok(ProtobufDiagnosticsSection::Panes) => DiagnosticsSection::Panes,
        Ok(ProtobufDiagnosticsSection::Memory) => DiagnosticsSection::Memory,
        Ok(ProtobufDiagnosticsSection::Plugins) => DiagnosticsSection::Plugins,
        Ok(ProtobufDiagnosticsSection::Queues) => DiagnosticsSection::Queues,
        Ok(ProtobufDiagnosticsSection::Clients) => DiagnosticsSection::Clients,
        Ok(ProtobufDiagnosticsSection::PluginErrors) => DiagnosticsSection::PluginErrors,
        Err(_) => DiagnosticsSection::Unknown(value),
    }
}

pub fn encode_section(section: DiagnosticsSection) -> i32 {
    match section {
        DiagnosticsSection::Panes => ProtobufDiagnosticsSection::Panes as i32,
        DiagnosticsSection::Memory => ProtobufDiagnosticsSection::Memory as i32,
        DiagnosticsSection::Plugins => ProtobufDiagnosticsSection::Plugins as i32,
        DiagnosticsSection::Queues => ProtobufDiagnosticsSection::Queues as i32,
        DiagnosticsSection::Clients => ProtobufDiagnosticsSection::Clients as i32,
        DiagnosticsSection::PluginErrors => ProtobufDiagnosticsSection::PluginErrors as i32,
        DiagnosticsSection::Unknown(value) => value,
    }
}

fn decode_sections(sections: Vec<i32>) -> Vec<DiagnosticsSection> {
    sections.into_iter().map(decode_section).collect()
}

fn encode_sections(sections: Vec<DiagnosticsSection>) -> Vec<i32> {
    sections.into_iter().map(encode_section).collect()
}

impl From<ProtobufDiagnosticsRequest> for DiagnosticsRequest {
    fn from(request: ProtobufDiagnosticsRequest) -> Self {
        // Unknown sections are kept: the server skips them but reports them.
        DiagnosticsRequest {
            sections: decode_sections(request.sections),
            error_records_per_plugin: request.error_records_per_plugin,
        }
    }
}

impl From<DiagnosticsRequest> for ProtobufDiagnosticsRequest {
    fn from(request: DiagnosticsRequest) -> Self {
        ProtobufDiagnosticsRequest {
            sections: encode_sections(request.sections),
            error_records_per_plugin: request.error_records_per_plugin,
        }
    }
}

impl TryFrom<ProtobufDiagnosticsReport> for DiagnosticsReport {
    type Error = &'static str;
    fn try_from(report: ProtobufDiagnosticsReport) -> Result<Self, &'static str> {
        Ok(DiagnosticsReport {
            // A newer server may fill in sections this build doesn't know;
            // there are no fields to put them in, so they are dropped.
            sections: decode_sections(report.sections)
                .into_iter()
                .filter(|section| section.is_known())
                .collect(),
            unsupported_sections: decode_sections(report.unsupported_sections),
            panes: report
                .panes
                .into_iter()
                .map(PaneDiagnostics::try_from)
                .collect::<Result<_, _>>()?,
            memory: report.memory.map(Into::into),
            plugins: report.plugins.into_iter().map(Into::into).collect(),
            plugin_executor_threads: report
                .plugin_executor_threads
                .into_iter()
                .map(Into::into)
                .collect(),
            queues: report.queues.into_iter().map(Into::into).collect(),
            clients: report.clients.into_iter().map(Into::into).collect(),
            plugin_errors: report.plugin_errors.into_iter().map(Into::into).collect(),
            redacted: report.redacted.unwrap_or(true),
            error_records_per_plugin: report.error_records_per_plugin,
        })
    }
}

impl From<DiagnosticsReport> for ProtobufDiagnosticsReport {
    fn from(report: DiagnosticsReport) -> Self {
        ProtobufDiagnosticsReport {
            sections: encode_sections(report.sections),
            unsupported_sections: encode_sections(report.unsupported_sections),
            panes: report.panes.into_iter().map(Into::into).collect(),
            memory: report.memory.map(Into::into),
            plugins: report.plugins.into_iter().map(Into::into).collect(),
            plugin_executor_threads: report
                .plugin_executor_threads
                .into_iter()
                .map(Into::into)
                .collect(),
            queues: report.queues.into_iter().map(Into::into).collect(),
            clients: report.clients.into_iter().map(Into::into).collect(),
            plugin_errors: report.plugin_errors.into_iter().map(Into::into).collect(),
            redacted: Some(report.redacted),
            error_records_per_plugin: report.error_records_per_plugin,
        }
    }
}

impl TryFrom<ProtobufPaneDiagnostics> for PaneDiagnostics {
    type Error = &'static str;
    fn try_from(pane: ProtobufPaneDiagnostics) -> Result<Self, &'static str> {
        let pane_id = pane.pane_id.ok_or("Pane diagnostics without a pane id")?;
        Ok(PaneDiagnostics {
            pane_id: if pane_id.is_plugin {
                PaneId::Plugin(pane_id.id)
            } else {
                PaneId::Terminal(pane_id.id)
            },
            tab_position: pane.tab_position as usize,
            grid_count: pane.grid_count,
            grid: pane.grid.map(Into::into),
        })
    }
}

impl From<PaneDiagnostics> for ProtobufPaneDiagnostics {
    fn from(pane: PaneDiagnostics) -> Self {
        let (id, is_plugin) = match pane.pane_id {
            PaneId::Terminal(id) => (id, false),
            PaneId::Plugin(id) => (id, true),
        };
        ProtobufPaneDiagnostics {
            pane_id: Some(ProtobufDiagnosticsPaneId { id, is_plugin }),
            tab_position: pane.tab_position as u32,
            grid_count: pane.grid_count,
            grid: pane.grid.map(Into::into),
        }
    }
}

impl From<ProtobufGridDiagnostics> for GridDiagnostics {
    fn from(grid: ProtobufGridDiagnostics) -> Self {
        GridDiagnostics {
            viewport_rows: grid.viewport_rows,
            viewport_cols: grid.viewport_cols,
            scrollback_lines: grid.scrollback_lines,
            scrollback_limit: grid.scrollback_limit,
            scrollback_cells: grid.scrollback_cells,
            scrollback_bytes_estimate: grid.scrollback_bytes_estimate,
            lines_discarded: grid.lines_discarded,
            in_alternate_screen: grid.in_alternate_screen,
        }
    }
}

impl From<GridDiagnostics> for ProtobufGridDiagnostics {
    fn from(grid: GridDiagnostics) -> Self {
        ProtobufGridDiagnostics {
            viewport_rows: grid.viewport_rows,
            viewport_cols: grid.viewport_cols,
            scrollback_lines: grid.scrollback_lines,
            scrollback_limit: grid.scrollback_limit,
            scrollback_cells: grid.scrollback_cells,
            scrollback_bytes_estimate: grid.scrollback_bytes_estimate,
            lines_discarded: grid.lines_discarded,
            in_alternate_screen: grid.in_alternate_screen,
        }
    }
}

impl From<ProtobufMemoryDiagnostics> for MemoryDiagnostics {
    fn from(memory: ProtobufMemoryDiagnostics) -> Self {
        MemoryDiagnostics {
            process_rss_bytes: memory.process_rss_bytes,
            scrollback_bytes_estimate: memory.scrollback_bytes_estimate,
            grapheme_cluster_bytes: memory.grapheme_cluster_bytes,
            grapheme_cluster_entries: memory.grapheme_cluster_entries,
            grapheme_cluster_limit_bytes: memory.grapheme_cluster_limit_bytes,
            kitty_image_bytes: memory.kitty_image_bytes,
            kitty_image_count: memory.kitty_image_count,
            kitty_image_quota_bytes: memory.kitty_image_quota_bytes,
            plugin_linear_memory_bytes: memory.plugin_linear_memory_bytes,
        }
    }
}

impl From<MemoryDiagnostics> for ProtobufMemoryDiagnostics {
    fn from(memory: MemoryDiagnostics) -> Self {
        ProtobufMemoryDiagnostics {
            process_rss_bytes: memory.process_rss_bytes,
            scrollback_bytes_estimate: memory.scrollback_bytes_estimate,
            grapheme_cluster_bytes: memory.grapheme_cluster_bytes,
            grapheme_cluster_entries: memory.grapheme_cluster_entries,
            grapheme_cluster_limit_bytes: memory.grapheme_cluster_limit_bytes,
            kitty_image_bytes: memory.kitty_image_bytes,
            kitty_image_count: memory.kitty_image_count,
            kitty_image_quota_bytes: memory.kitty_image_quota_bytes,
            plugin_linear_memory_bytes: memory.plugin_linear_memory_bytes,
        }
    }
}

impl From<ProtobufPluginDiagnostics> for PluginDiagnostics {
    fn from(plugin: ProtobufPluginDiagnostics) -> Self {
        PluginDiagnostics {
            plugin_id: plugin.plugin_id,
            location: plugin.location,
            is_shared: plugin.is_shared,
            slot_ids: plugin.slot_ids,
            instances: plugin.instances,
            workers: plugin.workers,
            linear_memory_bytes: plugin.linear_memory_bytes,
            largest_linear_memory_bytes: plugin.largest_linear_memory_bytes,
            linear_memory_limit_bytes: plugin.linear_memory_limit_bytes,
            executor_thread: plugin.executor_thread,
        }
    }
}

impl From<PluginDiagnostics> for ProtobufPluginDiagnostics {
    fn from(plugin: PluginDiagnostics) -> Self {
        ProtobufPluginDiagnostics {
            plugin_id: plugin.plugin_id,
            location: plugin.location,
            is_shared: plugin.is_shared,
            slot_ids: plugin.slot_ids,
            instances: plugin.instances,
            workers: plugin.workers,
            linear_memory_bytes: plugin.linear_memory_bytes,
            largest_linear_memory_bytes: plugin.largest_linear_memory_bytes,
            linear_memory_limit_bytes: plugin.linear_memory_limit_bytes,
            executor_thread: plugin.executor_thread,
        }
    }
}

fn decode_client_kind(value: i32) -> ClientKind {
    match ProtobufClientKind::try_from(value) {
        Ok(ProtobufClientKind::Terminal) => ClientKind::Terminal,
        Ok(ProtobufClientKind::DesktopWindow) => ClientKind::DesktopWindow,
        Ok(ProtobufClientKind::WebBrowser) => ClientKind::WebBrowser,
        Ok(ProtobufClientKind::Watcher) => ClientKind::Watcher,
        Ok(ProtobufClientKind::Cli) => ClientKind::Cli,
        Err(_) => ClientKind::Unknown(value),
    }
}

fn encode_client_kind(kind: ClientKind) -> i32 {
    match kind {
        ClientKind::Terminal => ProtobufClientKind::Terminal as i32,
        ClientKind::DesktopWindow => ProtobufClientKind::DesktopWindow as i32,
        ClientKind::WebBrowser => ProtobufClientKind::WebBrowser as i32,
        ClientKind::Watcher => ProtobufClientKind::Watcher as i32,
        ClientKind::Cli => ProtobufClientKind::Cli as i32,
        ClientKind::Unknown(value) => value,
    }
}

impl From<ProtobufClientDiagnostics> for ClientDiagnostics {
    fn from(client: ProtobufClientDiagnostics) -> Self {
        ClientDiagnostics {
            client_id: client.client_id,
            kind: decode_client_kind(client.kind),
            watching: client.watching,
            structured_frames: client.structured_frames,
            output_backlog: client.output_backlog,
            output_backlog_limit: client.output_backlog_limit,
            last_frame_ack_us: client.last_frame_ack_us,
            frame_awaiting_ack_us: client.frame_awaiting_ack_us,
        }
    }
}

impl From<ClientDiagnostics> for ProtobufClientDiagnostics {
    fn from(client: ClientDiagnostics) -> Self {
        ProtobufClientDiagnostics {
            client_id: client.client_id,
            kind: encode_client_kind(client.kind),
            watching: client.watching,
            structured_frames: client.structured_frames,
            output_backlog: client.output_backlog,
            output_backlog_limit: client.output_backlog_limit,
            last_frame_ack_us: client.last_frame_ack_us,
            frame_awaiting_ack_us: client.frame_awaiting_ack_us,
        }
    }
}

fn decode_outcome(value: i32) -> ApiCommandOutcome {
    match ProtobufApiCommandOutcome::try_from(value) {
        Ok(ProtobufApiCommandOutcome::CommandOk) => ApiCommandOutcome::Ok,
        Ok(ProtobufApiCommandOutcome::CommandFailed) => ApiCommandOutcome::Failed,
        Ok(ProtobufApiCommandOutcome::CommandDenied) => ApiCommandOutcome::Denied,
        Ok(ProtobufApiCommandOutcome::CommandForbidden) => ApiCommandOutcome::Forbidden,
        Ok(ProtobufApiCommandOutcome::CommandUndecodable) => ApiCommandOutcome::Undecodable,
        Err(_) => ApiCommandOutcome::Unknown(value),
    }
}

fn encode_outcome(outcome: ApiCommandOutcome) -> i32 {
    match outcome {
        ApiCommandOutcome::Ok => ProtobufApiCommandOutcome::CommandOk as i32,
        ApiCommandOutcome::Failed => ProtobufApiCommandOutcome::CommandFailed as i32,
        ApiCommandOutcome::Denied => ProtobufApiCommandOutcome::CommandDenied as i32,
        ApiCommandOutcome::Forbidden => ProtobufApiCommandOutcome::CommandForbidden as i32,
        ApiCommandOutcome::Undecodable => ProtobufApiCommandOutcome::CommandUndecodable as i32,
        ApiCommandOutcome::Unknown(value) => value,
    }
}

impl From<ProtobufApiTraceRecord> for ApiTraceRecord {
    fn from(record: ProtobufApiTraceRecord) -> Self {
        ApiTraceRecord {
            seq: record.seq,
            unix_time_us: record.unix_time_us,
            plugin_id: record.plugin_id,
            command: record.command,
            outcome: decode_outcome(record.outcome),
            permission: record.permission,
            message: record.message,
            duration_us: record.duration_us,
            summary: record.summary,
        }
    }
}

impl From<ApiTraceRecord> for ProtobufApiTraceRecord {
    fn from(record: ApiTraceRecord) -> Self {
        ProtobufApiTraceRecord {
            seq: record.seq,
            unix_time_us: record.unix_time_us,
            plugin_id: record.plugin_id,
            command: record.command,
            outcome: encode_outcome(record.outcome),
            permission: record.permission,
            message: record.message,
            duration_us: record.duration_us,
            summary: record.summary,
        }
    }
}

impl From<ProtobufApiTraceBatch> for ApiTraceBatch {
    fn from(batch: ProtobufApiTraceBatch) -> Self {
        ApiTraceBatch {
            dropped: batch.dropped,
            window_us: batch.window_us,
            records: batch.records.into_iter().map(Into::into).collect(),
            events: batch.events.into_iter().map(Into::into).collect(),
            redacted: batch.redacted.unwrap_or(true),
            missed_us: batch.missed_us,
        }
    }
}

impl From<ApiTraceBatch> for ProtobufApiTraceBatch {
    fn from(batch: ApiTraceBatch) -> Self {
        ProtobufApiTraceBatch {
            dropped: batch.dropped,
            window_us: batch.window_us,
            records: batch.records.into_iter().map(Into::into).collect(),
            events: batch.events.into_iter().map(Into::into).collect(),
            redacted: Some(batch.redacted),
            missed_us: batch.missed_us,
        }
    }
}

impl From<ProtobufPluginEventLoad> for PluginEventLoad {
    fn from(load: ProtobufPluginEventLoad) -> Self {
        PluginEventLoad {
            plugin_id: load.plugin_id,
            events: load
                .events
                .into_iter()
                .map(|count| EventCount {
                    event: count.event,
                    count: count.count,
                })
                .collect(),
            update_time_us: load.update_time_us,
            renders: load.renders,
            render_time_us: load.render_time_us,
            commands: load.commands,
            failed_commands: load.failed_commands,
        }
    }
}

impl From<PluginEventLoad> for ProtobufPluginEventLoad {
    fn from(load: PluginEventLoad) -> Self {
        ProtobufPluginEventLoad {
            plugin_id: load.plugin_id,
            events: load
                .events
                .into_iter()
                .map(|count| ProtobufEventCount {
                    event: count.event,
                    count: count.count,
                })
                .collect(),
            update_time_us: load.update_time_us,
            renders: load.renders,
            render_time_us: load.render_time_us,
            commands: load.commands,
            failed_commands: load.failed_commands,
        }
    }
}

fn decode_error_kind(value: i32) -> PluginErrorKind {
    match ProtobufPluginErrorKind::try_from(value) {
        Ok(ProtobufPluginErrorKind::Failed) => PluginErrorKind::Failed,
        Ok(ProtobufPluginErrorKind::Denied) => PluginErrorKind::Denied,
        Ok(ProtobufPluginErrorKind::Forbidden) => PluginErrorKind::Forbidden,
        Ok(ProtobufPluginErrorKind::Undecodable) => PluginErrorKind::Undecodable,
        Ok(ProtobufPluginErrorKind::Crashed) => PluginErrorKind::Crashed,
        Ok(ProtobufPluginErrorKind::LoadFailed) => PluginErrorKind::LoadFailed,
        Err(_) => PluginErrorKind::Unknown(value),
    }
}

fn encode_error_kind(kind: PluginErrorKind) -> i32 {
    match kind {
        PluginErrorKind::Failed => ProtobufPluginErrorKind::Failed as i32,
        PluginErrorKind::Denied => ProtobufPluginErrorKind::Denied as i32,
        PluginErrorKind::Forbidden => ProtobufPluginErrorKind::Forbidden as i32,
        PluginErrorKind::Undecodable => ProtobufPluginErrorKind::Undecodable as i32,
        PluginErrorKind::Crashed => ProtobufPluginErrorKind::Crashed as i32,
        PluginErrorKind::LoadFailed => ProtobufPluginErrorKind::LoadFailed as i32,
        PluginErrorKind::Unknown(value) => value,
    }
}

impl From<ProtobufPluginErrorRecord> for PluginErrorRecord {
    fn from(record: ProtobufPluginErrorRecord) -> Self {
        PluginErrorRecord {
            unix_time_ms: record.unix_time_ms,
            kind: decode_error_kind(record.kind),
            command: record.command,
            permission: record.permission,
            message: record.message,
            repeats: record.repeats,
        }
    }
}

impl From<PluginErrorRecord> for ProtobufPluginErrorRecord {
    fn from(record: PluginErrorRecord) -> Self {
        ProtobufPluginErrorRecord {
            unix_time_ms: record.unix_time_ms,
            kind: encode_error_kind(record.kind),
            command: record.command,
            permission: record.permission,
            message: record.message,
            repeats: record.repeats,
        }
    }
}

impl From<ProtobufPluginErrorLog> for PluginErrorLog {
    fn from(log: ProtobufPluginErrorLog) -> Self {
        PluginErrorLog {
            plugin_id: log.plugin_id,
            location: log.location,
            total: log.total,
            records: log.records.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<PluginErrorLog> for ProtobufPluginErrorLog {
    fn from(log: PluginErrorLog) -> Self {
        ProtobufPluginErrorLog {
            plugin_id: log.plugin_id,
            location: log.location,
            total: log.total,
            records: log.records.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<ProtobufQueueDiagnostics> for QueueDiagnostics {
    fn from(queue: ProtobufQueueDiagnostics) -> Self {
        QueueDiagnostics {
            name: queue.name,
            depth: queue.depth,
            capacity: queue.capacity,
        }
    }
}

impl From<QueueDiagnostics> for ProtobufQueueDiagnostics {
    fn from(queue: QueueDiagnostics) -> Self {
        ProtobufQueueDiagnostics {
            name: queue.name,
            depth: queue.depth,
            capacity: queue.capacity,
        }
    }
}

impl From<ProtobufExecutorThreadDiagnostics> for ExecutorThreadDiagnostics {
    fn from(thread: ProtobufExecutorThreadDiagnostics) -> Self {
        ExecutorThreadDiagnostics {
            index: thread.index,
            jobs_in_flight: thread.jobs_in_flight,
            plugin_ids: thread.plugin_ids,
        }
    }
}

impl From<ExecutorThreadDiagnostics> for ProtobufExecutorThreadDiagnostics {
    fn from(thread: ExecutorThreadDiagnostics) -> Self {
        ProtobufExecutorThreadDiagnostics {
            index: thread.index,
            jobs_in_flight: thread.jobs_in_flight,
            plugin_ids: thread.plugin_ids,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    /// A section number no build knows yet, standing in for one added later.
    const FUTURE_SECTION: i32 = 999;

    fn sample_report() -> DiagnosticsReport {
        DiagnosticsReport {
            sections: DiagnosticsSection::ALL.to_vec(),
            unsupported_sections: vec![],
            memory: Some(MemoryDiagnostics {
                process_rss_bytes: Some(212 * 1024 * 1024),
                scrollback_bytes_estimate: 6_874_048,
                grapheme_cluster_bytes: 4_096,
                grapheme_cluster_entries: 12,
                grapheme_cluster_limit_bytes: 32 * 1024 * 1024,
                kitty_image_bytes: 18 * 1024 * 1024,
                kitty_image_count: 3,
                kitty_image_quota_bytes: 320 * 1024 * 1024,
                plugin_linear_memory_bytes: 9 * 1024 * 1024,
            }),
            plugins: vec![
                PluginDiagnostics {
                    plugin_id: 2,
                    location: "zellij:status-bar".to_string(),
                    is_shared: false,
                    slot_ids: vec![],
                    instances: 2,
                    workers: 1,
                    linear_memory_bytes: 6 * 1024 * 1024,
                    largest_linear_memory_bytes: 3 * 1024 * 1024,
                    linear_memory_limit_bytes: 16 * 1024 * 1024,
                    executor_thread: Some(1),
                },
                PluginDiagnostics {
                    plugin_id: 7,
                    location: "file:/plugins/bars.wasm".to_string(),
                    is_shared: true,
                    slot_ids: vec![8, 9],
                    instances: 1,
                    workers: 0,
                    linear_memory_bytes: 3 * 1024 * 1024,
                    largest_linear_memory_bytes: 3 * 1024 * 1024,
                    linear_memory_limit_bytes: 16 * 1024 * 1024,
                    executor_thread: None,
                },
            ],
            plugin_executor_threads: vec![
                ExecutorThreadDiagnostics {
                    index: 0,
                    jobs_in_flight: 0,
                    plugin_ids: vec![],
                },
                ExecutorThreadDiagnostics {
                    index: 1,
                    jobs_in_flight: 3,
                    plugin_ids: vec![2, 5],
                },
            ],
            queues: vec![
                QueueDiagnostics {
                    name: "screen".to_string(),
                    depth: 12,
                    capacity: None,
                },
                QueueDiagnostics {
                    name: "screen_bounded".to_string(),
                    depth: 50,
                    capacity: Some(50),
                },
            ],
            clients: vec![
                ClientDiagnostics {
                    client_id: 1,
                    kind: ClientKind::DesktopWindow,
                    watching: None,
                    structured_frames: true,
                    output_backlog: Some(3),
                    output_backlog_limit: 5_000,
                    last_frame_ack_us: Some(1_850),
                    frame_awaiting_ack_us: None,
                },
                ClientDiagnostics {
                    client_id: 3,
                    kind: ClientKind::Watcher,
                    watching: Some(1),
                    output_backlog: Some(0),
                    output_backlog_limit: 5_000,
                    ..Default::default()
                },
                ClientDiagnostics {
                    client_id: 4,
                    kind: ClientKind::Cli,
                    output_backlog: None,
                    output_backlog_limit: 5_000,
                    ..Default::default()
                },
            ],
            panes: vec![
                PaneDiagnostics {
                    pane_id: PaneId::Terminal(3),
                    tab_position: 1,
                    grid_count: 1,
                    grid: Some(GridDiagnostics {
                        viewport_rows: 40,
                        viewport_cols: 120,
                        scrollback_lines: 9_876,
                        scrollback_limit: 10_000,
                        scrollback_cells: 400_000,
                        scrollback_bytes_estimate: 6_874_048,
                        lines_discarded: 123_456,
                        in_alternate_screen: true,
                    }),
                },
                PaneDiagnostics {
                    pane_id: PaneId::Plugin(2),
                    tab_position: 0,
                    grid_count: 3,
                    grid: None,
                },
            ],
            plugin_errors: vec![PluginErrorLog {
                plugin_id: 2,
                location: "zellij:status-bar".to_string(),
                total: 70,
                records: vec![
                    PluginErrorRecord {
                        unix_time_ms: 1_795_547_345_498,
                        kind: PluginErrorKind::Denied,
                        command: Some("OpenFile".to_string()),
                        permission: Some("OpenFiles".to_string()),
                        message: "permission denied".to_string(),
                        repeats: 3,
                    },
                    PluginErrorRecord {
                        unix_time_ms: 1_795_547_345_600,
                        kind: PluginErrorKind::Crashed,
                        command: None,
                        permission: None,
                        message: "wasm trap: unreachable".to_string(),
                        repeats: 1,
                    },
                ],
            }],
            redacted: true,
            error_records_per_plugin: Some(64),
        }
    }

    fn over_the_wire(report: DiagnosticsReport) -> DiagnosticsReport {
        let bytes = ProtobufDiagnosticsReport::from(report).encode_to_vec();
        let decoded = ProtobufDiagnosticsReport::decode(bytes.as_slice()).unwrap();
        DiagnosticsReport::try_from(decoded).unwrap()
    }

    #[test]
    fn a_report_survives_the_wire() {
        let report = sample_report();
        assert_eq!(over_the_wire(report.clone()), report);
    }

    #[test]
    fn a_request_survives_the_wire() {
        let request = DiagnosticsRequest::new(&[DiagnosticsSection::Panes]);
        let bytes = ProtobufDiagnosticsRequest::from(request.clone()).encode_to_vec();
        let decoded = ProtobufDiagnosticsRequest::decode(bytes.as_slice()).unwrap();
        assert_eq!(DiagnosticsRequest::from(decoded), request);
        let request = request.with_error_records_per_plugin(1);
        let bytes = ProtobufDiagnosticsRequest::from(request.clone()).encode_to_vec();
        let decoded = ProtobufDiagnosticsRequest::decode(bytes.as_slice()).unwrap();
        assert_eq!(DiagnosticsRequest::from(decoded), request);
    }

    #[test]
    fn a_server_keeps_unknown_requested_sections_to_report_them() {
        let request = ProtobufDiagnosticsRequest {
            sections: vec![ProtobufDiagnosticsSection::Panes as i32, FUTURE_SECTION],
            error_records_per_plugin: None,
        };
        let request = DiagnosticsRequest::from(request);
        assert_eq!(request.resolved_sections(), vec![DiagnosticsSection::Panes]);
        assert_eq!(
            request.unsupported_sections(),
            vec![DiagnosticsSection::Unknown(FUTURE_SECTION)]
        );
    }

    #[test]
    fn unsupported_sections_reach_the_plugin_by_their_wire_number() {
        let report = DiagnosticsReport {
            unsupported_sections: vec![DiagnosticsSection::Unknown(FUTURE_SECTION)],
            ..Default::default()
        };
        let encoded = ProtobufDiagnosticsReport::from(report.clone());
        assert_eq!(encoded.unsupported_sections, vec![FUTURE_SECTION]);
        assert_eq!(over_the_wire(report.clone()), report);
    }

    #[test]
    fn a_plugin_drops_filled_in_sections_it_does_not_know() {
        let report = ProtobufDiagnosticsReport {
            sections: vec![ProtobufDiagnosticsSection::Panes as i32, FUTURE_SECTION],
            ..Default::default()
        };
        assert_eq!(
            DiagnosticsReport::try_from(report).unwrap().sections,
            vec![DiagnosticsSection::Panes]
        );
    }

    #[test]
    fn an_unknown_process_size_stays_unknown() {
        let report = DiagnosticsReport {
            sections: vec![DiagnosticsSection::Memory],
            memory: Some(MemoryDiagnostics::default()),
            ..Default::default()
        };
        let decoded = over_the_wire(report);
        assert_eq!(decoded.memory.unwrap().process_rss_bytes, None);
    }

    #[test]
    fn a_client_kind_from_a_newer_server_keeps_its_number() {
        let client = ProtobufClientDiagnostics {
            client_id: 2,
            kind: FUTURE_SECTION,
            ..Default::default()
        };
        let decoded = ClientDiagnostics::from(client);
        assert_eq!(decoded.kind, ClientKind::Unknown(FUTURE_SECTION));
        assert_eq!(
            ProtobufClientDiagnostics::from(decoded).kind,
            FUTURE_SECTION
        );
    }

    #[test]
    fn an_error_kind_from_a_newer_server_keeps_its_number() {
        let record = ProtobufPluginErrorRecord {
            kind: FUTURE_SECTION,
            ..Default::default()
        };
        let decoded = PluginErrorRecord::from(record);
        assert_eq!(decoded.kind, PluginErrorKind::Unknown(FUTURE_SECTION));
        assert_eq!(
            ProtobufPluginErrorRecord::from(decoded).kind,
            FUTURE_SECTION
        );
    }

    #[test]
    fn a_report_or_batch_that_doesn_t_say_reads_as_redacted() {
        // As a server from before the field sends them, or a peer that
        // left it out.
        let bytes = ProtobufDiagnosticsReport::default().encode_to_vec();
        let report: DiagnosticsReport = ProtobufDiagnosticsReport::decode(bytes.as_slice())
            .unwrap()
            .try_into()
            .unwrap();
        assert!(report.redacted);
        let bytes = ProtobufApiTraceBatch::default().encode_to_vec();
        let batch: ApiTraceBatch = ProtobufApiTraceBatch::decode(bytes.as_slice())
            .unwrap()
            .into();
        assert!(batch.redacted);
        let unredacted = DiagnosticsReport {
            redacted: false,
            ..Default::default()
        };
        let bytes = ProtobufDiagnosticsReport::from(unredacted).encode_to_vec();
        let report: DiagnosticsReport = ProtobufDiagnosticsReport::decode(bytes.as_slice())
            .unwrap()
            .try_into()
            .unwrap();
        assert!(!report.redacted, "said off, it stays off");
    }

    #[test]
    fn a_trace_batch_survives_the_wire() {
        let batch = ApiTraceBatch {
            dropped: 37,
            window_us: 250_000,
            events: vec![PluginEventLoad {
                plugin_id: 7,
                events: vec![
                    EventCount {
                        event: "Timer".to_string(),
                        count: 25,
                    },
                    EventCount {
                        event: "TabUpdate".to_string(),
                        count: 2,
                    },
                ],
                update_time_us: 1_200,
                renders: 25,
                render_time_us: 9_000,
                commands: 12,
                failed_commands: 3,
            }],
            records: vec![
                ApiTraceRecord {
                    seq: 4,
                    unix_time_us: 1_795_547_345_498_123,
                    plugin_id: 7,
                    command: Some("RunCommand".to_string()),
                    outcome: ApiCommandOutcome::Denied,
                    permission: Some("RunCommands".to_string()),
                    message: None,
                    duration_us: 12,
                    summary: Some("git (+3 args)".to_string()),
                },
                ApiTraceRecord {
                    seq: 5,
                    command: None,
                    outcome: ApiCommandOutcome::Undecodable,
                    message: Some("failed to convert serialized command".to_string()),
                    ..Default::default()
                },
            ],
            redacted: true,
            missed_us: 20_000_000,
        };
        let bytes = ProtobufApiTraceBatch::from(batch.clone()).encode_to_vec();
        let decoded = ProtobufApiTraceBatch::decode(bytes.as_slice()).unwrap();
        assert_eq!(ApiTraceBatch::from(decoded), batch);
        let future = ProtobufApiTraceRecord {
            outcome: FUTURE_SECTION,
            ..Default::default()
        };
        assert_eq!(
            ApiTraceRecord::from(future).outcome,
            ApiCommandOutcome::Unknown(FUTURE_SECTION)
        );
    }

    #[test]
    fn pane_diagnostics_need_a_pane_id() {
        let pane = ProtobufPaneDiagnostics {
            pane_id: None,
            ..Default::default()
        };
        assert!(PaneDiagnostics::try_from(pane).is_err());
    }
}
