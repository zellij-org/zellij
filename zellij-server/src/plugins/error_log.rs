//! Each plugin's latest errors: failed, denied, forbidden and unreadable
//! commands, crashes and failed loads.
//!
//! Errors are always recorded, so ones from before anyone looked are still
//! there. They are rare, so this costs nothing on the success path: the
//! thread that hit the error sends it to the plugin thread, which owns the
//! logs.
//!
//! An error's message comes in two forms, and the plugin thread keeps one as
//! the error arrives: while `redact_diagnostics` is on, as it is by default,
//! the redacted one, built from Zellij's own words and holding nothing the
//! plugin passed in; otherwise the full one. Zellij's log always gets the
//! full one.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use zellij_utils::data::{CommandType, PermissionType};
use zellij_utils::diagnostics::{PluginErrorKind, PluginErrorRecord};
use zellij_utils::downloader::DownloaderError;
use zellij_utils::errors::DETAILS_IN_LOG;

use super::{PluginId, PluginInstruction};
use crate::thread_bus::ThreadSenders;

/// The most errors kept per plugin; older ones are dropped, though still
/// counted in the total.
pub const PLUGIN_ERROR_LOG_SIZE: usize = 64;

/// One panic reaches us twice: zellij-tile's panic hook reports the panic's
/// message, then the trap it causes fails the call that was running. A crash
/// this soon after another is the same one.
const SAME_CRASH_WINDOW_MS: u64 = 1_000;

/// The longest message kept, in characters.
const MESSAGE_MAX_CHARS: usize = 300;

/// The most of a message that is looked at: past the cap, the rest can't
/// show, so it isn't copied around.
const MESSAGE_READ_CHARS: usize = 4 * MESSAGE_MAX_CHARS;

/// A format string with fewer letters than this outside its arguments says
/// too little on its own, such as `"{}: {:?}"`.
const FORMAT_MIN_LETTERS: usize = 12;

#[derive(Debug, Default)]
struct Log {
    total: u64,
    reports: VecDeque<ErrorReport>,
}

/// Every plugin's log, by plugin id (for a shared plugin, its instance id).
/// It keeps both forms of each message, and a report picks one: so turning
/// redaction back on before sharing a report covers the errors logged while
/// it was off.
#[derive(Debug, Default)]
pub struct PluginErrorLogs {
    logs: BTreeMap<PluginId, Log>,
}

impl PluginErrorLogs {
    /// Errors that never made it into the log: counted in its total.
    pub fn count_lost(&mut self, plugin_id: PluginId, lost: u64) {
        if lost > 0 {
            self.logs.entry(plugin_id).or_default().total += lost;
        }
    }

    /// Errors go in by time: the mailboxes of a plugin's instances for
    /// different clients can reach the plugin thread out of order. The same
    /// error as the one before it only bumps that one's count and time, so a
    /// plugin retrying a denied command in a loop can't flush the log.
    pub fn record(&mut self, plugin_id: PluginId, report: ErrorReport) {
        let log = self.logs.entry(plugin_id).or_default();
        let at = log
            .reports
            .iter()
            .rposition(|earlier| earlier.record.unix_time_ms <= report.record.unix_time_ms)
            .map_or(0, |index| index + 1);
        let before = at.checked_sub(1);
        let same_crash = before
            .and_then(|index| log.reports.get(index))
            .is_some_and(|before| {
                before.record.kind == PluginErrorKind::Crashed
                    && report.record.kind == PluginErrorKind::Crashed
                    && report
                        .record
                        .unix_time_ms
                        .saturating_sub(before.record.unix_time_ms)
                        < SAME_CRASH_WINDOW_MS
            });
        if same_crash {
            // Keep the first report: it has the panic's own message.
            return;
        }
        log.total += u64::from(report.record.repeats.max(1));
        match before.and_then(|index| log.reports.get_mut(index)) {
            Some(before) if before.repeats_as(&report) => {
                before.record.repeats = before
                    .record
                    .repeats
                    .saturating_add(report.record.repeats.max(1));
                before.record.unix_time_ms = report.record.unix_time_ms;
            },
            _ => {
                log.reports.insert(at, report);
                if log.reports.len() > PLUGIN_ERROR_LOG_SIZE {
                    log.reports.pop_front();
                }
            },
        }
    }

