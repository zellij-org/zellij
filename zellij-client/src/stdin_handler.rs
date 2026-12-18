use crate::keyboard_parser::{KittyKeyboardParser, KittyParseOutcome};
use crate::os_input_output::{ClientOsApi, STDIN_EOF};
#[cfg(windows)]
use crate::os_input_output_windows::use_vt_path;
use crate::stdin_ansi_parser::{HostReply, PendingPartial, StdinAnsiParser};
#[cfg(windows)]
use crate::stdin_handler_windows::enable_vt_input;
use crate::InputInstruction;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const LONE_ESC_FLUSH_INTERVAL: Duration = Duration::from_millis(50);
const PARTIAL_REPLY_FLUSH_GUARD: Duration = Duration::from_millis(1000);
/// Upper bound on how long a partial reply that keeps receiving bytes may
/// hold the buffer, so a sequence that never terminates still cannot wedge
/// keyboard input.
const PARTIAL_REPLY_MAX_HOLD: Duration = Duration::from_secs(5);

/// A partial host reply held by the parser: when it started, and when the
/// last bytes arrived while it was held.
///
/// The flush guard used to measure only `since`. On a slow link that
/// delivers a reply burst in small chunks, every chunk can end inside a
/// sequence, so a partial is held for the whole burst. Once the burst
/// lasted longer than the guard, a reply that was still arriving was
/// force-drained into the focused pane as keyboard input (for example
/// `10;rgb:...` or `\x1b[?62;22c` typed into a shell or a TUI prompt).
/// Measuring from the last progress drains only a reply that has stopped
/// arriving; `PARTIAL_REPLY_MAX_HOLD` keeps the old wedge protection.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ReplyHold {
    since: Instant,
    last_progress: Instant,
}

impl ReplyHold {
    fn new(now: Instant) -> Self {
        ReplyHold {
            since: now,
            last_progress: now,
        }
    }

    fn should_force_drain(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_progress) >= PARTIAL_REPLY_FLUSH_GUARD
            || now.saturating_duration_since(self.since) >= PARTIAL_REPLY_MAX_HOLD
    }
}
use zellij_utils::{
    channels::SenderWithContext,
    vendored::termwiz::input::{InputEvent, InputParser},
};

