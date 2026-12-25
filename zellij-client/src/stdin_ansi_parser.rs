//! Continuous, parser for host-terminal replies arriving on
//! stdin.
//!
//! This parser routes stdin bytes through a private `termwiz::InputParser`,
//! classifies OSC / CSI-report events into `HostReply` variants, and lets
//! all other bytes (keyboard input) pass through as a residue byte sequence
//! that the caller feeds to the normal keyboard parser.

use lazy_static::lazy_static;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use zellij_utils::{
    data::HostTerminalThemeMode,
    ipc::PixelDimensions,
    nested_session,
    pane_size::SizeInPixels,
    vendored::termwiz::input::{InputEvent, InputParser},
};

/// Describe the terminal implementation of synchronised output
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum SyncOutput {
    DCS,
    CSI,
}

impl SyncOutput {
    pub fn start_seq(&self) -> &'static [u8] {
        static CSI_BSU_SEQ: &'static [u8] = "\u{1b}[?2026h".as_bytes();
        static DCS_BSU_SEQ: &'static [u8] = "\u{1b}P=1s\u{1b}".as_bytes();
        match self {
            SyncOutput::DCS => DCS_BSU_SEQ,
            SyncOutput::CSI => CSI_BSU_SEQ,
        }
    }

    pub fn end_seq(&self) -> &'static [u8] {
        static CSI_ESU_SEQ: &'static [u8] = "\u{1b}[?2026l".as_bytes();
        static DCS_ESU_SEQ: &'static [u8] = "\u{1b}P=2s\u{1b}".as_bytes();
        match self {
            SyncOutput::DCS => DCS_ESU_SEQ,
            SyncOutput::CSI => CSI_ESU_SEQ,
        }
    }
}

/// A classified host-terminal reply received on stdin.
///
/// The variants track the reply types Zellij consumes for its own
/// synchronous render hot-path (pixel dims, bg/fg, palette registers,
/// sync-output support). Accumulated forwarded-query byte streams take
/// a separate path: they ride `ParseOutput::completed_forward` through
/// a dedicated input-instruction channel so they don't get co-mingled
/// with semantically-typed state updates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HostReply {
    PixelDimensions(PixelDimensions),
    BackgroundColor(String),
    ForegroundColor(String),
    ColorRegisters(Vec<(usize, String)>),
    SynchronizedOutput(Option<SyncOutput>),
    /// DSR 997 reply / unsolicited notification reporting the host
    /// terminal's color-palette theme mode (CSI 2031).
    HostTerminalThemeChanged(HostTerminalThemeMode),
    KittyGraphicsSupport(bool),
    KittyZlibSupport(bool),
    SixelSupport(bool),
    GraphemeClusterMode(u8),
    ProgramStatusSupport,
    TerminalName(String),
}

/// Retained alias for the pre-refactor type name used by other modules in
/// the client. New code should prefer `HostReply`; the alias keeps the
/// existing `InputInstruction::AnsiStdinInstructions(Vec<...>)` plumbing
/// stable during the migration.
pub type AnsiStdinInstruction = HostReply;

impl HostReply {
    /// Classify an OSC payload (the bytes between the `ESC ]` prefix and
    /// the ST/BEL terminator) into a known `HostReply`, if possible.
    pub fn from_osc_payload(payload: &[u8]) -> Option<HostReply> {
        lazy_static! {
            // OSC 10 (foreground) / OSC 11 (background) answer form:
            //   OSC 10 ; <color> ST        e.g. "10;rgb:ffff/ffff/ffff"
            //   OSC 11 ; <color> ST
            static ref FG_RE: Regex = Regex::new(r"^10;(.*)$").unwrap();
            static ref BG_RE: Regex = Regex::new(r"^11;(.*)$").unwrap();
            // OSC 4 ; N ; <color> — palette-register answer.
            static ref COLOR_REGISTER_RE: Regex = Regex::new(r"^4;(\d+);(.*)$").unwrap();
        }
        let s = std::str::from_utf8(payload).ok()?;
        if s == "7501;?" || s.starts_with("7501;?:") {
            return Some(HostReply::ProgramStatusSupport);
        }
        if let Some(caps) = BG_RE.captures(s) {
            return Some(HostReply::BackgroundColor(caps[1].to_string()));
        }
        if let Some(caps) = FG_RE.captures(s) {
            return Some(HostReply::ForegroundColor(caps[1].to_string()));
        }
        if let Some(caps) = COLOR_REGISTER_RE.captures(s) {
            let index: usize = caps[1].parse().ok()?;
            let color = caps[2].to_string();
            return Some(HostReply::ColorRegisters(vec![(index, color)]));
        }
        None
    }

    /// Classify a CSI-based report (the full raw sequence including the
    /// leading `ESC [`) into a `HostReply`, if possible.
    ///
    /// Recognised final bytes: `t` (pixel-dims reply, `CSI 4/6 ; H ; W t`),
    /// `y` (DECRPM reply to `CSI ?2026$p` — sync-output support
    /// advertisement).
    pub fn from_csi_report(raw: &[u8]) -> Option<HostReply> {
        let s = std::str::from_utf8(raw).ok()?;
        lazy_static! {
            // <ESC>[4;H;Wt or <ESC>[6;H;Wt
            static ref PIX_RE: Regex = Regex::new(r"^\u{1b}\[(\d+);(\d+);(\d+)t$").unwrap();
            // <ESC>[?2026;Ny — DECRPM reply for sync-output (VT mode 2026)
            static ref SYNC_RE: Regex = Regex::new(r"^\u{1b}\[\?2026;([0-4])\$y$").unwrap();
            // <ESC>[?997;1n (dark) / <ESC>[?997;2n (light) — DSR 997 reply
            // to CSI ?996n, or unsolicited host-theme notification when
            // CSI ?2031h is enabled.
            static ref THEME_RE: Regex = Regex::new(r"^\u{1b}\[\?997;([12])n$").unwrap();
            static ref GRAPHEME_CLUSTER_RE: Regex = Regex::new(r"^\u{1b}\[\?2027;([0-4])\$y$").unwrap();
        }
        if let Some(caps) = GRAPHEME_CLUSTER_RE.captures(s) {
            let value: u8 = caps[1].parse().ok()?;
            return Some(HostReply::GraphemeClusterMode(value));
        }
        if let Some(caps) = PIX_RE.captures(s) {
            let which: usize = caps[1].parse().ok()?;
            let first: usize = caps[2].parse().ok()?;
            let second: usize = caps[3].parse().ok()?;
            return match which {
                4 => Some(HostReply::PixelDimensions(PixelDimensions {
                    character_cell_size: None,
                    text_area_size: Some(SizeInPixels {
                        height: first,
                        width: second,
                    }),
                })),
                6 => Some(HostReply::PixelDimensions(PixelDimensions {
                    character_cell_size: Some(SizeInPixels {
                        height: first,
                        width: second,
                    }),
                    text_area_size: None,
                })),
                _ => None,
            };
        }
        if let Some(caps) = SYNC_RE.captures(s) {
            let code: usize = caps[1].parse().ok()?;
            return match code {
                1 | 2 | 3 => Some(HostReply::SynchronizedOutput(Some(SyncOutput::CSI))),
                _ => Some(HostReply::SynchronizedOutput(None)),
            };
        }
        if let Some(caps) = THEME_RE.captures(s) {
            let mode = match &caps[1] {
                "1" => HostTerminalThemeMode::Dark,
                "2" => HostTerminalThemeMode::Light,
                _ => return None,
            };
            return Some(HostReply::HostTerminalThemeChanged(mode));
        }
        None
    }

