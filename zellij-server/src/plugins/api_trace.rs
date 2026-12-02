//! The plugin API trace: a record of every plugin command, pushed in
//! batches to plugins subscribed to `PluginApiTrace`.
//!
//! It runs only while some plugin may read it: one subscribed with the
//! ReadDiagnostics permission, or built in. Otherwise a command pays one
//! relaxed atomic load. A reader's own commands and events stay out of the
//! trace, from all its client instances and workers.
//!
//! Records go into a bounded buffer, flushed every `FLUSH_EVERY`, or sooner
//! once `FLUSH_AT` are waiting. Every flush empties the buffer. A reader gets
//! the batch unless it is still working through its previous one, or its
//! plugin is still loading: then it misses the batch, and its next one counts
//! what it missed as dropped and says how long it missed. So a stalled
//! reader never holds the trace back from the others, and nothing piles up
//! for it. Alongside the commands, the
//! trace counts the events each plugin receives and the time it spends on
//! them, per batch. One `ApiTrace` per session, shared by every plugin's
//! environment.
//!
//! A record takes the `redact_diagnostics` policy its command started
//! under, for its summary and its message alike. When redaction comes on,
//! the full records still waiting are dropped, as are those of commands
//! that started before and finish after, and counted as dropped: no reader
//! gets a full record once it's on.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use std::path::Path;

use zellij_utils::data::{
    ClientId, CommandType, EventType, HttpVerb, PermissionType, PluginCommand,
};
use zellij_utils::diagnostics::{
    ApiCommandOutcome, ApiTraceBatch, ApiTraceRecord, EventCount, PluginErrorKind, PluginEventLoad,
};

use super::{PluginId, PluginInstruction};
use crate::thread_bus::ThreadSenders;

/// Records kept while waiting for a flush; older ones are dropped, and the
/// next batch says how many.
const CAPACITY: usize = 4096;
/// A flush is asked for as soon as this many records are waiting.
const FLUSH_AT: usize = 256;
/// Otherwise records wait at most this long.
pub const FLUSH_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug, Default)]
struct Buffer {
    records: VecDeque<ApiTraceRecord>,
    dropped: u64,
    loads: HashMap<PluginId, Load>,
    /// The current batch's window started here: when the trace came on, or
    /// at the previous batch.
    window_started: Option<Instant>,
    /// Plugin calls running now, by the id their `TracedCall` holds.
    running: HashMap<u64, RunningCall>,
}

/// What one plugin received and did during the current window.
#[derive(Debug, Default)]
struct Load {
    events: HashMap<EventType, u32>,
    update: Duration,
    renders: u32,
    render: Duration,
    /// Its commands, those that didn't succeed apart: counted as they're
    /// recorded, before a full buffer can push their records out.
    commands: u32,
    failed_commands: u32,
}

/// A plugin's `update` or `render` call, while it runs.
#[derive(Debug)]
struct RunningCall {
    plugin_id: PluginId,
    kind: CallKind,
    /// Its time before this is counted already, in earlier batches.
    counted_until: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallKind {
    Update,
    Render,
}

/// What a call that ended counts as, besides its time.
#[derive(Debug, Clone, Copy)]
enum CallEnd {
    /// The plugin got this event.
    Event(EventType),
    Render,
    /// It failed, or never reached the plugin: its time counts, no event or
    /// render does.
    Uncounted,
}

/// A call's time from `from` to `now` that falls in the current window. A
/// plugin's calls run one at a time, on its executor thread, so its time
/// in a window never exceeds the window.
fn spent_in_window(window_started: Option<Instant>, from: Instant, now: Instant) -> Duration {
    let from = window_started.map_or(from, |started| from.max(started));
    now.saturating_duration_since(from)
}

/// A plugin's `update` or `render` call the trace times, from
/// [`ApiTrace::start_call`] until it's dropped. Each batch while it runs
/// counts the part of it in its window, so a plugin stuck in a long call
/// shows busy while it's stuck; the batch after it ends counts the rest.
/// Dropped without saying how it ended, as when the call fails, its time
/// still counts.
#[derive(Debug)]
pub struct TracedCall {
    trace: ApiTrace,
    id: u64,
    ended: bool,
}

impl TracedCall {
    /// The `update` call ended, and the plugin got `event_type`.
    pub fn delivered(mut self, event_type: EventType) {
        self.end_at(CallEnd::Event(event_type), Instant::now());
    }

    /// The `render` call ended.
    pub fn rendered(mut self) {
        self.end_at(CallEnd::Render, Instant::now());
    }

    fn end_at(&mut self, end: CallEnd, now: Instant) {
        self.ended = true;
        self.trace.end_call(self.id, end, now);
    }
}

impl Drop for TracedCall {
    fn drop(&mut self) {
        if !self.ended {
            self.end_at(CallEnd::Uncounted, Instant::now());
        }
    }
}

#[derive(Debug)]
struct Inner {
    active: AtomicBool,
    /// Times are taken as `Instant`s and turned into Unix time from this
    /// pair, so recording never asks the OS for the wall clock.
    started_at: Instant,
    started_at_unix_us: u64,
    next_seq: AtomicU64,
    /// Out of the buffer, which turning the trace off and on replaces: a
    /// call from before then never takes the id of one after.
    next_call: AtomicU64,
    buffer: Mutex<Buffer>,
    flush_requested: AtomicBool,
    flusher_running: AtomicBool,
    readers: Mutex<Readers>,
    /// Whether diagnostics leave out what plugins pass to their commands
    /// (`redact_diagnostics`). Here because every plugin environment and the
    /// plugin thread share the trace.
    redacting: AtomicBool,
}

/// A plugin instance that reads the trace: a shared plugin's one instance,
/// with no client, or a plugin's instance for one client.
pub type Reader = (PluginId, Option<ClientId>);

#[derive(Debug, Default)]
struct Readers {
    /// The plugin instances that subscribe to the trace and may read it.
    subscribed: BTreeMap<Reader, ReaderState>,
    /// The batch each reader is still working through, by delivery id. Kept
    /// apart from subscriptions: a reader that unsubscribes and subscribes
    /// again while a batch is on its way still has that batch to get
    /// through, and only that batch's guard lets the next one go.
    in_flight: BTreeMap<Reader, u64>,
    next_delivery: u64,
}

/// What a reader missed since its last batch.
#[derive(Debug, Default)]
struct ReaderState {
    /// Records, dropped ones included. Its next batch counts them as
    /// dropped.
    records: u64,
    /// The time the batches it missed cover, and their own missed time.
    /// Its next batch says so, apart from the time it covers itself.
    missed_us: u64,
}

impl ReaderState {
    fn miss(&mut self, batch: &ApiTraceBatch) {
        self.records += batch.records.len() as u64 + batch.dropped;
        self.missed_us += batch.missed_us + batch.window_us;
    }
}

#[derive(Debug, Clone)]
pub struct ApiTrace {
    inner: Arc<Inner>,
}

impl Default for ApiTrace {
    fn default() -> Self {
        let started_at_unix_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_micros() as u64)
            .unwrap_or(0);
        ApiTrace {
            inner: Arc::new(Inner {
                active: AtomicBool::new(false),
                started_at: Instant::now(),
                started_at_unix_us,
                next_seq: AtomicU64::new(0),
                next_call: AtomicU64::new(0),
                buffer: Mutex::new(Buffer::default()),
                flush_requested: AtomicBool::new(false),
                flusher_running: AtomicBool::new(false),
                readers: Mutex::new(Readers::default()),
                redacting: AtomicBool::new(true),
            }),
        }
    }
}

