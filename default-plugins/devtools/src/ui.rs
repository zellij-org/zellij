//! Drawing. Callers pass in the data and the tables' state; nothing here
//! reads other plugin state.

use std::ops::Range;

use zellij_tile::prelude::*;

use crate::health::{Check, Level};
use crate::memory::{bytes as memory_bytes, thousands, ScrollbackRow};
use crate::plugins::{
    age, error_kind_name, outcome_name, rate, utc_clock, ErrorRow, PluginRow, SummaryRow, TraceRow,
};
use crate::session::{PaneCounts, PaneRow};
use crate::table::{self, truncate, Cell, Details, Interactive, Row, SortKey, TableState};
use crate::tabs::{self, view_title, PluginsPage, Tab};
use crate::threads::{duration, ClientRow, ExecutorRow, QueueRow};

/// Tab bar on line 0: the tabs, numbered. Returns the columns
/// each tab took, for clicks.
pub fn tab_bar(active: Tab, cols: usize) -> Vec<(Tab, Range<usize>)> {
    let mut x = 0;
    let mut drawn = vec![];
    for (tab, label) in Tab::ALL.iter().zip(tabs::tab_labels(cols, &Tab::ALL)) {
        let width = tabs::ribbon_width(&label);
        if x + width > cols {
            break;
        }
        let mut text = Text::from(label);
        if *tab == active {
            text = text.selected();
        }
        print_ribbon_with_coordinates(text, x, 0, None, None);
        drawn.push((*tab, x..x + width));
        x += width;
    }
    drawn
}

/// The Plugins tab's views on line 1, the open one highlighted. Each title
/// starts with its key, which is colored. `errors` puts a count on Errors.
/// Returns the columns each view took, for clicks.
pub fn plugins_pages(
    active: PluginsPage,
    pages: &[PluginsPage],
    errors: u64,
    cols: usize,
) -> Vec<(PluginsPage, Range<usize>)> {
    let mut x = 1;
    let mut drawn = vec![];
    for page in pages {
        let title = page.title();
        let mut label = format!(" {title} ");
        let mut badge = vec![];
        if *page == PluginsPage::Errors && errors > 0 {
            let count = thousands(errors);
            let start = title.chars().count() + 2;
            badge = (start..start + count.chars().count()).collect();
            label = format!(" {title} {count} ");
        }
        let width = label.chars().count();
        if x + width > cols {
            break;
        }
        let mut text = Text::from(label)
            .color_indices(3, vec![1])
            .error_color_indices(badge);
        if *page == active {
            text = text.selected();
        }
        print_text_with_coordinates(text, x, 1, None, None);
        drawn.push((*page, x..x + width));
        x += width + 1;
    }
    drawn
}

/// A key and what it does, for the footer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub keys: String,
    pub action: String,
    /// When the line is too narrow, hints with the highest number go first;
    /// 0 never goes.
    pub drop_order: u8,
}

impl Hint {
    pub fn new(keys: impl Into<String>, action: impl Into<String>, drop_order: u8) -> Self {
        Hint {
            keys: keys.into(),
            action: action.into(),
            drop_order,
        }
    }

    fn width(&self) -> usize {
        self.keys.chars().count() + 1 + self.action.chars().count()
    }
}

/// The last line: the keys for what's on screen, and `status` on the right
/// if there's room.
pub fn footer(hints: &[Hint], status: Option<&str>, rows: usize, cols: usize) {
    if rows < 4 {
        return;
    }
    print_text_with_coordinates(
        footer_text(hints, status, cols),
        0,
        rows - 1,
        Some(cols),
        None,
    );
}

fn footer_text(hints: &[Hint], status: Option<&str>, cols: usize) -> Text {
    const GAP: &str = "  ";
    let mut shown: Vec<&Hint> = hints.iter().collect();
    let width = |shown: &[&Hint]| {
        shown.iter().map(|hint| hint.width()).sum::<usize>()
            + GAP.len() * shown.len().saturating_sub(1)
    };
    while width(&shown) > cols {
        let Some((index, hint)) = shown
            .iter()
            .enumerate()
            .max_by_key(|(index, hint)| (hint.drop_order, *index))
        else {
            break;
        };
        if hint.drop_order == 0 {
            break;
        }
        shown.remove(index);
    }
    let mut line = String::new();
    let mut keys = vec![];
    for (n, hint) in shown.iter().enumerate() {
        if n > 0 {
            line.push_str(GAP);
        }
        let start = line.chars().count();
        keys.extend(start..start + hint.keys.chars().count());
        line.push_str(&hint.keys);
        line.push(' ');
        line.push_str(&hint.action);
    }
    let mut status_at = vec![];
    if let Some(status) = status {
        let used = line.chars().count();
        let status_width = status.chars().count();
        if used + GAP.len() + status_width <= cols {
            line.push_str(&" ".repeat(cols - used - status_width));
            status_at = (cols - status_width..cols).collect();
            line.push_str(status);
        }
    }
    Text::from(line)
        .color_indices(3, keys)
        .dim_indices(status_at)
}

/// The filter being typed, on the last line instead of the footer.
pub fn filter_footer(input: &mut TextInput, rows: usize, cols: usize) {
    if rows < 4 {
        return;
    }
    const KEYS: &str = "Enter keep  Esc clear";
    let width = cols.saturating_sub(KEYS.len() + 2).max(20);
    input.render(0, rows - 1, width);
    if width + 2 + KEYS.len() <= cols {
        let keys = Text::from(KEYS)
            .color_substring(3, "Enter")
            .color_substring(3, "Esc");
        print_text_with_coordinates(keys, width + 2, rows - 1, None, None);
    }
}

