use crate::input_handler::from_termwiz;
use crate::keyboard_parser::{KittyKeyboardParser, KittyParseOutcome};
use crate::os_input_output::ClientOsApi;
use crate::web_client::types::WEB_IPC_WRITE_BUDGET;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use std::time::Instant;
use zellij_utils::{
    input::{actions::Action, cast_termwiz_key, mouse::MouseEvent},
    ipc::ClientToServerMsg,
    vendored::termwiz::input::{InputEvent, InputParser},
};

/// Write one client message with the web IPC deadline. `Ok` is the only
/// delivered state; a blocked or failed write is logged and dropped.
fn deliver_session_msg(os_input: &dyn ClientOsApi, msg: ClientToServerMsg) {
    let deadline = Instant::now() + WEB_IPC_WRITE_BUDGET;
    if let Err(error) = os_input.try_send_to_server_until(msg, deadline) {
        log::warn!("web client input was not delivered: {error}");
    }
}

/// Per-WebSocket-connection parsing state. Owns the Kitty and termwiz
/// parsers so a CSI / Kitty sequence split across two WebSocket frames
/// resolves on the second frame instead of being dropped or
/// degraded-and-emitted as separate keys.
pub struct StdinSession {
    kitty_parser: KittyKeyboardParser,
    input_parser: InputParser,
    explicitly_disable_kitty_keyboard_protocol: bool,
    /// Set when the last frame left the termwiz parser holding an
    /// ambiguous-but-complete event (e.g. a bare ESC). Cleared by
    /// `finalize` when an idle timeout drains those events.
    pending_finalize: bool,
}

impl StdinSession {
    pub fn new(explicitly_disable_kitty_keyboard_protocol: bool) -> Self {
        StdinSession {
            kitty_parser: KittyKeyboardParser::new(),
            input_parser: InputParser::new(),
            explicitly_disable_kitty_keyboard_protocol,
            pending_finalize: false,
        }
    }

    pub fn pending_finalize(&self) -> bool {
        self.pending_finalize
    }

    /// Clear the pending-finalize flag without draining events. Used
    /// when the WebSocket loop hits an idle timeout but the client
    /// connection has already been removed — there's nowhere to send
    /// the drained events, and leaving the flag set would busy-loop the
    /// idle timer.
    pub fn clear_pending_finalize(&mut self) {
        self.pending_finalize = false;
    }

    /// Drain any ambiguous-but-complete events that termwiz held back
    /// on the previous `parse_stdin` call. Called from the WebSocket
    /// loop after an idle interval with no further frames, mirroring
    /// `stdin_handler::finalize_events`.
    pub fn finalize(&mut self, os_input: &dyn ClientOsApi, mouse_old_event: &mut MouseEvent) {
        let mut events = vec![];
        self.input_parser.parse(
            &[],
            |input_event: InputEvent| {
                events.push(input_event);
            },
            false,
        );
        for input_event in events {
            dispatch_termwiz_event(os_input, mouse_old_event, input_event, &[]);
        }
        self.pending_finalize = false;
    }
}