    /// Classify a Primary Device Attributes reply (`CSI ? Ps ; Ps ... c`)
    /// into a Sixel-capability advertisement. Attribute `4` in the reply
    /// means the host terminal supports Sixel graphics.
    ///
    /// Replies that are not a primary-DA form (eg. secondary-DA `CSI > ... c`)
    /// yield `None` so they do not clobber the host capability state.
    pub fn sixel_support_from_primary_da(raw: &[u8]) -> Option<HostReply> {
        lazy_static! {
            static ref PRIMARY_DA_RE: Regex = Regex::new(r"^\u{1b}\[\?([0-9;]*)c$").unwrap();
        }
        let s = std::str::from_utf8(raw).ok()?;
        let caps = PRIMARY_DA_RE.captures(s)?;
        let supports_sixel = caps[1].split(';').any(|attribute| attribute == "4");
        Some(HostReply::SixelSupport(supports_sixel))
    }
}

/// The reply shape expected for a query forwarded on behalf of a pane.
///
/// The client also sends its own startup queries to the host terminal. Their
/// replies can still be arriving when a pane query opens a forwarding window,
/// so the window must only collect replies matching the pane's query. Without
/// this discriminator, unrelated startup reports (eg. DECRPM 2026) can leak
/// into the pane's pty.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ForwardReplyMatcher {
    TextAreaPixelSize,
    CharacterCellPixelSize,
    DefaultForeground,
    DefaultBackground,
    PaletteRegister(usize),
    GraphemeClusterMode,
}

impl ForwardReplyMatcher {
    fn from_query_bytes(query_bytes: &[u8]) -> Option<Self> {
        match query_bytes {
            b"\x1b[14t" => return Some(Self::TextAreaPixelSize),
            b"\x1b[16t" => return Some(Self::CharacterCellPixelSize),
            b"\x1b[?2027$p" => return Some(Self::GraphemeClusterMode),
            _ => {},
        }

        let osc_payload = query_bytes.strip_prefix(b"\x1b]").and_then(|payload| {
            payload
                .strip_suffix(b"\x1b\\")
                .or_else(|| payload.strip_suffix(b"\x07"))
        })?;
        match osc_payload {
            b"10;?" => Some(Self::DefaultForeground),
            b"11;?" => Some(Self::DefaultBackground),
            _ => {
                let index = osc_payload.strip_prefix(b"4;")?.strip_suffix(b";?")?;
                if index.is_empty() || !index.iter().all(u8::is_ascii_digit) {
                    return None;
                }
                let index = std::str::from_utf8(index).ok()?.parse::<u8>().ok()?;
                Some(Self::PaletteRegister(index as usize))
            },
        }
    }

    fn matches(&self, reply: &HostReply) -> bool {
        match (self, reply) {
            (
                Self::TextAreaPixelSize,
                HostReply::PixelDimensions(PixelDimensions {
                    text_area_size: Some(_),
                    ..
                }),
            ) => true,
            (
                Self::CharacterCellPixelSize,
                HostReply::PixelDimensions(PixelDimensions {
                    character_cell_size: Some(_),
                    ..
                }),
            ) => true,
            (Self::DefaultForeground, HostReply::ForegroundColor(_)) => true,
            (Self::DefaultBackground, HostReply::BackgroundColor(_)) => true,
            (Self::GraphemeClusterMode, HostReply::GraphemeClusterMode(_)) => true,
            (Self::PaletteRegister(expected_index), HostReply::ColorRegisters(registers)) => {
                registers
                    .iter()
                    .any(|(actual_index, _)| actual_index == expected_index)
            },
            _ => false,
        }
    }
}

/// The "slot" tracking state for a single forwarded query currently in
/// flight to the host terminal. The parser retains the latest matching reply
/// in `reply_bytes` until it sees a Primary-DA (`c`) reply, which acts as the
/// serializing barrier. Keeping only the latest match avoids forwarding both a
/// delayed startup reply and the reply to the pane's own identical query.
/// The timer that enforces the 500 ms deadline lives on the forward-timeout
/// runtime and owns its own wall-clock — the parser itself is
/// deadline-agnostic.
#[derive(Debug, Clone)]
pub struct ForwardSlot {
    pub token: u32,
    pub reply_bytes: Vec<u8>,
    abandoned: bool,
    expected_reply: Option<ForwardReplyMatcher>,
}

#[derive(Debug, Clone)]
enum BatchOwner {
    Zellij,
    Pane(ForwardSlot),
    ExitSentinel(std::sync::mpsc::Sender<()>),
}

#[derive(Debug, Clone)]
struct QueryBatch {
    owner: BatchOwner,
    sent_at: Instant,
}

pub const PRIMARY_DA_QUERY: &[u8] = b"\x1b[c";
pub const TERMINAL_NAME_QUERY: &str = "\u{1b}[>q";
const TERMINAL_NAME_REPLY_HEADER: &[u8] = b"\x1bP>|";
const TERMINAL_NAME_REPLY_MAX_BYTES: usize = 256;

#[derive(Debug, Default)]
pub struct TerminalNameExtractor {
    partial: Vec<u8>,
}

impl TerminalNameExtractor {
    pub fn new() -> Self {
        TerminalNameExtractor::default()
    }

