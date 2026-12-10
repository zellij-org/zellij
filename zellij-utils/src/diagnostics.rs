//! Session diagnostics: the report behind `request_diagnostics` in the plugin
//! API.
//!
//! Counters cover the lifetime of whatever they describe and are never reset
//! when read, so several consumers can poll independently and compute rates
//! from the difference between two reports.
//!
//! In JSON (`zellij action dump-diagnostics --json`), names are snake_case
//! and pane ids read `terminal_1`, as in `zellij events` and on the command
//! line.
//!
//! # Redaction
//!
//! While `redact_diagnostics` is on, as it is by default, reports and the
//! plugin API trace hold no text that came from outside Zellij but the
//! names below. They keep:
//!
//! - Zellij's own words, and numbers: ids, sizes, counts and times;
//! - the names of commands, events and permissions;
//! - a plugin's kind and file name (`zellij:tab-bar`, `file:…/zjstatus.wasm`,
//!   `https://…/plugin.wasm`), or its alias: see [`redacted_plugin_location`];
//! - a program's name, with how many arguments it got (`git (+3 args)`);
//! - the names a plugin gives its own workers and messages.
//!
//! Those names can still identify someone, such as a plugin named after a
//! customer: check them before sharing a report publicly. A report made
//! while redaction is off can hold anything plugins passed in.
//!
//! They leave out command arguments, directories and paths, file names,
//! URLs and hosts, pipe names, error details and panics' messages and
//! locations. Zellij's log keeps those. DevTools, while it shows a
//! redacted report, also leaves out pane titles and tab names, which can
//! hold a command line, and the program a command pane runs.
//!
//! The policy is the session's, for every client and every reader:
//! diagnostics are redacted while any attached client's configuration turns
//! `redact_diagnostics` on, command-line options included, and full only
//! while every attached client turns it off. It's worked out again as
//! clients attach and detach, and as one changes its own setting, in its
//! configuration file or the Configuration plugin. With no client attached,
//! it stays as it was. So a client whose own setting says on always gets
//! redacted reports, and no client can turn it off for another. A client
//! whose configuration doesn't say attaches with it on, the default, rather
//! than with the setting of the configuration the session started from.
//!
//! A change applies at once:
//!
//! - Every report made after it follows it, whichever client asks for it,
//!   `zellij action dump-diagnostics` included. Error logs keep each
//!   message in both forms, so a report made after redaction comes back on
//!   leaves out the details of errors logged while it was off, and one
//!   made after it goes off shows the details of errors logged while it
//!   was on.
//! - Trace records take the policy their command ran under. When redaction
//!   comes on, records still waiting on the server are dropped, as are
//!   full records of commands still running, and counted in `dropped`.
//! - A report or trace batch made while redaction was off, and still on its
//!   way when it comes on, in a plugin's queue or a loading plugin's cache,
//!   is dropped before the plugin gets it; a dropped batch counts as missed.
//! - Batches already delivered stay with their readers, but each batch and
//!   report says which policy it was made under (`redacted`), so a reader
//!   can clear what it holds. DevTools does, and learns of a change from its
//!   next report or batch: within two seconds while it's shown. Shown again
//!   after being hidden while redaction was off, it draws nothing it holds
//!   until then.

use crate::data::{ClientId, PaneId};
use serde::{Deserialize, Serialize};

/// A part of the diagnostics report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DiagnosticsSection {
    /// Per-pane grid and scrollback state.
    ///
    /// Filling it in, or `Memory`, walks every line of every pane's
    /// scrollback on the screen thread, which also handles input and
    /// rendering: about 4 ms for 40 panes of 100,000 lines each, measured
    /// in a release build, and well under a millisecond at the default
    /// `scroll_buffer_size`. It's paid each time a report asks for either,
    /// so poll them at an interval, not on every event.
    Panes,
    /// Memory held by the server: process total and shared stores. Its
    /// scrollback total costs as `Panes` does.
    Memory,
    /// Running plugins: linear memory, workers, and the executor threads
    /// they run on.
    Plugins,
    /// Messages waiting for each of the server's core threads.
    Queues,
    /// Every connection: what kind of client it is and its output backlog.
    Clients,
    /// Each plugin's latest errors: failed, denied, forbidden and unreadable
    /// commands, and crashes.
    PluginErrors,
    /// A section this build doesn't know, by its wire number. It appears when
    /// a newer peer names a section, so a report can say which sections it
    /// could not fill in. Never request it.
    Unknown(i32),
}

