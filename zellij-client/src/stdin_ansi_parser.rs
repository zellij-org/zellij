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
}

/// OSC 4 replies are `4 ; index ; color` repeated. One reply can carry
/// every register from a batched query, so the host is not asked once per
/// index. A color is `rgb:r/g/b` or `#rrggbb` and does not contain `;`.
fn palette_registers(payload: &str) -> Option<Vec<(usize, String)>> {
    let mut fields = payload.split(';');
    if fields.next()? != "4" {
        return None;
    }
    let mut registers = Vec::new();
    loop {
        let Some(index) = fields.next() else {
            break;
        };
        let color = fields.next()?;
        if index.is_empty() || color.is_empty() {
            return None;
        }
        let index: usize = index.parse().ok()?;
        registers.push((index, color.to_string()));
    }
    if registers.is_empty() {
        None
    } else {
        Some(registers)
    }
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
            // SAFETY: hardcoded regex literals; Regex::new only fails on authoring bugs.
            static ref FG_RE: Regex = Regex::new(r"^10;(.*)$").unwrap();
            static ref BG_RE: Regex = Regex::new(r"^11;(.*)$").unwrap();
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
        if let Some(registers) = palette_registers(s) {
            return Some(HostReply::ColorRegisters(registers));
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
            // SAFETY: hardcoded regex literals; Regex::new only fails on authoring bugs.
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
            // SAFETY: hardcoded regex literal; Regex::new only fails on authoring bugs.
            static ref PRIMARY_DA_RE: Regex = Regex::new(r"^\u{1b}\[\?([0-9;]*)c$").unwrap();
        }
        let s = std::str::from_utf8(raw).ok()?;
        let caps = PRIMARY_DA_RE.captures(s)?;
        let supports_sixel = caps[1].split(';').any(|attribute| attribute == "4");
        Some(HostReply::SixelSupport(supports_sixel))
    }
}

/// Expected reply shape for an open forwarded-query slot (#5467).
///
/// Only matching host replies are re-serialized into `reply_bytes`.
/// Unrelated replies (startup palette burst, theme notifications, etc.)
/// still classify for Zellij's own cache but must not be delivered to the
/// querying pane. Unrecognised query bytes fall back to [`Any`] so
/// round-trips keep working while new shapes are taught.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ExpectedForwardReply {
    Any,
    OscForeground,
    OscBackground,
    /// `indices` is the original request. `outstanding` shrinks as each
    /// accepted OSC 4 arrives. xterm may answer one register per OSC or
    /// all of them in one OSC; a reply is forwarded only when every
    /// register in it was requested and at least one is still outstanding.
    OscPalette {
        indices: Vec<usize>,
        outstanding: Vec<usize>,
    },
    TextAreaPixels,
    CharacterCellPixels,
    Compound(Vec<ExpectedForwardReply>),
}

impl ExpectedForwardReply {
    fn from_query_bytes(query: &[u8]) -> Self {
        let mut parts = Vec::new();
        let mut rest = query;
        while !rest.is_empty() {
            if rest.starts_with(b"\x1b]") {
                let body = &rest[2..];
                let bel = body.iter().position(|&b| b == 0x07);
                let st = body.windows(2).position(|w| w == b"\x1b\\");
                let (payload, consumed) = match (bel, st) {
                    (Some(b), Some(s)) if b <= s => (&body[..b], 2 + b + 1),
                    (Some(_), Some(s)) => (&body[..s], 2 + s + 2),
                    (Some(b), None) => (&body[..b], 2 + b + 1),
                    (None, Some(s)) => (&body[..s], 2 + s + 2),
                    (None, None) => break,
                };
                if let Some(part) = Self::from_osc_query_payload(payload) {
                    parts.push(part);
                } else {
                    return Self::Any;
                }
                rest = &rest[consumed..];
            } else if rest.starts_with(b"\x1b[") {
                let Some(end) = rest
                    .iter()
                    .position(|&b| matches!(b, b't' | b'n' | b'c' | b'y' | b'p' | b'R'))
                else {
                    break;
                };
                let seq = &rest[..=end];
                if let Some(part) = Self::from_csi_query(seq) {
                    parts.push(part);
                } else if seq == PRIMARY_DA_QUERY {
                    // Barrier appended by the client — ignore.
                } else {
                    return Self::Any;
                }
                rest = &rest[end + 1..];
            } else {
                return Self::Any;
            }
        }
        match parts.len() {
            0 => Self::Any,
            1 => parts.pop().unwrap(),
            _ => Self::Compound(parts),
        }
    }