    pub fn extract(&mut self, bytes: &[u8]) -> (Vec<u8>, Option<String>) {
        let mut working = std::mem::take(&mut self.partial);
        working.extend_from_slice(bytes);
        let mut out = Vec::with_capacity(working.len());
        let mut name = None;
        let mut i = 0;
        while i < working.len() {
            let rest = &working[i..];
            if rest[0] != 0x1b {
                out.push(rest[0]);
                i += 1;
                continue;
            }
            match terminal_name_reply_status(rest) {
                SeqStatus::Complete(len) => {
                    let body = &rest[TERMINAL_NAME_REPLY_HEADER.len()..len - 2];
                    name = Some(String::from_utf8_lossy(body).into_owned());
                    i += len;
                },
                SeqStatus::NeedMore => {
                    self.partial = rest.to_vec();
                    return (out, name);
                },
                SeqStatus::Malformed => {
                    out.push(rest[0]);
                    i += 1;
                },
            }
        }
        (out, name)
    }

    pub fn partial_bytes(&self) -> &[u8] {
        &self.partial
    }

    pub fn take_partial(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.partial)
    }
}

fn terminal_name_reply_status(buf: &[u8]) -> SeqStatus {
    let header_len = TERMINAL_NAME_REPLY_HEADER.len();
    if buf.len() < header_len {
        return if TERMINAL_NAME_REPLY_HEADER.starts_with(buf) && buf.len() > 2 {
            SeqStatus::NeedMore
        } else {
            SeqStatus::Malformed
        };
    }
    if &buf[..header_len] != TERMINAL_NAME_REPLY_HEADER {
        return SeqStatus::Malformed;
    }
    let mut i = header_len;
    while i < buf.len() && i < TERMINAL_NAME_REPLY_MAX_BYTES {
        match buf[i] {
            0x1b => {
                return match buf.get(i + 1) {
                    Some(&b'\\') => SeqStatus::Complete(i + 2),
                    Some(_) => SeqStatus::Malformed,
                    None => SeqStatus::NeedMore,
                }
            },
            _ => i += 1,
        }
    }
    if i >= TERMINAL_NAME_REPLY_MAX_BYTES {
        SeqStatus::Malformed
    } else {
        SeqStatus::NeedMore
    }
}

const UNANSWERED_BATCH_EXPIRY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct ClipboardForwardSlot {
    pub token: u32,
}

pub const CLIENT_CLIPBOARD_FORWARD_TIMEOUT_MS: u64 = 30_000;

/// Return value of `feed()`.
#[derive(Debug, Clone, Default)]
pub struct ParseOutput {
    /// Classified host replies (zero or more).
    pub replies: Vec<HostReply>,
    /// A completed forwarded reply (Primary-DA barrier seen), ready to be
    /// sent to the server. At most one per feed call; more than one in a
    /// single feed would indicate the host emitted two barriers, in which
    /// case only the first is honored.
    pub completed_forward: Option<(u32, Vec<u8>)>,
    pub completed_clipboard_forward: Option<(u32, Vec<u8>)>,
    /// OSC 99 notification-response payloads (one per OSC 99 found in
    /// the chunk). Routed by the caller as
    /// `InputInstruction::DesktopNotificationResponse`. Lives here, not
    /// in the keyboard-parser path, because the residue scrubber
    /// strips all OSC bytes before the keyboard parser sees them.
    pub desktop_notifications: Vec<Vec<u8>>,
    /// Residue bytes that were not classified as host replies. These are
    /// the bytes the caller should feed to the keyboard parser.
    pub residue: Vec<u8>,
    pub nested_frames: Vec<Vec<u8>>,
    /// `true` when the parser still holds buffered partial OSC/CSI
    /// bytes that need an idle-flush to release. The caller uses this
    /// to schedule a finalize tick even when the current chunk
    /// produced no residue (so a lone trailing ESC isn't stranded
    /// indefinitely). See `StdinAnsiParser::finalize`.
    pub has_partial_state: bool,
}

fn is_user_input(event: &InputEvent) -> bool {
    match event {
        InputEvent::Key(_) | InputEvent::Paste(_) => true,
        InputEvent::Mouse(mouse_event) => !mouse_event.mouse_buttons.is_empty(),
        InputEvent::PixelMouse(mouse_event) => !mouse_event.mouse_buttons.is_empty(),
        _ => false,
    }
}

/// Cap on the size of an in-flight partial OSC/CSI buffer. Sized to
/// pass legitimate OSC 52 clipboard payloads, which carry the entire
/// clipboard base64-encoded and have no protocol-level limit (images,
/// multi-MB text dumps, etc.). Beyond this we assume a runaway or
/// malformed sequence and flush the buffered bytes back to residue —
/// same observable behaviour as today for unterminated OSC, just
/// bounded.
#[cfg(not(test))]
const PARTIAL_BUFFER_CAP_BYTES: usize = 100 * 1024 * 1024;
#[cfg(test)]
const PARTIAL_BUFFER_CAP_BYTES: usize = 1024 * 1024;

const PASTE_START_MARKER: &[u8] = b"\x1b[200~";
const PASTE_END_MARKER: &[u8] = b"\x1b[201~";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingPartial {
    None,
    LoneEsc,
    BareIntroducer,
    ReplyInProgress,
}

impl PendingPartial {
    pub fn uses_reply_flush_guard(&self) -> bool {
        matches!(self, PendingPartial::ReplyInProgress)
    }
}

#[derive(Debug, Clone, Copy)]
enum MarkerMatch {
    Complete,
    Prefix,
    No,
}

fn marker_match(buf: &[u8], marker: &[u8]) -> MarkerMatch {
    if buf.len() >= marker.len() {
        if &buf[..marker.len()] == marker {
            MarkerMatch::Complete
        } else {
            MarkerMatch::No
        }
    } else if marker.starts_with(buf) {
        MarkerMatch::Prefix
    } else {
        MarkerMatch::No
    }
}