pub fn message(text: &str, cols: usize) {
    print_text_with_coordinates(Text::from(text), 0, 0, Some(cols), None);
}

/// A line in place of a tab's body, at `y`.
pub fn body_message(text: &str, y: usize, cols: usize) {
    print_text_with_coordinates(Text::from(text).dim_all(), 0, y, Some(cols), None);
}

fn lines(y: usize, max_rows: usize, cols: usize, lines: Vec<Text>) {
    for (i, line) in lines.into_iter().take(max_rows).enumerate() {
        print_text_with_coordinates(line, 0, y + i, Some(cols), None);
    }
}

/// Prints a view's `top` lines at `y`. Returns where its table goes, after
/// a blank line, and the lines left for the table and its details.
fn top_lines(y: usize, rows: usize, cols: usize, top: Vec<Text>) -> (usize, usize) {
    let height = top.len();
    lines(y, rows, cols, top);
    (y + height + 1, rows.saturating_sub(height + 1))
}

fn waiting_for_report(y: usize, rows: usize, cols: usize) {
    lines(
        y,
        rows,
        cols,
        vec![Text::from("Waiting for the first diagnostics report…")],
    );
}

/// The warning for sections this Zellij couldn't fill in.
fn unsupported_line(sections: &str) -> Text {
    Text::from(format!("This Zellij can't report: {sections}")).error_color_all()
}

pub struct Overview<'a> {
    pub zellij_version: &'a str,
    pub ids: Option<&'a PluginIds>,
    pub tab_count: usize,
    pub counts: PaneCounts,
    /// Attached clients, once a report has arrived.
    pub client_count: Option<usize>,
    pub events_received: u64,
    /// As `redact_diagnostics` is, as far as DevTools knows.
    pub redacted: bool,
    pub panes: &'a [PaneRow],
    /// The health checks from the latest report.
    pub health: &'a [Check],
    /// No report has arrived yet.
    pub waiting_for_report: bool,
    pub unsupported: Option<&'a str>,
}

/// Overview: the session, its health checks and its panes, one cursor
/// across both tables, in the table `focus`. Returns the table the cursor
/// ended up in, and the line of a health check's `Go to` link when its
/// details are open.
pub fn overview(
    o: &Overview,
    states: &mut [TableState; 2],
    focus: usize,
    details: bool,
    y: usize,
    rows: usize,
    cols: usize,
) -> (usize, Option<usize>) {
    let server_pid = o
        .ids
        .map(|ids| format!(" · server pid {}", ids.zellij_pid))
        .unwrap_or_default();
    let plugin = o
        .ids
        .map(|ids| format!("plugin_{}", ids.plugin_id))
        .unwrap_or_else(|| "this plugin".to_string());
    let c = &o.counts;
    let mut top = vec![
        Text::from(format!("Zellij {}{server_pid}", o.zellij_version)).color_substring(2, "Zellij"),
        Text::from(format!(
            "{} tabs · {} terminals · {} plugins · {} floating · {} exited{}",
            o.tab_count,
            c.terminals,
            c.plugins,
            c.floating,
            c.exited,
            o.client_count
                .map(|count| format!(" · {count} clients"))
                .unwrap_or_default()
        )),
        Text::from(format!(
            "DevTools is {plugin} · {} events received · {}",
            o.events_received,
            if o.redacted {
                "redacted"
            } else {
                "not redacted (redact_diagnostics is off)"
            }
        ))
        .dim_all(),
    ];
    if o.waiting_for_report {
        top.push(Text::from("Health: waiting for the first diagnostics report…").dim_all());
    }
    top.extend(o.unsupported.map(unsupported_line));
    let (table_y, height) = top_lines(y, rows, cols, top);
    let pane_rows = o
        .panes
        .iter()
        .map(|row| {
            let pane = truncate(&row.pane, 12);
            Row::new(
                row.pane.clone(),
                vec![
                    Cell::plain(truncate(&row.tab, 12)),
                    if row.focused {
                        Cell::emphasis(pane, 0)
                    } else {
                        Cell::plain(pane)
                    },
                    Cell::plain(truncate(&row.title, 24)),
                    Cell::plain(row.running.clone()),
                ],
            )
            .sorted_by(vec![
                SortKey::text(&row.tab),
                SortKey::text(&row.pane),
                SortKey::text(&row.title),
                SortKey::text(&row.running),
            ])
        })
        .collect();
    let tables: Vec<(&[&str], Vec<Row>)> = vec![
        (
            &["Health", ""][..],
            o.health.iter().map(health_row).collect(),
        ),
        (&["Tab", "Pane", "Title", "Running"][..], pane_rows),
    ];
    let show = |table: usize, index: usize| {
        if table == 0 {
            check_details(&o.health[index])
        } else {
            pane_details(&o.panes[index])
        }
    };
    let (focus, details_at) = table::draw_group(
        tables,
        states,
        focus,
        details.then_some(&show as &dyn Fn(usize, usize) -> Details),
        table_y,
        height,
        cols,
    );
    // `Go to` is a check's first field, under the details' title.
    let link = details_at.filter(|_| focus == 0).map(|y| y + 1);
    (focus, link)
}