    pub fn forget(&mut self, plugin_id: PluginId) {
        self.logs.remove(&plugin_id);
    }

    /// `(plugin id, total, records oldest first)` for every plugin with
    /// errors, by plugin id, with their messages in the form `redact` asks
    /// for. Redacted, errors in a row that differ only in what it leaves out
    /// are one record.
    pub fn logs(
        &self,
        redact: bool,
    ) -> impl Iterator<Item = (PluginId, u64, Vec<PluginErrorRecord>)> + '_ {
        self.logs.iter().map(move |(plugin_id, log)| {
            let mut records: Vec<PluginErrorRecord> = Vec::with_capacity(log.reports.len());
            for report in &log.reports {
                let record = report.clone().into_record(redact);
                match records.last_mut() {
                    Some(newest) if newest.repeats_as(&record) => {
                        newest.repeats = newest.repeats.saturating_add(record.repeats.max(1));
                        newest.unix_time_ms = record.unix_time_ms;
                    },
                    _ => records.push(record),
                }
            }
            (*plugin_id, log.total, records)
        })
    }
}

/// A message in the two forms diagnostics may show it in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Shown while `redact_diagnostics` is on: built from Zellij's own
    /// words, it holds nothing the plugin passed in.
    redacted: String,
    full: String,
}

impl Message {
    /// Both forms fit for a log row: on one line, without control
    /// characters such as terminal escapes, and cut to `MESSAGE_MAX_CHARS`.
    pub fn new(redacted: &str, full: &str) -> Self {
        Message {
            redacted: fit(redacted),
            full: fit(full),
        }
    }

    /// Zellij's own words about no argument: the same in both forms.
    pub fn fixed(text: &str) -> Self {
        Message::new(text, text)
    }

    pub fn into_shown(self, redact: bool) -> String {
        if redact {
            self.redacted
        } else {
            self.full
        }
    }
}

/// An error on its way to its plugin's log.
#[derive(Debug, Clone)]
pub struct ErrorReport {
    /// Its message stays empty until the plugin thread picks a form.
    record: PluginErrorRecord,
    message: Message,
}

impl ErrorReport {
    /// The record the log keeps: its message in the form `redact` asks for.
    pub fn into_record(self, redact: bool) -> PluginErrorRecord {
        PluginErrorRecord {
            message: self.message.into_shown(redact),
            ..self.record
        }
    }

    /// The same error again, in both forms. Errors that differ only in what
    /// the redacted form leaves out are merged when a redacted report is
    /// made.
    fn repeats_as(&self, other: &ErrorReport) -> bool {
        self.record.repeats_as(&other.record) && self.message == other.message
    }
}

/// Sends an error to the plugin thread, from whichever thread hit it.
pub fn report(
    senders: &ThreadSenders,
    plugin_id: PluginId,
    kind: PluginErrorKind,
    command: Option<CommandType>,
    permission: Option<PermissionType>,
    message: Message,
) {
    let report = report_of(kind, command, permission, message);
    let _ = senders.send_to_plugin(PluginInstruction::RecordPluginError(plugin_id, report));
}

fn report_of(
    kind: PluginErrorKind,
    command: Option<CommandType>,
    permission: Option<PermissionType>,
    message: Message,
) -> ErrorReport {
    ErrorReport {
        record: PluginErrorRecord {
            unix_time_ms: unix_time_ms(),
            kind,
            command: command.map(|command| format!("{command:?}")),
            permission: permission.map(|permission| permission.to_string()),
            message: String::new(),
            repeats: 1,
        },
        message,
    }
}

/// The errors one plugin instance's commands run into, on their way to the
/// plugin thread. A plugin retrying a failing command in a loop would queue
/// a message per try. Instead, errors gather here, the same one again only
/// counted, and one message at a time asks the plugin thread to take them
/// all: nothing is lost, and the queue holds at most one per instance.
#[derive(Debug, Clone, Default)]
pub struct ErrorReports {
    pending: Arc<Mutex<PendingErrors>>,
}