/// Outcome of a single OSC/CSI walk over a byte buffer. Distinguishing
/// "needs more bytes" from "malformed" is what lets the residue
/// scrubber buffer partial sequences across `feed()` calls instead of
/// leaking their bytes into keyboard residue.
#[derive(Debug, Clone, Copy)]
enum SeqStatus {
    /// Sequence is complete; consume `len` bytes from the head of buf.
    Complete(usize),
    /// Sequence is a valid prefix; caller should buffer these bytes
    /// and prepend them to the next chunk.
    NeedMore,
    /// Sequence is malformed (bare ESC mid-payload, non-whitelisted
    /// final byte, length cap hit). Caller should fall through to
    /// emitting the leading byte as residue.
    Malformed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartupKittyProbe {
    NotSent,
    AwaitingReply,
    Resolved,
}

/// Continuous host-reply parser. Lives for the whole client session.
pub struct StdinAnsiParser {
    inner: InputParser,
    batches: VecDeque<QueryBatch>,
    active_clipboard_forward: Option<ClipboardForwardSlot>,
    /// Bytes of an OSC sequence whose terminator hasn't arrived yet.
    /// Carried across feed() calls so the next chunk can complete it.
    partial_osc: Vec<u8>,
    /// Same for CSI device-control reports.
    partial_csi: Vec<u8>,
    partial_paste: Vec<u8>,
    nested_frame_extractor: nested_session::NestedFrameExtractor,
    terminal_name_extractor: TerminalNameExtractor,
    in_bracketed_paste: bool,
    startup_kitty_probe: StartupKittyProbe,
    startup_kitty_zlib_probe: StartupKittyProbe,
    startup_grapheme_cluster_probe: StartupKittyProbe,
    partial_apc: Vec<u8>,
    primary_da_answered: bool,
    exit_draining: bool,
}

impl std::fmt::Debug for StdinAnsiParser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StdinAnsiParser")
            .field("batches", &self.batches)
            .field("partial_osc_len", &self.partial_osc.len())
            .field("partial_csi_len", &self.partial_csi.len())
            .finish()
    }
}

impl StdinAnsiParser {
    pub fn new() -> Self {
        StdinAnsiParser {
            inner: InputParser::new(),
            batches: VecDeque::new(),
            active_clipboard_forward: None,
            partial_osc: Vec::new(),
            partial_csi: Vec::new(),
            partial_paste: Vec::new(),
            nested_frame_extractor: nested_session::NestedFrameExtractor::new(),
            terminal_name_extractor: TerminalNameExtractor::new(),
            in_bracketed_paste: false,
            startup_kitty_probe: StartupKittyProbe::NotSent,
            startup_kitty_zlib_probe: StartupKittyProbe::NotSent,
            startup_grapheme_cluster_probe: StartupKittyProbe::NotSent,
            partial_apc: Vec::new(),
            primary_da_answered: false,
            exit_draining: false,
        }
    }

    pub fn expect_grapheme_cluster_mode_reply(&mut self) {
        self.startup_grapheme_cluster_probe = StartupKittyProbe::AwaitingReply;
    }

    pub fn expect_kitty_probe_reply(&mut self) {
        self.startup_kitty_probe = StartupKittyProbe::AwaitingReply;
    }

    pub fn expect_kitty_zlib_probe_reply(&mut self) {
        self.startup_kitty_zlib_probe = StartupKittyProbe::AwaitingReply;
    }

    /// Open a forwarding window for `token`. Subsequent reply events that
    /// match `query_bytes` and arrive before the Primary-DA barrier will be
    /// retained in the slot's `reply_bytes`, in addition to all recognised
    /// replies being dispatched as normal classified `HostReply` events.
    ///
    /// The server serializes forwarded queries globally (`forward_in_flight`
    /// on `Screen`), but its own backstop timeout can release that slot and
    /// dispatch the next query before this client's per-slot timer has run,
    /// so callers hand a still-open slot over with `take_active_forward`
    /// first. The guards below catch a caller that skipped that handover:
    /// debug builds panic so bugs surface during testing, release builds
    /// log and abandon the previous slot, retaining its batch until the
    /// barrier arrives so late replies cannot reach the next pane query.
    pub fn open_forward(&mut self, token: u32, query_bytes: &[u8]) {
        let existing = self.live_forward().map(|slot| slot.token);
        debug_assert!(
            existing.is_none(),
            "open_forward({}) called while slot for token {:?} is still active",
            token,
            existing,
        );
        if let Some(existing_token) = existing {
            log::warn!(
                "open_forward({}) re-entered with existing slot token={}; abandoning it",
                token,
                existing_token,
            );
            let _ = self.take_active_forward();
        }
        let expected_reply = ForwardReplyMatcher::from_query_bytes(query_bytes);
        if expected_reply.is_none() {
            log::warn!(
                "open_forward({}) received an unrecognised host query; its replies will not be \
                 forwarded: {:?}",
                token,
                query_bytes,
            );
        }
        self.batches.push_back(QueryBatch {
            owner: BatchOwner::Pane(ForwardSlot {
                token,
                reply_bytes: Vec::new(),
                abandoned: false,
                expected_reply,
            }),
            sent_at: Instant::now(),
        });
    }

    pub fn open_own_query_batch(&mut self) {
        self.batches.push_back(QueryBatch {
            owner: BatchOwner::Zellij,
            sent_at: Instant::now(),
        });
    }

    pub fn begin_exit_drain(
        &mut self,
        expect_sentinel_reply: bool,
    ) -> Option<std::sync::mpsc::Receiver<()>> {
        self.exit_draining = true;
        if !expect_sentinel_reply {
            return None;
        }
        let (answered, sentinel_reply) = std::sync::mpsc::channel();
        self.batches.push_back(QueryBatch {
            owner: BatchOwner::ExitSentinel(answered),
            sent_at: Instant::now(),
        });
        Some(sentinel_reply)
    }

    pub fn is_exit_draining(&self) -> bool {
        self.exit_draining
    }

    pub fn host_answers_queries(&self) -> bool {
        self.primary_da_answered || self.awaiting_replies()
    }

    pub fn awaiting_replies(&self) -> bool {
        self.batches
            .iter()
            .any(|batch| batch.sent_at.elapsed() < UNANSWERED_BATCH_EXPIRY)
    }

    fn expire_unanswered_batches(&mut self) {
        self.batches
            .retain(|batch| batch.sent_at.elapsed() < UNANSWERED_BATCH_EXPIRY);
    }

    fn live_forward(&self) -> Option<&ForwardSlot> {
        self.batches.iter().find_map(|batch| match &batch.owner {
            BatchOwner::Pane(slot) if !slot.abandoned => Some(slot),
            _ => None,
        })
    }

    fn live_forward_mut(&mut self) -> Option<&mut ForwardSlot> {
        self.batches
            .iter_mut()
            .find_map(|batch| match &mut batch.owner {
                BatchOwner::Pane(slot) if !slot.abandoned => Some(slot),
                _ => None,
            })
    }

    fn collecting_forward_mut(&mut self) -> Option<&mut ForwardSlot> {
        match self.batches.front_mut().map(|batch| &mut batch.owner) {
            Some(BatchOwner::Pane(slot)) if !slot.abandoned => Some(slot),
            _ => None,
        }
    }