/// A check's level as a mark and a color: `✔ Queues` in green.
fn health_row(check: &Check) -> Row {
    let name = |mark: &str| format!("{mark} {}", check.area);
    let area = match check.level {
        Level::Ok => Cell::success(name("✔")),
        Level::Info => Cell::plain(name("•")),
        Level::Warning => Cell::emphasis(name("▲"), 1),
        Level::Alarm => Cell::error(name("✖")),
    };
    Row::new(check.area, vec![area, Cell::plain(check.summary.clone())])
}

fn check_details(check: &Check) -> Details {
    let go_to = format!(
        "{}: press g, or click this line",
        view_title(check.tab, check.page)
    );
    let mut details = Details::new(check.area)
        .field("Go to", go_to)
        .field("Status", &check.summary);
    for (label, value) in &check.details {
        details = details.field(label, value.clone());
    }
    details
}

fn pane_details(pane: &PaneRow) -> Details {
    let state: Vec<&str> = [(pane.focused, "focused"), (pane.floating, "floating")]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect();
    Details::new(&pane.pane)
        .field("Tab", &pane.tab)
        .field("Title", &pane.title)
        .field("Running", &pane.running)
        .field("State", state.join(", "))
}

/// What the Memory tab shows, built from the latest report.
pub struct MemoryView<'a> {
    /// The headline from the Memory section, if the server filled it in.
    pub summary: Option<String>,
    pub panes: &'a [ScrollbackRow],
    pub unsupported: Option<&'a str>,
}

/// Memory tab. `view` is `None` until the first report arrives.
pub fn memory(
    view: Option<&MemoryView>,
    state: &mut TableState,
    details: bool,
    y: usize,
    rows: usize,
    cols: usize,
) {
    let Some(view) = view else {
        return waiting_for_report(y, rows, cols);
    };
    let panes = view.panes;
    let total_lines: u64 = panes.iter().map(|pane| pane.lines).sum();
    let total_discarded: u64 = panes.iter().map(|pane| pane.discarded).sum();
    let limit = panes
        .first()
        .map(|pane| format!("{} lines per pane", thousands(pane.limit)))
        .unwrap_or_else(|| "no terminal panes".to_string());
    let discarded = if total_discarded > 0 {
        format!(" · {} lines discarded", thousands(total_discarded))
    } else {
        String::new()
    };
    let headline = match &view.summary {
        Some(summary) => Text::from(summary.clone()).color_substring(2, "Process"),
        None => Text::from("No Memory section in this report.").dim_all(),
    };
    let mut top = vec![
        headline,
        Text::from(format!(
            "Scrollback: {} lines in {} panes · limit {limit}{discarded}",
            thousands(total_lines),
            panes.len()
        ))
        .color_substring(2, "Scrollback")
        .error_color_substring("discarded"),
    ];
    top.extend(view.unsupported.map(unsupported_line));
    let (table_y, height) = top_lines(y, rows, cols, top);
    let rows = panes
        .iter()
        .map(|pane| {
            Row::new(
                pane.pane.clone(),
                vec![
                    Cell::plain(truncate(&pane.tab, 12)),
                    Cell::plain(truncate(&pane.pane, 12)),
                    Cell::plain(pane.viewport.clone()),
                    Cell::plain(format!(
                        "{} / {}",
                        thousands(pane.lines),
                        thousands(pane.limit)
                    )),
                    fill_bar(pane.fill_percent, 100),
                    Cell::plain(memory_bytes(pane.bytes)),
                    if pane.discarded > 0 {
                        Cell::error(thousands(pane.discarded))
                    } else {
                        Cell::plain("")
                    },
                    Cell::dim(if pane.in_alternate_screen {
                        "alt screen"
                    } else {
                        ""
                    }),
                ],
            )
            .sorted_by(vec![
                SortKey::text(&pane.tab),
                SortKey::text(&pane.pane),
                SortKey::None,
                SortKey::number(pane.lines as f64),
                SortKey::number(pane.fill_percent as f64),
                SortKey::number(pane.bytes as f64),
                SortKey::number(pane.discarded as f64),
                SortKey::None,
            ])
        })
        .collect();
    let show = |index: usize| scrollback_details(&panes[index]);
    table::draw(
        state,
        Interactive {
            header: &[
                "Tab",
                "Pane",
                "Viewport",
                "Scrollback",
                "Fill",
                "Size",
                "Discarded",
                "",
            ],
            rows,
            follow_first: false,
        },
        details.then_some(&show as &dyn Fn(usize) -> Details),
        table_y,
        height,
        cols,
    );
}

fn scrollback_details(pane: &ScrollbackRow) -> Details {
    Details::new(&pane.pane)
        .field("Tab", &pane.tab)
        .field("Viewport", format!("{} (columns × rows)", pane.viewport))
        .field(
            "Scrollback",
            format!(
                "{} of {} lines ({}%)",
                thousands(pane.lines),
                thousands(pane.limit),
                pane.fill_percent
            ),
        )
        .field("Cells", thousands(pane.cells))
        .field("Size", format!("{}, estimated", memory_bytes(pane.bytes)))
        .field(
            "Discarded",
            if pane.discarded > 0 {
                format!("{} lines, past the limit", thousands(pane.discarded))
            } else {
                String::new()
            },
        )
        .field(
            "Screen",
            if pane.in_alternate_screen {
                "alternate: a full-screen program is running"
            } else {
                ""
            },
        )
}