pub(crate) fn stdin_loop(
    mut os_input: Box<dyn ClientOsApi>,
    send_input_instructions: SenderWithContext<InputInstruction>,
    stdin_ansi_parser: Arc<Mutex<StdinAnsiParser>>,
    explicitly_disable_kitty_keyboard_protocol: bool,
    support_kitty_graphics_protocol: bool,
    query_host_theme: bool,
    query_terminal_name: bool,
    resize_sender: Option<std::sync::mpsc::Sender<()>>,
) {
    // On Windows we choose between the VT byte path (termwiz/kitty parsing)
    // and the native-console path (crossterm INPUT_RECORDs) early, before the
    // startup ANSI query below. See `use_vt_path()` for the trigger conditions.
    #[cfg(windows)]
    let use_vt_reader = use_vt_path() && enable_vt_input();

    // Send the startup host query string so the host terminal replies
    // with its live pixel dimensions, fg/bg, sync-output support, and
    // palette registers. These replies will be classified by the
    // continuous parser as they arrive and routed via `InputInstruction::
    // AnsiStdinInstructions` — no deadline, no cache, no loading gate.
    {
        // On Windows native console, the crossterm event::read() loop
        // reads INPUT_RECORDs via ReadConsoleInput — not raw bytes — so
        // ANSI query responses can never be read on that path.
        #[cfg(windows)]
        let can_query_terminal = use_vt_reader;
        #[cfg(not(windows))]
        let can_query_terminal = true;

        if can_query_terminal {
            let query_string = build_startup_query_string(
                support_kitty_graphics_protocol,
                query_host_theme,
                query_terminal_name,
            );
            {
                let mut stdin_ansi_parser = stdin_ansi_parser.lock().unwrap();
                stdin_ansi_parser.open_own_query_batch();
                stdin_ansi_parser.expect_grapheme_cluster_mode_reply();
                if support_kitty_graphics_protocol {
                    stdin_ansi_parser.expect_kitty_probe_reply();
                    stdin_ansi_parser.expect_kitty_zlib_probe_reply();
                }
                let mut stdout = os_input.get_stdout_writer();
                let _ = stdout.write_all(query_string.as_bytes());
                let _ = stdout.flush();
            }
            if !support_kitty_graphics_protocol {
                let _ =
                    send_input_instructions.send(InputInstruction::AnsiStdinInstructions(vec![
                        HostReply::KittyGraphicsSupport(false),
                        HostReply::KittyZlibSupport(false),
                    ]));
            }
        } else {
            let _ = send_input_instructions.send(InputInstruction::AnsiStdinInstructions(vec![
                HostReply::KittyGraphicsSupport(false),
                HostReply::KittyZlibSupport(false),
                HostReply::SixelSupport(false),
            ]));
        }
    }

    #[cfg(windows)]
    if !use_vt_reader {
        crate::stdin_handler_windows::native_console_stdin_loop(
            send_input_instructions,
            resize_sender,
        );
        return;
    }

    // Drop the resize sender so the signal handler thread falls back to
    // polling. Only the Windows native console path (above) keeps it alive;
    // the VT reader path and Unix don't produce crossterm resize events.
    drop(resize_sender);

    // Byte reader + termwiz/kitty parser path.
    // Used on Unix always, and on Windows inside terminal emulators (Alacritty,
    // etc.) with ENABLE_VIRTUAL_TERMINAL_INPUT enabled so stdin delivers raw VT
    // byte sequences.
    let mut input_parser = InputParser::new();
    // Kitty keyboard parser is long-lived so a Kitty CSI sequence split
    // across stdin reads still resolves on a follow-up chunk instead of
    // silently degrading to a legacy CSI form (and losing modifier
    // metadata).
    let mut kitty_parser = KittyKeyboardParser::new();
    let mut current_buffer = vec![];
    let (stdin_tx, stdin_rx) = mpsc::sync_channel(32);
    let _stdin_pump = std::thread::Builder::new()
        .name("stdin_pump".to_string())
        .spawn({
            move || loop {
                match os_input.read_from_stdin() {
                    Ok(buf) => {
                        if stdin_tx.send(Ok(buf)).is_err() {
                            break; // receiver dropped
                        }
                    },
                    Err(e) => {
                        let _ = stdin_tx.send(Err(e));
                        break;
                    },
                }
            }
        });
    let mut needs_finalization = false;
    let mut reply_hold: Option<ReplyHold> = None;
    'stdin: loop {
        match if needs_finalization {
            stdin_rx.recv_timeout(LONE_ESC_FLUSH_INTERVAL)
        } else {
            stdin_rx
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        } {
            Ok(result) => {
                match result {
                    Ok(buf) => {
                        // Strip + classify any host-reply sequences
                        // continuously. The residue is the byte stream
                        // the keyboard parser should see.
                        let (parse_output, exit_draining) = {
                            let mut p = stdin_ansi_parser.lock().unwrap();
                            let parse_output = p.feed(&buf);
                            (parse_output, p.is_exit_draining())
                        };
                        if exit_draining {
                            current_buffer.clear();
                            needs_finalization = false;
                            reply_in_progress_since = None;
                            continue;
                        }
                        if !parse_output.replies.is_empty() {
                            let _ = send_input_instructions.send(
                                InputInstruction::AnsiStdinInstructions(parse_output.replies),
                            );
                        }
                        if let Some((token, reply_bytes)) = parse_output.completed_forward {
                            let _ = send_input_instructions.send(
                                InputInstruction::ForwardedReplyFromHostComplete {
                                    token,
                                    reply_bytes,
                                },
                            );
                        }
                        if let Some((token, reply_bytes)) = parse_output.completed_clipboard_forward
                        {
                            let _ = send_input_instructions.send(
                                InputInstruction::ForwardedReplyFromHostComplete {
                                    token,
                                    reply_bytes,
                                },
                            );
                        }
                        for payload in parse_output.desktop_notifications {
                            let _ = send_input_instructions
                                .send(InputInstruction::DesktopNotificationResponse(payload));
                        }
                        for payload_bytes in parse_output.nested_frames {
                            let _ = send_input_instructions
                                .send(InputInstruction::NestedSessionFrameFromHost(payload_bytes));
                        }
                        let (residue, focus_changes) = extract_focus_reports(parse_output.residue);
                        for focused in focus_changes {
                            let _ = send_input_instructions
                                .send(InputInstruction::HostTerminalFocusChanged(focused));
                        }
                        if residue.is_empty() {
                            schedule_finalization(
                                &stdin_ansi_parser,
                                false,
                                &mut needs_finalization,
                                &mut reply_hold,
                            );
                            continue;
                        }
                        current_buffer.append(&mut residue.clone());

                        if !explicitly_disable_kitty_keyboard_protocol {
                            // first we try to parse with the KittyKeyboardParser
                            // if we fail, we try to parse normally.
                            // Incomplete and NoMatch both fall through to the
                            // termwiz parser below; on Incomplete the Kitty
                            // parser keeps its state so the next chunk's
                            // continuation completes the sequence.
                            match kitty_parser.feed(&residue) {
                                KittyParseOutcome::Complete(key_with_modifier) => {
                                    if send_input_instructions
                                        .send(InputInstruction::KeyWithModifierEvent(
                                            key_with_modifier,
                                            current_buffer.drain(..).collect(),
                                            true,
                                        ))
                                        .is_err()
                                    {
                                        break 'stdin;
                                    }
                                    schedule_finalization(
                                        &stdin_ansi_parser,
                                        false,
                                        &mut needs_finalization,
                                        &mut reply_hold,
                                    );
                                    continue;
                                },
                                KittyParseOutcome::Incomplete | KittyParseOutcome::NoMatch => {},
                            }
                        }

                        // Parse with maybe_more = true - complete events sent immediately
                        //
                        // Ambiguous events (if any) will be finalized later only if 50ms
                        // passes with no new input
                        let maybe_more = true;
                        let mut events: Vec<(InputEvent, usize)> = vec![];
                        input_parser.parse_with_consumed(
                            &residue,
                            |input_event: InputEvent, consumed: usize| {
                                events.push((input_event, consumed));
                            },
                            maybe_more,
                        );

                        // Residue contains no OSC or whitelisted CSI
                        // reports — `StdinAnsiParser::feed` strips both
                        // before the keyboard parser sees the bytes.
                        // Every termwiz event is a key/mouse/paste/etc.
                        // Each event is forwarded with exactly the bytes
                        // that produced it, never bytes belonging to other
                        // events decoded from the same read.
                        for (input_event, consumed) in events.into_iter() {
                            let take = consumed.min(current_buffer.len());
                            let raw_bytes: Vec<u8> = current_buffer.drain(..take).collect();
                            if send_input_instructions
                                .send(InputInstruction::KeyEvent(input_event, raw_bytes))
                                .is_err()
                            {
                                break 'stdin;
                            }
                        }
                        realign_current_buffer(&mut current_buffer, &input_parser);

                        schedule_finalization(
                            &stdin_ansi_parser,
                            true,
                            &mut needs_finalization,
                            &mut reply_hold,
                        );
                    },
                    Err(e) => {
                        if e == STDIN_EOF {
                            log::info!("STDIN reached EOF, the host terminal is gone");
                            let _ =
                                send_input_instructions.send(InputInstruction::HostTerminalClosed);
                            break;
                        } else if e == "Session ended" {
                            log::debug!("Switched sessions, signing this thread off...");
                        } else {
                            log::error!("Failed to read from STDIN: {}", e);
                        }
                        let _ = send_input_instructions.send(InputInstruction::Exit);
                        break;
                    },
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if stdin_ansi_parser.lock().unwrap().is_exit_draining() {
                    needs_finalization = false;
                    reply_in_progress_since = None;
                    continue;
                }
                let pending = stdin_ansi_parser.lock().unwrap().pending_partial();
                if pending.uses_reply_flush_guard() {
                    let expired = reply_hold
                        .map(|hold| hold.should_force_drain(Instant::now()))
                        .unwrap_or(false);
                    if expired {
                        let drained = stdin_ansi_parser.lock().unwrap().finalize_force();
                        drain_partial_to_keyboard(
                            &mut input_parser,
                            &mut current_buffer,
                            send_input_instructions.clone(),
                            drained,
                        );
                        needs_finalization = false;
                        reply_hold = None;
                    } else {
                        needs_finalization = true;
                    }
                } else {
                    let drained = stdin_ansi_parser.lock().unwrap().finalize_fast_partial();
                    drain_partial_to_keyboard(
                        &mut input_parser,
                        &mut current_buffer,
                        send_input_instructions.clone(),
                        drained,
                    );
                    needs_finalization = false;
                    reply_hold = None;
                }
            },
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                log::debug!("STDIN pump disconnected");
                let _ = send_input_instructions.send(InputInstruction::Exit);
                break;
            },
        }
    }
}