    fn abandon(slot: &mut ForwardSlot) -> (u32, Vec<u8>) {
        slot.abandoned = true;
        (slot.token, std::mem::take(&mut slot.reply_bytes))
    }

    /// Close an active forwarding window without a barrier (timeout path).
    /// Returns the accumulated reply bytes and the token, if any.
    pub fn close_forward_on_timeout(&mut self, token: u32) -> Option<(u32, Vec<u8>)> {
        match self.live_forward_mut() {
            Some(slot) if slot.token == token => Some(Self::abandon(slot)),
            _ => None,
        }
    }

    /// Close whatever forwarding window is currently open, whichever token
    /// it belongs to, and return its token together with the bytes it
    /// accumulated. Used to hand a slot the server has already given up on
    /// over to the forward that replaced it, instead of clobbering it.
    pub fn take_active_forward(&mut self) -> Option<(u32, Vec<u8>)> {
        self.live_forward_mut().map(Self::abandon)
    }

    pub fn open_clipboard_forward(&mut self, token: u32) {
        debug_assert!(
            self.active_clipboard_forward.is_none(),
            "open_clipboard_forward({}) called while slot for token {:?} is still active",
            token,
            self.active_clipboard_forward.as_ref().map(|s| s.token),
        );
        self.active_clipboard_forward = Some(ClipboardForwardSlot { token });
    }

    pub fn close_clipboard_forward_on_timeout(&mut self, token: u32) -> Option<(u32, Vec<u8>)> {
        match &self.active_clipboard_forward {
            Some(slot) if slot.token == token => {
                let slot = self.active_clipboard_forward.take().unwrap();
                Some((slot.token, Vec::new()))
            },
            _ => None,
        }
    }

    pub fn take_active_clipboard_forward(&mut self) -> Option<(u32, Vec<u8>)> {
        self.active_clipboard_forward
            .take()
            .map(|slot| (slot.token, Vec::new()))
    }

    #[cfg(test)]
    pub fn active_clipboard_forward_token(&self) -> Option<u32> {
        self.active_clipboard_forward.as_ref().map(|s| s.token)
    }

    /// Currently-open slot's token, if any. Test-only inspector;
    /// production code drives slot lifecycle through `open_forward`,
    /// `close_forward_on_timeout`, and `feed()` directly.
    #[cfg(test)]
    pub fn active_forward_token(&self) -> Option<u32> {
        self.live_forward().map(|s| s.token)
    }

    /// Consume a chunk of raw stdin bytes. Returns classified host replies
    /// (to be dispatched to the server's cached-state consumers), at most
    /// one completed forwarded reply (barrier closed the window), and the
    /// residue bytes that were not part of any classified sequence — these
    /// are the bytes the caller should feed to the keyboard parser.
    pub fn feed(&mut self, bytes: &[u8]) -> ParseOutput {
        let mut out = ParseOutput::default();
        self.expire_unanswered_batches();
        let (bytes, nested_frames) = self.nested_frame_extractor.extract(bytes);
        let bytes = &bytes[..];
        out.nested_frames = nested_frames;
        let (bytes, terminal_name) = self.terminal_name_extractor.extract(bytes);
        if let Some(terminal_name) = terminal_name {
            out.replies.push(HostReply::TerminalName(terminal_name));
        }
        let sanitized = self.extract_kitty_probe_reply(&bytes, &mut out.replies);
        // Collect events first (borrow-splits the InputParser across the
        // callback and the post-processing mutations).
        let mut events = Vec::new();
        let mut residue = Vec::new();
        self.inner.parse(
            &sanitized,
            |event| {
                events.push(event);
            },
            true, // maybe_more — typical stream usage
        );
        for event in events {
            match event {
                InputEvent::OperatingSystemCommand(payload) => {
                    // OSC 99 (desktop-notification response) is routed
                    // here rather than from the keyboard parser because
                    // the residue scrubber removes all OSC bytes before
                    // the keyboard parser runs. Other OSCs are
                    // classified into `HostReply` for cached-state
                    // refinement.
                    if payload.starts_with(b"99;") {
                        out.desktop_notifications
                            .push(payload.get(3..).unwrap_or_default().to_vec());
                        continue;
                    } else if let Some(reply) = HostReply::from_osc_payload(&payload) {
                        if let Some(slot) = self.collecting_forward_mut() {
                            if slot
                                .expected_reply
                                .as_ref()
                                .is_some_and(|expected| expected.matches(&reply))
                            {
                                // Re-serialize so the pane's pty sees a legal OSC
                                // Terminators vary by host; ST (ESC \) is always safe
                                // Replace an earlier match: if a delayed reply to the
                                // client's identical startup query arrived first, the
                                // pane should receive the fresher reply generated by its
                                // own query
                                slot.reply_bytes.clear();
                                slot.reply_bytes.extend_from_slice(b"\x1b]");
                                slot.reply_bytes.extend_from_slice(&payload);
                                slot.reply_bytes.extend_from_slice(b"\x1b\\");
                            }
                        }
                        out.replies.push(reply);
                    }
                    if payload.starts_with(b"52;") {
                        if let Some(slot) = self.active_clipboard_forward.take() {
                            let mut bytes = b"\x1b]".to_vec();
                            bytes.extend_from_slice(&payload);
                            bytes.extend_from_slice(b"\x1b\\");
                            out.completed_clipboard_forward = Some((slot.token, bytes));
                            continue;
                        }
                    }
                },
                InputEvent::DeviceControlReply {
                    params,
                    final_byte,
                    raw,
                    ..
                } => {
                    match final_byte {
                        b'c' => {
                            if self.startup_kitty_probe == StartupKittyProbe::AwaitingReply {
                                self.startup_kitty_probe = StartupKittyProbe::Resolved;
                                out.replies.push(HostReply::KittyGraphicsSupport(false));
                            }
                            if self.startup_kitty_zlib_probe == StartupKittyProbe::AwaitingReply {
                                self.startup_kitty_zlib_probe = StartupKittyProbe::Resolved;
                                out.replies.push(HostReply::KittyZlibSupport(false));
                            }
                            if let Some(reply) = HostReply::sixel_support_from_primary_da(&raw) {
                                out.replies.push(reply);
                            }
                            let closes_own_batch = !matches!(
                                self.batches.front().map(|batch| &batch.owner),
                                Some(BatchOwner::Pane(_))
                            );
                            if closes_own_batch
                                && self.startup_grapheme_cluster_probe
                                    == StartupKittyProbe::AwaitingReply
                            {
                                self.startup_grapheme_cluster_probe = StartupKittyProbe::Resolved;
                                out.replies.push(HostReply::GraphemeClusterMode(0));
                            }
                            // Primary-DA — the barrier. Close the slot and
                            // emit the completed forwarded reply if active.
                            self.primary_da_answered = true;
                            match self.batches.pop_front().map(|batch| batch.owner) {
                                Some(BatchOwner::Pane(slot)) => {
                                    if !slot.abandoned {
                                        out.completed_forward =
                                            Some((slot.token, slot.reply_bytes));
                                    }
                                },
                                Some(BatchOwner::ExitSentinel(answered)) => {
                                    let _ = answered.send(());
                                },
                                _ => {},
                            }
                            // Primary-DA is NOT double-dispatched — it has
                            // no cached-state counterpart.
                        },
                        _ => {
                            let reply = HostReply::from_csi_report(&raw);
                            if let Some(HostReply::GraphemeClusterMode(value)) = reply {
                                if let Some(slot) = self.collecting_forward_mut() {
                                    if slot.expected_reply.as_ref().is_some_and(|expected| {
                                        expected.matches(&HostReply::GraphemeClusterMode(value))
                                    }) {
                                        slot.reply_bytes.clear();
                                        slot.reply_bytes.extend_from_slice(&raw);
                                    }
                                } else if self.startup_grapheme_cluster_probe
                                    == StartupKittyProbe::AwaitingReply
                                {
                                    self.startup_grapheme_cluster_probe =
                                        StartupKittyProbe::Resolved;
                                    out.replies.push(HostReply::GraphemeClusterMode(value));
                                }
                                continue;
                            }
                            if let Some(reply) = reply {
                                if let Some(slot) = self.collecting_forward_mut() {
                                    if slot
                                        .expected_reply
                                        .as_ref()
                                        .is_some_and(|expected| expected.matches(&reply))
                                    {
                                        // Each whitelisted query has exactly one reply
                                        // Retain the latest matching one and exclude all
                                        // unrelated startup/unsolicited reports
                                        slot.reply_bytes.clear();
                                        slot.reply_bytes.extend_from_slice(&raw);
                                    }
                                }
                                out.replies.push(reply);
                            }
                            // Suppress unused-variable warning for params.
                            let _ = params;
                        },
                    }
                },
                // Everything else is keyboard / mouse / paste / wake input;
                // we need those bytes to reach the keyboard parser. We can
                // not reconstruct the exact bytes from a parsed event here,
                // so we rely on the caller's own second pass through the
                // keyboard parser: the residue is the concatenation of all
                // input bytes that are NOT part of a classified reply. To
                // produce that residue deterministically, we re-scan the
                // buffer a second time below.
                other => {
                    if self.active_clipboard_forward.is_some()
                        && is_user_input(&other)
                        && out.completed_clipboard_forward.is_none()
                    {
                        if let Some(slot) = self.active_clipboard_forward.take() {
                            out.completed_clipboard_forward = Some((slot.token, Vec::new()));
                        }
                    }
                },
            }
        }
        // Produce the residue: replay the input through a scratch parser
        // that strips out OSC payloads and whitelisted CSI reports. All
        // other bytes pass through unchanged. The walk is stateful so
        // an OSC/CSI sequence split across `feed()` calls is buffered
        // rather than leaking into residue.
        residue.extend(self.strip_replies(&sanitized));
        out.residue = residue;
        out.has_partial_state = !self.partial_osc.is_empty()
            || !self.partial_csi.is_empty()
            || !self.partial_paste.is_empty()
            || !self.nested_frame_extractor.partial_bytes().is_empty()
            || !self.terminal_name_extractor.partial_bytes().is_empty()
            || !self.partial_apc.is_empty();
        out
    }