/// A ten-cell bar and a percentage, red from `alarm_percent`.
fn fill_bar(percent: u64, alarm_percent: u64) -> Cell {
    let percent = percent.min(100);
    let filled = (percent as usize + 5) / 10;
    let bar = format!(
        "{}{} {:>3}%",
        "█".repeat(filled),
        "░".repeat(10 - filled),
        percent
    );
    Cell::alarm_if(bar, percent >= alarm_percent)
}

/// What the Plugins tab shows, built from the latest report.
pub struct PluginsView<'a> {
    pub plugins: &'a [PluginRow],
    pub executor: &'a str,
    /// Plugins on one thread are queued behind each other.
    pub contended: bool,
    pub unsupported: Option<&'a str>,
}

/// Plugins tab. `view` is `None` until the first report arrives.
pub fn plugins(
    view: Option<&PluginsView>,
    state: &mut TableState,
    details: bool,
    y: usize,
    rows: usize,
    cols: usize,
) {
    let Some(view) = view else {
        return waiting_for_report(y, rows, cols);
    };
    let plugins = view.plugins;
    let total: u64 = plugins.iter().map(|plugin| plugin.bytes).sum();
    let workers: u32 = plugins.iter().map(|plugin| plugin.workers).sum();
    let limit = plugins
        .first()
        .map(|plugin| format!(" · limit {} per wasm memory", memory_bytes(plugin.limit)))
        .unwrap_or_default();
    let mut executor =
        Text::from(format!("Executor: {}", view.executor)).color_substring(2, "Executor");
    if view.contended {
        executor = Text::from(format!(
            "Executor: {} · jobs queued on a thread plugins share",
            view.executor
        ))
        .color_substring(2, "Executor")
        .error_color_substring("jobs queued on a thread plugins share");
    }
    let mut top = vec![
        Text::from(format!(
            "{} plugins · {} workers · linear memory {}{limit}",
            plugins.len(),
            workers,
            memory_bytes(total)
        ))
        .color_substring(2, "plugins"),
        executor,
    ];
    top.extend(view.unsupported.map(unsupported_line));
    let (table_y, height) = top_lines(y, rows, cols, top);
    let rows = plugins
        .iter()
        .map(|plugin| {
            let mut name = truncate(&plugin.name, 24);
            if plugin.is_self {
                name.push_str(" (this)");
            }
            let id = format!("plugin_{}", plugin.id);
            Row::new(
                plugin.id.to_string(),
                vec![
                    if plugin.is_self {
                        Cell::emphasis(id, 0)
                    } else {
                        Cell::plain(id)
                    },
                    Cell::plain(name),
                    Cell::plain(match plugin.shared_slots {
                        Some(slots) => format!("shared, {slots} slots"),
                        None => plugin.instances.to_string(),
                    }),
                    Cell::plain(plugin.workers.to_string()),
                    Cell::plain(memory_bytes(plugin.bytes)),
                    fill_bar(plugin.fill_percent, crate::plugins::MEMORY_ALARM_PERCENT),
                    Cell::plain(
                        plugin
                            .thread
                            .map(|thread| format!("#{thread}"))
                            .unwrap_or_default(),
                    ),
                ],
            )
            .sorted_by(vec![
                SortKey::text(format!("plugin_{}", plugin.id)),
                SortKey::text(&plugin.name),
                SortKey::number(plugin.shared_slots.unwrap_or(plugin.instances as usize) as f64),
                SortKey::number(plugin.workers),
                SortKey::number(plugin.bytes as f64),
                SortKey::number(plugin.fill_percent as f64),
                plugin.thread.map_or(SortKey::None, SortKey::number),
            ])
        })
        .collect();
    let show = |index: usize| plugin_details(&plugins[index]);
    table::draw(
        state,
        Interactive {
            header: &[
                "Plugin",
                "Name",
                "Instances",
                "Workers",
                "Memory",
                "Largest of limit",
                "Thread",
            ],
            rows,
            follow_first: false,
        },
        details.then_some(&show as &dyn Fn(usize) -> Details),
        table_y,
        height,
        cols,
    );
}

fn plugin_details(plugin: &PluginRow) -> Details {
    let this = if plugin.is_self { " (this)" } else { "" };
    Details::new(format!("plugin_{} {}{this}", plugin.id, plugin.name))
        .field("Location", &plugin.location)
        .field(
            "Instances",
            match plugin.shared_slots {
                Some(slots) => format!("one, shared by {slots} panes and background slots"),
                None => plugin.instances.to_string(),
            },
        )
        .field("Workers", plugin.workers.to_string())
        .field(
            "Memory",
            format!("{}, instances and workers", memory_bytes(plugin.bytes)),
        )
        .field(
            "Largest",
            format!(
                "{} of the {} limit ({}%)",
                memory_bytes(plugin.largest),
                memory_bytes(plugin.limit),
                plugin.fill_percent
            ),
        )
        .field(
            "Thread",
            plugin
                .thread
                .map(|thread| format!("executor thread #{thread}"))
                .unwrap_or_default(),
        )
}