fn schedule_finalization(
    stdin_ansi_parser: &Arc<Mutex<StdinAnsiParser>>,
    fed_termwiz: bool,
    needs_finalization: &mut bool,
    reply_hold: &mut Option<ReplyHold>,
) {
    let pending = stdin_ansi_parser.lock().unwrap().pending_partial();
    if fed_termwiz || pending != PendingPartial::None {
        *needs_finalization = true;
    }
    if pending.uses_reply_flush_guard() {
        // Called once per chunk read from stdin, so every call while a
        // partial is held is progress on it.
        let now = Instant::now();
        match reply_hold {
            Some(hold) => hold.last_progress = now,
            None => *reply_hold = Some(ReplyHold::new(now)),
        }
    } else {
        *reply_hold = None;
    }
}

fn drain_partial_to_keyboard(
    input_parser: &mut InputParser,
    current_buffer: &mut Vec<u8>,
    send_input_instructions: SenderWithContext<InputInstruction>,
    drained: Vec<u8>,
) {
    if !drained.is_empty() {
        current_buffer.extend_from_slice(&drained);
    }

    let mut events: Vec<(InputEvent, usize)> = vec![];
    input_parser.parse_with_consumed(
        &drained,
        |input_event: InputEvent, consumed: usize| {
            events.push((input_event, consumed));
        },
        false,
    );
    for (input_event, consumed) in events {
        let take = consumed.min(current_buffer.len());
        let raw_bytes: Vec<u8> = current_buffer.drain(..take).collect();
        send_input_instructions
            .send(InputInstruction::KeyEvent(input_event, raw_bytes))
            .unwrap();
    }
    realign_current_buffer(current_buffer, input_parser);
}

