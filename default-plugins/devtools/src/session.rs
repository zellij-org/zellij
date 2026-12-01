//! Session overview built from stock plugin events.

use zellij_tile::prelude::*;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PaneCounts {
    pub terminals: usize,
    pub plugins: usize,
    pub floating: usize,
    pub exited: usize,
}

pub fn count_panes(manifest: &PaneManifest) -> PaneCounts {
    let mut counts = PaneCounts::default();
    for pane in manifest.panes.values().flatten() {
        if pane.is_plugin {
            counts.plugins += 1;
        } else {
            counts.terminals += 1;
        }
        if pane.is_floating {
            counts.floating += 1;
        }
        if pane.exited {
            counts.exited += 1;
        }
    }
    counts
}

#[derive(Debug, PartialEq, Eq)]
pub struct PaneRow {
    pub tab: String,
    /// Same format as `zellij action list-panes`: `terminal_3`, `plugin_2`.
    pub pane: String,
    pub title: String,
    /// Command for terminals, URL for plugins, exit status once exited.
    pub running: String,
    pub focused: bool,
    pub floating: bool,
}

/// One row per pane, ordered by tab position, then terminals before plugins,
/// then id.
pub fn pane_rows(tabs: &[TabInfo], manifest: &PaneManifest) -> Vec<PaneRow> {
    let mut positions: Vec<usize> = manifest.panes.keys().copied().collect();
    positions.sort_unstable();
    let mut rows = Vec::new();
    for position in positions {
        let tab = tab_name(tabs, position);
        let mut panes: Vec<&PaneInfo> = manifest.panes[&position].iter().collect();
        panes.sort_by_key(|p| (p.is_plugin, p.id));
        for pane in panes {
            let pane_id = if pane.is_plugin {
                PaneId::Plugin(pane.id)
            } else {
                PaneId::Terminal(pane.id)
            };
            rows.push(PaneRow {
                tab: tab.clone(),
                pane: pane_label(pane_id),
                title: pane.title.clone(),
                running: running(pane),
                focused: pane.is_focused,
                floating: pane.is_floating,
            });
        }
    }
    rows
}

/// The tab's name, or `#N` if the tab list hasn't arrived yet.
pub fn tab_name(tabs: &[TabInfo], position: usize) -> String {
    tabs.iter()
        .find(|t| t.position == position)
        .map(|t| t.name.clone())
        .unwrap_or_else(|| format!("#{}", position + 1))
}

/// Same format as `zellij action list-panes`: `terminal_3`, `plugin_2`.
pub fn pane_label(pane_id: PaneId) -> String {
    match pane_id {
        PaneId::Terminal(id) => format!("terminal_{id}"),
        PaneId::Plugin(id) => format!("plugin_{id}"),
    }
}

fn running(pane: &PaneInfo) -> String {
    if pane.is_plugin {
        pane.plugin_url.clone().unwrap_or_default()
    } else if pane.exited {
        match pane.exit_status {
            Some(code) => format!("exited ({code})"),
            None => "exited".to_string(),
        }
    } else {
        pane.terminal_command.clone().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn terminal(id: u32) -> PaneInfo {
        PaneInfo {
            id,
            title: format!("term {id}"),
            ..Default::default()
        }
    }

    fn plugin(id: u32, url: &str) -> PaneInfo {
        PaneInfo {
            id,
            is_plugin: true,
            plugin_url: Some(url.to_string()),
            ..Default::default()
        }
    }

    fn manifest() -> PaneManifest {
        let mut exited = terminal(4);
        exited.exited = true;
        exited.exit_status = Some(2);
        let mut floating = terminal(2);
        floating.is_floating = true;
        floating.terminal_command = Some("htop".to_string());
        PaneManifest {
            panes: HashMap::from([
                (1, vec![exited]),
                (0, vec![plugin(1, "zellij:tab-bar"), terminal(1), floating]),
            ]),
        }
    }

    #[test]
    fn counts_panes_by_kind() {
        assert_eq!(
            count_panes(&manifest()),
            PaneCounts {
                terminals: 3,
                plugins: 1,
                floating: 1,
                exited: 1,
            }
        );
    }

    #[test]
    fn rows_are_ordered_and_described() {
        let tabs = vec![TabInfo {
            position: 0,
            name: "main".to_string(),
            ..Default::default()
        }];
        let rows = pane_rows(&tabs, &manifest());
        let summary: Vec<(&str, &str, &str)> = rows
            .iter()
            .map(|r| (r.tab.as_str(), r.pane.as_str(), r.running.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("main", "terminal_1", ""),
                ("main", "terminal_2", "htop"),
                ("main", "plugin_1", "zellij:tab-bar"),
                ("#2", "terminal_4", "exited (2)"),
            ]
        );
    }
}