/// Dispatch a single termwiz `InputEvent` produced by either the live
/// path or the idle finalize path. `raw_bytes` is the byte slice that
/// produced the event in the live path; finalize passes an empty slice
/// because no frame is associated with the drained events.
fn dispatch_termwiz_event(
    os_input: &dyn ClientOsApi,
    mouse_old_event: &mut MouseEvent,
    input_event: InputEvent,
    raw_bytes: &[u8],
) {
    match input_event {
        InputEvent::Key(key_event) => {
            let raw_bytes_vec = raw_bytes.to_vec();
            let key = cast_termwiz_key(key_event.clone(), &raw_bytes_vec, None);
            deliver_session_msg(
                os_input,
                ClientToServerMsg::Key {
                    key: key.clone(),
                    raw_bytes: raw_bytes_vec,
                    is_kitty_keyboard_protocol: false,
                },
            );
        },
        InputEvent::FocusGained => {
            deliver_session_msg(
                os_input,
                ClientToServerMsg::HostTerminalFocusChanged { focused: true },
            );
        },
        InputEvent::FocusLost => {
            deliver_session_msg(
                os_input,
                ClientToServerMsg::HostTerminalFocusChanged { focused: false },
            );
        },
        InputEvent::Mouse(mouse_event) => {
            let mouse_event = from_termwiz(mouse_old_event, mouse_event);
            let action = Action::MouseEvent { event: mouse_event };
            deliver_session_msg(
                os_input,
                ClientToServerMsg::Action {
                    action,
                    terminal_id: None,
                    client_id: None,
                    is_cli_client: false,
                },
            );
        },
        InputEvent::Paste(pasted_text) => {
            // One semantic paste, as the native client sends: the server
            // strips control bytes and refuses held panes and permission
            // prompts. Three raw writes would bypass all of that.
            deliver_session_msg(
                os_input,
                ClientToServerMsg::Action {
                    action: Action::Paste {
                        chars: pasted_text,
                        pane_id: None,
                    },
                    terminal_id: None,
                    client_id: None,
                    is_cli_client: false,
                },
            );
        },
        _ => {
            log::error!("Unsupported event: {:#?}", input_event);
        },
    }
}

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures::{prelude::stream::SplitSink, SinkExt};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use crate::web_client::client_channel::ClientReceiver;

/// How long a single websocket write may take before the peer is considered
/// stuck. Without this a client that stops reading would pin its writer task
/// (and the socket) forever once the kernel buffers are full.
const WEBSOCKET_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

enum WriteOutcome {
    Sent,
    Failed,
    Cancelled,
}

async fn write_unless_cancelled(
    sink: &mut SplitSink<WebSocket, Message>,
    message: Message,
    cancellation_token: &CancellationToken,
) -> WriteOutcome {
    tokio::select! {
        biased;
        _ = cancellation_token.cancelled() => WriteOutcome::Cancelled,
        result = tokio::time::timeout(WEBSOCKET_WRITE_TIMEOUT, sink.send(message)) => match result {
            Ok(Ok(())) => WriteOutcome::Sent,
            _ => WriteOutcome::Failed,
        },
    }
}

pub fn render_to_client(
    mut stdout_channel_rx: ClientReceiver,
    mut frame_channel_rx: ClientReceiver,
    mut client_channel_tx: SplitSink<WebSocket, Message>,
    cancellation_token: CancellationToken,
    should_not_reconnect: Arc<AtomicBool>,
) {
    tokio::spawn(async move {
        loop {
            let message = tokio::select! {
                biased;
                _ = cancellation_token.cancelled() => None,
                result = stdout_channel_rx.recv() => match result {
                    Some(reserved) => Some(reserved),
                    None => break,
                },
                Some(reserved) = frame_channel_rx.recv() => Some(reserved),
            };
            // Keep the byte reservation until this write finishes, fails, or is
            // cancelled. Dequeue alone must not free the budget.
            let Some(reserved) = message else {
                let code = if should_not_reconnect.load(Ordering::Relaxed) {
                    4001u16
                } else {
                    axum::extract::ws::close_code::NORMAL
                };
                let close_frame = CloseFrame {
                    code,
                    reason: "Connection closed".into(),
                };
                // the peer may not be reading, do not wait for it forever
                let _ = tokio::time::timeout(
                    WEBSOCKET_WRITE_TIMEOUT,
                    client_channel_tx.send(Message::Close(Some(close_frame))),
                )
                .await;
                break;
            };
            let (message, _reservation) = reserved.into_parts();
            match write_unless_cancelled(&mut client_channel_tx, message, &cancellation_token).await
            {
                WriteOutcome::Sent => {},
                WriteOutcome::Failed => {
                    cancellation_token.cancel();
                    break;
                },
                // the next pass round the loop sends the close frame
                WriteOutcome::Cancelled => continue,
            }
        }
    });
}