fn extract_focus_reports(residue: Vec<u8>) -> (Vec<u8>, Vec<bool>) {
    const FOCUS_GAINED: &[u8] = b"\x1b[I";
    const FOCUS_LOST: &[u8] = b"\x1b[O";
    if residue.len() < FOCUS_GAINED.len() {
        return (residue, vec![]);
    }
    let mut remaining = Vec::with_capacity(residue.len());
    let mut focus_changes = vec![];
    let mut index = 0;
    while index < residue.len() {
        let rest = &residue[index..];
        if rest.starts_with(FOCUS_GAINED) {
            focus_changes.push(true);
            index += FOCUS_GAINED.len();
        } else if rest.starts_with(FOCUS_LOST) {
            focus_changes.push(false);
            index += FOCUS_LOST.len();
        } else {
            remaining.push(residue[index]);
            index += 1;
        }
    }
    (remaining, focus_changes)
}

/// Trim `current_buffer` to the parser's own buffered length so it can
/// never drift from the parser's internal state: a trailing incomplete
/// sequence is held by the parser (and mirrored here) until the next
/// read completes it, while bytes already decoded into events are dropped.
fn realign_current_buffer(current_buffer: &mut Vec<u8>, input_parser: &InputParser) {
    let buffered = input_parser.buffered_len();
    let excess = current_buffer.len().saturating_sub(buffered);
    if excess > 0 {
        current_buffer.drain(..excess);
    }
}

/// Build the fire-and-forget host-query batch sent at client startup.
/// The host's replies refine `Screen`'s cached state asynchronously as
/// they arrive; the UI does not block on them.
fn build_startup_query_string(
    support_kitty_graphics_protocol: bool,
    query_host_theme: bool,
    query_terminal_name: bool,
) -> String {
    // <ESC>[14t => get text area size in pixels,
    // <ESC>[16t => get character cell size in pixels
    // <ESC>]11;?<ESC>\ => get background color
    // <ESC>]10;?<ESC>\ => get foreground color
    // <ESC>[?2026$p => get synchronised output mode
    // <ESC>_Ga=q,...<ESC>\ => probe kitty graphics support (omitted when the
    // protocol is disabled), answered by capable terminals only; the trailing
    // Primary DA is the barrier that resolves the probe negatively when it
    // goes unanswered
    let kitty_graphics_probe = if support_kitty_graphics_protocol {
        "\u{1b}_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\u{1b}\u{5c}\u{1b}_Ga=q,i=32,s=4,v=4,t=d,f=24,o=z;eJxjYCANAAAAMAAB\u{1b}\u{5c}"
    } else {
        ""
    };
    let host_theme_query = if query_host_theme {
        crate::QUERY_HOST_THEME
    } else {
        ""
    };
    format!(
        "{}{}\u{1b}]11;?\u{1b}\u{5c}\u{1b}]10;?\u{1b}\u{5c}\u{1b}[?2026$p{}{}{}\u{1b}[?2027$p\u{1b}[c",
        host_theme_query,
        PIXEL_SIZE_QUERY,
        if query_terminal_name {
            crate::stdin_ansi_parser::TERMINAL_NAME_QUERY
        } else {
            ""
        },
        kitty_graphics_probe,
        PROGRAM_STATUS_QUERY
    )
}