/// A batch on its way to a reader. Dropping it, once the reader's executor
/// gets past the batch, lets the reader's next one go: only this batch's,
/// never one handed over since.
pub struct PendingDelivery {
    inner: Arc<Inner>,
    reader: Reader,
    id: u64,
}

impl Drop for PendingDelivery {
    fn drop(&mut self) {
        if let Ok(mut readers) = self.inner.readers.lock() {
            if readers.in_flight.get(&self.reader) == Some(&self.id) {
                readers.in_flight.remove(&self.reader);
            }
        }
    }
}

/// What happened to a command, for its record.
pub struct CommandOutcome {
    pub outcome: ApiCommandOutcome,
    pub permission: Option<PermissionType>,
    /// The record shows the form `redacted` asks for.
    pub message: Option<super::error_log::Message>,
    /// From `summarize`, with `redacted`.
    pub summary: Option<String>,
    /// Whether `redact_diagnostics` was on when the command started: read
    /// once, so its summary and message agree.
    pub redacted: bool,
}

/// How a command ended, for its record: how it failed if it did, else
/// whether it was denied, else whether its handler swallowed an error
/// (returned fine, but something in it went wrong).
pub fn outcome_of(
    failure: Option<PluginErrorKind>,
    denied: bool,
    swallowed_errors: bool,
) -> ApiCommandOutcome {
    match failure {
        Some(PluginErrorKind::Forbidden) => ApiCommandOutcome::Forbidden,
        Some(PluginErrorKind::Undecodable) => ApiCommandOutcome::Undecodable,
        Some(_) => ApiCommandOutcome::Failed,
        None if denied => ApiCommandOutcome::Denied,
        None if swallowed_errors => ApiCommandOutcome::Failed,
        None => ApiCommandOutcome::Ok,
    }
}

/// The longest summary kept, redacted and in full.
const SUMMARY_MAX_CHARS: usize = 100;
const FULL_SUMMARY_MAX_CHARS: usize = 300;

/// A short description of a command, for the few whose arguments are the
/// point. Everything else gets none.
///
/// Redacted, as diagnostics are by default (`redact_diagnostics`), it holds
/// no text from outside Zellij but programs by name and other plugins by
/// kind and file name: never arguments (they may hold secrets), paths, file
/// names, URLs, hosts or pipe names. It keeps the names a plugin gives its
/// own workers and messages. In full, it has all of those. Either way, it
/// never includes headers or bodies, written bytes or keys, or message
/// payloads: only their sizes. Add a command here only with the same care.
pub fn summarize(command: &PluginCommand, redact: bool) -> Option<String> {
    let max = if redact {
        SUMMARY_MAX_CHARS
    } else {
        FULL_SUMMARY_MAX_CHARS
    };
    let mut summary = Capped::new(max);
    if !write_summary(&mut summary, command, redact) {
        return None;
    }
    Some(cut(&super::error_log::printable(&summary.text), max))
}

/// Writes `command`'s summary, if it has one. Every part goes through
/// `out`, which keeps none of it past the cap.
fn write_summary(out: &mut Capped, command: &PluginCommand, redact: bool) -> bool {
    use std::fmt::Write;
    let _ = match command {
        PluginCommand::RunCommand(argv, ..) | PluginCommand::ExecCmd(argv) => {
            if redact {
                out.write_str(&program(argv))
            } else {
                out.write_str(&command_line(argv, out.room))
            }
        },
        PluginCommand::WebRequest(_, verb, ..) if redact => out.write_str(verb_name(verb)),
        PluginCommand::WebRequest(url, verb, ..) => write!(out, "{} {url}", verb_name(verb)),
        // Redacted, a path says nothing the command's type doesn't.
        PluginCommand::OpenFile(..)
        | PluginCommand::OpenFileFloating(..)
        | PluginCommand::OpenFileInPlace(..)
        | PluginCommand::OpenFileNearPlugin(..)
        | PluginCommand::OpenFileFloatingNearPlugin(..)
        | PluginCommand::OpenFileInPlaceOfPlugin(..)
        | PluginCommand::ScanHostFolder(..)
            if redact =>
        {
            return false
        },
        PluginCommand::OpenFile(file, _)
        | PluginCommand::OpenFileFloating(file, ..)
        | PluginCommand::OpenFileInPlace(file, _)
        | PluginCommand::OpenFileNearPlugin(file, _)
        | PluginCommand::OpenFileFloatingNearPlugin(file, ..)
        | PluginCommand::OpenFileInPlaceOfPlugin(file, ..) => {
            write!(out, "{}", file.path.display())
        },
        PluginCommand::ScanHostFolder(folder) => write!(out, "{}", folder.display()),
        PluginCommand::Write(bytes) | PluginCommand::WriteToPaneId(bytes, _) => {
            out.write_str(&byte_count(bytes.len()))
        },
        PluginCommand::WriteChars(chars) | PluginCommand::WriteCharsToPaneId(chars, _) => {
            out.write_str(&byte_count(chars.len()))
        },
        PluginCommand::WriteToSessionPane { bytes, .. } => out.write_str(&byte_count(bytes.len())),
        PluginCommand::SendKeyToSessionPane { .. } => out.write_str("1 key"),
        PluginCommand::MessageToPlugin(message) => {
            let _ = out.write_str("to ");
            let _ = match (&message.destination_plugin_id, &message.plugin_url) {
                (Some(plugin_id), _) => write!(out, "plugin_{plugin_id}"),
                (None, Some(url)) if redact => {
                    out.write_str(&zellij_utils::diagnostics::redacted_plugin_location(url))
                },
                (None, Some(url)) => out.write_str(url),
                (None, None) => out.write_str("any plugin"),
            };
            let payload = message.message_payload.as_deref().map_or(0, str::len);
            write!(out, " · {} · {}", message.message_name, byte_count(payload))
        },
        PluginCommand::PostMessageTo(message) => write!(
            out,
            "to worker {} · {} · {}",
            message.worker_name.as_deref().unwrap_or("?"),
            message.name,
            byte_count(message.payload.len())
        ),
        PluginCommand::PostMessageToPlugin(message) => {
            write!(
                out,
                "{} · {}",
                message.name,
                byte_count(message.payload.len())
            )
        },
        PluginCommand::CliPipeOutput(_, output) if redact => {
            out.write_str(&byte_count(output.len()))
        },
        PluginCommand::CliPipeOutput(pipe_name, output) => {
            write!(out, "{pipe_name} · {}", byte_count(output.len()))
        },
        PluginCommand::Subscribe(events) | PluginCommand::Unsubscribe(events) => {
            out.write_str(&names(events.iter().map(|event| format!("{event:?}"))))
        },
        PluginCommand::RequestPluginPermissions(permissions) => out.write_str(&names(
            permissions.iter().map(|permission| permission.to_string()),
        )),
        _ => return false,
    };
    true
}

/// A summary as it's written: its first `max` characters, and one more to
/// tell it went on. What a plugin passed is never copied past that.
struct Capped {
    text: String,
    /// The characters it still takes.
    room: usize,
}

impl Capped {
    fn new(max: usize) -> Self {
        Capped {
            text: String::new(),
            room: max + 1,
        }
    }
}

impl std::fmt::Write for Capped {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let mut taken = 0;
        for c in text.chars().take(self.room) {
            self.text.push(c);
            taken += 1;
        }
        self.room -= taken;
        Ok(())
    }
}

/// `git (+3 args)`: the program without its directory, and how many
/// arguments, never which.
fn program(argv: &[String]) -> String {
    let Some(program) = argv.first() else {
        return "no program".to_string();
    };
    let name = file_name(Path::new(program));
    match argv.len() - 1 {
        0 => name,
        1 => format!("{name} (+1 arg)"),
        args => format!("{name} (+{args} args)"),
    }
}