    fn from_osc_query_payload(payload: &[u8]) -> Option<Self> {
        let s = std::str::from_utf8(payload).ok()?;
        if s == "10;?" || s.starts_with("10;?") {
            return Some(Self::OscForeground);
        }
        if s == "11;?" || s.starts_with("11;?") {
            return Some(Self::OscBackground);
        }
        if let Some(rest) = s.strip_prefix("4;") {
            let mut indices = Vec::new();
            let mut fields = rest.split(';');
            while let Some(index) = fields.next() {
                let Some(mark) = fields.next() else {
                    return None;
                };
                if mark != "?" {
                    return None;
                }
                indices.push(index.parse().ok()?);
            }
            if indices.is_empty() {
                return None;
            }
            return Some(Self::OscPalette {
                outstanding: indices.clone(),
                indices,
            });
        }
        None
    }

    fn from_csi_query(seq: &[u8]) -> Option<Self> {
        match seq {
            b"\x1b[14t" => Some(Self::TextAreaPixels),
            b"\x1b[16t" => Some(Self::CharacterCellPixels),
            _ => None,
        }
    }

    fn matches_osc_payload(&mut self, payload: &[u8]) -> bool {
        match self {
            Self::Any => true,
            Self::OscForeground => std::str::from_utf8(payload)
                .map(|s| s.starts_with("10;"))
                .unwrap_or(false),
            Self::OscBackground => std::str::from_utf8(payload)
                .map(|s| s.starts_with("11;"))
                .unwrap_or(false),
            Self::OscPalette {
                indices,
                outstanding,
            } => {
                let Some(registers) = palette_registers(std::str::from_utf8(payload).unwrap_or(""))
                else {
                    return false;
                };
                let requested = |got: &usize| indices.iter().any(|want| want == got);
                let still_open = |got: &usize| outstanding.iter().any(|want| want == got);
                if !registers.iter().all(|(got, _)| requested(got)) {
                    return false;
                }
                if !registers.iter().any(|(got, _)| still_open(got)) {
                    return false;
                }
                outstanding.retain(|want| !registers.iter().any(|(got, _)| got == want));
                true
            },
            Self::Compound(parts) => parts.iter_mut().any(|p| p.matches_osc_payload(payload)),
            Self::TextAreaPixels | Self::CharacterCellPixels => false,
        }
    }

    fn matches_csi_raw(&self, raw: &[u8]) -> bool {
        match self {
            Self::Any => true,
            Self::TextAreaPixels => std::str::from_utf8(raw)
                .map(|s| s.starts_with("\u{1b}[4;"))
                .unwrap_or(false),
            Self::CharacterCellPixels => std::str::from_utf8(raw)
                .map(|s| s.starts_with("\u{1b}[6;"))
                .unwrap_or(false),
            Self::Compound(parts) => parts.iter().any(|p| p.matches_csi_raw(raw)),
            Self::OscForeground | Self::OscBackground | Self::OscPalette { .. } => false,
        }
    }
}