    pub fn pending_partial(&self) -> PendingPartial {
        match self.classify_partial() {
            PendingPartial::LoneEsc | PendingPartial::BareIntroducer if self.awaiting_replies() => {
                PendingPartial::ReplyInProgress
            },
            partial => partial,
        }
    }

    fn classify_partial(&self) -> PendingPartial {
        if !self.terminal_name_extractor.partial_bytes().is_empty() {
            if self.terminal_name_extractor.partial_bytes().len()
                <= TERMINAL_NAME_REPLY_HEADER.len()
                && self.partial_paste.is_empty()
                && self.partial_apc.is_empty()
            {
                PendingPartial::BareIntroducer
            } else {
                PendingPartial::ReplyInProgress
            }
        } else if !self.partial_paste.is_empty() || !self.partial_apc.is_empty() {
            PendingPartial::ReplyInProgress
        } else if self.partial_csi.is_empty()
            && self.partial_osc.is_empty()
            && self.nested_frame_extractor.partial_bytes() == [0x1b]
        {
            PendingPartial::LoneEsc
        } else if !self.nested_frame_extractor.partial_bytes().is_empty() {
            PendingPartial::ReplyInProgress
        } else if self.partial_csi.is_empty() && self.partial_osc.is_empty() {
            PendingPartial::None
        } else if self.partial_csi.is_empty() && self.partial_osc == [0x1b] {
            PendingPartial::LoneEsc
        } else if self.partial_csi.is_empty() && self.partial_osc == [0x1b, b']'] {
            PendingPartial::BareIntroducer
        } else if self.partial_osc.is_empty() && self.partial_csi == [0x1b, b'['] {
            PendingPartial::BareIntroducer
        } else {
            PendingPartial::ReplyInProgress
        }
    }

    pub fn finalize_fast_partial(&mut self) -> Vec<u8> {
        let drained = self.take_fast_partial();
        if !drained.is_empty() {
            self.inner = InputParser::new();
        }
        drained
    }

    fn take_fast_partial(&mut self) -> Vec<u8> {
        match self.pending_partial() {
            PendingPartial::LoneEsc | PendingPartial::BareIntroducer => {
                if !self.terminal_name_extractor.partial_bytes().is_empty() {
                    self.terminal_name_extractor.take_partial()
                } else if !self.nested_frame_extractor.partial_bytes().is_empty() {
                    self.nested_frame_extractor.take_partial()
                } else if !self.partial_osc.is_empty() {
                    std::mem::take(&mut self.partial_osc)
                } else {
                    std::mem::take(&mut self.partial_csi)
                }
            },
            PendingPartial::None | PendingPartial::ReplyInProgress => Vec::new(),
        }
    }