/// The command line as it would be typed, quoting the words that need it.
/// It's cut to `max_chars` once made, so nothing past that is copied: a
/// plugin can pass any number of arguments, of any length.
fn command_line(argv: &[String], max_chars: usize) -> String {
    if argv.is_empty() {
        return "no program".to_string();
    }
    let mut line = String::new();
    let mut chars = 0;
    for word in argv {
        if chars > max_chars {
            break;
        }
        if !line.is_empty() {
            line.push(' ');
            chars += 1;
        }
        let needs_quotes =
            word.is_empty() || word.contains(|c: char| c.is_whitespace() || c == '"' || c == '\'');
        let shown: String = word.chars().take(max_chars + 1).collect();
        let shown = if needs_quotes {
            format!("{shown:?}")
        } else {
            shown
        };
        chars += shown.chars().count();
        line.push_str(&shown);
    }
    line
}

fn verb_name(verb: &HttpVerb) -> &'static str {
    match verb {
        HttpVerb::Get => "GET",
        HttpVerb::Post => "POST",
        HttpVerb::Put => "PUT",
        HttpVerb::Delete => "DELETE",
    }
}

/// The last part of a path, on either platform's separators, no longer
/// than a summary.
fn file_name(path: &Path) -> String {
    let text = path.to_string_lossy();
    let name = text
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or("");
    if name.is_empty() {
        "(no name)".to_string()
    } else {
        name.chars().take(SUMMARY_MAX_CHARS + 1).collect()
    }
}

fn byte_count(n: usize) -> String {
    if n == 1 {
        "1 byte".to_string()
    } else {
        format!("{n} bytes")
    }
}

/// Sorted, each once, and at most six before `+N more`. Each is a name
/// Zellij gives, of an event or a permission, so there are only so many.
fn names(names: impl Iterator<Item = String>) -> String {
    let mut names: Vec<String> = names
        .collect::<std::collections::BTreeSet<String>>()
        .into_iter()
        .collect();
    const SHOWN: usize = 6;
    let more = names.len().saturating_sub(SHOWN);
    names.truncate(SHOWN);
    let mut text = names.join(", ");
    if more > 0 {
        text.push_str(&format!(" +{more} more"));
    }
    text
}

/// Cuts `text` to `max` characters, ending in `…` when it was longer.
fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

impl ApiTrace {
    /// The only cost of the trace while nobody subscribes.
    pub fn is_active(&self) -> bool {
        self.inner.active.load(Ordering::Relaxed)
    }

    /// Whether diagnostics leave out what plugins pass to their commands:
    /// arguments, paths and URLs, and error details (`redact_diagnostics`,
    /// on unless the configuration turns it off).
    pub fn redacts(&self) -> bool {
        self.inner.redacting.load(Ordering::Relaxed)
    }

    /// Turning redaction on drops the full records still waiting, and
    /// counts them as dropped: they would reach readers that subscribe
    /// after. Readers that got full records before learn of the change
    /// from the next batch's `redacted`.
    pub fn set_redacting(&self, redacting: bool) {
        let was_redacting = self.inner.redacting.swap(redacting, Ordering::Relaxed);
        if redacting && !was_redacting {
            // After the swap, under the lock `record` checks the policy
            // under: a full record is either waiting now, or meets the new
            // policy there.
            if let Ok(mut buffer) = self.inner.buffer.lock() {
                buffer.dropped += buffer.records.len() as u64;
                buffer.records.clear();
            }
        }
    }

    /// Turns the trace on or off. Turning it off drops what is waiting.
    /// Returns whether it changed.
    pub fn set_active(&self, active: bool) -> bool {
        let was_active = self.inner.active.swap(active, Ordering::Relaxed);
        if was_active != active {
            // A flush asked for before is moot: on again, the next is asked.
            self.inner.flush_requested.store(false, Ordering::Relaxed);
            if let Ok(mut buffer) = self.inner.buffer.lock() {
                *buffer = Buffer {
                    window_started: active.then(Instant::now),
                    ..Buffer::default()
                };
            }
        }
        was_active != active
    }

    /// Whether this plugin's events are counted: while the trace is on,
    /// unless the plugin reads the trace itself.
    pub fn counts_events_of(&self, plugin_id: PluginId) -> bool {
        self.is_active() && !self.excludes(plugin_id)
    }

    /// Whether this plugin's commands and events stay out of the trace: it
    /// reads the trace, from some client. Tracing a reader would feed each
    /// batch into the next.
    pub fn excludes(&self, plugin_id: PluginId) -> bool {
        self.inner
            .readers
            .lock()
            .map(|readers| {
                readers
                    .subscribed
                    .range((plugin_id, None)..=(plugin_id, Some(ClientId::MAX)))
                    .next()
                    .is_some()
            })
            .unwrap_or(false)
    }

    /// Whether this plugin instance subscribes to the trace and may read
    /// it. Only readers turn the trace on and are left out of it.
    pub fn set_subscribed(&self, reader: Reader, subscribed: bool) {
        let Ok(mut readers) = self.inner.readers.lock() else {
            return;
        };
        if subscribed {
            readers.subscribed.entry(reader).or_default();
        } else {
            readers.subscribed.remove(&reader);
        }
    }

    /// Keeps the readers `keep` approves of, such as those still loaded and
    /// subscribed.
    pub fn retain_readers(&self, keep: impl Fn(Reader) -> bool) {
        if let Ok(mut readers) = self.inner.readers.lock() {
            readers.subscribed.retain(|reader, _| keep(*reader));
        }
    }

    pub fn readers(&self) -> Vec<Reader> {
        self.inner
            .readers
            .lock()
            .map(|readers| readers.subscribed.keys().copied().collect())
            .unwrap_or_default()
    }

    /// `batch` as `reader` gets it, with a guard to drop once the reader is
    /// past it: counting as dropped what the reader missed since its
    /// previous batch, and saying how long a time that covers. `None` if the
    /// reader is still working through its previous batch: then it misses
    /// this one.
    pub fn batch_for(
        &self,
        reader: Reader,
        batch: &ApiTraceBatch,
    ) -> Option<(ApiTraceBatch, PendingDelivery)> {
        let (missed, id) = {
            let mut guard = self.inner.readers.lock().ok()?;
            let readers = &mut *guard;
            let state = readers.subscribed.get_mut(&reader)?;
            if readers.in_flight.contains_key(&reader) {
                state.miss(batch);
                return None;
            }
            let id = readers.next_delivery;
            readers.next_delivery += 1;
            readers.in_flight.insert(reader, id);
            (std::mem::take(state), id)
        };
        // Copied outside the lock: commands wait on it to see whether
        // they're traced.
        let mut batch = batch.clone();
        batch.dropped += missed.records;
        batch.missed_us += missed.missed_us;
        let delivery = PendingDelivery {
            inner: self.inner.clone(),
            reader,
            id,
        };
        Some((batch, delivery))
    }

    /// `reader` can't take `batch` now, such as while its plugin is still
    /// loading: it misses it.
    pub fn miss(&self, reader: Reader, batch: &ApiTraceBatch) {
        if let Ok(mut readers) = self.inner.readers.lock() {
            if let Some(state) = readers.subscribed.get_mut(&reader) {
                state.miss(batch);
            }
        }
    }

    /// A plugin's `update` call, or the `render` that events led to,
    /// starting now: timed until the `TracedCall` ends.
    pub fn start_call(&self, plugin_id: PluginId, kind: CallKind) -> TracedCall {
        self.start_call_at(plugin_id, kind, Instant::now())
    }