#[derive(Debug, Default)]
struct PendingErrors {
    reports: VecDeque<ErrorReport>,
    /// Errors pushed out of `reports` before the plugin thread took them,
    /// repeats included.
    lost: u64,
    /// A message asking the plugin thread to take them is on its way.
    queued: bool,
}

impl ErrorReports {
    pub fn report(
        &self,
        senders: &ThreadSenders,
        plugin_id: PluginId,
        kind: PluginErrorKind,
        command: Option<CommandType>,
        permission: Option<PermissionType>,
        message: Message,
    ) {
        if self.add(report_of(kind, command, permission, message)) {
            let _ = senders.send_to_plugin(PluginInstruction::RecordPluginErrors(
                plugin_id,
                self.clone(),
            ));
        }
    }

    /// Gathers `report`. Returns whether the plugin thread needs telling: no
    /// message is on its way yet.
    fn add(&self, report: ErrorReport) -> bool {
        let Ok(mut pending) = self.pending.lock() else {
            return false;
        };
        match pending.reports.back_mut() {
            Some(newest) if newest.repeats_as(&report) => {
                newest.record.repeats = newest.record.repeats.saturating_add(1);
                newest.record.unix_time_ms = report.record.unix_time_ms;
            },
            _ => {
                pending.reports.push_back(report);
                if pending.reports.len() > PLUGIN_ERROR_LOG_SIZE {
                    if let Some(oldest) = pending.reports.pop_front() {
                        pending.lost += u64::from(oldest.record.repeats.max(1));
                    }
                }
            },
        }
        !std::mem::replace(&mut pending.queued, true)
    }

    /// For the plugin thread: everything gathered, oldest first, and how
    /// many errors were pushed out before it got here.
    pub fn take(&self) -> (Vec<ErrorReport>, u64) {
        let Ok(mut pending) = self.pending.lock() else {
            return (vec![], 0);
        };
        pending.queued = false;
        let reports = std::mem::take(&mut pending.reports).into();
        (reports, std::mem::take(&mut pending.lost))
    }
}

/// What can fail a plugin's load. Zellij's log gets it in full; its
/// redacted reason says what it can without the error's message, which
/// names the plugin's location and the files it touched.
pub trait LoadFailure: std::fmt::Debug {
    fn redacted_reason(&self) -> String;
}

/// Zellij's own words, about no argument.
impl LoadFailure for &str {
    fn redacted_reason(&self) -> String {
        self.to_string()
    }
}

impl LoadFailure for anyhow::Error {
    fn redacted_reason(&self) -> String {
        zellij_utils::errors::redacted_reason(self)
    }
}

impl LoadFailure for &anyhow::Error {
    fn redacted_reason(&self) -> String {
        zellij_utils::errors::redacted_reason(self)
    }
}

/// A load failure in Zellij's own words, about something only the full form
/// names, such as the plugin's location.
pub struct FailureAbout {
    pub reason: &'static str,
    pub about: String,
}

/// As Zellij's log and the plugin's pane show it.
impl std::fmt::Debug for FailureAbout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.reason, self.about)
    }
}

impl LoadFailure for FailureAbout {
    fn redacted_reason(&self) -> String {
        self.reason.to_string()
    }
}

/// A failed download, by what went wrong but not where: the URL can hold
/// credentials.
impl LoadFailure for DownloaderError {
    fn redacted_reason(&self) -> String {
        let reason = match self {
            DownloaderError::Request(error) => format!("download failed: {:?}", error.kind()),
            DownloaderError::HttpError(_) => "download failed: HTTP error".to_string(),
            DownloaderError::Io(error) | DownloaderError::StdIoError(error) => {
                format!("download failed: {:?}", error.kind())
            },
            DownloaderError::NotFoundFileName(_) => "the URL names no file".to_string(),
            DownloaderError::InvalidUrlBody(_) => "the download couldn't be read".to_string(),
        };
        format!("{reason}; {DETAILS_IN_LOG}")
    }
}