pub fn send_control_messages_to_client(
    mut control_channel_rx: ClientReceiver,
    mut socket_channel_tx: SplitSink<WebSocket, Message>,
    cancellation_token: CancellationToken,
) {
    tokio::spawn(async move {
        while let Some(reserved) = control_channel_rx.recv().await {
            let (message, _reservation) = reserved.into_parts();
            let write =
                tokio::time::timeout(WEBSOCKET_WRITE_TIMEOUT, socket_channel_tx.send(message));
            if !matches!(write.await, Ok(Ok(()))) {
                cancellation_token.cancel();
                break;
            }
        }
    });
}

pub fn parse_stdin(
    buf: &[u8],
    os_input: Box<dyn ClientOsApi>,
    mouse_old_event: &mut MouseEvent,
    session: &mut StdinSession,
) {
    if !session.explicitly_disable_kitty_keyboard_protocol {
        match session.kitty_parser.feed(buf) {
            KittyParseOutcome::Complete(key_with_modifier) => {
                deliver_session_msg(
                    &*os_input,
                    ClientToServerMsg::Key {
                        key: key_with_modifier.clone(),
                        raw_bytes: buf.to_vec(),
                        is_kitty_keyboard_protocol: true,
                    },
                );
                return;
            },
            KittyParseOutcome::Incomplete | KittyParseOutcome::NoMatch => {},
        }
    }

    // maybe_more = true so termwiz buffers ambiguous prefixes across
    // WebSocket frames; the WebSocket loop calls `session.finalize`
    // after an idle interval to drain any remaining ambiguous events.
    let maybe_more = true;
    let mut events = vec![];
    session.input_parser.parse(
        buf,
        |input_event: InputEvent| {
            events.push(input_event);
        },
        maybe_more,
    );

    // A message that holds a paste, or leaves one in progress, is not the
    // bytes of any key in it: those would reach the pane unfiltered, ahead
    // of the semantic paste. Its keys are encoded from their values.
    let holds_paste = session.input_parser.is_pasting()
        || events
            .iter()
            .any(|event| matches!(event, InputEvent::Paste(_)));
    let single_event = events.len() == 1;
    for (_i, input_event) in events.into_iter().enumerate() {
        match input_event {
            InputEvent::Key(key_event) => {
                use zellij_utils::vendored::termwiz::input::{
                    KeyCode, KeyCodeEncodeModes, KeyboardEncoding, Modifiers,
                };
                // For multi-event buffers (e.g. IME composition), avoid
                // duplicating the full buffer for each unmodified Char event.
                // Non-Char or modified keys still use the original buffer,
                // unless it holds a paste.
                let raw_bytes = match (&key_event.key, key_event.modifiers) {
                    _ if single_event && !holds_paste => buf.to_vec(),
                    (KeyCode::Char(c), m) if m == Modifiers::NONE => {
                        let mut char_buf = [0u8; 4];
                        c.encode_utf8(&mut char_buf).as_bytes().to_vec()
                    },
                    _ if !holds_paste => buf.to_vec(),
                    (key, modifiers) => key
                        .encode(
                            modifiers,
                            KeyCodeEncodeModes {
                                encoding: KeyboardEncoding::Xterm,
                                application_cursor_keys: false,
                                newline_mode: false,
                                modify_other_keys: None,
                            },
                            true,
                        )
                        .map(String::into_bytes)
                        .unwrap_or_default(),
                };
                // An encoded key is identified by its value alone, as on the
                // idle path: its synthesized bytes could read as another key.
                let key_bytes: &[u8] = if holds_paste { &[] } else { &raw_bytes };
                let key = cast_termwiz_key(key_event.clone(), key_bytes, None);
                deliver_session_msg(
                    &*os_input,
                    ClientToServerMsg::Key {
                        key: key.clone(),
                        raw_bytes,
                        is_kitty_keyboard_protocol: false,
                    },
                );
            },
            other => {
                dispatch_termwiz_event(&*os_input, mouse_old_event, other, buf);
            },
        }
    }

    session.pending_finalize = true;
}