pub(crate) const PIXEL_SIZE_QUERY: &str = "\u{1b}[14t\u{1b}[16t";
pub(crate) const PROGRAM_STATUS_QUERY: &str = "\u{1b}]7501;?\u{1b}\u{5c}";

#[cfg(test)]
mod tests {
    use super::{
        build_startup_query_string, extract_focus_reports, realign_current_buffer, InputParser,
        ReplyHold, PARTIAL_REPLY_FLUSH_GUARD, PARTIAL_REPLY_MAX_HOLD, PIXEL_SIZE_QUERY,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn a_reply_that_keeps_arriving_is_not_force_drained_at_the_guard() {
        // a burst delivered in small chunks, each landing within the guard
        let start = Instant::now();
        let mut hold = ReplyHold::new(start);
        let step = PARTIAL_REPLY_FLUSH_GUARD / 4;
        let mut now = start;
        for _ in 0..8 {
            now += step;
            assert!(!hold.should_force_drain(now));
            hold.last_progress = now;
        }
        assert!(now.duration_since(start) > PARTIAL_REPLY_FLUSH_GUARD);
        assert!(!hold.should_force_drain(now + step));
    }

    #[test]
    fn a_reply_that_stopped_arriving_is_force_drained_after_the_guard() {
        let start = Instant::now();
        let mut hold = ReplyHold::new(start);
        hold.last_progress = start + Duration::from_millis(300);
        assert!(!hold.should_force_drain(hold.last_progress + PARTIAL_REPLY_FLUSH_GUARD / 2));
        assert!(hold.should_force_drain(hold.last_progress + PARTIAL_REPLY_FLUSH_GUARD));
    }

    #[test]
    fn a_partial_that_never_terminates_is_drained_after_the_max_hold() {
        let start = Instant::now();
        let mut hold = ReplyHold::new(start);
        let step = PARTIAL_REPLY_FLUSH_GUARD / 2;
        let mut now = start;
        while now.duration_since(start) + step < PARTIAL_REPLY_MAX_HOLD {
            now += step;
            hold.last_progress = now;
            assert!(!hold.should_force_drain(now));
        }
        assert!(hold.should_force_drain(start + PARTIAL_REPLY_MAX_HOLD));
    }

    #[test]
    fn realign_after_lone_paste_start_empties_the_buffer() {
        let mut parser = InputParser::new();
        parser.parse_with_consumed(b"\x1b[200~", |_, _| {}, true);
        let mut current_buffer = b"\x1b[200~".to_vec();
        realign_current_buffer(&mut current_buffer, &parser);
        assert!(
            current_buffer.is_empty(),
            "the silently consumed paste-start bytes must not linger: {:?}",
            current_buffer
        );
    }

    #[test]
    fn realign_drops_stale_bytes_from_the_front_and_keeps_the_pending_tail() {
        let mut parser = InputParser::new();
        parser.parse_with_consumed(b"\x1b[200~hel", |_, _| {}, true);
        let mut current_buffer = b"\x1b[200~hel".to_vec();
        realign_current_buffer(&mut current_buffer, &parser);
        assert_eq!(
            current_buffer, b"hel",
            "the retained bytes must be the parser's pending tail, not the stale front"
        );
    }

    #[test]
    fn realign_is_a_no_op_when_nothing_was_consumed() {
        let mut parser = InputParser::new();
        parser.parse_with_consumed(b"\x1b[1;2", |_, _| {}, true);
        let mut current_buffer = b"\x1b[1;2".to_vec();
        realign_current_buffer(&mut current_buffer, &parser);
        assert_eq!(current_buffer, b"\x1b[1;2");
    }

    #[test]
    fn realign_tolerates_a_shorter_mirror_buffer() {
        let mut parser = InputParser::new();
        parser.parse_with_consumed(b"\x1b[1;2", |_, _| {}, true);
        let mut current_buffer = b";2".to_vec();
        realign_current_buffer(&mut current_buffer, &parser);
        assert_eq!(current_buffer, b";2");
    }

    #[test]
    fn pixel_size_query_probes_text_area_and_character_cell() {
        assert_eq!(PIXEL_SIZE_QUERY, "\u{1b}[14t\u{1b}[16t");
    }

    #[test]
    fn startup_query_has_no_palette_register_loop() {
        let query = build_startup_query_string(true, false, true);
        assert_eq!(
            query,
            "\u{1b}[14t\u{1b}[16t\u{1b}]11;?\u{1b}\u{5c}\u{1b}]10;?\u{1b}\u{5c}\u{1b}[?2026$p\u{1b}[>q\u{1b}_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\u{1b}\u{5c}\u{1b}_Ga=q,i=32,s=4,v=4,t=d,f=24,o=z;eJxjYCANAAAAMAAB\u{1b}\u{5c}\u{1b}]7501;?\u{1b}\u{5c}\u{1b}[?2027$p\u{1b}[c"
        );
        assert!(
            !query.contains("\u{1b}]4;"),
            "startup query must not contain OSC 4 palette-register probes: {:?}",
            query
        );
    }

    #[test]
    fn focus_reports_are_extracted_from_the_byte_stream() {
        let (residue, focus_changes) = extract_focus_reports(b"a\x1b[Ib\x1b[Oc".to_vec());
        assert_eq!(residue, b"abc".to_vec());
        assert_eq!(focus_changes, vec![true, false]);
    }

    #[test]
    fn a_stream_without_focus_reports_is_left_untouched() {
        let (residue, focus_changes) = extract_focus_reports(b"\x1b[A\x1b[B".to_vec());
        assert_eq!(residue, b"\x1b[A\x1b[B".to_vec());
        assert!(focus_changes.is_empty());
    }

    #[test]
    fn startup_query_leads_with_the_host_theme_query_when_requested() {
        let query = build_startup_query_string(false, true, true);
        assert!(query.starts_with("\u{1b}[?996n\u{1b}[14t\u{1b}[16t"));
        assert!(query.ends_with("\u{1b}[c"));
    }

    #[test]
    fn startup_query_contains_kitty_probe_before_barrier() {
        let query = build_startup_query_string(true, false, true);
        assert!(query.contains("\u{1b}_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\u{1b}\u{5c}"));
        let probe_pos = query.find("\u{1b}_Ga=q,i=31,").unwrap();
        let barrier_pos = query.find("\u{1b}[c").unwrap();
        assert!(probe_pos < barrier_pos);
    }

    #[test]
    fn startup_query_contains_zlib_probe_between_kitty_probe_and_barrier() {
        let query = build_startup_query_string(true, false, true);
        let probe_pos = query.find("\u{1b}_Ga=q,i=31,").unwrap();
        let zlib_probe_pos = query
            .find("\u{1b}_Ga=q,i=32,s=4,v=4,t=d,f=24,o=z;eJxjYCANAAAAMAAB\u{1b}\u{5c}")
            .unwrap();
        let barrier_pos = query.find("\u{1b}[c").unwrap();
        assert!(probe_pos < zlib_probe_pos);
        assert!(zlib_probe_pos < barrier_pos);
    }

    #[test]
    fn startup_query_asks_for_grapheme_cluster_mode_right_before_the_barrier() {
        for (kitty, theme) in [(true, true), (false, false)] {
            let query = build_startup_query_string(kitty, theme, true);
            assert!(query.ends_with("\u{1b}[?2027$p\u{1b}[c"), "{:?}", query);
            assert_eq!(query.matches("\u{1b}[?2027$p").count(), 1);
        }
    }

    #[test]
    fn startup_query_asks_the_host_for_its_name_before_the_barrier() {
        for (kitty, theme) in [(true, true), (false, false)] {
            let query = build_startup_query_string(kitty, theme, true);
            let name_pos = query.find("\u{1b}[>q").unwrap();
            let barrier_pos = query.find("\u{1b}[c").unwrap();
            assert!(name_pos < barrier_pos, "{:?}", query);
        }
    }

    #[test]
    fn startup_query_does_not_ask_for_the_terminal_name_when_the_host_check_is_off() {
        for (kitty, theme) in [(true, true), (false, false)] {
            let query = build_startup_query_string(kitty, theme, false);
            assert!(!query.contains("\u{1b}[>q"), "{:?}", query);
            assert!(query.ends_with("\u{1b}[c"), "{:?}", query);
        }
    }

    #[test]
    fn startup_query_omits_kitty_probe_when_the_protocol_is_disabled() {
        let query = build_startup_query_string(false, false, true);
        assert!(!query.contains("\u{1b}_G"));
        assert!(query.ends_with("\u{1b}[c"));
        assert!(query.starts_with("\u{1b}[14t\u{1b}[16t"));
    }
}