/// The redacted form of a message a command handler logs: its format
/// string, each argument shown as `…`. A format string that is mostly
/// arguments says too little; then it says where the details are.
pub(crate) fn redacted_format(format: &str) -> String {
    let fixed = without_arguments(format);
    let letters = fixed.chars().filter(|c| c.is_alphabetic()).count();
    if letters < FORMAT_MIN_LETTERS {
        DETAILS_IN_LOG.to_string()
    } else {
        fixed
    }
}

/// A format string with `…` for each `{…}` argument, and `{{`, `}}` as the
/// braces they stand for.
fn without_arguments(format: &str) -> String {
    let mut out = String::with_capacity(format.len());
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            },
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            },
            '{' => {
                for skipped in chars.by_ref() {
                    if skipped == '}' {
                        break;
                    }
                }
                out.push('…');
            },
            c => out.push(c),
        }
    }
    out
}

/// A crash's message. In full, the panic's own message and where it
/// happened: what the plugin's author needs. Redacted, only where, since a
/// plugin can put anything in a panic message.
pub(crate) fn crash_message(message: &str) -> Message {
    match condensed_panic(message) {
        Some(panic) => Message::new(
            &format!("panicked at {}; {DETAILS_IN_LOG}", panic.location(true)),
            &format!("{} (at {})", panic.message, panic.location(false)),
        ),
        None => Message::new(&format!("the plugin crashed; {DETAILS_IN_LOG}"), message),
    }
}

/// A panic as zellij-tile reports it, condensed.
struct Panic {
    message: String,
    file: String,
    line: String,
    column: String,
}

impl Panic {
    /// `file:line:column`. Redacted, an absolute path, which names the
    /// directories the plugin was built in, keeps only its file name.
    fn location(&self, redact: bool) -> String {
        let file = if redact && is_absolute(&self.file) {
            last_part(&self.file)
        } else {
            &self.file
        };
        format!("{file}:{}:{}", self.line, self.column)
    }
}

/// zellij-tile reports a panic as its message followed by the pretty-printed
/// `PanicHookInfo`, which suits the crash screen in the plugin's pane. For the
/// log, keep the message and where it happened.
fn condensed_panic(message: &str) -> Option<Panic> {
    let (payload, info) = message.split_once("PanicHookInfo")?;
    let file = info.split_once("file: \"")?.1.split_once('"')?.0;
    let number_after = |label: &str| -> Option<String> {
        let rest = info.split_once(label)?.1;
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        (!digits.is_empty()).then_some(digits)
    };
    let line = number_after("line: ")?;
    let column = number_after("column: ")?;
    // Past the cap, the rest of a long message can't show.
    let payload: String = payload.chars().take(MESSAGE_READ_CHARS).collect();
    Some(Panic {
        message: one_line(&payload),
        file: file.replace("\\\\", "\\"),
        line,
        column,
    })
}

/// A Unix or Windows absolute path, or one under the home directory.
fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with(['/', '\\', '~'])
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