/// The "slot" tracking state for a single forwarded query currently in
/// flight to the host terminal. The parser accumulates matching raw reply
/// bytes into `reply_bytes` until it sees a Primary-DA (`c`) reply, which
/// acts as the serializing barrier. The timer that enforces the 500 ms
/// deadline lives on the forward-timeout runtime and owns its own
/// wall-clock — the parser itself is deadline-agnostic.
#[derive(Debug, Clone)]
pub struct ForwardSlot {
    pub token: u32,
    pub reply_bytes: Vec<u8>,
    expected: ExpectedForwardReply,
    abandoned: bool,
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
    /// Ranges of `residue` that are inside a bracketed paste (including
    /// the paste start/end markers). Pasted content must reach the
    /// keyboard parser verbatim: it is literal text, not key or focus
    /// reports.
    pub paste_spans: Vec<std::ops::Range<usize>>,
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
    /// How much of `partial_osc` is already known to be an unterminated
    /// OSC. The next chunk continues from here instead of copying and
    /// rescanning the prefix.
    partial_scanned: usize,
    /// Same for CSI device-control reports.
    partial_csi: Vec<u8>,
    partial_paste: Vec<u8>,
    nested_frame_extractor: nested_session::NestedFrameExtractor,
    in_bracketed_paste: bool,
    paste_timed_out: bool,
    startup_kitty_probe: StartupKittyProbe,
    startup_kitty_zlib_probe: StartupKittyProbe,
    startup_grapheme_cluster_probe: StartupKittyProbe,
    partial_apc: Vec<u8>,
    /// How much of `partial_apc` is already known to be an unterminated APC.
    partial_apc_scanned: usize,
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
            partial_scanned: 0,
            partial_csi: Vec::new(),
            partial_paste: Vec::new(),
            nested_frame_extractor: nested_session::NestedFrameExtractor::new(),
            in_bracketed_paste: false,
            paste_timed_out: false,
            startup_kitty_probe: StartupKittyProbe::NotSent,
            startup_kitty_zlib_probe: StartupKittyProbe::NotSent,
            startup_grapheme_cluster_probe: StartupKittyProbe::NotSent,
            partial_apc: Vec::new(),
            partial_apc_scanned: 0,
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
    /// arrive before the Primary-DA barrier will be accumulated into the
    /// slot's `reply_bytes`, in addition to being dispatched as normal
    /// classified `HostReply` events.
    ///
    /// The server serializes forwarded queries globally (`forward_in_flight`
    /// on `Screen`), but its own backstop timeout can release that slot and
    /// dispatch the next query before this client's per-slot timer has run,
    /// so callers hand a still-open slot over with `take_active_forward`
    /// first. The guards below catch a caller that skipped that handover:
    /// debug builds panic so bugs surface during testing, release builds
    /// log and clobber the previous slot (whose accumulated bytes would
    /// otherwise silently leak).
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
        let expected = ExpectedForwardReply::from_query_bytes(query_bytes);
        if matches!(expected, ExpectedForwardReply::Any) && !query_bytes.is_empty() {
            log::warn!(
                "open_forward({}) could not derive a reply filter from query bytes;                  falling back to capture-everything",
                token,
            );
        }
        self.batches.push_back(QueryBatch {
            owner: BatchOwner::Pane(ForwardSlot {
                token,
                reply_bytes: Vec::new(),
                expected,
                abandoned: false,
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
        if self
            .active_clipboard_forward
            .as_ref()
            .is_some_and(|slot| slot.token == token)
        {
            let slot = self.active_clipboard_forward.take()?;
            Some((slot.token, Vec::new()))
        } else {
            None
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
        let mut residue = Vec::new();
        // A closer before any opener identifies this read's prefix as paste
        // data. Restore its opener before passing it to the keyboard parser.
        let bytes = if self.paste_timed_out
            && ![&self.partial_osc, &self.partial_csi]
                .into_iter()
                .filter(|partial| !partial.is_empty())
                .any(|partial| {
                    PASTE_START_MARKER
                        .strip_prefix(partial.as_slice())
                        .is_some_and(|suffix| bytes.starts_with(suffix))
                }) {
            match bytes
                .windows(PASTE_END_MARKER.len())
                .position(|window| window == PASTE_START_MARKER || window == PASTE_END_MARKER)
            {
                Some(i) if bytes[i..].starts_with(PASTE_END_MARKER) => {
                    let (late_paste, rest) = bytes.split_at(i + PASTE_END_MARKER.len());
                    self.paste_timed_out = false;
                    residue.extend_from_slice(PASTE_START_MARKER);
                    residue.extend_from_slice(late_paste);
                    out.paste_spans.push(0..residue.len());
                    rest
                },
                _ => bytes,
            }
        } else {
            bytes
        };
        let (bytes, nested_frames) = self.nested_frame_extractor.extract(bytes);
        let bytes = &bytes[..];
        out.nested_frames = nested_frames;
        let sanitized = self.extract_kitty_probe_reply(bytes, &mut out.replies);
        // Collect events first (borrow-splits the InputParser across the
        // callback and the post-processing mutations).
        let mut events = Vec::new();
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
                    if let Some(slot) = self.collecting_forward_mut() {
                        if slot.expected.matches_osc_payload(&payload) {
                            // Re-serialize so the pane's pty sees a legal OSC.
                            // Terminators vary by host; ST (ESC \) is always safe.
                            slot.reply_bytes.extend_from_slice(b"\x1b]");
                            slot.reply_bytes.extend_from_slice(&payload);
                            slot.reply_bytes.extend_from_slice(b"\x1b\\");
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
                            let is_theme_notification =
                                matches!(reply, Some(HostReply::HostTerminalThemeChanged(_)));
                            if let Some(HostReply::GraphemeClusterMode(value)) = reply {
                                if let Some(slot) = self.collecting_forward_mut() {
                                    if slot.expected.matches_csi_raw(&raw) {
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
                                out.replies.push(reply);
                            }
                            if !is_theme_notification {
                                if let Some(slot) = self.collecting_forward_mut() {
                                    if slot.expected.matches_csi_raw(&raw) {
                                        slot.reply_bytes.extend_from_slice(&raw);
                                    }
                                }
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
        let (residue_from_replies, paste_spans) = self.strip_replies(&sanitized);
        let offset = residue.len();
        out.paste_spans.extend(
            paste_spans
                .into_iter()
                .map(|span| span.start + offset..span.end + offset),
        );
        residue.extend(residue_from_replies);
        out.residue = residue;
        out.has_partial_state = !self.partial_osc.is_empty()
            || !self.partial_csi.is_empty()
            || !self.partial_paste.is_empty()
            || !self.nested_frame_extractor.partial_bytes().is_empty()
            || !self.partial_apc.is_empty();
        out
    }

    pub(crate) fn has_partial_paste_start(&self) -> bool {
        self.partial_csi.len() >= 2
            && matches!(
                marker_match(&self.partial_csi, PASTE_START_MARKER),
                MarkerMatch::Prefix
            )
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
        if !self.partial_paste.is_empty() || !self.partial_apc.is_empty() {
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
                if !self.nested_frame_extractor.partial_bytes().is_empty() {
                    self.nested_frame_extractor.take_partial()
                } else if !self.partial_osc.is_empty() {
                    self.partial_scanned = 0;
                    std::mem::take(&mut self.partial_osc)
                } else {
                    std::mem::take(&mut self.partial_csi)
                }
            },
            PendingPartial::None | PendingPartial::ReplyInProgress => Vec::new(),
        }
    }

    pub fn finalize_force(&mut self) -> Vec<u8> {
        let was_pasting = std::mem::take(&mut self.in_bracketed_paste);
        self.paste_timed_out |= was_pasting;
        let mut partial_nested_frame = self.nested_frame_extractor.take_partial();
        let mut out = Vec::with_capacity(
            self.partial_osc.len()
                + self.partial_csi.len()
                + self.partial_paste.len()
                + partial_nested_frame.len()
                + self.partial_apc.len(),
        );
        self.partial_scanned = 0;
        self.partial_apc_scanned = 0;
        // The reply, APC, and nested-frame scans can each hold back a
        // suffix. Drain downstream buffers first to preserve input order.
        out.append(&mut self.partial_osc);
        out.append(&mut self.partial_csi);
        out.append(&mut self.partial_paste);
        out.append(&mut self.partial_apc);
        out.append(&mut partial_nested_frame);
        if was_pasting || !out.is_empty() {
            self.inner = InputParser::new();
        }
        out
    }

    fn extract_kitty_probe_reply(&mut self, bytes: &[u8], replies: &mut Vec<HostReply>) -> Vec<u8> {
        let scanned = self.partial_apc_scanned;
        self.partial_apc_scanned = 0;
        let mut working = std::mem::take(&mut self.partial_apc);
        if working.is_empty() && self.partial_osc == [0x1b] && bytes.first() == Some(&b'_') {
            self.partial_scanned = 0;
            working.append(&mut self.partial_osc);
        }
        working.extend_from_slice(bytes);
        let mut out = Vec::with_capacity(working.len());
        let mut i = 0;
        while i < working.len() {
            let (is_apc, status) = {
                let rest = &working[i..];
                if rest.len() >= 2 && rest[0] == 0x1b && rest[1] == b'_' {
                    match rest.get(2) {
                        Some(&b'G') => {
                            let from = if i == 0 { scanned.max(2) } else { 2 };
                            (true, apc_status_from(rest, from))
                        },
                        Some(_) => (false, SeqStatus::Malformed),
                        None => (true, SeqStatus::NeedMore),
                    }
                } else {
                    (false, SeqStatus::Malformed)
                }
            };
            if !is_apc {
                out.push(working[i]);
                i += 1;
                continue;
            }
            match status {
                SeqStatus::Complete(len) => {
                    let rest = &working[i..];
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
                    let tail = if i == 0 {
                        std::mem::take(&mut working)
                    } else {
                        working.split_off(i)
                    };
                    if tail.len() > PARTIAL_BUFFER_CAP_BYTES {
                        out.extend_from_slice(&tail);
                    } else {
                        self.partial_apc_scanned = tail.len();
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
    fn strip_replies(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<std::ops::Range<usize>>) {
        // At most one partial is non-empty. Move it and append only the
        // new bytes. A long unterminated OSC is resumed from
        // `partial_scanned` so each fragment is scanned once.
        let scanned = self.partial_scanned;
        self.partial_scanned = 0;
        let mut working = std::mem::take(&mut self.partial_osc);
        if working.is_empty() {
            working = std::mem::take(&mut self.partial_csi);
        }
        if working.is_empty() {
            working = std::mem::take(&mut self.partial_paste);
        }
        working.extend_from_slice(bytes);

        let mut out = Vec::with_capacity(working.len());
        let mut paste_spans: Vec<std::ops::Range<usize>> = Vec::new();
        let mut paste_span_start = if self.in_bracketed_paste {
            Some(0usize)
        } else {
            None
        };
        let mut i = 0;
        if scanned >= 2 && working.len() >= 2 && working[0] == 0x1b && working[1] == b']' {
            match osc_status_from(&working, scanned) {
                SeqStatus::NeedMore => {
                    if working.len() > PARTIAL_BUFFER_CAP_BYTES {
                        out.extend_from_slice(&working);
                    } else {
                        self.partial_scanned = working.len();
                        self.partial_osc = working;
                    }
                    return (out, paste_spans);
                },
                SeqStatus::Complete(len) => i = len,
                SeqStatus::Malformed => {},
            }
        }
        while i < working.len() {
            let rest = &working[i..];
            if self.in_bracketed_paste {
                if rest[0] == 0x1b {
                    match marker_match(rest, PASTE_END_MARKER) {
                        MarkerMatch::Complete => {
                            out.extend_from_slice(PASTE_END_MARKER);
                            self.in_bracketed_paste = false;
                            if let Some(start) = paste_span_start.take() {
                                if out.len() > start {
                                    paste_spans.push(start..out.len());
                                }
                            }
                            i += PASTE_END_MARKER.len();
                            continue;
                        },
                        MarkerMatch::Prefix => {
                            let tail = working.split_off(i);
                            if tail.len() > PARTIAL_BUFFER_CAP_BYTES {
                                out.extend_from_slice(&tail);
                            } else {
                                self.partial_paste = tail;
                            }
                            if let Some(start) = paste_span_start.take() {
                                if out.len() > start {
                                    paste_spans.push(start..out.len());
                                }
                            }
                            return (out, paste_spans);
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
                    let start = out.len();
                    out.extend_from_slice(PASTE_START_MARKER);
                    self.in_bracketed_paste = true;
                    self.paste_timed_out = false;
                    paste_span_start = Some(start);
                    i += PASTE_START_MARKER.len();
                    continue;
                }
            }
            // OSC: ESC ] ... (BEL | ESC \)
            if rest.len() >= 2 && rest[0] == 0x1b && rest[1] == b']' {
                let status = osc_status(rest);
                match status {
                    SeqStatus::Complete(len) => {
                        i += len;
                        continue;
                    },
                    SeqStatus::NeedMore => {
                        let tail = take_tail(&mut working, i);
                        if tail.len() > PARTIAL_BUFFER_CAP_BYTES {
                            // Cap exceeded: flush buffered bytes to
                            // residue and reset, preserving the
                            // semantic that unterminated bytes are not
                            // silently swallowed.
                            out.extend_from_slice(&tail);
                        } else {
                            self.partial_scanned = tail.len();
                            self.partial_osc = tail;
                        }
                        return (out, paste_spans);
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
                        let tail = take_tail(&mut working, i);
                        if tail.len() > PARTIAL_BUFFER_CAP_BYTES {
                            out.extend_from_slice(&tail);
                        } else {
                            self.partial_csi = tail;
                        }
                        return (out, paste_spans);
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
                return (out, paste_spans);
            }
            out.push(working[i]);
            i += 1;
        }
        if let Some(start) = paste_span_start.take() {
            if out.len() > start {
                paste_spans.push(start..out.len());
            }
        }
        (out, paste_spans)
    }
}

fn take_tail(buf: &mut Vec<u8>, at: usize) -> Vec<u8> {
    if at == 0 {
        std::mem::take(buf)
    } else {
        buf.split_off(at)
    }
}

/// Walk an OSC sequence starting at the head of `buf`. Returns whether
/// the sequence is complete, needs more bytes, or is malformed.
fn osc_status(buf: &[u8]) -> SeqStatus {
    osc_status_from(buf, 2)
}

/// Continue an OSC walk. `start` is an index already known not to contain
/// a terminator; a trailing ESC is rechecked so a split ST still closes.
fn osc_status_from(buf: &[u8], start: usize) -> SeqStatus {
    if buf.get(0) != Some(&0x1b) || buf.get(1) != Some(&b']') {
        return SeqStatus::Malformed;
    }
    let mut i = start.max(2);
    if i > 2 && buf.get(i - 1) == Some(&0x1b) {
        i -= 1;
    }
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

fn apc_status_from(buf: &[u8], start: usize) -> SeqStatus {
    if buf.get(0) != Some(&0x1b) || buf.get(1) != Some(&b'_') {
        return SeqStatus::Malformed;
    }
    let mut i = start.max(2);
    if i > 2 && buf.get(i - 1) == Some(&0x1b) {
        i -= 1;
    }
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
            .unwrap_or_else(|p| p.into_inner())
            .close_clipboard_forward_on_timeout(token);
        if let Some((t, bytes)) = payload {
            on_timeout(t, bytes);
        }
    });
}

#[cfg(test)]
#[path = "stdin_ansi_parser_tests.rs"]
mod tests;