#[cfg(test)]
mod tests {
    use super::parse_stdin;
    use crate::os_input_output::ClientOsApi;
    use std::io::{BufRead, Cursor, Write};
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use zellij_utils::{
        data::Palette,
        errors::ErrorContext,
        input::mouse::MouseEvent,
        ipc::{ClientToServerMsg, ServerToClientMsg},
        pane_size::Size,
    };

    #[derive(Clone, Debug, Default)]
    struct RecordingOsInput {
        sent_messages: Arc<Mutex<Vec<ClientToServerMsg>>>,
    }

    impl RecordingOsInput {
        fn take_sent_messages(&self) -> Vec<ClientToServerMsg> {
            self.sent_messages.lock().unwrap().clone()
        }
    }

    impl ClientOsApi for RecordingOsInput {
        fn get_terminal_size(&self) -> Size {
            Size::default()
        }
        fn set_raw_mode(&mut self) {}
        fn unset_raw_mode(&self) -> Result<(), std::io::Error> {
            Ok(())
        }
        fn get_stdout_writer(&self) -> Box<dyn Write> {
            Box::new(std::io::sink())
        }
        fn get_stdin_reader(&self) -> Box<dyn BufRead> {
            Box::new(Cursor::new(Vec::<u8>::new()))
        }
        fn update_session_name(&mut self, _new_session_name: String) {}
        fn read_from_stdin(&mut self) -> Result<Vec<u8>, &'static str> {
            Ok(vec![])
        }
        fn box_clone(&self) -> Box<dyn ClientOsApi> {
            Box::new(self.clone())
        }
        fn send_to_server(&self, msg: ClientToServerMsg) {
            self.sent_messages.lock().unwrap().push(msg);
        }
        fn recv_from_server(&self) -> Option<(ServerToClientMsg, ErrorContext)> {
            None
        }
        fn handle_signals(
            &self,
            _sigwinch_cb: Box<dyn Fn()>,
            _quit_cb: Box<dyn Fn()>,
            _resize_receiver: Option<std::sync::mpsc::Receiver<()>>,
        ) {
        }
        fn connect_to_server(&self, _path: &Path) -> std::io::Result<()> {
            Ok(())
        }
        fn load_palette(&self) -> Palette {
            Palette::default()
        }
        fn enable_mouse(&self) -> anyhow::Result<()> {
            Ok(())
        }
        fn disable_mouse(&self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_browser_paste_is_one_semantic_paste() {
        assert_eq!(
            keys_and_pastes(&[b"\x1b[200~echo one\x03\recho two\r\x1b[201~"]),
            (vec![], vec!["echo one\x03\recho two\r".to_string()])
        );
    }

    /// Feeds `messages` to one session in order, then goes idle, and returns
    /// the raw bytes of each key sent and the text of each semantic paste.
    fn keys_and_pastes(messages: &[&[u8]]) -> (Vec<Vec<u8>>, Vec<String>) {
        let os_input = RecordingOsInput::default();
        let mut mouse_old_event = MouseEvent::new();
        let mut session = super::StdinSession::new(false);
        for message in messages {
            parse_stdin(
                message,
                Box::new(os_input.clone()),
                &mut mouse_old_event,
                &mut session,
            );
        }
        session.finalize(&os_input, &mut mouse_old_event);
        let mut keys = vec![];
        let mut pastes = vec![];
        for message in os_input.take_sent_messages() {
            match message {
                ClientToServerMsg::Key { raw_bytes, .. } => keys.push(raw_bytes),
                ClientToServerMsg::Action {
                    action: zellij_utils::input::actions::Action::Paste { chars, .. },
                    ..
                } => pastes.push(chars),
                other => panic!("unexpected message {other:?}"),
            }
        }
        (keys, pastes)
    }

    #[test]
    fn a_key_never_takes_the_bytes_of_a_paste() {
        // (messages, raw bytes of the one key)
        let cases: &[(&[&[u8]], &[u8])] = &[
            // A pending Escape, then a paste whole or split.
            (&[b"\x1b", b"\x1b[200~a\x03bc\x1b[201~"], b"\x1b"),
            (&[b"\x1b", b"\x1b[200~a\x03bc", b"\x1b[201~"], b"\x1b"),
            (&[b"\x1b", b"\x1b[2", b"00~a\x03bc", b"\x1b[201~"], b"\x1b"),
            // A typed key and the start of a paste in one message.
            (&[b"x\x1b[200~a\x03bc", b"\x1b[201~"], b"x"),
            (&[b"x\x1b[200~", b"a\x03bc\x1b[201~"], b"x"),
            // A typed key right after a paste.
            (&[b"\x1b[200~a\x03bc\x1b[201~y"], b"y"),
            // A legacy Alt+[, pending until the paste starts.
            (&[b"\x1b[", b"\x1b[200~a\x03bc", b"\x1b[201~"], b"\x1b["),
            // A modifyOtherKeys Escape, held while termwiz checks for Alt.
            (&[b"\x1b[27;1;27~\x1b", b"[200~a\x03bc\x1b[201~"], b"\x1b"),
        ];
        for (messages, key) in cases {
            assert_eq!(
                keys_and_pastes(messages),
                (vec![key.to_vec()], vec!["a\x03bc".to_string()]),
                "messages {messages:?}"
            );
        }
    }

    #[test]
    fn ime_multi_char_input_uses_per_char_raw_bytes() {
        let os_input = RecordingOsInput::default();
        let mut mouse_old_event = MouseEvent::new();
        let mut session = super::StdinSession::new(false);

        parse_stdin(
            "你好".as_bytes(),
            Box::new(os_input.clone()),
            &mut mouse_old_event,
            &mut session,
        );

        let sent_messages = os_input.take_sent_messages();
        assert_eq!(sent_messages.len(), 2);

        let raw_bytes: Vec<Vec<u8>> = sent_messages
            .into_iter()
            .map(|message| match message {
                ClientToServerMsg::Key { raw_bytes, .. } => raw_bytes,
                other => panic!("expected key message, got {other:?}"),
            })
            .collect();

        assert_eq!(
            raw_bytes,
            vec!["你".as_bytes().to_vec(), "好".as_bytes().to_vec()]
        );
    }

    #[test]
    fn single_char_input_keeps_original_raw_bytes() {
        let os_input = RecordingOsInput::default();
        let mut mouse_old_event = MouseEvent::new();
        let mut session = super::StdinSession::new(false);

        parse_stdin(
            "a".as_bytes(),
            Box::new(os_input.clone()),
            &mut mouse_old_event,
            &mut session,
        );

        let sent_messages = os_input.take_sent_messages();
        assert_eq!(sent_messages.len(), 1);

        match &sent_messages[0] {
            ClientToServerMsg::Key { raw_bytes, .. } => {
                assert_eq!(raw_bytes, &b"a".to_vec());
            },
            other => panic!("expected key message, got {other:?}"),
        }
    }

    /// Cross-frame fragmentation regression. Under WebSocket transport,
    /// a single ANSI sequence routinely arrives split across two frames.
    /// The per-connection `StdinSession` must keep parser state across
    /// `parse_stdin` calls so a Kitty CSI sequence that crosses a frame
    /// boundary still resolves on the second frame.
    #[test]
    fn fragmented_kitty_sequence_resolves_across_frames() {
        use zellij_utils::data::{BareKey, KeyWithModifier};
        let os_input = RecordingOsInput::default();
        let mut mouse_old_event = MouseEvent::new();
        let mut session = super::StdinSession::new(false);

        // Frame 1: prefix only — incomplete.
        parse_stdin(
            b"\x1b[97;",
            Box::new(os_input.clone()),
            &mut mouse_old_event,
            &mut session,
        );
        assert!(
            os_input.take_sent_messages().is_empty(),
            "incomplete Kitty prefix must not emit a key on frame 1"
        );

        // Frame 2: completes the sequence — Kitty parser emits.
        parse_stdin(
            b"5u",
            Box::new(os_input.clone()),
            &mut mouse_old_event,
            &mut session,
        );
        let sent = os_input.take_sent_messages();
        assert_eq!(
            sent.len(),
            1,
            "exactly one Kitty key event after both frames; got {:?}",
            sent
        );
        match &sent[0] {
            ClientToServerMsg::Key {
                key,
                is_kitty_keyboard_protocol,
                ..
            } => {
                assert!(*is_kitty_keyboard_protocol);
                assert_eq!(
                    *key,
                    KeyWithModifier::new(BareKey::Char('a')).with_ctrl_modifier()
                );
            },
            other => panic!("expected Key message, got {other:?}"),
        }
    }

    #[test]
    fn focus_reports_are_not_typed_into_the_session() {
        let os_input = RecordingOsInput::default();
        let mut mouse_old_event = MouseEvent::new();
        let mut session = super::StdinSession::new(false);

        parse_stdin(
            b"\x1b[O",
            Box::new(os_input.clone()),
            &mut mouse_old_event,
            &mut session,
        );
        parse_stdin(
            b"\x1b[I",
            Box::new(os_input.clone()),
            &mut mouse_old_event,
            &mut session,
        );

        let sent = os_input.take_sent_messages();
        assert_eq!(
            sent,
            vec![
                ClientToServerMsg::HostTerminalFocusChanged { focused: false },
                ClientToServerMsg::HostTerminalFocusChanged { focused: true },
            ],
            "focus reports must become focus messages, never key events"
        );
    }

    #[test]
    fn fragmented_focus_report_resolves_across_frames() {
        let os_input = RecordingOsInput::default();
        let mut mouse_old_event = MouseEvent::new();
        let mut session = super::StdinSession::new(false);

        parse_stdin(
            b"\x1b[",
            Box::new(os_input.clone()),
            &mut mouse_old_event,
            &mut session,
        );
        assert!(
            os_input.take_sent_messages().is_empty(),
            "an incomplete focus report must not emit anything on frame 1"
        );

        parse_stdin(
            b"I",
            Box::new(os_input.clone()),
            &mut mouse_old_event,
            &mut session,
        );
        assert_eq!(
            os_input.take_sent_messages(),
            vec![ClientToServerMsg::HostTerminalFocusChanged { focused: true }],
        );
    }

    /// Plain printable bytes that aren't a Kitty sequence must NOT be
    /// trapped in the long-lived Kitty parser. After `feed()` returns
    /// `NoMatch` and resets, the bytes flow through the termwiz path
    /// and reach the server as ordinary key events.
    #[test]
    fn non_kitty_bytes_pass_through_to_termwiz_path() {
        let os_input = RecordingOsInput::default();
        let mut mouse_old_event = MouseEvent::new();
        let mut session = super::StdinSession::new(false);

        parse_stdin(
            b"ab",
            Box::new(os_input.clone()),
            &mut mouse_old_event,
            &mut session,
        );

        let sent = os_input.take_sent_messages();
        // Two Char events ('a', 'b'), both via the termwiz path.
        assert_eq!(sent.len(), 2);
        for msg in &sent {
            match msg {
                ClientToServerMsg::Key {
                    is_kitty_keyboard_protocol,
                    ..
                } => assert!(!*is_kitty_keyboard_protocol),
                other => panic!("expected Key, got {other:?}"),
            }
        }
    }
}