/// The last part of a path, on either platform's separators.
fn last_part(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

/// On one line, without control characters, and cut to `MESSAGE_MAX_CHARS`.
fn fit(text: &str) -> String {
    let read: String = text.chars().take(MESSAGE_READ_CHARS).collect();
    capped(&printable(&one_line(&read)))
}

/// Control characters, such as terminal escapes, become spaces.
pub(crate) fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn capped(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= MESSAGE_MAX_CHARS {
        return text.to_string();
    }
    let mut out: String = text.chars().take(MESSAGE_MAX_CHARS).collect();
    out.push('…');
    out
}

/// Error chains and panic messages can span lines; a log row can't.
fn one_line(message: &str) -> String {
    let parts: Vec<&str> = message
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    parts.join(" ")
}

fn unix_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(kind: PluginErrorKind, at: u64, message: Message) -> ErrorReport {
        ErrorReport {
            record: PluginErrorRecord {
                unix_time_ms: at,
                kind,
                repeats: 1,
                ..Default::default()
            },
            message,
        }
    }

    fn denied(at: u64) -> ErrorReport {
        let mut report = error(PluginErrorKind::Denied, at, Message::fixed("denied"));
        report.record.command = Some("OpenFile".to_string());
        report.record.permission = Some("OpenFiles".to_string());
        report
    }

    fn failed(message: &str) -> ErrorReport {
        error(PluginErrorKind::Failed, 0, Message::fixed(message))
    }

    #[test]
    fn the_same_error_in_a_row_is_counted_not_repeated() {
        let mut logs = PluginErrorLogs::default();
        logs.record(3, denied(10));
        logs.record(3, denied(20));
        logs.record(
            3,
            error(PluginErrorKind::Failed, 25, Message::fixed("boom")),
        );
        logs.record(3, denied(30));
        let (plugin_id, total, records) = logs.logs(true).next().unwrap();
        assert_eq!((plugin_id, total), (3, 4));
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].repeats, 2);
        assert_eq!(records[0].unix_time_ms, 20, "the time is the latest");
        assert_eq!(records[2].repeats, 1, "not merged across another error");
    }

    #[test]
    fn the_log_keeps_the_latest_errors_and_counts_them_all() {
        let mut logs = PluginErrorLogs::default();
        for n in 0..PLUGIN_ERROR_LOG_SIZE + 10 {
            logs.record(1, failed(&format!("error {n}")));
        }
        let (_, total, records) = logs.logs(true).next().unwrap();
        assert_eq!(total, PLUGIN_ERROR_LOG_SIZE as u64 + 10);
        assert_eq!(records.len(), PLUGIN_ERROR_LOG_SIZE);
        assert_eq!(records[0].message, "error 10");
        assert_eq!(
            records.last().unwrap().message,
            format!("error {}", PLUGIN_ERROR_LOG_SIZE + 9)
        );
    }

    fn crash(at: u64, message: &str) -> ErrorReport {
        error(PluginErrorKind::Crashed, at, Message::fixed(message))
    }

    #[test]
    fn a_panic_and_the_trap_it_causes_are_one_crash() {
        let mut logs = PluginErrorLogs::default();
        logs.record(8, crash(1_000, "devtools-chaos: panic mode"));
        logs.record(8, crash(1_000, "Failed to apply event: wasm unreachable"));
        logs.record(8, crash(9_000, "devtools-chaos: panic mode"));
        let (_, total, records) = logs.logs(true).next().unwrap();
        assert_eq!(total, 2, "the trap isn't counted");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].message, "devtools-chaos: panic mode");
        assert_eq!(records[0].repeats, 2, "a later crash counts again");
        assert_eq!(records[0].unix_time_ms, 9_000);
    }

    #[test]
    fn a_report_shows_the_form_asked_for_when_it_is_made() {
        let mut logs = PluginErrorLogs::default();
        let mut scan = failure("Failed to read folder …", "Failed to read folder /secret");
        scan.record.command = Some("ScanHostFolder".to_string());
        logs.record(1, scan);
        let message = |redact: bool| logs.logs(redact).next().unwrap().2[0].message.clone();
        assert_eq!(message(false), "Failed to read folder /secret");
        assert_eq!(message(true), "Failed to read folder …");
        let (_, _, records) = logs.logs(true).next().unwrap();
        assert_eq!(records[0].command.as_deref(), Some("ScanHostFolder"));
    }

    #[test]
    fn errors_differing_only_in_what_redaction_hides_are_one_row_redacted() {
        let mut logs = PluginErrorLogs::default();
        let mut first = failure("Failed to read folder …", "Failed to read folder /a");
        first.record.unix_time_ms = 10;
        logs.record(1, first);
        let mut later = failure("Failed to read folder …", "Failed to read folder /b");
        later.record.unix_time_ms = 50;
        logs.record(1, later);
        let (_, total, full) = logs.logs(false).next().unwrap();
        assert_eq!((total, full.len()), (2, 2));
        let (_, total, redacted) = logs.logs(true).next().unwrap();
        assert_eq!((total, redacted.len()), (2, 1));
        assert_eq!(redacted[0].repeats, 2);
        assert_eq!(redacted[0].unix_time_ms, 50, "the time is the latest");
    }

    #[test]
    fn errors_arriving_out_of_order_are_kept_by_time() {
        let mut logs = PluginErrorLogs::default();
        let failed_at = |at, message| error(PluginErrorKind::Failed, at, Message::fixed(message));
        logs.record(1, failed_at(1, "a"));
        logs.record(1, failed_at(5, "c"));
        logs.record(1, failed_at(3, "b"));
        logs.record(1, failed_at(2, "a"));
        let (_, total, records) = logs.logs(true).next().unwrap();
        let rows: Vec<(&str, u64, u32)> = records
            .iter()
            .map(|record| (record.message.as_str(), record.unix_time_ms, record.repeats))
            .collect();
        assert_eq!(rows, vec![("a", 2, 2), ("b", 3, 1), ("c", 5, 1)]);
        assert_eq!(total, 4);
    }

    #[test]
    fn messages_are_kept_on_one_line() {
        assert_eq!(
            one_line("failed to load\n\nCaused by:\n    0: not found\n"),
            "failed to load Caused by: 0: not found"
        );
    }

    /// As zellij-tile's panic hook formats a panic, with its \r\n line ends.
    fn panic_report(message: &str, file: &str) -> String {
        format!("{message}\r\n\r\nPanicHookInfo {{\r\n    payload: Any {{ .. }},\r\n    location: Location {{\r\n        file: \"{file}\",\r\n        line: 102,\r\n        column: 28,\r\n    }},\r\n    can_unwind: true,\r\n}}")
    }

    #[test]
    fn a_crash_shows_its_panic_and_location_in_full_and_only_where_redacted() {
        let reported = panic_report(
            "devtools-chaos: bad value 'secret'",
            r"fixtures\\chaos\\src\\main.rs",
        );
        assert_eq!(
            crash_message(&reported).into_shown(false),
            r"devtools-chaos: bad value 'secret' (at fixtures\chaos\src\main.rs:102:28)"
        );
        assert_eq!(
            crash_message(&reported).into_shown(true),
            format!(r"panicked at fixtures\chaos\src\main.rs:102:28; {DETAILS_IN_LOG}"),
            "a path relative to the crate names no directory of the build's"
        );
        let in_a_dependency = panic_report(
            "boom",
            r"C:\\Users\\me\\.cargo\\registry\\src\\serde\\de.rs",
        );
        assert_eq!(
            crash_message(&in_a_dependency).into_shown(true),
            format!("panicked at de.rs:102:28; {DETAILS_IN_LOG}")
        );
        let unix = panic_report("boom", "/home/me/src/main.rs");
        assert_eq!(
            crash_message(&unix).into_shown(true),
            format!("panicked at main.rs:102:28; {DETAILS_IN_LOG}")
        );
    }

    #[test]
    fn a_crash_that_is_not_a_panic_shows_its_words_only_in_full() {
        let message = crash_message("bad value 'secret' at /a/b/c\u{1b}[2J");
        assert_eq!(
            message.clone().into_shown(false),
            "bad value 'secret' at /a/b/c [2J"
        );
        assert_eq!(
            message.into_shown(true),
            format!("the plugin crashed; {DETAILS_IN_LOG}")
        );
    }

    #[test]
    fn a_logged_message_is_redacted_to_its_format_string() {
        assert_eq!(
            redacted_format("Can only scan files in the /host filesystem, found: {}"),
            "Can only scan files in the /host filesystem, found: …"
        );
        assert_eq!(
            redacted_format("Failed to read folder {}: {e}"),
            "Failed to read folder …: …"
        );
        assert_eq!(
            redacted_format("{{literal}} braces stay, {:?} goes"),
            "{literal} braces stay, … goes"
        );
        assert_eq!(
            redacted_format("{}: {:?}"),
            DETAILS_IN_LOG,
            "too little fixed text: only where the details are"
        );
    }

    #[test]
    fn a_load_failure_is_redacted_to_its_reason() {
        assert_eq!(
            "Failed to resolve plugin alias".redacted_reason(),
            "Failed to resolve plugin alias"
        );
        let error = anyhow::Error::from(std::io::Error::from_raw_os_error(2))
            .context("failed to load /home/me/plugins/secret.wasm");
        let reason = (&error).redacted_reason();
        assert!(reason.starts_with("NotFound (os error 2)"), "{reason}");
        assert!(!reason.contains("secret"), "{reason}");
        let unresolved = FailureAbout {
            reason: "Failed to resolve plugin",
            about: "file:/home/me/secret.wasm".to_string(),
        };
        assert_eq!(unresolved.redacted_reason(), "Failed to resolve plugin");
        assert_eq!(
            format!("{unresolved:?}"),
            "Failed to resolve plugin: file:/home/me/secret.wasm"
        );
        let download = DownloaderError::NotFoundFileName("https://me:pw@x.y/".to_string());
        assert!(!download.redacted_reason().contains("pw"));
        let refused = DownloaderError::StdIoError(std::io::ErrorKind::ConnectionRefused.into());
        assert!(
            refused
                .redacted_reason()
                .starts_with("download failed: ConnectionRefused"),
            "{}",
            refused.redacted_reason()
        );
    }

    fn failure(redacted: &str, full: &str) -> ErrorReport {
        report_of(
            PluginErrorKind::Failed,
            None,
            None,
            Message::new(redacted, full),
        )
    }

    #[test]
    fn errors_wait_for_one_message_with_their_repeats_counted() {
        let reports = ErrorReports::default();
        let denied = || failure("denied", "denied");
        assert!(reports.add(denied()), "the first asks the plugin thread");
        assert!(!reports.add(denied()), "one message at a time");
        assert!(!reports.add(failure("boom", "boom")));
        let (gathered, lost) = reports.take();
        let gathered: Vec<(String, u32)> = gathered
            .into_iter()
            .map(|report| {
                let record = report.into_record(true);
                (record.message, record.repeats)
            })
            .collect();
        assert_eq!(
            gathered,
            vec![("denied".to_string(), 2), ("boom".to_string(), 1)]
        );
        assert_eq!(lost, 0);
        assert!(reports.add(denied()), "taken: the next one asks again");
    }

    #[test]
    fn errors_pushed_out_while_waiting_are_still_counted() {
        let reports = ErrorReports::default();
        for n in 0..PLUGIN_ERROR_LOG_SIZE + 5 {
            let message = format!("error {n}");
            reports.add(failure(&message, &message));
        }
        let (gathered, lost) = reports.take();
        assert_eq!(gathered.len(), PLUGIN_ERROR_LOG_SIZE);
        assert_eq!(lost, 5);
        let mut logs = PluginErrorLogs::default();
        for report in gathered {
            logs.record(1, report);
        }
        logs.count_lost(1, lost);
        let (_, total, _) = logs.logs(true).next().unwrap();
        assert_eq!(total, PLUGIN_ERROR_LOG_SIZE as u64 + 5);
    }

    #[test]
    fn messages_lose_control_characters_and_are_capped() {
        let escapes = Message::fixed("\u{1b}]52;c;aGk=\u{7} boom\u{1b}[2J").into_shown(false);
        assert!(!escapes.chars().any(char::is_control), "{escapes:?}");
        assert!(escapes.contains("boom"), "{escapes:?}");
        let long = Message::new("short", &"x".repeat(5_000)).into_shown(false);
        assert_eq!(long.chars().count(), MESSAGE_MAX_CHARS + 1);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn an_unloaded_plugin_is_forgotten() {
        let mut logs = PluginErrorLogs::default();
        logs.record(1, failed("a"));
        logs.record(2, failed("b"));
        logs.forget(1);
        let ids: Vec<PluginId> = logs.logs(true).map(|(plugin_id, _, _)| plugin_id).collect();
        assert_eq!(ids, vec![2]);
    }
}
