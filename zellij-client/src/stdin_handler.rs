use crate::keyboard_parser::{KittyKeyboardParser, KittyParseOutcome};
use crate::os_input_output::{ClientOsApi, STDIN_EOF};
#[cfg(windows)]
use crate::os_input_output_windows::use_vt_path;
use crate::stdin_ansi_parser::{HostReply, PendingPartial, StdinAnsiParser};
#[cfg(windows)]
use crate::stdin_handler_windows::enable_vt_input;
use crate::InputInstruction;
use base64::{prelude::BASE64_STANDARD, Engine};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const LONE_ESC_FLUSH_INTERVAL: Duration = Duration::from_millis(50);
const PARTIAL_REPLY_FLUSH_GUARD: Duration = Duration::from_millis(1000);
use zellij_utils::{
    channels::SenderWithContext,
    shared_memory,
    vendored::termwiz::input::{InputEvent, InputParser},
};

pub(crate) fn stdin_loop(
    mut os_input: Box<dyn ClientOsApi>,
    send_input_instructions: SenderWithContext<InputInstruction>,
    stdin_ansi_parser: Arc<Mutex<StdinAnsiParser>>,
    explicitly_disable_kitty_keyboard_protocol: bool,
    support_kitty_graphics_protocol: bool,
    query_host_theme: bool,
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
    // Removed from shared memory once the probe is answered, or when this loop ends.
    let mut shared_memory_probe: Option<SharedMemoryProbe> = None;
    {
        // On Windows native console, the crossterm event::read() loop
        // reads INPUT_RECORDs via ReadConsoleInput — not raw bytes — so
        // ANSI query responses can never be read on that path.
        #[cfg(windows)]
        let can_query_terminal = use_vt_reader;
        #[cfg(not(windows))]
        let can_query_terminal = true;

        if can_query_terminal {
            shared_memory_probe = support_kitty_graphics_protocol
                .then(SharedMemoryProbe::create)
                .flatten();
            let query_string = build_startup_query_string(
                support_kitty_graphics_protocol,
                query_host_theme,
                shared_memory_probe
                    .as_ref()
                    .map(|probe| probe.name.as_str()),
            );
            {
                let mut stdin_ansi_parser = stdin_ansi_parser.lock().unwrap();
                stdin_ansi_parser.open_own_query_batch();
                stdin_ansi_parser.expect_grapheme_cluster_mode_reply();
                if support_kitty_graphics_protocol {
                    stdin_ansi_parser.expect_kitty_probe_reply();
                    stdin_ansi_parser.expect_kitty_zlib_probe_reply();
                    // without a probe in the batch the Primary DA resolves this negatively
                    stdin_ansi_parser.expect_shared_memory_probe_reply();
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
    let mut reply_in_progress_since: Option<Instant> = None;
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
                            // the process may end without this loop being unwound
                            shared_memory_probe.take();
                            current_buffer.clear();
                            needs_finalization = false;
                            reply_in_progress_since = None;
                            continue;
                        }
                        let mut parse_output = parse_output;
                        if parse_output
                            .replies
                            .iter()
                            .any(|reply| matches!(reply, HostReply::SharedMemorySupport(_)))
                        {
                            confirm_shared_memory_replies(
                                &mut parse_output.replies,
                                shared_memory_probe.as_ref(),
                            );
                            shared_memory_probe.take();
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
                                &mut reply_in_progress_since,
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
                                        &mut reply_in_progress_since,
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
                            &mut reply_in_progress_since,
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
                    let elapsed = reply_in_progress_since
                        .map(|since| since.elapsed())
                        .unwrap_or_default();
                    if elapsed >= PARTIAL_REPLY_FLUSH_GUARD {
                        let drained = stdin_ansi_parser.lock().unwrap().finalize_force();
                        drain_partial_to_keyboard(
                            &mut input_parser,
                            &mut current_buffer,
                            send_input_instructions.clone(),
                            drained,
                        );
                        needs_finalization = false;
                        reply_in_progress_since = None;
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
                    reply_in_progress_since = None;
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
    reply_in_progress_since: &mut Option<Instant>,
) {
    let pending = stdin_ansi_parser.lock().unwrap().pending_partial();
    if fed_termwiz || pending != PendingPartial::None {
        *needs_finalization = true;
    }
    if pending.uses_reply_flush_guard() {
        if reply_in_progress_since.is_none() {
            *reply_in_progress_since = Some(Instant::now());
        }
    } else {
        *reply_in_progress_since = None;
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

/// A one pixel image in shared memory that the host terminal is asked to load. Only a terminal
/// running on this machine, looking at the same shared memory folder as we do, can, which tells
/// us that images can be handed to it through shared memory rather than serialized into the
/// terminal stream. The object has an unguessable name so that nothing else can pre-create or swap
/// it, and is removed when this is dropped (a terminal that loaded it has removed it already).
struct SharedMemoryProbe {
    name: String,
    path: std::path::PathBuf,
}

impl SharedMemoryProbe {
    fn create() -> Option<Self> {
        let name = shared_memory::random_name("zellij-probe");
        let path = shared_memory::path_for(&name)?;
        shared_memory::create_private(&path, &[0, 0, 0]).ok()?;
        Some(SharedMemoryProbe { name, path })
    }
}

impl SharedMemoryProbe {
    /// Whether the terminal has taken the object away, as it has to once it has read it.
    fn consumed(&self) -> bool {
        !self.path.exists()
    }
}

/// A terminal answering the probe with OK has not necessarily read the object (one that is
/// elsewhere, reached over SSH, may answer OK without loading anything). Only trust the answer if
/// the object is gone by then. Without a probe object there is nothing to trust.
fn confirm_shared_memory_replies(replies: &mut [HostReply], probe: Option<&SharedMemoryProbe>) {
    for reply in replies {
        if let HostReply::SharedMemorySupport(local) = reply {
            *local = *local && probe.is_some_and(SharedMemoryProbe::consumed);
        }
    }
}

impl Drop for SharedMemoryProbe {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Build the fire-and-forget host-query batch sent at client startup.
/// The host's replies refine `Screen`'s cached state asynchronously as
/// they arrive; the UI does not block on them.
fn build_startup_query_string(
    support_kitty_graphics_protocol: bool,
    query_host_theme: bool,
    shared_memory_probe_name: Option<&str>,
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
    // <ESC>_Ga=q,i=33,...t=s...<ESC>\\ => probe whether the host terminal reads the shared
    // memory object of that name, ie. runs on this machine (answered as above)
    let kitty_graphics_probe = if support_kitty_graphics_protocol {
        "\u{1b}_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\u{1b}\u{5c}\u{1b}_Ga=q,i=32,s=4,v=4,t=d,f=24,o=z;eJxjYCANAAAAMAAB\u{1b}\u{5c}"
    } else {
        ""
    };
    let shared_memory_probe = shared_memory_probe_name
        .map(|name| {
            format!(
                "\u{1b}_Ga=q,i=33,s=1,v=1,t=s,f=24,S=3;{}\u{1b}\u{5c}",
                BASE64_STANDARD.encode(format!("/{}", name))
            )
        })
        .unwrap_or_default();
    let host_theme_query = if query_host_theme {
        crate::QUERY_HOST_THEME
    } else {
        ""
    };
    format!(
        "{}{}\u{1b}]11;?\u{1b}\u{5c}\u{1b}]10;?\u{1b}\u{5c}\u{1b}[?2026$p{}{}{}\u{1b}[?2027$p\u{1b}[c",
        host_theme_query,
        PIXEL_SIZE_QUERY,
        kitty_graphics_probe,
        shared_memory_probe,
        PROGRAM_STATUS_QUERY
    )
}

pub(crate) const PIXEL_SIZE_QUERY: &str = "\u{1b}[14t\u{1b}[16t";
pub(crate) const PROGRAM_STATUS_QUERY: &str = "\u{1b}]7501;?\u{1b}\u{5c}";

#[cfg(test)]
mod tests {
    use super::{
        build_startup_query_string, confirm_shared_memory_replies, extract_focus_reports,
        realign_current_buffer, InputParser, SharedMemoryProbe, PIXEL_SIZE_QUERY,
    };
    use crate::stdin_ansi_parser::HostReply;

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
        let query = build_startup_query_string(true, false, None);
        assert_eq!(
            query,
            "\u{1b}[14t\u{1b}[16t\u{1b}]11;?\u{1b}\u{5c}\u{1b}]10;?\u{1b}\u{5c}\u{1b}[?2026$p\u{1b}_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\u{1b}\u{5c}\u{1b}_Ga=q,i=32,s=4,v=4,t=d,f=24,o=z;eJxjYCANAAAAMAAB\u{1b}\u{5c}\u{1b}]7501;?\u{1b}\u{5c}\u{1b}[?2027$p\u{1b}[c"
        );
        assert!(
            !query.contains("\u{1b}]4;"),
            "startup query must not contain OSC 4 palette-register probes: {:?}",
            query
        );
    }

    #[test]
    fn startup_query_contains_shared_memory_probe_before_barrier() {
        let query = build_startup_query_string(true, false, Some("zellij-probe-1"));
        let probe = "\u{1b}_Ga=q,i=33,s=1,v=1,t=s,f=24,S=3;L3plbGxpai1wcm9iZS0x\u{1b}\u{5c}";
        let probe_pos = query.find(probe).expect("the probe is in the query");
        assert!(query.find("\u{1b}_Ga=q,i=32,").unwrap() < probe_pos);
        assert!(probe_pos < query.find("\u{1b}[c").unwrap());
        assert!(query.ends_with("\u{1b}[c"));
    }

    #[test]
    fn shared_memory_probe_is_removed_when_dropped() {
        let Some(probe) = SharedMemoryProbe::create() else {
            return;
        };
        let path = probe.path.clone();
        assert!(path.exists());
        drop(probe);
        assert!(!path.exists());
    }

    #[test]
    fn an_ok_answer_is_only_trusted_once_the_probe_object_is_gone() {
        let Some(probe) = SharedMemoryProbe::create() else {
            return;
        };
        let mut replies = vec![HostReply::SharedMemorySupport(true)];
        // answered OK but the object is still there: the terminal did not read it
        confirm_shared_memory_replies(&mut replies, Some(&probe));
        assert!(matches!(replies[0], HostReply::SharedMemorySupport(false)));
        // the terminal read and removed it
        std::fs::remove_file(&probe.path).unwrap();
        let mut replies = vec![HostReply::SharedMemorySupport(true)];
        confirm_shared_memory_replies(&mut replies, Some(&probe));
        assert!(matches!(replies[0], HostReply::SharedMemorySupport(true)));
        // no probe object, nothing to trust
        let mut replies = vec![HostReply::SharedMemorySupport(true)];
        confirm_shared_memory_replies(&mut replies, None);
        assert!(matches!(replies[0], HostReply::SharedMemorySupport(false)));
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
        let query = build_startup_query_string(false, true, None);
        assert!(query.starts_with("\u{1b}[?996n\u{1b}[14t\u{1b}[16t"));
        assert!(query.ends_with("\u{1b}[c"));
    }

    #[test]
    fn startup_query_contains_kitty_probe_before_barrier() {
        let query = build_startup_query_string(true, false, None);
        assert!(query.contains("\u{1b}_Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA\u{1b}\u{5c}"));
        let probe_pos = query.find("\u{1b}_Ga=q,i=31,").unwrap();
        let barrier_pos = query.find("\u{1b}[c").unwrap();
        assert!(probe_pos < barrier_pos);
    }

    #[test]
    fn startup_query_contains_zlib_probe_between_kitty_probe_and_barrier() {
        let query = build_startup_query_string(true, false, None);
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
            let query = build_startup_query_string(kitty, theme, None);
            assert!(query.ends_with("\u{1b}[?2027$p\u{1b}[c"), "{:?}", query);
            assert_eq!(query.matches("\u{1b}[?2027$p").count(), 1);
        }
    }

    #[test]
    fn startup_query_omits_kitty_probe_when_the_protocol_is_disabled() {
        let query = build_startup_query_string(false, false, None);
        assert!(!query.contains("\u{1b}_G"));
        assert!(query.ends_with("\u{1b}[c"));
        assert!(query.starts_with("\u{1b}[14t\u{1b}[16t"));
    }
}