/// What the Plugins tab's Errors view shows, built from the latest report.
pub struct ErrorsView<'a> {
    pub errors: &'a [ErrorRow],
    pub plugins_with_errors: usize,
    pub total: u64,
    /// The latest rows of each plugin's log the report holds, if it's
    /// capped: the total counts them all.
    pub rows_per_plugin: Option<u32>,
    /// For the ages, in milliseconds since the Unix epoch.
    pub now_ms: u64,
    pub unsupported: Option<&'a str>,
}

/// The Plugins tab's Errors view. `view` is `None` until the first report
/// with errors arrives.
pub fn plugin_errors(
    view: Option<&ErrorsView>,
    state: &mut TableState,
    details: bool,
    y: usize,
    rows: usize,
    cols: usize,
) {
    let Some(view) = view else {
        return waiting_for_report(y, rows, cols);
    };
    let headline = if view.total == 0 {
        Text::from("No plugin errors since the plugins loaded.")
            .color_substring(2, "No plugin errors")
    } else {
        let shown = match view.rows_per_plugin {
            Some(rows) => format!("latest {rows} per plugin shown"),
            None => "latest kept per plugin".to_string(),
        };
        Text::from(format!(
            "{} errors in {} plugins since they loaded ({shown})",
            view.total, view.plugins_with_errors
        ))
        .color_substring(2, "errors")
    };
    let explanation = match view.unsupported {
        Some(sections) => unsupported_line(sections),
        None if view.rows_per_plugin.is_some() => Text::from(
            "Failed, denied, forbidden and unreadable commands, and crashes. \
             `zellij action dump-diagnostics` lists all kept.",
        )
        .dim_all(),
        None => {
            Text::from("Failed, denied, forbidden and unreadable commands, and crashes.").dim_all()
        },
    };
    let (table_y, height) = top_lines(y, rows, cols, vec![headline, explanation]);
    let rows = view
        .errors
        .iter()
        .map(|error| {
            let mut plugin = truncate(&error.plugin, 20);
            if error.is_self {
                plugin.push_str(" (this)");
            }
            let kind = error_kind_name(error.kind);
            let key = format!(
                "{}:{}:{kind}:{}",
                error.plugin_id, error.unix_time_ms, error.what
            );
            Row::new(
                key,
                vec![
                    Cell::plain(age(view.now_ms, error.unix_time_ms)),
                    Cell::plain(plugin),
                    match error.kind {
                        PluginErrorKind::Denied | PluginErrorKind::Forbidden => {
                            Cell::emphasis(kind, 1)
                        },
                        _ => Cell::error(kind),
                    },
                    Cell::plain(truncate(&error.what, 32)),
                    Cell::plain(if error.repeats > 1 {
                        format!("x{}", error.repeats)
                    } else {
                        String::new()
                    }),
                    Cell::plain(error.message.clone()),
                ],
            )
            .sorted_by(vec![
                SortKey::number(error.unix_time_ms as f64),
                SortKey::text(&error.plugin),
                SortKey::text(error_kind_name(error.kind)),
                SortKey::text(&error.what),
                SortKey::number(error.repeats),
                SortKey::text(&error.message),
            ])
        })
        .collect();
    let show = |index: usize| error_details(&view.errors[index], view.now_ms);
    table::draw(
        state,
        Interactive {
            header: &["Age", "Plugin", "Kind", "Command", "Times", "Message"],
            rows,
            follow_first: true,
        },
        details.then_some(&show as &dyn Fn(usize) -> Details),
        table_y,
        height,
        cols,
    );
}

fn error_details(error: &ErrorRow, now_ms: u64) -> Details {
    let this = if error.is_self { " (this)" } else { "" };
    let ago = match age(now_ms, error.unix_time_ms).as_str() {
        "now" => "just now".to_string(),
        age => format!("{age} ago"),
    };
    Details::new(format!(
        "{}{this} · {}",
        error.plugin,
        error_kind_name(error.kind)
    ))
    .field(
        "When",
        format!("{ago}, at {}", utc_clock(error.unix_time_ms)),
    )
    .field("Command", &error.what)
    .field(
        "Times",
        if error.repeats > 1 {
            format!("{} in a row", error.repeats)
        } else {
            String::new()
        },
    )
    .field("Message", &error.message)
}

/// What the Plugins tab's Trace view shows.
pub struct TraceView<'a> {
    /// Newest first, after the view's own filters.
    pub rows: &'a [TraceRow],
    /// Records kept, before the filters.
    pub total: usize,
    /// The filters on: `failures only`, `only zjstatus`.
    pub filters: &'a [String],
    pub dropped_by_server: u64,
    pub paused: bool,
    pub missed: u64,
}