    fn start_call_at(&self, plugin_id: PluginId, kind: CallKind, started: Instant) -> TracedCall {
        let id = self.inner.next_call.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut buffer) = self.inner.buffer.lock() {
            buffer.running.insert(
                id,
                RunningCall {
                    plugin_id,
                    kind,
                    counted_until: started,
                },
            );
        }
        TracedCall {
            trace: self.clone(),
            id,
            ended: false,
        }
    }

    fn end_call(&self, id: u64, end: CallEnd, now: Instant) {
        let Ok(mut buffer) = self.inner.buffer.lock() else {
            return;
        };
        // Gone if the trace went off meanwhile.
        let Some(call) = buffer.running.remove(&id) else {
            return;
        };
        let spent = spent_in_window(buffer.window_started, call.counted_until, now);
        let load = buffer.loads.entry(call.plugin_id).or_default();
        match call.kind {
            CallKind::Update => load.update += spent,
            CallKind::Render => load.render += spent,
        }
        match end {
            CallEnd::Event(event_type) => *load.events.entry(event_type).or_default() += 1,
            CallEnd::Render => load.renders += 1,
            CallEnd::Uncounted => {},
        }
    }

    pub fn record(
        &self,
        senders: &ThreadSenders,
        plugin_id: PluginId,
        command: Option<CommandType>,
        outcome: CommandOutcome,
        started: Instant,
    ) {
        let duration_us = started.elapsed().as_micros() as u64;
        let since_start = started.saturating_duration_since(self.inner.started_at);
        let mut record = ApiTraceRecord {
            // Numbered under the buffer's lock below, so the numbers follow
            // the buffer's order and a gap always means a dropped record.
            seq: 0,
            unix_time_us: self.inner.started_at_unix_us + since_start.as_micros() as u64,
            plugin_id,
            command: command.map(|command| format!("{command:?}")),
            outcome: outcome.outcome,
            permission: outcome.permission.map(|permission| permission.to_string()),
            message: outcome
                .message
                .map(|message| message.into_shown(outcome.redacted)),
            duration_us,
            summary: outcome.summary,
        };
        let waiting = {
            let Ok(mut buffer) = self.inner.buffer.lock() else {
                return;
            };
            let load = buffer.loads.entry(plugin_id).or_default();
            load.commands = load.commands.saturating_add(1);
            if record.outcome != ApiCommandOutcome::Ok {
                load.failed_commands = load.failed_commands.saturating_add(1);
            }
            if !outcome.redacted && self.redacts() {
                // Redaction came on while the command ran.
                buffer.dropped += 1;
                return;
            }
            record.seq = self.inner.next_seq.fetch_add(1, Ordering::Relaxed);
            buffer.records.push_back(record);
            if buffer.records.len() > CAPACITY {
                buffer.records.pop_front();
                buffer.dropped += 1;
            }
            buffer.records.len()
        };
        if waiting >= FLUSH_AT && !self.inner.flush_requested.swap(true, Ordering::Relaxed) {
            let _ = senders.send_to_plugin(PluginInstruction::FlushApiTrace);
        }
    }

    /// Everything waiting, but the records and events of the `excluded`
    /// readers (theirs from before they subscribed too), or `None` if there
    /// is nothing to send. Its `dropped` counts every record the full buffer
    /// pushed out, whoever made it: around the time a plugin subscribes,
    /// that can include its own, which it would have been left out of. Nothing to send keeps the window open, so the next
    /// batch's window covers all the time its counts were gathered in.
    pub fn take_batch(&self, excluded: &BTreeSet<PluginId>) -> Option<ApiTraceBatch> {
        self.inner.flush_requested.store(false, Ordering::Relaxed);
        let mut buffer = self.inner.buffer.lock().ok()?;
        let calls_running = buffer
            .running
            .values()
            .any(|call| !excluded.contains(&call.plugin_id));
        if buffer.records.is_empty()
            && buffer.dropped == 0
            && buffer.loads.is_empty()
            && !calls_running
        {
            return None;
        }
        let now = Instant::now();
        // Calls still running count for their part in this window, and go
        // on counting in the next.
        let Buffer {
            running,
            loads,
            window_started,
            ..
        } = &mut *buffer;
        for call in running.values_mut() {
            let spent = spent_in_window(*window_started, call.counted_until, now);
            call.counted_until = now;
            let load = loads.entry(call.plugin_id).or_default();
            match call.kind {
                CallKind::Update => load.update += spent,
                CallKind::Render => load.render += spent,
            }
        }
        let window_started = buffer.window_started.replace(now).unwrap_or(now);
        let mut records = std::mem::take(&mut buffer.records);
        records.retain(|record| !excluded.contains(&record.plugin_id));
        let dropped = std::mem::take(&mut buffer.dropped);
        let mut loads = std::mem::take(&mut buffer.loads);
        loads.retain(|plugin_id, _| !excluded.contains(plugin_id));
        let mut events: Vec<PluginEventLoad> = loads
            .into_iter()
            .map(|(plugin_id, load)| {
                let mut counts: Vec<EventCount> = load
                    .events
                    .into_iter()
                    .map(|(event_type, count)| EventCount {
                        event: format!("{event_type:?}"),
                        count,
                    })
                    .collect();
                counts.sort_by(|a, b| a.event.cmp(&b.event));
                PluginEventLoad {
                    plugin_id,
                    events: counts,
                    update_time_us: load.update.as_micros() as u64,
                    renders: load.renders,
                    render_time_us: load.render.as_micros() as u64,
                    commands: load.commands,
                    failed_commands: load.failed_commands,
                }
            })
            .collect();
        events.sort_by_key(|load| load.plugin_id);
        Some(ApiTraceBatch {
            dropped,
            window_us: now.saturating_duration_since(window_started).as_micros() as u64,
            records: records.into(),
            events,
            redacted: self.redacts(),
            // Each reader's own: see `batch_for`.
            missed_us: 0,
        })
    }

    /// Asks for a flush every `FLUSH_EVERY` while the trace is on. At most
    /// one runs at a time; it stops on the first tick after the trace goes
    /// off, or once the plugin thread is gone with its session.
    pub fn start_flusher(&self, senders: ThreadSenders) {
        if self.inner.flusher_running.swap(true, Ordering::Relaxed) {
            return;
        }
        let trace = self.clone();
        crate::global_async_runtime::get_tokio_runtime().spawn(async move {
            let mut plugin_thread_gone = false;
            loop {
                tokio::time::sleep(FLUSH_EVERY).await;
                if !trace.is_active() {
                    break;
                }
                // One flush asked for at a time, as `record` asks for them:
                // a plugin thread that's busy gets no queue of them.
                if trace.inner.flush_requested.swap(true, Ordering::Relaxed) {
                    continue;
                }
                if senders
                    .send_to_plugin(PluginInstruction::FlushApiTrace)
                    .is_err()
                {
                    plugin_thread_gone = true;
                    break;
                }
            }
            trace.inner.flusher_running.store(false, Ordering::Relaxed);
            // Turned back on between the last check and now: keep flushing.
            if !plugin_thread_gone && trace.is_active() {
                trace.start_flusher(senders);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok() -> CommandOutcome {
        CommandOutcome {
            outcome: ApiCommandOutcome::Ok,
            permission: None,
            message: None,
            summary: None,
            redacted: true,
        }
    }

    use super::super::error_log::Message;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use zellij_utils::data::{FileToOpen, MessageToPlugin, PluginMessage};

    /// As diagnostics summarize by default.
    fn redacted(command: &PluginCommand) -> Option<String> {
        summarize(command, true)
    }

    #[test]
    fn a_command_is_summarized_without_its_arguments() {
        let run = PluginCommand::RunCommand(
            vec![
                "/usr/bin/git".to_string(),
                "push".to_string(),
                "--token=hunter2".to_string(),
                "origin".to_string(),
            ],
            BTreeMap::from([("SECRET".to_string(), "x".to_string())]),
            PathBuf::from("/home/me/secret-project"),
            BTreeMap::new(),
        );
        let summary = redacted(&run).unwrap();
        assert_eq!(summary, "git (+3 args)");
        for secret in [
            "hunter2",
            "push",
            "origin",
            "SECRET",
            "secret-project",
            "/usr/bin",
        ] {
            assert!(
                !summary.contains(secret),
                "{secret} leaked into {summary:?}"
            );
        }
        assert_eq!(
            redacted(&PluginCommand::ExecCmd(vec!["ls".to_string()])).as_deref(),
            Some("ls")
        );
        assert_eq!(
            redacted(&PluginCommand::ExecCmd(vec![])).as_deref(),
            Some("no program")
        );
    }

    #[test]
    fn a_web_request_shows_only_its_method() {
        let request = PluginCommand::WebRequest(
            "https://user:pass@api.customer-x.com/repos/me/private?token=abc#frag".to_string(),
            HttpVerb::Post,
            BTreeMap::from([("Authorization".to_string(), "Bearer abc".to_string())]),
            b"secret body".to_vec(),
            BTreeMap::new(),
        );
        assert_eq!(redacted(&request).as_deref(), Some("POST"));
    }

    #[test]
    fn paths_and_file_names_are_left_out() {
        let file = |path: &str| FileToOpen {
            path: PathBuf::from(path),
            ..Default::default()
        };
        assert_eq!(
            redacted(&PluginCommand::OpenFile(
                file("/home/me/customer-x-invoice.pdf"),
                BTreeMap::new()
            )),
            None
        );
        assert_eq!(
            redacted(&PluginCommand::OpenFileInPlace(
                file(r"C:\Users\me\notes.md"),
                BTreeMap::new()
            )),
            None
        );
        assert_eq!(
            redacted(&PluginCommand::ScanHostFolder(PathBuf::from(
                "/home/me/customer-x/"
            ))),
            None
        );
    }

    #[test]
    fn writes_and_messages_give_sizes_never_content() {
        assert_eq!(
            redacted(&PluginCommand::Write(b"rm -rf ~\n".to_vec())).as_deref(),
            Some("9 bytes")
        );
        assert_eq!(
            redacted(&PluginCommand::WriteChars("a".to_string())).as_deref(),
            Some("1 byte")
        );
        let message = PluginCommand::MessageToPlugin(MessageToPlugin {
            plugin_url: Some("file:/home/me/plugins/notes.wasm".to_string()),
            message_name: "save".to_string(),
            message_payload: Some("the whole secret document".to_string()),
            ..Default::default()
        });
        assert_eq!(
            redacted(&message).as_deref(),
            Some("to file:…/notes.wasm · save · 25 bytes"),
            "another plugin by its kind and file name"
        );
        let remote = PluginCommand::MessageToPlugin(MessageToPlugin {
            plugin_url: Some("https://me:secret@example.com/customer-x/p.wasm?t=1".to_string()),
            message_name: "save".to_string(),
            ..Default::default()
        });
        assert_eq!(
            redacted(&remote).as_deref(),
            Some("to https://…/p.wasm · save · 0 bytes")
        );
        let to_worker = PluginCommand::PostMessageTo(PluginMessage {
            name: "index".to_string(),
            payload: "secret".to_string(),
            worker_name: Some("search".to_string()),
        });
        assert_eq!(
            redacted(&to_worker).as_deref(),
            Some("to worker search · index · 6 bytes")
        );
        assert_eq!(
            redacted(&PluginCommand::CliPipeOutput(
                "customer-x-report".to_string(),
                "secret".to_string()
            ))
            .as_deref(),
            Some("6 bytes"),
            "a pipe's name comes from whoever piped"
        );
    }

    #[test]
    fn subscriptions_and_permissions_are_listed() {
        let events = PluginCommand::Subscribe(
            [EventType::TabUpdate, EventType::Key, EventType::Timer].into(),
        );
        assert_eq!(redacted(&events).as_deref(), Some("Key, TabUpdate, Timer"));
        let permissions = PluginCommand::RequestPluginPermissions(vec![
            PermissionType::RunCommands,
            PermissionType::ReadApplicationState,
        ]);
        assert_eq!(
            redacted(&permissions).as_deref(),
            Some("ReadApplicationState, RunCommands")
        );
        let many = names((0..9).map(|n| format!("E{n}")));
        assert_eq!(many, "E0, E1, E2, E3, E4, E5 +3 more");
    }

    #[test]
    fn a_command_whose_handler_swallowed_an_error_failed() {
        assert_eq!(outcome_of(None, false, false), ApiCommandOutcome::Ok);
        assert_eq!(outcome_of(None, false, true), ApiCommandOutcome::Failed);
        assert_eq!(outcome_of(None, true, true), ApiCommandOutcome::Denied);
        assert_eq!(
            outcome_of(Some(PluginErrorKind::Forbidden), false, true),
            ApiCommandOutcome::Forbidden
        );
        assert_eq!(
            outcome_of(Some(PluginErrorKind::Undecodable), false, false),
            ApiCommandOutcome::Undecodable
        );
        assert_eq!(
            outcome_of(Some(PluginErrorKind::Failed), false, false),
            ApiCommandOutcome::Failed
        );
    }

    #[test]
    fn no_part_of_a_summary_is_kept_past_its_cap() {
        use std::fmt::Write;
        let mut capped = Capped::new(10);
        let _ = capped.write_str(&"x".repeat(10_000));
        let _ = capped.write_str("more");
        assert_eq!(capped.text.chars().count(), 11, "the cap, and one to tell");
        let long = "w".repeat(100_000);
        let to_worker = PluginCommand::PostMessageTo(PluginMessage {
            name: long.clone(),
            payload: String::new(),
            worker_name: Some(long.clone()),
        });
        for redact in [true, false] {
            let max = if redact {
                SUMMARY_MAX_CHARS
            } else {
                FULL_SUMMARY_MAX_CHARS
            };
            let summary = summarize(&to_worker, redact).unwrap();
            assert_eq!(summary.chars().count(), max);
            assert!(summary.starts_with("to worker www"));
        }
        let permissions =
            PluginCommand::RequestPluginPermissions(vec![PermissionType::RunCommands; 10_000]);
        assert_eq!(
            redacted(&permissions).as_deref(),
            Some("RunCommands"),
            "each once"
        );
    }

    #[test]
    fn other_commands_have_no_summary() {
        assert_eq!(redacted(&PluginCommand::HideSelf), None);
        assert_eq!(
            cut(&"x".repeat(150), SUMMARY_MAX_CHARS).chars().count(),
            100
        );
    }

    #[test]
    fn records_are_numbered_and_timed_from_one_clock() {
        let trace = ApiTrace::default();
        let senders = ThreadSenders::default();
        let first = Instant::now();
        trace.record(&senders, 3, Some(CommandType::Subscribe), ok(), first);
        trace.record(
            &senders,
            4,
            None,
            CommandOutcome {
                outcome: ApiCommandOutcome::Denied,
                permission: Some(PermissionType::RunCommands),
                message: None,
                summary: None,
                redacted: true,
            },
            first + Duration::from_millis(5),
        );
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        assert_eq!(batch.dropped, 0);
        let seqs: Vec<u64> = batch.records.iter().map(|record| record.seq).collect();
        assert_eq!(seqs, vec![0, 1]);
        assert_eq!(batch.records[0].command.as_deref(), Some("Subscribe"));
        assert_eq!(batch.records[1].permission.as_deref(), Some("RunCommands"));
        assert_eq!(
            batch.records[1].unix_time_us - batch.records[0].unix_time_us,
            5_000,
            "times come from the same clock"
        );
        assert!(
            trace.take_batch(&BTreeSet::new()).is_none(),
            "a batch empties the buffer"
        );
    }

    fn failed(redacted: bool) -> CommandOutcome {
        CommandOutcome {
            outcome: ApiCommandOutcome::Failed,
            permission: None,
            message: Some(Message::new(
                "skip running this command: …",
                "skip running this command: curl -u me:secret https://x.y/z",
            )),
            summary: None,
            redacted,
        }
    }

    #[test]
    fn a_failure_message_shows_the_form_its_command_started_under() {
        let trace = ApiTrace::default();
        trace.set_active(true);
        let senders = ThreadSenders::default();
        assert!(trace.redacts(), "redacted unless configured otherwise");
        trace.record(
            &senders,
            1,
            Some(CommandType::RunCommand),
            failed(trace.redacts()),
            Instant::now(),
        );
        trace.set_redacting(false);
        trace.record(
            &senders,
            1,
            Some(CommandType::RunCommand),
            failed(true),
            Instant::now(),
        );
        trace.record(
            &senders,
            1,
            Some(CommandType::RunCommand),
            failed(trace.redacts()),
            Instant::now(),
        );
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        let messages: Vec<Option<&str>> = batch
            .records
            .iter()
            .map(|record| record.message.as_deref())
            .collect();
        assert_eq!(
            messages,
            vec![
                Some("skip running this command: …"),
                Some("skip running this command: …"),
                Some("skip running this command: curl -u me:secret https://x.y/z"),
            ]
        );
        assert!(!batch.redacted);
    }

    #[test]
    fn turning_redaction_on_drops_the_full_records_still_waiting() {
        // A reader that subscribes after redaction comes back on never
        // gets a full record, though they were recorded before.
        let trace = ApiTrace::default();
        trace.set_active(true);
        trace.set_redacting(false);
        let senders = ThreadSenders::default();
        for _ in 0..2 {
            trace.record(
                &senders,
                1,
                Some(CommandType::RunCommand),
                failed(false),
                Instant::now(),
            );
        }
        trace.set_redacting(true);
        trace.record(
            &senders,
            1,
            Some(CommandType::RunCommand),
            failed(true),
            Instant::now(),
        );
        let reader = (7, Some(1));
        trace.set_subscribed(reader, true);
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        let (batch, _delivery) = trace.batch_for(reader, &batch).unwrap();
        assert!(batch.redacted);
        assert_eq!(batch.dropped, 2);
        let messages: Vec<Option<&str>> = batch
            .records
            .iter()
            .map(|record| record.message.as_deref())
            .collect();
        assert_eq!(messages, vec![Some("skip running this command: …")]);
    }

    #[test]
    fn a_full_record_of_a_command_that_ran_into_redaction_is_dropped() {
        // Started while redaction was off, finished after it came on.
        let trace = ApiTrace::default();
        trace.set_active(true);
        let senders = ThreadSenders::default();
        trace.record(
            &senders,
            1,
            Some(CommandType::RunCommand),
            failed(false),
            Instant::now(),
        );
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        assert!(batch.records.is_empty());
        assert_eq!(batch.dropped, 1);
        // Turning it on again changes nothing, and drops nothing more.
        trace.record(
            &senders,
            1,
            Some(CommandType::RunCommand),
            failed(true),
            Instant::now(),
        );
        trace.set_redacting(true);
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        assert_eq!((batch.records.len(), batch.dropped), (1, 0));
    }

    #[test]
    fn a_full_summary_keeps_arguments_paths_and_urls_but_never_payloads() {
        let run = PluginCommand::ExecCmd(vec![
            "/usr/bin/git".to_string(),
            "commit".to_string(),
            "-m".to_string(),
            "two words".to_string(),
            String::new(),
        ]);
        assert_eq!(
            summarize(&run, false).as_deref(),
            Some("/usr/bin/git commit -m \"two words\" \"\"")
        );
        let request = PluginCommand::WebRequest(
            "https://api.github.com/repos/me/private?token=abc".to_string(),
            HttpVerb::Get,
            BTreeMap::from([("Authorization".to_string(), "Bearer abc".to_string())]),
            b"secret body".to_vec(),
            BTreeMap::new(),
        );
        assert_eq!(
            summarize(&request, false).as_deref(),
            Some("GET https://api.github.com/repos/me/private?token=abc")
        );
        assert_eq!(
            summarize(
                &PluginCommand::ScanHostFolder(PathBuf::from("/home/me/src/")),
                false
            )
            .as_deref(),
            Some("/home/me/src/")
        );
        let message = PluginCommand::MessageToPlugin(MessageToPlugin {
            plugin_url: Some("file:/home/me/plugins/notes.wasm".to_string()),
            message_name: "save".to_string(),
            message_payload: Some("the whole secret document".to_string()),
            ..Default::default()
        });
        assert_eq!(
            summarize(&message, false).as_deref(),
            Some("to file:/home/me/plugins/notes.wasm · save · 25 bytes")
        );
        assert_eq!(
            summarize(&PluginCommand::Write(b"rm -rf ~\n".to_vec()), false).as_deref(),
            Some("9 bytes")
        );
        let many = PluginCommand::ExecCmd(
            std::iter::once("echo".to_string())
                .chain((0..100_000).map(|n| format!("argument-{n} with spaces")))
                .collect(),
        );
        let summary = summarize(&many, false).unwrap();
        assert_eq!(summary.chars().count(), FULL_SUMMARY_MAX_CHARS);
        assert!(summary.starts_with("echo \"argument-0 with spaces\" \"argument-1"));
        assert!(summary.ends_with('…'));
        let long_word = PluginCommand::ExecCmd(vec!["echo".to_string(), "x".repeat(10_000) + " y"]);
        let summary = summarize(&long_word, false).unwrap();
        assert!(
            summary.starts_with("echo \"xxx"),
            "quoted, for the space far past the cut: {summary}"
        );
        assert_eq!(summary.chars().count(), FULL_SUMMARY_MAX_CHARS);
        let escape = PluginCommand::ExecCmd(vec!["echo".to_string(), "\u{1b}[2J".to_string()]);
        assert_eq!(
            summarize(&escape, false).as_deref(),
            Some("echo  [2J"),
            "no terminal escapes"
        );
    }

    #[test]
    fn the_flush_timer_asks_for_one_flush_at_a_time() {
        use zellij_utils::channels::{self, SenderWithContext};
        let (to_plugin, plugin_receiver) = channels::unbounded();
        let senders = ThreadSenders {
            to_plugin: Some(SenderWithContext::new(to_plugin)),
            should_silently_fail: true,
            ..Default::default()
        };
        let flushes = || {
            plugin_receiver
                .try_iter()
                .filter(|(instruction, _)| matches!(instruction, PluginInstruction::FlushApiTrace))
                .count()
        };
        let trace = ApiTrace::default();
        trace.set_active(true);
        trace.start_flusher(senders);
        // Nobody takes the flush asked for, as a plugin thread stuck: the
        // timer asks no more.
        std::thread::sleep(FLUSH_EVERY * 6);
        assert_eq!(flushes(), 1, "one asked, the rest held back");
        // Taken, the next can be asked.
        let _ = trace.take_batch(&BTreeSet::new());
        std::thread::sleep(FLUSH_EVERY * 3);
        assert_eq!(flushes(), 1);
        trace.set_active(false);
    }

    #[test]
    fn a_flush_asked_for_before_the_trace_went_off_holds_nothing_back() {
        // Asked for, then the trace went off before anyone took it: on
        // again, flushes come.
        use zellij_utils::channels::{self, SenderWithContext};
        let (to_plugin, plugin_receiver) = channels::unbounded();
        let senders = ThreadSenders {
            to_plugin: Some(SenderWithContext::new(to_plugin)),
            should_silently_fail: true,
            ..Default::default()
        };
        let trace = ApiTrace::default();
        trace.set_active(true);
        trace.inner.flush_requested.store(true, Ordering::Relaxed);
        trace.set_active(false);
        trace.set_active(true);
        trace.start_flusher(senders);
        std::thread::sleep(FLUSH_EVERY * 4);
        let flushes = plugin_receiver
            .try_iter()
            .filter(|(instruction, _)| matches!(instruction, PluginInstruction::FlushApiTrace))
            .count();
        trace.set_active(false);
        assert!(flushes >= 1);
    }

    /// A call of `micros`, which starts after the current window does.
    fn timed_call(trace: &ApiTrace, plugin_id: PluginId, end: CallEnd, micros: u64) {
        let kind = match end {
            CallEnd::Render => CallKind::Render,
            _ => CallKind::Update,
        };
        let started = Instant::now();
        let mut call = trace.start_call_at(plugin_id, kind, started);
        call.end_at(end, started + Duration::from_micros(micros));
    }

    #[test]
    fn a_call_counts_only_for_its_time_in_the_window() {
        // Calls that began thirty seconds ago, before the trace came on,
        // end just after a batch: they count here only for their part in
        // this window.
        let trace = ApiTrace::default();
        let long_ago = Instant::now()
            .checked_sub(Duration::from_secs(30))
            .unwrap_or_else(Instant::now);
        trace.set_active(true);
        let mut update = trace.start_call_at(1, CallKind::Update, long_ago);
        let mut render = trace.start_call_at(1, CallKind::Render, long_ago);
        let _ = trace.take_batch(&BTreeSet::new());
        update.end_at(CallEnd::Event(EventType::Timer), Instant::now());
        render.end_at(CallEnd::Render, Instant::now());
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        let load = &batch.events[0];
        assert!(
            load.update_time_us <= batch.window_us && load.render_time_us <= batch.window_us,
            "{load:?} in a window of {} us",
            batch.window_us
        );
    }

    #[test]
    fn commands_are_counted_though_a_full_buffer_drops_their_records() {
        let trace = ApiTrace::default();
        let senders = ThreadSenders::default();
        let commands = CAPACITY + 100;
        for _ in 0..commands {
            trace.record(
                &senders,
                4,
                Some(CommandType::RunCommand),
                failed(true),
                Instant::now(),
            );
        }
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        assert_eq!(batch.records.len(), CAPACITY);
        assert_eq!(batch.dropped, 100);
        let load = &batch.events[0];
        assert_eq!(
            (load.plugin_id, load.commands, load.failed_commands),
            (4, commands as u32, commands as u32)
        );
    }

    #[test]
    fn a_full_buffer_drops_the_oldest_and_says_how_many() {
        let trace = ApiTrace::default();
        let senders = ThreadSenders::default();
        for _ in 0..CAPACITY + 7 {
            trace.record(
                &senders,
                1,
                Some(CommandType::Subscribe),
                ok(),
                Instant::now(),
            );
        }
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        assert_eq!(batch.dropped, 7);
        assert_eq!(batch.records.len(), CAPACITY);
        assert_eq!(batch.records[0].seq, 7, "the oldest went first");
    }

    #[test]
    fn a_long_call_counts_in_every_window_it_runs_through() {
        // Batches come every so often, as other plugins keep the trace
        // busy, while one plugin is stuck in its `update`: each shows it
        // busy, and all of them together the whole of its call.
        let trace = ApiTrace::default();
        trace.set_active(true);
        let started = Instant::now();
        let mut call = trace.start_call_at(3, CallKind::Update, started);
        let mut counted_us = 0;
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(20));
            let batch = trace
                .take_batch(&BTreeSet::new())
                .expect("a call running is something to show");
            let load = &batch.events[0];
            assert_eq!(load.plugin_id, 3);
            assert!(load.events.is_empty(), "its event counts once it ends");
            assert!(
                load.update_time_us > 10_000 && load.update_time_us <= batch.window_us,
                "{load:?} in a window of {} us",
                batch.window_us
            );
            counted_us += load.update_time_us;
        }
        std::thread::sleep(Duration::from_millis(20));
        let ended = Instant::now();
        call.end_at(CallEnd::Event(EventType::Timer), ended);
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        assert_eq!(batch.events[0].events.len(), 1, "counted at the end");
        counted_us += batch.events[0].update_time_us;
        let elapsed_us = ended.duration_since(started).as_micros() as u64;
        // Each batch rounds down to the microsecond.
        assert!(
            counted_us <= elapsed_us && counted_us + 4 >= elapsed_us,
            "{counted_us} us counted of a {elapsed_us} us call"
        );
    }

    #[test]
    fn a_call_that_fails_counts_its_time_but_no_event() {
        let trace = ApiTrace::default();
        trace.set_active(true);
        let call = trace.start_call(6, CallKind::Update);
        std::thread::sleep(Duration::from_millis(2));
        drop(call);
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        let load = &batch.events[0];
        assert!(
            load.events.is_empty() && load.update_time_us >= 2_000,
            "{load:?}"
        );
        assert!(
            trace.take_batch(&BTreeSet::new()).is_none(),
            "it ended: nothing runs"
        );
    }

    #[test]
    fn a_reader_running_no_call_shows_none() {
        // The trace's own reader is left out of it, while a call of its
        // runs too.
        let trace = ApiTrace::default();
        trace.set_active(true);
        let _call = trace.start_call(8, CallKind::Render);
        assert!(trace.take_batch(&BTreeSet::from([8])).is_none());
    }

    #[test]
    fn events_are_tallied_per_plugin_with_the_time_they_cost() {
        let trace = ApiTrace::default();
        trace.set_active(true);
        timed_call(&trace, 5, CallEnd::Event(EventType::Timer), 100);
        timed_call(&trace, 5, CallEnd::Event(EventType::Timer), 50);
        timed_call(&trace, 5, CallEnd::Event(EventType::TabUpdate), 10);
        timed_call(&trace, 5, CallEnd::Render, 400);
        timed_call(&trace, 2, CallEnd::Event(EventType::Key), 1);
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        let ids: Vec<u32> = batch.events.iter().map(|load| load.plugin_id).collect();
        assert_eq!(ids, vec![2, 5]);
        let load = &batch.events[1];
        assert_eq!(
            load.events,
            vec![
                EventCount {
                    event: "TabUpdate".to_string(),
                    count: 1
                },
                EventCount {
                    event: "Timer".to_string(),
                    count: 2
                },
            ]
        );
        assert_eq!(load.update_time_us, 160);
        assert_eq!((load.renders, load.render_time_us), (1, 400));
        assert!(
            trace.take_batch(&BTreeSet::new()).is_none(),
            "the tallies start over"
        );
    }

    #[test]
    fn a_subscriber_stays_out_of_the_trace_from_every_client() {
        let trace = ApiTrace::default();
        assert!(!trace.counts_events_of(7), "the trace is off");
        trace.set_active(true);
        assert!(trace.counts_events_of(7));
        trace.set_subscribed((7, Some(1)), true);
        trace.set_subscribed((7, Some(2)), true);
        assert!(trace.excludes(7));
        assert!(!trace.counts_events_of(7));
        assert!(!trace.excludes(6) && !trace.excludes(8), "only its own");
        trace.set_subscribed((7, Some(1)), false);
        assert!(trace.excludes(7), "still subscribed from client 2");
        trace.set_subscribed((7, Some(2)), false);
        assert!(!trace.excludes(7));
        trace.set_subscribed((9, None), true);
        assert!(
            trace.excludes(9),
            "a shared plugin's instance reads for all"
        );
        assert_eq!(trace.readers(), vec![(9, None)]);
    }

    #[test]
    fn a_subscriber_s_records_stay_out_even_from_before_it_subscribed() {
        let trace = ApiTrace::default();
        trace.set_active(true);
        let senders = ThreadSenders::default();
        for plugin_id in [3, 4, 3] {
            trace.record(
                &senders,
                plugin_id,
                Some(CommandType::Subscribe),
                ok(),
                Instant::now(),
            );
            timed_call(&trace, plugin_id, CallEnd::Event(EventType::Timer), 1);
        }
        let batch = trace.take_batch(&BTreeSet::from([3])).unwrap();
        let plugins: Vec<u32> = batch
            .records
            .iter()
            .map(|record| record.plugin_id)
            .collect();
        assert_eq!(plugins, vec![4]);
        let loads: Vec<u32> = batch.events.iter().map(|load| load.plugin_id).collect();
        assert_eq!(loads, vec![4]);
    }

    #[test]
    fn readers_that_left_are_dropped() {
        let trace = ApiTrace::default();
        trace.set_subscribed((1, Some(1)), true);
        trace.set_subscribed((2, Some(1)), true);
        trace.set_subscribed((2, Some(3)), true);
        trace.retain_readers(|reader| reader == (2, Some(3)));
        assert_eq!(trace.readers(), vec![(2, Some(3))]);
    }

    fn batch(records: usize, dropped: u64, window_us: u64) -> ApiTraceBatch {
        ApiTraceBatch {
            dropped,
            window_us,
            records: vec![ApiTraceRecord::default(); records],
            ..Default::default()
        }
    }

    #[test]
    fn a_reader_behind_misses_batches_without_holding_the_others_back() {
        let trace = ApiTrace::default();
        let (slow, other) = ((1, Some(1)), (2, None));
        trace.set_subscribed(slow, true);
        trace.set_subscribed(other, true);
        let (first, slow_delivery) = trace.batch_for(slow, &batch(10, 0, 250)).unwrap();
        assert_eq!((first.dropped, first.window_us), (0, 250));
        assert!(
            trace.batch_for(slow, &batch(4, 1, 250)).is_none(),
            "still on its previous batch"
        );
        let (_, other_delivery) = trace
            .batch_for(other, &batch(4, 1, 250))
            .expect("another reader isn't held back");
        drop(other_delivery);
        assert!(trace.batch_for(slow, &batch(4, 0, 300)).is_none());
        drop(slow_delivery);
        let (next, _) = trace.batch_for(slow, &batch(3, 0, 250)).unwrap();
        assert_eq!(next.records.len(), 3);
        assert_eq!(next.dropped, 9, "its next batch says what it missed");
        assert_eq!(
            (next.missed_us, next.window_us),
            (550, 250),
            "and how long it missed, apart from its own time: no gap"
        );
    }

    #[test]
    fn a_reader_whose_plugin_is_pending_hears_what_it_missed() {
        let trace = ApiTrace::default();
        let reader = (4, Some(2));
        trace.set_subscribed(reader, true);
        trace.miss(reader, &batch(6, 1, 250));
        let (next, _) = trace.batch_for(reader, &batch(1, 0, 250)).unwrap();
        assert_eq!(
            (next.dropped, next.missed_us, next.window_us),
            (7, 250, 250)
        );
        assert!(
            trace.batch_for((5, None), &batch(1, 0, 250)).is_none(),
            "not a reader"
        );
    }

    #[test]
    fn a_reader_that_subscribes_again_still_waits_for_the_batch_on_its_way() {
        let trace = ApiTrace::default();
        let reader = (3, Some(1));
        trace.set_subscribed(reader, true);
        let (_, old_delivery) = trace.batch_for(reader, &batch(1, 0, 250)).unwrap();
        trace.set_subscribed(reader, false);
        trace.set_subscribed(reader, true);
        assert!(
            trace.batch_for(reader, &batch(2, 0, 250)).is_none(),
            "its old batch is still on its way"
        );
        drop(old_delivery);
        let (next, _) = trace.batch_for(reader, &batch(1, 0, 250)).unwrap();
        assert_eq!(
            (next.dropped, next.missed_us, next.window_us),
            (2, 250, 250)
        );
    }

    #[test]
    fn a_guard_lets_only_its_own_batch_go() {
        let trace = ApiTrace::default();
        let reader = (3, Some(1));
        trace.set_subscribed(reader, true);
        let (_, delivery) = trace.batch_for(reader, &batch(1, 0, 250)).unwrap();
        let stale = PendingDelivery {
            inner: trace.inner.clone(),
            reader,
            id: delivery.id.wrapping_sub(1),
        };
        drop(stale);
        assert!(
            trace.batch_for(reader, &batch(1, 0, 250)).is_none(),
            "an older guard leaves the batch on its way in flight"
        );
        drop(delivery);
        assert!(trace.batch_for(reader, &batch(1, 0, 250)).is_some());
    }

    #[test]
    fn sequence_numbers_follow_the_buffer_order_across_threads() {
        let trace = ApiTrace::default();
        trace.set_active(true);
        let threads: Vec<_> = (0..8)
            .map(|plugin_id| {
                let trace = trace.clone();
                std::thread::spawn(move || {
                    let senders = ThreadSenders::default();
                    for _ in 0..500 {
                        trace.record(
                            &senders,
                            plugin_id,
                            Some(CommandType::Subscribe),
                            ok(),
                            Instant::now(),
                        );
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let batch = trace.take_batch(&BTreeSet::new()).unwrap();
        assert_eq!(batch.dropped, 0);
        let seqs: Vec<u64> = batch.records.iter().map(|record| record.seq).collect();
        let expected: Vec<u64> = (0..4000).collect();
        assert!(seqs == expected, "a gap or a swap in the sequence numbers");
    }

    #[test]
    fn the_flusher_stops_once_the_plugin_thread_is_gone() {
        let trace = ApiTrace::default();
        trace.set_active(true);
        let (sender, receiver) = zellij_utils::channels::unbounded();
        drop(receiver);
        let senders = ThreadSenders {
            to_plugin: Some(zellij_utils::channels::SenderWithContext::new(sender)),
            ..ThreadSenders::default()
        };
        trace.start_flusher(senders);
        let deadline = Instant::now() + FLUSH_EVERY * 20;
        while trace.inner.flusher_running.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(FLUSH_EVERY / 5);
        }
        assert!(
            !trace.inner.flusher_running.load(Ordering::Relaxed),
            "the flusher kept running with nobody to flush to"
        );
        assert!(
            trace.is_active(),
            "it stopped for the lost thread, not the trace"
        );
    }

    #[test]
    fn turning_the_trace_off_drops_what_is_waiting() {
        let trace = ApiTrace::default();
        assert!(trace.set_active(true));
        assert!(!trace.set_active(true), "no change");
        trace.record(
            &ThreadSenders::default(),
            1,
            Some(CommandType::Subscribe),
            ok(),
            Instant::now(),
        );
        assert!(trace.set_active(false));
        assert!(trace.take_batch(&BTreeSet::new()).is_none());
    }
}
