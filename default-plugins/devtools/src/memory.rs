//! Memory tab: the diagnostics report's Panes and Memory sections.

use zellij_tile::prelude::*;

use crate::session::{pane_label, tab_name};

/// The sections the Memory tab asks for.
pub const SECTIONS: [DiagnosticsSection; 2] =
    [DiagnosticsSection::Panes, DiagnosticsSection::Memory];

#[derive(Debug, PartialEq, Eq)]
pub struct ScrollbackRow {
    pub tab: String,
    pub pane: String,
    pub viewport: String,
    pub lines: u64,
    pub limit: u64,
    /// 0 to 100.
    pub fill_percent: u64,
    pub cells: u64,
    pub bytes: u64,
    pub discarded: u64,
    pub in_alternate_screen: bool,
}

/// Panes with a terminal grid, largest scrollback (in bytes) first. Tab
/// names show unless `redact` or the report says diagnostics are redacted.
pub fn scrollback_rows(
    report: &DiagnosticsReport,
    tabs: &[TabInfo],
    redact: bool,
) -> Vec<ScrollbackRow> {
    let redact = redact || report.redacted;
    let mut rows: Vec<ScrollbackRow> = report
        .panes
        .iter()
        .filter_map(|pane| {
            let grid = pane.grid.as_ref()?;
            Some(ScrollbackRow {
                tab: tab_name(tabs, pane.tab_position, redact),
                pane: pane_label(pane.pane_id),
                viewport: format!("{}×{}", grid.viewport_cols, grid.viewport_rows),
                lines: grid.scrollback_lines,
                limit: grid.scrollback_limit,
                fill_percent: fill_percent(grid.scrollback_lines, grid.scrollback_limit),
                cells: grid.scrollback_cells,
                bytes: grid.scrollback_bytes_estimate,
                discarded: grid.lines_discarded,
                in_alternate_screen: grid.in_alternate_screen,
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| b.lines.cmp(&a.lines))
            .then_with(|| a.pane.cmp(&b.pane))
    });
    rows
}

fn fill_percent(lines: u64, limit: u64) -> u64 {
    if limit == 0 {
        return 0;
    }
    (lines.saturating_mul(100) / limit).min(100)
}

/// The headline: process memory, then what the server's shared stores hold.
pub fn summary(memory: &MemoryDiagnostics) -> String {
    let process = memory
        .process_rss_bytes
        .map(bytes)
        .unwrap_or_else(|| "unknown".to_string());
    format!(
        "Process {process} · scrollback {} · plugins {} · images {} of {} ({}) · clusters {} of {}",
        bytes(memory.scrollback_bytes_estimate),
        bytes(memory.plugin_linear_memory_bytes),
        bytes(memory.kitty_image_bytes),
        bytes(memory.kitty_image_quota_bytes),
        memory.kitty_image_count,
        bytes(memory.grapheme_cluster_bytes),
        bytes(memory.grapheme_cluster_limit_bytes),
    )
}

/// The sections the server couldn't fill in, for a warning line.
pub fn unsupported_sections(report: &DiagnosticsReport) -> Option<String> {
    if report.unsupported_sections.is_empty() {
        return None;
    }
    let names: Vec<String> = report
        .unsupported_sections
        .iter()
        .map(|section| format!("{section:?}"))
        .collect();
    Some(names.join(", "))
}

/// `12345` → `12 345`, for line counts.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(digit);
    }
    out
}

/// Binary units with one decimal above a KiB: `1.5 MiB`.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(id: u32, lines: u64, bytes: u64, alt: bool) -> PaneDiagnostics {
        PaneDiagnostics {
            pane_id: PaneId::Terminal(id),
            tab_position: 0,
            grid_count: 1,
            grid: Some(GridDiagnostics {
                viewport_rows: 24,
                viewport_cols: 80,
                scrollback_lines: lines,
                scrollback_limit: 10_000,
                scrollback_cells: 0,
                scrollback_bytes_estimate: bytes,
                lines_discarded: if lines >= 10_000 { 42 } else { 0 },
                in_alternate_screen: alt,
            }),
        }
    }

    #[test]
    fn rows_skip_panes_without_a_grid_and_rank_by_size() {
        let report = DiagnosticsReport {
            sections: vec![DiagnosticsSection::Panes],
            panes: vec![
                pane(1, 9_000, 100_000, false),
                PaneDiagnostics {
                    pane_id: PaneId::Plugin(1),
                    tab_position: 0,
                    grid_count: 2,
                    grid: None,
                },
                pane(2, 10_000, 2_000_000, true),
            ],
            ..Default::default()
        };
        let tabs = vec![TabInfo {
            position: 0,
            name: "main".to_string(),
            ..Default::default()
        }];
        let rows = scrollback_rows(&report, &tabs, false);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].pane, "terminal_2");
        assert_eq!(rows[0].fill_percent, 100);
        assert_eq!(rows[0].discarded, 42);
        assert!(rows[0].in_alternate_screen);
        assert_eq!(
            rows[1].pane, "terminal_1",
            "fewer bytes, despite fewer lines too"
        );
        assert_eq!(rows[1].fill_percent, 90);
        assert_eq!(rows[1].viewport, "80×24");
        assert_eq!(rows[1].tab, "main");
    }

    #[test]
    fn fill_handles_a_zero_limit() {
        assert_eq!(fill_percent(5, 0), 0);
        assert_eq!(fill_percent(20_000, 10_000), 100);
    }

    #[test]
    fn the_summary_names_every_store() {
        let memory = MemoryDiagnostics {
            process_rss_bytes: Some(212 * 1024 * 1024),
            scrollback_bytes_estimate: 41 * 1024 * 1024,
            grapheme_cluster_bytes: 200 * 1024,
            grapheme_cluster_entries: 12,
            grapheme_cluster_limit_bytes: 32 * 1024 * 1024,
            kitty_image_bytes: 0,
            kitty_image_count: 0,
            kitty_image_quota_bytes: 320 * 1024 * 1024,
            plugin_linear_memory_bytes: 9 * 1024 * 1024,
        };
        assert_eq!(
            summary(&memory),
            "Process 212.0 MiB · scrollback 41.0 MiB · plugins 9.0 MiB · images 0 B of 320.0 MiB \
             (0) · clusters 200.0 KiB of 32.0 MiB"
        );
        let unknown = MemoryDiagnostics::default();
        assert!(summary(&unknown).starts_with("Process unknown"));
    }

    #[test]
    fn unsupported_sections_are_named() {
        let report = DiagnosticsReport {
            unsupported_sections: vec![DiagnosticsSection::Unknown(7)],
            ..Default::default()
        };
        assert_eq!(unsupported_sections(&report).as_deref(), Some("Unknown(7)"));
        assert_eq!(unsupported_sections(&DiagnosticsReport::default()), None);
    }

    #[test]
    fn thousands_are_spaced() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(10_000), "10 000");
        assert_eq!(thousands(1_234_567), "1 234 567");
    }

    #[test]
    fn bytes_use_binary_units() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(16 * 1024 * 1024), "16.0 MiB");
    }
}