/// The Plugins tab's Trace view: every plugin command, live, except
/// DevTools' own.
pub fn plugin_trace(
    view: &TraceView,
    state: &mut TableState,
    details: bool,
    y: usize,
    rows: usize,
    cols: usize,
) {
    let mut headline = if view.total == 0 {
        "Waiting for plugin commands… (DevTools' own aren't traced)".to_string()
    } else if view.filters.is_empty() {
        format!("{} commands", view.total)
    } else {
        format!("{} of {} commands", view.rows.len(), view.total)
    };
    if view.total > 0 && !state.is_sorted() {
        headline.push_str(", newest first");
    }
    for filter in view.filters {
        headline.push_str(&format!(" · {filter}"));
    }
    if view.paused {
        headline.push_str(&format!(" · paused, {} missed", view.missed));
    }
    if view.dropped_by_server > 0 {
        headline.push_str(&format!(
            " · {} dropped by the server",
            thousands(view.dropped_by_server)
        ));
    }
    let mut headline = Text::from(headline)
        .color_substring(2, "commands")
        .color_substring(1, "paused")
        .error_color_substring("dropped by the server");
    for filter in view.filters {
        headline = headline.color_substring(1, filter);
    }
    let top = vec![
        headline,
        Text::from("Every plugin command but DevTools' own, as it happens.").dim_all(),
    ];
    let (table_y, height) = top_lines(y, rows, cols, top);
    let rows = view
        .rows
        .iter()
        .map(|row| {
            let outcome = outcome_name(row.outcome);
            Row::new(
                row.seq.to_string(),
                vec![
                    Cell::plain(row.time.clone()),
                    Cell::plain(truncate(&row.plugin, 20)),
                    Cell::plain(truncate(&row.command, 32)),
                    match row.outcome {
                        ApiCommandOutcome::Ok => Cell::dim(outcome),
                        ApiCommandOutcome::Denied | ApiCommandOutcome::Forbidden => {
                            Cell::emphasis(outcome, 1)
                        },
                        _ => Cell::error(outcome),
                    },
                    Cell::plain(duration(row.duration_us)),
                    Cell::plain(row.details.clone()),
                ],
            )
            .sorted_by(vec![
                SortKey::number(row.seq as f64),
                SortKey::text(&row.plugin),
                SortKey::text(&row.command),
                SortKey::text(outcome_name(row.outcome)),
                SortKey::number(row.duration_us as f64),
                SortKey::text(&row.details),
            ])
        })
        .collect();
    let show = |index: usize| trace_details(&view.rows[index]);
    table::draw(
        state,
        Interactive {
            header: &["Time", "Plugin", "Command", "Result", "Took", "Details"],
            rows,
            follow_first: true,
        },
        details.then_some(&show as &dyn Fn(usize) -> Details),
        table_y,
        height,
        cols,
    );
}

fn trace_details(row: &TraceRow) -> Details {
    Details::new(format!("{} · {}", row.plugin, row.command))
        .field("Time", format!("{} s after the first record", row.time))
        .field("Result", outcome_name(row.outcome))
        .field("Took", duration(row.duration_us))
        .field("Summary", row.summary.clone().unwrap_or_default())
        .field("Needs", row.permission.clone().unwrap_or_default())
        .field("Message", row.message.clone().unwrap_or_default())
}

/// A plugin this busy is highlighted.
const BUSY_ALARM_PERCENT: f64 = 10.0;

/// What the Plugins tab's Summary view shows.
pub struct SummaryView<'a> {
    /// Busiest first.
    pub rows: &'a [SummaryRow],
    /// Time in the window DevTools saw, quiet time included: what rates
    /// are over, though at least a second.
    pub seen_secs: f64,
    /// Time in the window DevTools missed batches for.
    pub missed_secs: f64,
}

/// The least missed time the Summary's headline mentions.
const MISSED_SHOWN_SECS: f64 = 0.1;

/// The Summary's first line, and the words in it to color: how many
/// plugins were active over how long a time, and how much of it DevTools
/// missed. The time is the window's as it is, not the second rates are
/// over at least.
fn summary_headline(view: &SummaryView) -> (String, &'static str) {
    if view.rows.is_empty() {
        return (
            "Waiting for plugin activity… (DevTools' own isn't counted)".to_string(),
            "",
        );
    }
    let (count, active) = match view.rows.len() {
        1 => ("1".to_string(), "plugin active"),
        n => (n.to_string(), "plugins active"),
    };
    let headline = if view.missed_secs >= MISSED_SHOWN_SECS {
        format!(
            "{count} {active} over the last {} · DevTools missed {} of it, rates are over the rest",
            seconds(view.seen_secs + view.missed_secs),
            seconds(view.missed_secs)
        )
    } else {
        format!("{count} {active} over the last {}", seconds(view.seen_secs))
    };
    (headline, active)
}

/// `0.3 s`, `9.8 s`, `10 s`.
fn seconds(secs: f64) -> String {
    let tenths = (secs * 10.0).round() / 10.0;
    if tenths < 10.0 {
        format!("{tenths:.1} s")
    } else {
        format!("{secs:.0} s")
    }
}

/// The Plugins tab's Summary view: each plugin's load from the API trace.
pub fn plugin_summary(
    view: &SummaryView,
    state: &mut TableState,
    details: bool,
    y: usize,
    rows: usize,
    cols: usize,
) {
    let (headline, active) = summary_headline(view);
    let top = vec![
        Text::from(headline).color_substring(2, active),
        Text::from("Busy: time handling events and render requests, as a share of one thread.")
            .dim_all(),
        // Its own line, so it fits a narrow pane.
        Text::from("A call already running when the trace started isn't counted.").dim_all(),
    ];
    let (table_y, height) = top_lines(y, rows, cols, top);
    let rows = view
        .rows
        .iter()
        .map(|row| {
            Row::new(
                row.plugin_id.to_string(),
                vec![
                    Cell::plain(truncate(&row.plugin, 20)),
                    Cell::alarm_if(
                        format!("{:.1}%", row.busy_percent),
                        row.busy_percent >= BUSY_ALARM_PERCENT,
                    ),
                    Cell::plain(rate(row.events_per_sec)),
                    Cell::plain(rate(row.renders_per_sec)),
                    Cell::plain(rate(row.commands_per_sec)),
                    if row.failures > 0 {
                        Cell::error(row.failures.to_string())
                    } else {
                        Cell::plain("")
                    },
                    Cell::dim(row.top_events.clone()),
                ],
            )
            .sorted_by(vec![
                SortKey::text(&row.plugin),
                SortKey::number(row.busy_percent),
                SortKey::number(row.events_per_sec),
                SortKey::number(row.renders_per_sec),
                SortKey::number(row.commands_per_sec),
                SortKey::number(row.failures as f64),
                SortKey::None,
            ])
        })
        .collect();
    let show = |index: usize| summary_details(&view.rows[index]);
    table::draw(
        state,
        Interactive {
            header: &[
                "Plugin",
                "Busy",
                "Events",
                "Render reqs",
                "Commands",
                "Failures",
                "Top events",
            ],
            rows,
            follow_first: false,
        },
        details.then_some(&show as &dyn Fn(usize) -> Details),
        table_y,
        height,
        cols,
    );
}