    pub fn finalize_force(&mut self) -> Vec<u8> {
        self.in_bracketed_paste = false;
        let mut partial_nested_frame = self.nested_frame_extractor.take_partial();
        let mut partial_terminal_name = self.terminal_name_extractor.take_partial();
        let mut out = Vec::with_capacity(
            self.partial_osc.len()
                + self.partial_csi.len()
                + self.partial_paste.len()
                + partial_nested_frame.len()
                + partial_terminal_name.len()
                + self.partial_apc.len(),
        );
        out.append(&mut self.partial_osc);
        out.append(&mut self.partial_csi);
        out.append(&mut self.partial_paste);
        out.append(&mut partial_nested_frame);
        out.append(&mut partial_terminal_name);
        out.append(&mut self.partial_apc);
        if !out.is_empty() {
            self.inner = InputParser::new();
        }
        out
    }

    fn extract_kitty_probe_reply(&mut self, bytes: &[u8], replies: &mut Vec<HostReply>) -> Vec<u8> {
        let mut working = std::mem::take(&mut self.partial_apc);
        if working.is_empty() && self.partial_osc == [0x1b] && bytes.first() == Some(&b'_') {
            working.append(&mut self.partial_osc);
        }
        working.extend_from_slice(bytes);
        let mut out = Vec::with_capacity(working.len());
        let mut i = 0;
        while i < working.len() {
            let rest = &working[i..];
            if rest.len() >= 2 && rest[0] == 0x1b && rest[1] == b'_' {
                match rest.get(2) {
                    Some(&b'G') => {},
                    Some(_) => {
                        out.push(working[i]);
                        i += 1;
                        continue;
                    },
                    None => {
                        self.partial_apc = rest.to_vec();
                        return out;
                    },
                }
                match apc_status(rest) {
                    SeqStatus::Complete(len) => {
                        let payload = &rest[2..len - 2];
                        if self.startup_kitty_probe == StartupKittyProbe::AwaitingReply
                            && payload.first() == Some(&b'G')
                            && contains_subslice(payload, b"i=31")
                        {
                            replies.push(HostReply::KittyGraphicsSupport(contains_subslice(
                                payload, b"i=31;OK",
                            )));
                            self.startup_kitty_probe = StartupKittyProbe::Resolved;
                        }
                        if self.startup_kitty_zlib_probe == StartupKittyProbe::AwaitingReply
                            && payload.first() == Some(&b'G')
                            && contains_subslice(payload, b"i=32")
                        {
                            replies.push(HostReply::KittyZlibSupport(contains_subslice(
                                payload, b"i=32;OK",
                            )));
                            self.startup_kitty_zlib_probe = StartupKittyProbe::Resolved;
                        }
                        i += len;
                        continue;
                    },
                    SeqStatus::NeedMore => {
                        let tail = rest.to_vec();
                        if tail.len() > PARTIAL_BUFFER_CAP_BYTES {
                            out.extend_from_slice(&tail);
                        } else {
                            self.partial_apc = tail;
                        }
                        return out;
                    },
                    SeqStatus::Malformed => {
                        out.push(working[i]);
                        i += 1;
                        continue;
                    },
                }
            }
            out.push(working[i]);
            i += 1;
        }
        out
    }

    /// Walk `bytes` (with any pending partial buffer prepended) and drop
    /// any OSC/whitelisted-CSI sequences, returning the remaining bytes
    /// verbatim (keyboard residue). This is a byte-level scrubber — it
    /// does not produce events, only bytes.
    ///
    /// If the chunk ends mid-sequence, the unterminated tail is held in
    /// `self.partial_osc` or `self.partial_csi` and prepended to the
    /// next call's input — so the corresponding bytes never reach
    /// residue (and never appear as spurious keypresses) while waiting
    /// for the rest of the sequence.
    fn strip_replies(&mut self, bytes: &[u8]) -> Vec<u8> {
        // Prepend any pending partial. At most one of (partial_osc,
        // partial_csi) is non-empty at any time — the previous walk
        // either completed all sequences or stopped at exactly one
        // unterminated tail.
        let mut working: Vec<u8> = Vec::with_capacity(
            self.partial_osc.len()
                + self.partial_csi.len()
                + self.partial_paste.len()
                + bytes.len(),
        );
        working.append(&mut self.partial_osc);
        working.append(&mut self.partial_csi);
        working.append(&mut self.partial_paste);
        working.extend_from_slice(bytes);

        let mut out = Vec::with_capacity(working.len());
        let mut i = 0;
        while i < working.len() {
            let rest = &working[i..];
            if self.in_bracketed_paste {
                if rest[0] == 0x1b {
                    match marker_match(rest, PASTE_END_MARKER) {
                        MarkerMatch::Complete => {
                            out.extend_from_slice(PASTE_END_MARKER);
                            self.in_bracketed_paste = false;
                            i += PASTE_END_MARKER.len();
                            continue;
                        },
                        MarkerMatch::Prefix => {
                            let tail = rest.to_vec();
                            if tail.len() > PARTIAL_BUFFER_CAP_BYTES {
                                out.extend_from_slice(&tail);
                            } else {
                                self.partial_paste = tail;
                            }
                            return out;
                        },
                        MarkerMatch::No => {},
                    }
                }
                out.push(working[i]);
                i += 1;
                continue;
            }
            if rest.len() >= 2 && rest[0] == 0x1b && rest[1] == b'[' {
                if let MarkerMatch::Complete = marker_match(rest, PASTE_START_MARKER) {
                    out.extend_from_slice(PASTE_START_MARKER);
                    self.in_bracketed_paste = true;
                    i += PASTE_START_MARKER.len();
                    continue;
                }
            }
            // OSC: ESC ] ... (BEL | ESC \)
            if rest.len() >= 2 && rest[0] == 0x1b && rest[1] == b']' {
                match osc_status(rest) {
                    SeqStatus::Complete(len) => {
                        i += len;
                        continue;
                    },
                    SeqStatus::NeedMore => {
                        let tail = rest.to_vec();
                        if tail.len() > PARTIAL_BUFFER_CAP_BYTES {
                            // Cap exceeded: flush buffered bytes to
                            // residue and reset, preserving the
                            // semantic that unterminated bytes are not
                            // silently swallowed.
                            out.extend_from_slice(&tail);
                        } else {
                            self.partial_osc = tail;
                        }
                        return out;
                    },
                    SeqStatus::Malformed => {
                        out.push(working[i]);
                        i += 1;
                        continue;
                    },
                }
            }
            // Whitelisted CSI report: ESC [ <params>* <intermediates>* <final>
            if rest.len() >= 2 && rest[0] == 0x1b && rest[1] == b'[' {
                match csi_status(rest) {
                    SeqStatus::Complete(len) => {
                        i += len;
                        continue;
                    },
                    SeqStatus::NeedMore => {
                        let tail = rest.to_vec();
                        if tail.len() > PARTIAL_BUFFER_CAP_BYTES {
                            out.extend_from_slice(&tail);
                        } else {
                            self.partial_csi = tail;
                        }
                        return out;
                    },
                    SeqStatus::Malformed => {
                        out.push(working[i]);
                        i += 1;
                        continue;
                    },
                }
            }
            // Lone trailing ESC at the tail — could be the start of
            // either OSC or CSI; the next byte will disambiguate. Buffer
            // it under partial_osc by convention; the next call's
            // walker re-routes based on the actual second byte.
            if rest.len() == 1 && rest[0] == 0x1b {
                self.partial_osc = vec![0x1b];
                return out;
            }
            out.push(working[i]);
            i += 1;
        }
        out
    }
}

