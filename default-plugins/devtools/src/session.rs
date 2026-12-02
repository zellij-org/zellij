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

/// What a pane's title shows while diagnostics are redacted.
pub const REDACTED: &str = "(redacted)";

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
/// then id. Redacted (`redact_diagnostics`), without the text that comes
/// from outside Zellij: tab names, pane titles (a command pane's is its
/// command line), arguments and plugin directories.
pub fn pane_rows(tabs: &[TabInfo], manifest: &PaneManifest, redact: bool) -> Vec<PaneRow> {
    let mut positions: Vec<usize> = manifest.panes.keys().copied().collect();
    positions.sort_unstable();
    let mut rows = Vec::new();
    for position in positions {
        let tab = tab_name(tabs, position, redact);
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
                title: if redact {
                    REDACTED.to_string()
                } else {
                    pane.title.clone()
                },
                running: running(pane, redact),
                focused: pane.is_focused,
                floating: pane.is_floating,
            });
        }
    }
    rows
}

/// The tab's name, or `#N` while redacted or before the tab list arrives.
pub fn tab_name(tabs: &[TabInfo], position: usize, redact: bool) -> String {
    tabs.iter()
        .find(|t| t.position == position && !redact)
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

fn running(pane: &PaneInfo, redact: bool) -> String {
    if pane.is_plugin {
        let url = pane.plugin_url.as_deref().unwrap_or_default();
        if redact && !url.is_empty() {
            redacted_plugin_location(url)
        } else {
            url.to_string()
        }
    } else if pane.exited {
        match pane.exit_status {
            Some(code) => format!("exited ({code})"),
            None => "exited".to_string(),
        }
    } else {
        let command = pane.terminal_command.as_deref().unwrap_or_default();
        if redact {
            program_of(command)
        } else {
            command.to_string()
        }
    }
}

/// `git …`: the program a command line runs, without its directory or
/// arguments. The command line comes as one string, so its first word
/// stands for the program.
fn program_of(command: &str) -> String {
    let mut words = command.split_whitespace();
    let Some(program) = words.next() else {
        return String::new();
    };
    let name = program
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(program);
    let name: String = name.chars().filter(|c| !c.is_control()).take(32).collect();
    if words.next().is_some() {
        format!("{name} …")
    } else {
        name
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
        let rows = pane_rows(&tabs, &manifest(), false);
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

    #[test]
    fn redacted_rows_hold_no_text_from_outside_zellij() {
        // A command pane's title is its command line, unless it's named.
        let command = "/home/me/bin/deploy --token=hunter2 customer-x";
        let mut deploy = terminal(5);
        deploy.title = command.to_string();
        deploy.terminal_command = Some(command.to_string());
        let mut shell = terminal(6);
        shell.title = "~/customer-x".to_string();
        let manifest = PaneManifest {
            panes: HashMap::from([(
                0,
                vec![
                    deploy,
                    shell,
                    plugin(7, "file:/home/me/customer-x/notes.wasm"),
                ],
            )]),
        };
        let tabs = vec![TabInfo {
            position: 0,
            name: "customer-x".to_string(),
            ..Default::default()
        }];
        let rows = pane_rows(&tabs, &manifest, true);
        let shown: Vec<(&str, &str, &str)> = rows
            .iter()
            .map(|r| (r.tab.as_str(), r.title.as_str(), r.running.as_str()))
            .collect();
        assert_eq!(
            shown,
            vec![
                ("#1", REDACTED, "deploy …"),
                ("#1", REDACTED, ""),
                ("#1", REDACTED, "file:…/notes.wasm"),
            ]
        );
        for row in &rows {
            for private in ["me", "hunter2", "customer-x", "home"] {
                let text = format!("{} {} {}", row.tab, row.title, row.running);
                assert!(!text.contains(private), "{private} in {text}");
            }
        }
    }
}