fn summary_details(row: &SummaryRow) -> Details {
    let events: Vec<String> = row
        .events
        .iter()
        .map(|(event, per_sec)| format!("{event} {}", rate(*per_sec)))
        .collect();
    Details::new(&row.plugin)
        .field("Busy", format!("{:.1}% of one thread", row.busy_percent))
        .field("Events", rate(row.events_per_sec))
        .field("Render requests", rate(row.renders_per_sec))
        .field("Commands", rate(row.commands_per_sec))
        .field(
            "Failures",
            if row.failures > 0 {
                format!("{} commands in the window", row.failures)
            } else {
                String::new()
            },
        )
        .field("By event", events.join(", "))
}

/// What the Threads & Clients tab shows, built from the latest report.
pub struct ThreadsView<'a> {
    pub queues: &'a [QueueRow],
    pub clients: &'a [ClientRow],
    pub executors: &'a [ExecutorRow],
    pub unsupported: Option<&'a str>,
}

/// Threads & Clients tab: its queues, clients and executor threads tables,
/// one cursor across all three, in the table `focus`. `view` is `None` until
/// the first report arrives. Returns the table the cursor ended up in: the
/// next one with rows, if `focus` has none.
pub fn threads(
    view: Option<&ThreadsView>,
    states: &mut [TableState; 3],
    focus: usize,
    details: bool,
    y: usize,
    rows: usize,
    cols: usize,
) -> usize {
    let Some(view) = view else {
        waiting_for_report(y, rows, cols);
        return focus;
    };
    let waiting: u64 = view.queues.iter().map(|queue| queue.depth).sum();
    let full: Vec<&str> = view
        .queues
        .iter()
        .filter(|queue| queue.is_full())
        .map(|queue| queue.name.as_str())
        .collect();
    let mut headline = format!(
        "{} queues · {} messages waiting · {} clients · {} plugin executor threads",
        view.queues.len(),
        thousands(waiting),
        view.clients.len(),
        view.executors.len()
    );
    if !full.is_empty() {
        headline.push_str(&format!(" · full, blocking senders: {}", full.join(", ")));
    }
    let explanation = match view.unsupported {
        Some(sections) => unsupported_line(sections),
        None => Text::from("A snapshot: screen_bounded counts 1 from this poll.").dim_all(),
    };
    let (area_y, height) = top_lines(
        y,
        rows,
        cols,
        vec![
            Text::from(headline)
                .color_substring(2, "queues")
                .error_color_substring("full, blocking senders"),
            explanation,
        ],
    );

    let tables: Vec<(&[&str], Vec<Row>)> = vec![
        (
            &["Queue", "Waiting", "Limit", "Carries"][..],
            view.queues.iter().map(queue_row).collect(),
        ),
        (
            &[
                "Client",
                "Kind",
                "Output backlog",
                "Last frame ack",
                "Waiting for ack",
            ][..],
            view.clients.iter().map(client_row).collect(),
        ),
        (
            &["Plugin thread", "Jobs", "Plugins"][..],
            view.executors.iter().map(executor_row).collect(),
        ),
    ];
    let show = |table: usize, index: usize| match table {
        0 => queue_details(&view.queues[index]),
        1 => client_details(&view.clients[index]),
        _ => executor_details(&view.executors[index]),
    };
    table::draw_group(
        tables,
        states,
        focus,
        details.then_some(&show as &dyn Fn(usize, usize) -> Details),
        area_y,
        height,
        cols,
    )
    .0
}

fn queue_row(queue: &QueueRow) -> Row {
    Row::new(
        queue.name.clone(),
        vec![
            Cell::plain(queue.name.clone()),
            Cell::alarm_if(thousands(queue.depth), queue.is_full()),
            Cell::plain(queue.capacity.map(thousands).unwrap_or_default()),
            Cell::dim(queue.description),
        ],
    )
}

fn queue_details(queue: &QueueRow) -> Details {
    Details::new(&queue.name)
        .field("Carries", queue.description)
        .field("Waiting", format!("{} messages", thousands(queue.depth)))
        .field(
            "Limit",
            match queue.capacity {
                Some(capacity) => format!(
                    "{} messages: senders wait while it's full",
                    thousands(capacity)
                ),
                None => "none".to_string(),
            },
        )
        .field(
            "State",
            if queue.is_full() {
                "full: its senders are blocked"
            } else {
                ""
            },
        )
}