impl DiagnosticsSection {
    /// Every section this build knows, in report order.
    pub const ALL: [DiagnosticsSection; 6] = [
        DiagnosticsSection::Panes,
        DiagnosticsSection::Memory,
        DiagnosticsSection::Plugins,
        DiagnosticsSection::Queues,
        DiagnosticsSection::Clients,
        DiagnosticsSection::PluginErrors,
    ];

    pub fn is_known(self) -> bool {
        !matches!(self, DiagnosticsSection::Unknown(_))
    }

    /// The name used on the command line, in text output and in JSON:
    /// `panes`, `plugin_errors`.
    pub fn name(self) -> String {
        match self {
            DiagnosticsSection::Panes => "panes".to_string(),
            DiagnosticsSection::Memory => "memory".to_string(),
            DiagnosticsSection::Plugins => "plugins".to_string(),
            DiagnosticsSection::Queues => "queues".to_string(),
            DiagnosticsSection::Clients => "clients".to_string(),
            DiagnosticsSection::PluginErrors => "plugin_errors".to_string(),
            DiagnosticsSection::Unknown(number) => format!("section {number}"),
        }
    }

    /// A known section by its `name`, ignoring case and taking `-` for `_`.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim().replace('-', "_");
        DiagnosticsSection::ALL
            .iter()
            .copied()
            .find(|section| section.name().eq_ignore_ascii_case(&name))
    }
}

/// What a diagnostics request asks for. Made with
/// [`DiagnosticsRequest::new`] and its builders, so options added later
/// won't break a plugin that builds one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DiagnosticsRequest {
    /// The sections to fill in. Empty means all of them.
    pub sections: Vec<DiagnosticsSection>,
    /// At most this many of each plugin's latest error rows, for a reader
    /// that needs only the latest, or counts: each log's `total` still
    /// counts every error. `None` for all a log holds.
    #[serde(default)]
    pub error_records_per_plugin: Option<u32>,
}

impl DiagnosticsRequest {
    pub fn new(sections: &[DiagnosticsSection]) -> Self {
        DiagnosticsRequest {
            sections: sections.to_vec(),
            error_records_per_plugin: None,
        }
    }

    /// The same request, for at most `rows` of each plugin's latest errors.
    pub fn with_error_records_per_plugin(mut self, rows: u32) -> Self {
        self.error_records_per_plugin = Some(rows);
        self
    }

    pub fn includes(&self, section: DiagnosticsSection) -> bool {
        if self.sections.is_empty() {
            section.is_known()
        } else {
            self.sections.contains(&section)
        }
    }

    /// The sections this request covers, in report order and without
    /// duplicates.
    pub fn resolved_sections(&self) -> Vec<DiagnosticsSection> {
        DiagnosticsSection::ALL
            .iter()
            .copied()
            .filter(|section| self.includes(*section))
            .collect()
    }