/// Walk an OSC sequence starting at the head of `buf`. Returns whether
/// the sequence is complete, needs more bytes, or is malformed.
fn osc_status(buf: &[u8]) -> SeqStatus {
    if buf.get(0) != Some(&0x1b) || buf.get(1) != Some(&b']') {
        return SeqStatus::Malformed;
    }
    let mut i = 2;
    while i < buf.len() {
        match buf[i] {
            0x07 => return SeqStatus::Complete(i + 1),
            0x1b => match buf.get(i + 1) {
                Some(&b'\\') => return SeqStatus::Complete(i + 2),
                // Bare ESC followed by something other than `\` —
                // malformed under the ST-only termination we accept.
                Some(_) => return SeqStatus::Malformed,
                // ESC at the very tail; the next chunk may bring `\`
                // and finish the sequence.
                None => return SeqStatus::NeedMore,
            },
            _ => i += 1,
        }
    }
    SeqStatus::NeedMore
}

fn apc_status(buf: &[u8]) -> SeqStatus {
    if buf.get(0) != Some(&0x1b) || buf.get(1) != Some(&b'_') {
        return SeqStatus::Malformed;
    }
    let mut i = 2;
    while i < buf.len() {
        match buf[i] {
            0x1b => match buf.get(i + 1) {
                Some(&b'\\') => return SeqStatus::Complete(i + 2),
                Some(_) => return SeqStatus::Malformed,
                None => return SeqStatus::NeedMore,
            },
            _ => i += 1,
        }
    }
    SeqStatus::NeedMore
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Walk a whitelisted CSI report starting at the head of `buf`.
fn csi_status(buf: &[u8]) -> SeqStatus {
    if buf.get(0) != Some(&0x1b) || buf.get(1) != Some(&b'[') {
        return SeqStatus::Malformed;
    }
    let mut i = 2;
    let max = 256;
    while i < buf.len() && i < max {
        let b = buf[i];
        match b {
            0x30..=0x3F | 0x20..=0x2F => i += 1,
            b't' | b'y' | b'c' | b'n' => return SeqStatus::Complete(i + 1),
            0x40..=0x7E => return SeqStatus::Malformed, // non-whitelisted final
            _ => return SeqStatus::Malformed,
        }
    }
    if i >= max {
        // CSI ran past the cap without terminating — treat as malformed
        // so the leading byte falls through to residue and parsing
        // resumes from the next position.
        SeqStatus::Malformed
    } else {
        SeqStatus::NeedMore
    }
}

// =====================================================================
// Forward-slot timeout infrastructure
// =====================================================================

use std::sync::{Arc, Mutex, OnceLock};

/// Dedicated, lazily-initialised runtime for driving forward-slot
/// timeouts. A single current-thread executor runs on its own OS
/// thread; timer tasks are `spawn`-ed onto it from the synchronous
/// `ClientInstruction::ForwardQueryToHost` handler. One-thread model
/// because timer tasks do no CPU work — they just sleep and perform a
/// millisecond-scale mutex check on wake-up.
static FORWARD_TIMEOUT_RUNTIME: OnceLock<Arc<tokio::runtime::Runtime>> = OnceLock::new();

pub fn forward_timeout_runtime() -> &'static Arc<tokio::runtime::Runtime> {
    FORWARD_TIMEOUT_RUNTIME.get_or_init(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("failed to build forward-timeout runtime");
        let rt = Arc::new(rt);
        let rt_for_driver = rt.clone();
        // `block_on(pending())` keeps the executor loop alive forever
        // on this thread; spawned timer tasks are polled as they
        // become ready (on spawn, on wake from the time driver).
        std::thread::Builder::new()
            .name("zellij-client-forward-timeout".into())
            .spawn(move || {
                rt_for_driver.block_on(std::future::pending::<()>());
            })
            .expect("failed to spawn forward-timeout driver thread");
        rt
    })
}

/// Spawn a timer task that closes a forward slot after `deadline` and
/// invokes `on_timeout(token, reply_bytes)` with whatever the slot
/// accumulated. Token-guard idempotent: if the barrier (or a
/// replacement forward) has already cleared the slot by the time the
/// timer wakes, `close_forward_on_timeout(token)` returns `None` and
/// `on_timeout` is never called — no explicit cancellation path
/// required.
///
/// Extracted as a free function so tests can drive it against a
/// `tokio::time::pause()`-backed paused runtime without instantiating
/// the full client.
pub fn schedule_forward_timeout<F>(
    runtime: &tokio::runtime::Handle,
    parser: Arc<Mutex<StdinAnsiParser>>,
    token: u32,
    deadline: std::time::Duration,
    on_timeout: F,
) where
    F: FnOnce(u32, Vec<u8>) + Send + 'static,
{
    runtime.spawn(async move {
        tokio::time::sleep(deadline).await;
        let payload = parser.lock().unwrap().close_forward_on_timeout(token);
        if let Some((t, bytes)) = payload {
            on_timeout(t, bytes);
        }
    });
}

pub fn schedule_clipboard_forward_timeout<F>(
    runtime: &tokio::runtime::Handle,
    parser: Arc<Mutex<StdinAnsiParser>>,
    token: u32,
    deadline: std::time::Duration,
    on_timeout: F,
) where
    F: FnOnce(u32, Vec<u8>) + Send + 'static,
{
    runtime.spawn(async move {
        tokio::time::sleep(deadline).await;
        let payload = parser
            .lock()
            .unwrap()
            .close_clipboard_forward_on_timeout(token);
        if let Some((t, bytes)) = payload {
            on_timeout(t, bytes);
        }
    });
}

#[cfg(test)]
#[path = "stdin_ansi_parser_tests.rs"]
mod tests;