fn client_row(client: &ClientRow) -> Row {
    let id = format!(
        "client_{}{}",
        client.id,
        if client.is_you { " (you)" } else { "" }
    );
    let kind = if client.structured_frames {
        format!("{}, structured", client.kind)
    } else {
        client.kind.clone()
    };
    Row::new(
        client.id.to_string(),
        vec![
            if client.is_you {
                Cell::emphasis(id, 0)
            } else {
                Cell::plain(id)
            },
            Cell::plain(kind),
            match client.backlog {
                Some(backlog) => Cell::alarm_if(
                    format!("{} / {}", thousands(backlog), thousands(client.limit)),
                    client.fill_percent >= crate::threads::BACKLOG_ALARM_PERCENT,
                ),
                None => Cell::dim("no buffer"),
            },
            // Only structured clients acknowledge frames; ANSI ones
            // (terminals, watchers, browsers) get a plain byte stream.
            if client.structured_frames {
                Cell::plain(client.last_frame_ack_us.map(duration).unwrap_or_default())
            } else {
                Cell::dim("n/a (ANSI)")
            },
            Cell::plain(
                client
                    .frame_awaiting_ack_us
                    .map(duration)
                    .unwrap_or_default(),
            ),
        ],
    )
}

fn client_details(client: &ClientRow) -> Details {
    let you = if client.is_you { " (you)" } else { "" };
    Details::new(format!("client_{}{you}", client.id))
        .field("Kind", &client.kind)
        .field(
            "Frames",
            if client.structured_frames {
                "structured: the client acknowledges each frame"
            } else {
                "ANSI: a plain byte stream"
            },
        )
        .field(
            "Output backlog",
            match client.backlog {
                Some(backlog) => format!(
                    "{} of {} ({}%): the server disconnects the client when it's full",
                    thousands(backlog),
                    thousands(client.limit),
                    client.fill_percent
                ),
                None => "no buffer".to_string(),
            },
        )
        .field(
            "Last frame ack",
            client.last_frame_ack_us.map(duration).unwrap_or_default(),
        )
        .field(
            "Waiting for ack",
            client
                .frame_awaiting_ack_us
                .map(|us| format!("{} so far", duration(us)))
                .unwrap_or_default(),
        )
}

fn executor_row(executor: &ExecutorRow) -> Row {
    Row::new(
        executor.index.to_string(),
        vec![
            Cell::plain(format!("#{}", executor.index)),
            Cell::alarm_if(
                executor.jobs.to_string(),
                executor.jobs > 1 && executor.plugins.len() > 1,
            ),
            Cell::plain(executor.plugins.join(", ")),
        ],
    )
}

fn executor_details(executor: &ExecutorRow) -> Details {
    Details::new(format!("plugin executor thread #{}", executor.index))
        .field("Jobs", format!("{} in flight", executor.jobs))
        .field("Plugins", executor.plugins.join(", "))
}

#[cfg(test)]
mod tests {
    use super::{footer_text, Hint};

    #[test]
    fn the_summary_headline_shows_the_window_as_it_is() {
        use super::{summary_headline, SummaryView};
        let rows = vec![crate::plugins::SummaryRow::default()];
        let headline = |seen_secs, missed_secs| {
            summary_headline(&SummaryView {
                rows: &rows,
                seen_secs,
                missed_secs,
            })
            .0
        };
        // A quarter of a second seen after 9.75 missed: ten seconds, not
        // the one-second floor of rates added to what was missed.
        assert_eq!(
            headline(0.25, 9.75),
            "1 plugin active over the last 10 s · DevTools missed 9.8 s of it, rates are over the rest"
        );
        assert_eq!(
            headline(9.8, 0.2),
            "1 plugin active over the last 10 s · DevTools missed 0.2 s of it, rates are over the rest",
            "a short gap shows too"
        );
        assert_eq!(headline(0.25, 0.0), "1 plugin active over the last 0.3 s");
        assert_eq!(headline(10.0, 0.05), "1 plugin active over the last 10 s");
    }

    fn hints() -> Vec<Hint> {
        vec![
            Hint::new("1-4/Tab", "tabs", 0),
            Hint::new("j/k", "scroll", 1),
            Hint::new("c", "clear", 2),
            Hint::new("Esc", "close", 1),
        ]
    }

    #[test]
    fn the_footer_puts_the_status_on_the_right() {
        let text = footer_text(&hints(), Some("live"), 60);
        let keys = "1-4/Tab tabs  j/k scroll  c clear  Esc close";
        assert_eq!(text.content(), format!("{keys}{}live", " ".repeat(12)));
        assert_eq!(text.content().chars().count(), 60);
    }

    #[test]
    fn a_narrow_footer_drops_the_status_then_hints_by_drop_order() {
        let all = "1-4/Tab tabs  j/k scroll  c clear  Esc close";
        assert_eq!(footer_text(&hints(), Some("live"), 46).content(), all);
        assert_eq!(
            footer_text(&hints(), None, 40).content(),
            "1-4/Tab tabs  j/k scroll  Esc close",
            "the highest drop order goes first"
        );
        assert_eq!(
            footer_text(&hints(), None, 30).content(),
            "1-4/Tab tabs  j/k scroll",
            "then the later of two equal ones"
        );
        assert_eq!(
            footer_text(&hints(), None, 5).content(),
            "1-4/Tab tabs",
            "drop order 0 stays"
        );
    }
}