    /// The requested sections this build doesn't know, without duplicates.
    pub fn unsupported_sections(&self) -> Vec<DiagnosticsSection> {
        let mut unsupported: Vec<DiagnosticsSection> = self
            .sections
            .iter()
            .copied()
            .filter(|section| !section.is_known())
            .collect();
        unsupported.sort();
        unsupported.dedup();
        unsupported
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsReport {
    /// The sections that were filled in. The fields of other sections are
    /// left empty.
    pub sections: Vec<DiagnosticsSection>,
    /// Requested sections the server doesn't know, so it couldn't fill them
    /// in. When every requested section is unsupported, `sections` is empty
    /// and this lists them all: the server is older than the request.
    pub unsupported_sections: Vec<DiagnosticsSection>,
    pub panes: Vec<PaneDiagnostics>,
    pub memory: Option<MemoryDiagnostics>,
    /// Ordered by plugin id.
    pub plugins: Vec<PluginDiagnostics>,
    /// The threads plugins run on, ordered by index. Filled in with
    /// `plugins`.
    pub plugin_executor_threads: Vec<ExecutorThreadDiagnostics>,
    pub queues: Vec<QueueDiagnostics>,
    /// Ordered by client id.
    pub clients: Vec<ClientDiagnostics>,
    /// Plugins that have had errors since they loaded, ordered by plugin id.
    pub plugin_errors: Vec<PluginErrorLog>,
    /// The request's cap on each plugin's error rows, if it had one: rows
    /// past it were left out, though each log's `total` counts them.
    #[serde(default)]
    pub error_records_per_plugin: Option<u32>,
    /// Made while `redact_diagnostics` was on: see the module's docs for
    /// what that leaves out. A report that doesn't say, such as one saved
    /// before the field, reads as redacted.
    #[serde(default = "unknown_reads_as_redacted")]
    pub redacted: bool,
}

/// What a report or trace batch that doesn't say whether it's redacted
/// reads as: redacted, so nothing shows more than it may.
fn unknown_reads_as_redacted() -> bool {
    true
}

/// A batch of the plugin API trace, pushed to plugins subscribed to
/// `PluginApiTrace`. The trace runs only while some plugin subscribes, and
/// leaves out the subscribers' own commands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiTraceBatch {
    /// Records this reader lost since its previous batch: the server's
    /// buffer was full, or the reader missed batches while it was still
    /// working through one or still loading. A full buffer pushes out
    /// records whoever made them: around the time a plugin subscribes, the
    /// count can include its own, which it would have been left out of.
    pub dropped: u64,
    /// How long this batch covers, in microseconds, for turning `events`
    /// into rates: since the server's previous batch, or since the trace
    /// started.
    pub window_us: u64,
    /// Oldest first.
    pub records: Vec<ApiTraceRecord>,
    /// The events each plugin received during the window, and the time it
    /// spent on them. Ordered by plugin id.
    pub events: Vec<PluginEventLoad>,
    /// Made while `redact_diagnostics` was on. Its records are redacted
    /// then, and a reader that holds records from earlier batches that
    /// weren't may want to clear them. A batch that doesn't say reads as
    /// redacted.
    #[serde(default = "unknown_reads_as_redacted")]
    pub redacted: bool,
    /// How long a time, just before `window_us`, this reader missed batches
    /// for, in microseconds: while it was still working through one, or
    /// still loading. Their records count in `dropped`; their tallies are
    /// lost. A reader's batches, each `missed_us` then `window_us`, cover
    /// its time without a gap, and tell the time it saw from the time it
    /// didn't.
    #[serde(default)]
    pub missed_us: u64,
}

/// The events one plugin received during a trace batch's window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginEventLoad {
    /// For a shared plugin, the id of its one instance.
    pub plugin_id: u32,
    /// By event type, as `EventType` names it. Ordered by name.
    pub events: Vec<EventCount>,
    /// Time the plugin spent in `update` within the window. A call counts
    /// in every window it runs through, for its part in each, and its
    /// event once it ends: a plugin stuck in a long call shows busy while
    /// it's stuck, and its time never exceeds the window. A call already
    /// running when the trace came on isn't timed.
    pub update_time_us: u64,
    /// Render requests the events led to, and the time they took, counted
    /// the same way. A shared plugin's one request can draw several
    /// slots, or none, and its time includes handing the result to the
    /// screen.
    pub renders: u32,
    pub render_time_us: u64,
    /// The plugin's commands in the window, and those that didn't succeed:
    /// all of them, though a full buffer can drop their records.
    #[serde(default)]
    pub commands: u32,
    #[serde(default)]
    pub failed_commands: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventCount {
    pub event: String,
    pub count: u32,
}

/// One plugin command, as the server handled it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiTraceRecord {
    /// Counts up through the session. A gap means records were dropped,
    /// which `dropped` counts, or were a reader's own, left out.
    pub seq: u64,
    /// When the command arrived, in microseconds since the Unix epoch.
    pub unix_time_us: u64,
    /// For a shared plugin, the id of its one instance.
    pub plugin_id: u32,
    /// The command's type, as `CommandType` names it. `None` when the
    /// server couldn't read the command.
    pub command: Option<String>,
    pub outcome: ApiCommandOutcome,
    /// For a denial, the permission the command needs.
    pub permission: Option<String>,
    /// For a failure, what went wrong, on one line. While
    /// `redact_diagnostics` is on, as it is by default, only Zellij's own
    /// words: handlers write the command's arguments into the full message,
    /// which goes to Zellij's log.
    pub message: Option<String>,
    /// How long the server took to handle the command. Work it handed to
    /// other threads isn't included.
    pub duration_us: u64,
    /// For the few commands whose arguments are the point, a short
    /// description: `git (+3 args)`, `GET`, `12 bytes`. While
    /// `redact_diagnostics` is on: programs by name, other plugins by kind
    /// and file name, and never arguments, paths, file names, URLs, hosts
    /// or pipe names. In full: those too. Never written content or message
    /// payloads, only their sizes.
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ApiCommandOutcome {
    #[default]
    Ok,
    Failed,
    Denied,
    Forbidden,
    Undecodable,
    /// An outcome this build doesn't know, by its wire number.
    Unknown(i32),
}

/// What went wrong.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PluginErrorKind {
    /// The command ran and failed.
    #[default]
    Failed,
    /// The plugin lacks the permission the command needs.
    Denied,
    /// A shared plugin used a "self" command outside `render` and
    /// `slot_added`.
    Forbidden,
    /// The server couldn't read the command, for example from a plugin built
    /// against a newer zellij-tile.
    Undecodable,
    /// The plugin panicked or its wasm trapped.
    Crashed,
    /// The plugin couldn't be loaded: not found, not valid wasm, or its
    /// `load` failed.
    LoadFailed,
    /// A kind this build doesn't know, by its wire number.
    Unknown(i32),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginErrorRecord {
    /// When it last happened, in milliseconds since the Unix epoch. Rows
    /// are ordered by it.
    pub unix_time_ms: u64,
    pub kind: PluginErrorKind,
    /// The command's type, as `CommandType` names it. `None` for crashes,
    /// load failures and commands the server couldn't read.
    pub command: Option<String>,
    /// For a denial, the permission the command needs.
    pub permission: Option<String>,
    /// What went wrong, on one line. While `redact_diagnostics` is on, as
    /// it is by default, only Zellij's own words; otherwise the full
    /// message, and for a panic its own message and where it happened.
    pub message: String,
    /// How many times in a row this same error happened. Redacted, errors
    /// that differ only in what redaction leaves out are the same. A
    /// plugin's instances for different clients gather their errors apart
    /// on the way to the log, so for such a plugin a row's repeats can span
    /// errors its other instances had in between: a count of occurrences,
    /// not proof that nothing else happened meanwhile.
    pub repeats: u32,
}

impl PluginErrorRecord {
    /// The same error again: same kind, command, permission and message.
    pub fn repeats_as(&self, other: &PluginErrorRecord) -> bool {
        self.kind == other.kind
            && self.command == other.command
            && self.permission == other.permission
            && self.message == other.message
    }
}

/// One plugin's latest errors.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginErrorLog {
    /// For a shared plugin, the id of its one instance.
    pub plugin_id: u32,
    /// Where the plugin was loaded from, as in the Plugins section.
    pub location: String,
    /// Every error since the plugin loaded, repeats included, even those the
    /// log no longer holds.
    pub total: u64,
    /// The latest errors, oldest first. Redacted and in full, each form
    /// keeps its own latest errors, so the redacted ones, with fewer
    /// distinct rows, can reach further back.
    pub records: Vec<PluginErrorRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryDiagnostics {
    /// Resident memory of the server process, when the OS reports it.
    pub process_rss_bytes: Option<u64>,
    /// The sum of every pane's `scrollback_bytes_estimate`.
    pub scrollback_bytes_estimate: u64,
    /// Grapheme clusters too long to store inside a cell, shared by every
    /// pane, against the table's limit.
    pub grapheme_cluster_bytes: u64,
    pub grapheme_cluster_entries: u64,
    pub grapheme_cluster_limit_bytes: u64,
    /// Decoded kitty graphics images, shared by every pane, against the
    /// store's quota.
    pub kitty_image_bytes: u64,
    pub kitty_image_count: u64,
    pub kitty_image_quota_bytes: u64,
    /// Linear memory of every plugin instance and worker.
    pub plugin_linear_memory_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDiagnostics {
    /// For a shared plugin, the id of its one instance. The panes it renders
    /// into have ids of their own: `slot_ids`.
    pub plugin_id: u32,
    /// Where the plugin was loaded from, as a URL: `zellij:tab-bar`,
    /// `file:/path/to/plugin.wasm` or `https://…`. Redacted, its kind and
    /// file name: [`redacted_plugin_location`].
    pub location: String,
    pub is_shared: bool,
    /// For a shared plugin, the plugin ids of the panes and background slots
    /// it serves, ordered. Empty otherwise.
    pub slot_ids: Vec<u32>,
    /// Instances of the plugin: one per client, or one if it is shared.
    pub instances: u32,
    /// Workers, across all instances. Each has its own linear memory.
    pub workers: u32,
    /// Linear memory of the instances and workers loaded now. Each one's
    /// memory only grows, but the total drops when one goes away, such as
    /// an instance whose client left.
    pub linear_memory_bytes: u64,
    /// The largest single wasm memory of any of its instances or workers.
    /// The limit applies to each memory separately, so this is the one that
    /// will hit it first.
    pub largest_linear_memory_bytes: u64,
    /// The size past which an instance or worker can't grow its memory: the
    /// plugin traps. Zellij applies it to each wasm memory; a plugin built
    /// with Rust has one per instance or worker.
    pub linear_memory_limit_bytes: u64,
    /// The executor thread the plugin runs on.
    pub executor_thread: Option<u32>,
}

/// What a client is, pieced together from how it connected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ClientKind {
    /// A terminal running `zellij attach`.
    #[default]
    Terminal,
    /// The `zellij terminal` desktop window.
    DesktopWindow,
    /// A browser, through the web server.
    WebBrowser,
    /// A read-only watcher.
    Watcher,
    /// A connection that never attaches, such as `zellij action` or
    /// `zellij subscribe`.
    Cli,
    /// A kind this build doesn't know, by its wire number.
    Unknown(i32),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientDiagnostics {
    /// As in `list_clients`.
    pub client_id: ClientId,
    pub kind: ClientKind,
    /// Watchers: the attached client whose screen they mirror. A watcher has
    /// no plugin instances of its own; it sees that client's.
    pub watching: Option<ClientId>,
    /// Renders reach this client as structured frames, each acknowledged,
    /// rather than as ANSI.
    pub structured_frames: bool,
    /// Messages waiting to be written to the client. `None` if the server
    /// keeps no buffer for it.
    pub output_backlog: Option<u64>,
    /// The backlog at which the server gives up on the client and
    /// disconnects it.
    pub output_backlog_limit: u64,
    /// Structured clients: how long the client took to acknowledge its last
    /// frame, in microseconds.
    pub last_frame_ack_us: Option<u64>,
    /// Structured clients: how long the frame in flight has waited for its
    /// acknowledgement, in microseconds. Renders to the client wait too.
    pub frame_awaiting_ack_us: Option<u64>,
}

/// One of the server's message queues, at the moment the report was made.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueDiagnostics {
    /// The thread that reads it: `screen`, `screen_bounded` (what the pty and
    /// plugin threads send to the screen), `screen_priority`, `pty`,
    /// `plugin`, `pty_writer`, `background_jobs` or `server`. Newer servers
    /// may add more.
    pub name: String,
    /// Messages waiting. A plugin's own request is measured while the plugin
    /// thread is still finishing that `update` call, so `screen_bounded`
    /// usually counts the one message it sends the screen afterwards.
    pub depth: u64,
    /// `None` for an unbounded queue. A bounded queue that is full blocks its
    /// senders.
    pub capacity: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutorThreadDiagnostics {
    pub index: u32,
    /// Jobs queued or running. Above 1, plugins on this thread are waiting
    /// for each other.
    pub jobs_in_flight: u32,
    /// Ordered by id.
    pub plugin_ids: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneDiagnostics {
    #[serde(with = "crate::session_events::pane_id_string")]
    pub pane_id: PaneId,
    /// The position of the pane's tab, as in `PaneManifest`.
    pub tab_position: usize,
    /// Grids the pane keeps: one for a terminal pane, and one per client
    /// that has seen it for a plugin pane.
    pub grid_count: u32,
    /// `None` for panes without a terminal grid, such as plugin panes.
    pub grid: Option<GridDiagnostics>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridDiagnostics {
    pub viewport_rows: u32,
    pub viewport_cols: u32,
    /// Lines of history kept outside the viewport. While the alternate screen
    /// is active, this includes the primary screen's history it keeps aside.
    pub scrollback_lines: u64,
    /// The `scroll_buffer_size` at which the oldest lines are dropped.
    pub scrollback_limit: u64,
    /// Cells stored in those lines. Lines keep only their non-blank cells.
    pub scrollback_cells: u64,
    /// Approximate bytes those lines take, excluding styles and grapheme
    /// clusters, which are shared.
    pub scrollback_bytes_estimate: u64,
    /// Lines dropped at the limit since the pane was created.
    pub lines_discarded: u64,
    pub in_alternate_screen: bool,
}

/// A plugin's location as redacted diagnostics show it: its kind and file
/// name, without the directories, host, user, query or fragment, which can
/// name people, customers and credentials. `zellij:tab-bar` and an alias
/// such as `filepicker` stay; `file:/home/me/plugins/zjstatus.wasm` is
/// `file:…/zjstatus.wasm`, and `https://me:pw@host/a/b.wasm?t=1` is
/// `https://…/b.wasm`. A location ending in a separator names a directory,
/// and shows no name: `file:…`, `https://…`.
///
/// Takes any location a plugin can name, as Zellij reads it: Windows paths,
/// and URLs without `//`. Only a URL has a query and a fragment: in a path,
/// `?` and `#` are part of a name.
///
/// The names it keeps can still identify someone, such as a plugin named
/// after a customer: check them before sharing a report publicly.
pub fn redacted_plugin_location(location: &str) -> String {
    if let Some(tag) = location.strip_prefix("zellij:") {
        let tag: String = tag
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
            .take(NAME_MAX_CHARS + 1)
            .collect();
        return format!("zellij:{}", shown_name(&tag));
    }
    // A Windows path would read as a URL with a one-letter scheme.
    if is_windows_path(location) {
        return by_file_name("", location);
    }
    match scheme_of(location) {
        Some((scheme, rest)) => match scheme.to_ascii_lowercase().as_str() {
            "file" => by_file_name("file:", rest),
            scheme @ ("http" | "https") => {
                let rest = rest.split(['?', '#']).next().unwrap_or(rest);
                let rest = rest.trim_start_matches(['/', '\\']);
                let path = rest
                    .split_once(['/', '\\'])
                    .map_or("", |(_authority, path)| path);
                match file_name_of(path) {
                    Some(name) => format!("{scheme}://…/{}", shown_name(name)),
                    None => format!("{scheme}://…"),
                }
            },
            _ => "(other location)".to_string(),
        },
        // An alias, or a path without a scheme.
        None if location.contains(['/', '\\']) => by_file_name("", location),
        None if location.contains(['@', ':']) => "(unreadable name)".to_string(),
        None => shown_name(location),
    }
}

/// `C:\plugins` or `C:/plugins`, but not `c://host`, which is a URL.
fn is_windows_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || (bytes[2] == b'/' && bytes.get(3) != Some(&b'/')))
}

/// A URL's scheme, as URLs spell one, and the rest after its `:`.
fn scheme_of(text: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = text.split_once(':')?;
    let mut chars = scheme.chars();
    let starts_well = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    let rest_well = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    (starts_well && rest_well).then_some((scheme, rest))
}

/// The part of a path after its last separator, on either platform's: none
/// when it ends in one, naming a directory.
fn file_name_of(path: &str) -> Option<&str> {
    let name = path
        .rsplit_once(['/', '\\'])
        .map_or(path, |(_directories, name)| name);
    (!name.is_empty()).then_some(name)
}

/// `prefix` and the path's file name, after `…/` if it had directories.
fn by_file_name(prefix: &str, path: &str) -> String {
    let has_directories = path.contains(['/', '\\']);
    match file_name_of(path) {
        Some(name) if has_directories => format!("{prefix}…/{}", shown_name(name)),
        Some(name) => format!("{prefix}{}", shown_name(name)),
        None if has_directories => format!("{prefix}…"),
        None => format!("{prefix}(no name)"),
    }
}

/// The longest name a redacted location shows.
const NAME_MAX_CHARS: usize = 64;

/// A name fit to show: no control characters, such as terminal escapes,
/// and at most `NAME_MAX_CHARS`.
fn shown_name(name: &str) -> String {
    let printable: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_MAX_CHARS + 1)
        .collect();
    if printable.is_empty() {
        "(no name)".to_string()
    } else if printable.chars().count() > NAME_MAX_CHARS {
        let mut cut: String = printable.chars().take(NAME_MAX_CHARS - 1).collect();
        cut.push('…');
        cut
    } else {
        printable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_saved_before_the_redaction_flag_reads_as_redacted() {
        let mut saved = serde_json::to_value(DiagnosticsReport {
            redacted: false,
            ..Default::default()
        })
        .unwrap();
        saved.as_object_mut().unwrap().remove("redacted");
        let report: DiagnosticsReport = serde_json::from_value(saved).unwrap();
        assert!(report.redacted);
        let mut saved = serde_json::to_value(ApiTraceBatch::default()).unwrap();
        let fields = saved.as_object_mut().unwrap();
        fields.remove("redacted");
        fields.remove("missed_us");
        let batch: ApiTraceBatch = serde_json::from_value(saved).unwrap();
        assert!(batch.redacted);
        assert_eq!(batch.missed_us, 0);
    }

    #[test]
    fn a_redacted_plugin_location_keeps_its_kind_and_file_name() {
        for (location, shown) in [
            ("zellij:tab-bar", "zellij:tab-bar"),
            ("zellij:tab-bar?anything=else", "zellij:tab-bar"),
            ("file:/home/me/customer-x/notes.wasm", "file:…/notes.wasm"),
            ("file:///home/me/customer-x/notes.wasm", "file:…/notes.wasm"),
            ("file:notes.wasm", "file:notes.wasm"),
            (
                r"file:C:\Users\me\customer-x\notes.wasm",
                "file:…/notes.wasm",
            ),
            ("https://me:secret@example.com", "https://…"),
            (
                "https://registry.example.com/customer-x/tok_123/plugin.wasm?token=1",
                "https://…/plugin.wasm",
            ),
            (
                "https:example.org/customer-x/plugin.wasm",
                "https://…/plugin.wasm",
            ),
            (
                "HTTP://example.org/plugin.wasm#frag",
                "http://…/plugin.wasm",
            ),
            ("session-manager", "session-manager"),
            ("user:secret@example.org", "(other location)"),
            ("me@example.org", "(unreadable name)"),
            (r"C:\Users\me\customer-x\notes.wasm", "…/notes.wasm"),
            // In a path, `#` and `?` are part of a name: a directory's
            // stays out, and the file's stays whole.
            (r"D:\ExampleTeam#1\plugins\tool.wasm", "…/tool.wasm"),
            (
                r"file:C:\ExampleTeam#1\plugins\tool.wasm",
                "file:…/tool.wasm",
            ),
            ("file:/plugins/ExampleTeam?/tool.wasm", "file:…/tool.wasm"),
            ("file:/plugins/v2#beta.wasm", "file:…/v2#beta.wasm"),
            // A URL's query and fragment go before its path is read.
            (
                "https://host/a/b.wasm?next=/c/d.wasm#/e",
                "https://…/b.wasm",
            ),
            // Ending in a separator, a location names a directory.
            ("https://registry.example/ExampleDept/", "https://…"),
            ("https://registry.example/ExampleDept/?v=1", "https://…"),
            ("file:/home/me/customer-x/", "file:…"),
            (r"C:\Users\me\customer-x\", "…"),
            ("customer-x/", "…"),
            (
                "c://me:secret@example.com/notes.wasm?token=1",
                "(other location)",
            ),
            ("../customer-x/notes.wasm", "…/notes.wasm"),
            ("zellij:\u{1b}[2J", "zellij:(no name)"),
        ] {
            assert_eq!(redacted_plugin_location(location), shown, "{location}");
        }
        let long = format!("file:/p/{}.wasm", "x".repeat(200));
        assert_eq!(
            redacted_plugin_location(&long).chars().count(),
            "file:…/".chars().count() + NAME_MAX_CHARS
        );
        let long_tag = format!("zellij:{}", "x".repeat(10_000));
        assert_eq!(
            redacted_plugin_location(&long_tag).chars().count(),
            "zellij:".chars().count() + NAME_MAX_CHARS
        );
    }

    #[test]
    fn an_empty_request_covers_every_section() {
        let request = DiagnosticsRequest::default();
        assert!(request.includes(DiagnosticsSection::Panes));
        assert_eq!(
            request.resolved_sections(),
            DiagnosticsSection::ALL.to_vec()
        );
    }

    #[test]
    fn resolved_sections_are_ordered_and_deduplicated() {
        let request =
            DiagnosticsRequest::new(&[DiagnosticsSection::Panes, DiagnosticsSection::Panes]);
        assert_eq!(request.resolved_sections(), vec![DiagnosticsSection::Panes]);
    }

    #[test]
    fn unknown_sections_are_not_served_but_are_reported() {
        let request = DiagnosticsRequest::new(&[
            DiagnosticsSection::Unknown(9),
            DiagnosticsSection::Panes,
            DiagnosticsSection::Unknown(9),
        ]);
        assert_eq!(request.resolved_sections(), vec![DiagnosticsSection::Panes]);
        assert_eq!(
            request.unsupported_sections(),
            vec![DiagnosticsSection::Unknown(9)]
        );
    }

    #[test]
    fn a_request_for_only_unknown_sections_resolves_to_nothing() {
        let request = DiagnosticsRequest::new(&[DiagnosticsSection::Unknown(9)]);
        assert!(request.resolved_sections().is_empty());
        assert!(!request.includes(DiagnosticsSection::Panes));
    }

    #[test]
    fn sections_go_by_their_names() {
        for section in DiagnosticsSection::ALL {
            assert_eq!(
                DiagnosticsSection::from_name(&section.name()),
                Some(section)
            );
        }
        assert_eq!(
            DiagnosticsSection::from_name(" Memory "),
            Some(DiagnosticsSection::Memory)
        );
        assert_eq!(
            DiagnosticsSection::from_name("plugin-errors"),
            Some(DiagnosticsSection::PluginErrors)
        );
        assert_eq!(DiagnosticsSection::from_name("threads"), None);
        assert_eq!(DiagnosticsSection::Unknown(9).name(), "section 9");
    }

    #[test]
    fn json_uses_the_command_line_names() {
        for section in DiagnosticsSection::ALL {
            assert_eq!(serde_json::to_value(section).unwrap(), section.name());
        }
        assert_eq!(
            serde_json::to_value(ClientKind::DesktopWindow).unwrap(),
            "desktop_window"
        );
        assert_eq!(
            serde_json::to_value(PluginErrorKind::LoadFailed).unwrap(),
            "load_failed"
        );
        let unknown = DiagnosticsSection::Unknown(9);
        let json = serde_json::to_value(unknown).unwrap();
        assert_eq!(json, serde_json::json!({ "unknown": 9 }));
        assert_eq!(
            serde_json::from_value::<DiagnosticsSection>(json).unwrap(),
            unknown
        );
    }

    #[test]
    fn json_writes_pane_ids_as_the_cli_does() {
        let pane = PaneDiagnostics {
            pane_id: PaneId::Plugin(2),
            tab_position: 0,
            grid_count: 1,
            grid: None,
        };
        let json = serde_json::to_value(&pane).unwrap();
        assert_eq!(json["pane_id"], "plugin_2");
        assert_eq!(
            serde_json::from_value::<PaneDiagnostics>(json).unwrap(),
            pane
        );
    }

    #[test]
    fn an_empty_request_never_includes_unknown_sections() {
        let request = DiagnosticsRequest::default();
        assert!(!request.includes(DiagnosticsSection::Unknown(9)));
        assert!(request.unsupported_sections().is_empty());
    }
}
