//! Unit tests for the continuous host-reply parser.

use super::{schedule_forward_timeout, HostReply, PendingPartial, StdinAnsiParser};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TEXT_AREA_QUERY: &[u8] = b"\x1b[14t";
const CHARACTER_CELL_QUERY: &[u8] = b"\x1b[16t";
const FOREGROUND_QUERY: &[u8] = b"\x1b]10;?\x1b\\";
const BACKGROUND_QUERY: &[u8] = b"\x1b]11;?\x1b\\";
const GRAPHEME_CLUSTER_QUERY: &[u8] = b"\x1b[?2027$p";
type MatchingReplyCase<'a> = (&'a [u8], &'a [u8], fn(&HostReply) -> bool, &'a str);

/// Helper: collect replies and residue from a single `feed` call.
fn feed_once(parser: &mut StdinAnsiParser, bytes: &[u8]) -> (Vec<HostReply>, Vec<u8>) {
    let out = parser.feed(bytes);
    (out.replies, out.residue)
}

#[test]
fn pixel_dimensions_text_area_reply() {
    // CSI 4 ; H ; W t
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b[4;720;1280t");
    assert!(
        residue.is_empty(),
        "pixel-dim reply should be fully consumed"
    );
    assert_eq!(replies.len(), 1);
    match &replies[0] {
        HostReply::PixelDimensions(pd) => {
            let tas = pd.text_area_size.expect("text area size");
            assert_eq!(tas.height, 720);
            assert_eq!(tas.width, 1280);
            assert!(pd.character_cell_size.is_none());
        },
        other => panic!("unexpected reply: {:?}", other),
    }
}

#[test]
fn pixel_dimensions_character_cell_reply() {
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b[6;18;9t");
    assert!(residue.is_empty());
    match &replies[0] {
        HostReply::PixelDimensions(pd) => {
            let ccs = pd.character_cell_size.expect("cell size");
            assert_eq!(ccs.height, 18);
            assert_eq!(ccs.width, 9);
        },
        other => panic!("unexpected reply: {:?}", other),
    }
}

#[test]
fn background_color_reply() {
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b]11;rgb:0000/0000/0000\x1b\\");
    assert!(residue.is_empty());
    match &replies[0] {
        HostReply::BackgroundColor(s) => assert_eq!(s, "rgb:0000/0000/0000"),
        other => panic!("unexpected reply: {:?}", other),
    }
}

#[test]
fn foreground_color_reply() {
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\");
    assert!(residue.is_empty());
    match &replies[0] {
        HostReply::ForegroundColor(s) => assert_eq!(s, "rgb:ffff/ffff/ffff"),
        other => panic!("unexpected reply: {:?}", other),
    }
}

#[test]
fn color_register_reply() {
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b]4;5;rgb:8080/8080/8080\x1b\\");
    assert!(residue.is_empty());
    match &replies[0] {
        HostReply::ColorRegisters(regs) => {
            assert_eq!(regs.len(), 1);
            assert_eq!(regs[0].0, 5);
            assert_eq!(regs[0].1, "rgb:8080/8080/8080");
        },
        other => panic!("unexpected reply: {:?}", other),
    }
}

#[test]
fn synchronized_output_supported_reply() {
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b[?2026;1$y");
    assert!(residue.is_empty());
    match &replies[0] {
        HostReply::SynchronizedOutput(Some(_)) => {},
        other => panic!("unexpected reply: {:?}", other),
    }
}

#[test]
fn keyboard_residue_passes_through_unchanged() {
    // Arrow key escape sequence is NOT a whitelisted CSI report (final
    // byte 'A'), so it must survive as keyboard residue verbatim.
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b[A");
    assert!(replies.is_empty());
    assert_eq!(residue, b"\x1b[A");
}

#[test]
fn mixed_keyboard_and_reply_extracts_both_cleanly() {
    // Arrow keys bracketing a pixel-dim reply — residue should be just
    // the arrow-key bytes, reply should be classified.
    let mut parser = StdinAnsiParser::new();
    let mut input = Vec::new();
    input.extend_from_slice(b"\x1b[A");
    input.extend_from_slice(b"\x1b[4;720;1280t");
    input.extend_from_slice(b"\x1b[B");
    let (replies, residue) = feed_once(&mut parser, &input);
    assert_eq!(replies.len(), 1);
    matches!(replies[0], HostReply::PixelDimensions(_));
    assert_eq!(residue, b"\x1b[A\x1b[B");
}

#[test]
fn unterminated_osc_within_single_chunk_is_buffered() {
    // An OSC that never terminates within a chunk is held in the
    // partial-OSC buffer for the next call to complete; nothing leaks
    // into residue. This is the cross-chunk-aware replacement for the
    // pre-fix behaviour where unterminated OSC bytes fell through to
    // residue and surfaced as spurious keypresses.
    let mut parser = StdinAnsiParser::new();
    let (_replies, residue) = feed_once(&mut parser, b"\x1b]10;partial");
    assert!(
        residue.is_empty(),
        "unterminated OSC must be buffered, not leaked to residue: {:?}",
        residue
    );
}

#[test]
fn forwarding_window_accumulates_and_barrier_closes() {
    let mut parser = StdinAnsiParser::new();
    parser.open_forward(42, BACKGROUND_QUERY);
    // Feed an OSC 11 reply, then the Primary-DA barrier. Use color
    // bytes that do NOT contain `c` so the barrier-absence assertion
    // below can use a simple byte search.
    let mut chunk = Vec::new();
    chunk.extend_from_slice(b"\x1b]11;rgb:aaaa/bbbb/dddd\x1b\\");
    chunk.extend_from_slice(b"\x1b[?65;1c");
    let out = parser.feed(&chunk);
    // OSC 11 was classified (double-dispatch), and the barrier itself
    // advertises the host's sixel capability.
    assert_eq!(out.replies.len(), 2);
    matches!(out.replies[0], HostReply::BackgroundColor(_));
    matches!(out.replies[1], HostReply::SixelSupport(false));
    // Barrier closed the window, producing a completed forward.
    let (token, reply_bytes) = out
        .completed_forward
        .expect("barrier should close the window");
    assert_eq!(token, 42);
    // Reply bytes should contain the OSC 11 (re-serialized) but NOT the
    // barrier reply itself.
    assert!(
        reply_bytes.windows(5).any(|w| w == b"]11;r"),
        "OSC 11 should be in the forwarded buffer: {:?}",
        reply_bytes
    );
    assert!(
        !reply_bytes.contains(&b'c'),
        "Primary-DA barrier (final byte 'c') must not appear in forwarded reply"
    );
    // Slot released.
    assert!(parser.active_forward_token().is_none());
}

#[test]
fn unrelated_osc_between_forwarded_query_and_barrier_is_not_forwarded() {
    // Scenario: host emits a stray OSC 10 between the app's OSC 11 query
    // and the barrier. Both replies should update Zellij's cached state,
    // but only the OSC 11 answer belongs in the pane's forwarded buffer
    let mut parser = StdinAnsiParser::new();
    parser.open_forward(7, BACKGROUND_QUERY);
    let mut chunk = Vec::new();
    chunk.extend_from_slice(b"\x1b]11;rgb:1111/1111/1111\x1b\\");
    chunk.extend_from_slice(b"\x1b]10;rgb:2222/2222/2222\x1b\\");
    chunk.extend_from_slice(b"\x1b[c");
    let out = parser.feed(&chunk);
    assert_eq!(out.replies.len(), 2);
    let (token, reply_bytes) = out.completed_forward.unwrap();
    assert_eq!(token, 7);
    // Only the reply matching the pane's query is present
    assert!(reply_bytes.windows(4).any(|w| w == b"]11;"));
    assert!(!reply_bytes.windows(4).any(|w| w == b"]10;"));
}

#[test]
fn attach_startup_replies_do_not_leak_into_forwarded_pane_reply() {
    // Exact shape from the Windows Terminal -> SSH attach trace for #5365
    // The first stdin read ended after the ESC[ prefix of the cell-size
    // response. The pane's OSC 10 forwarding window opened before the rest
    // of the startup reply batch arrived
    let mut parser = StdinAnsiParser::new();
    let first = parser.feed(b"\x1b[4;1160;2220t\x1b[");
    assert_eq!(first.replies.len(), 1);
    assert!(first.has_partial_state);
    assert!(first.residue.is_empty());

    parser.open_forward(5365, FOREGROUND_QUERY);

    let mut second_chunk = Vec::new();
    second_chunk.extend_from_slice(b"6;20;10t");
    second_chunk.extend_from_slice(b"\x1b]11;rgb:1111/1111/1111\x1b\\");
    // Delayed response to Zellij's own startup OSC 10 query; it has the
    // right type, but the later response to the pane's query must replace it
    second_chunk.extend_from_slice(b"\x1b]10;rgb:2222/2222/2222\x1b\\");
    second_chunk.extend_from_slice(b"\x1b[?2026;2$y");
    second_chunk.extend_from_slice(b"\x1b]10;rgb:3333/3333/3333\x1b\\");
    second_chunk.extend_from_slice(b"\x1b[?65;1c");

    let out = parser.feed(&second_chunk);
    assert_eq!(
        out.replies.len(),
        6,
        "all recognised host replies must still update Zellij's cache"
    );
    assert!(out.residue.is_empty());
    let (token, reply_bytes) = out
        .completed_forward
        .expect("Primary-DA barrier must complete the pane forward");
    assert_eq!(token, 5365);
    assert_eq!(
        reply_bytes, b"\x1b]10;rgb:3333/3333/3333\x1b\\",
        "the pane must receive only the reply to its own OSC 10 query"
    );
    assert!(parser.active_forward_token().is_none());
}

#[test]
fn double_dispatch_without_active_forward_still_emits_reply() {
    let mut parser = StdinAnsiParser::new();
    // No open_forward — reply should still be classified.
    let out = parser.feed(b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\");
    assert_eq!(out.replies.len(), 1);
    matches!(out.replies[0], HostReply::BackgroundColor(_));
    assert!(out.completed_forward.is_none());
}

#[test]
fn timeout_flushes_accumulated_bytes() {
    let mut parser = StdinAnsiParser::new();
    parser.open_forward(99, BACKGROUND_QUERY);
    let out = parser.feed(b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\");
    assert!(out.completed_forward.is_none(), "no barrier yet");
    assert!(parser.active_forward_token() == Some(99));
    // Simulate timeout firing on the watcher.
    let flushed = parser.close_forward_on_timeout(99);
    let (token, bytes) = flushed.expect("timeout flush should produce a payload");
    assert_eq!(token, 99);
    assert!(bytes.windows(4).any(|w| w == b"]11;"));
    assert!(parser.active_forward_token().is_none());
}

#[test]
fn stale_token_timeout_does_nothing() {
    let mut parser = StdinAnsiParser::new();
    parser.open_forward(1, BACKGROUND_QUERY);
    // Ask to timeout a different token — nothing happens.
    assert!(parser.close_forward_on_timeout(999).is_none());
    assert_eq!(parser.active_forward_token(), Some(1));
}

#[test]
fn fragmented_osc_does_not_leak_into_residue() {
    let full = b"\x1b]11;rgb:0000/0000/0000\x1b\\";
    for split in 1..full.len() {
        let mut p = StdinAnsiParser::new();
        let r1 = p.feed(&full[..split]);
        let r2 = p.feed(&full[split..]);
        assert!(
            r1.residue.is_empty(),
            "split at {}: chunk 1 residue should be empty, got {:?}",
            split,
            r1.residue
        );
        assert!(
            r2.residue.is_empty(),
            "split at {}: chunk 2 residue should be empty, got {:?}",
            split,
            r2.residue
        );
        assert_eq!(
            r1.replies.len() + r2.replies.len(),
            1,
            "split at {}: exactly one reply across both chunks",
            split
        );
    }
}

#[test]
fn fragmented_csi_report_does_not_leak() {
    // Pixel-dimensions reply (final byte 't').
    let full = b"\x1b[4;800;1200t";
    for split in 1..full.len() {
        let mut p = StdinAnsiParser::new();
        let r1 = p.feed(&full[..split]);
        let r2 = p.feed(&full[split..]);
        assert!(
            r1.residue.is_empty(),
            "split at {}: c1 residue {:?}",
            split,
            r1.residue
        );
        assert!(
            r2.residue.is_empty(),
            "split at {}: c2 residue {:?}",
            split,
            r2.residue
        );
        assert_eq!(r1.replies.len() + r2.replies.len(), 1);
    }
}

#[test]
fn fragmented_osc_byte_by_byte() {
    // Every byte in its own chunk — the worst case.
    let full = b"\x1b]11;rgb:abcd/ef01/2345\x1b\\";
    let mut p = StdinAnsiParser::new();
    let mut total_replies = 0;
    for &b in full {
        let out = p.feed(&[b]);
        assert!(out.residue.is_empty(), "byte 0x{:02x} leaked to residue", b);
        total_replies += out.replies.len();
    }
    assert_eq!(total_replies, 1);
}

#[test]
fn lone_trailing_esc_is_buffered_then_finalized_as_residue() {
    // A bare ESC byte at the tail of a chunk could be the start of an
    // OSC or CSI host-reply that's been fragmented at the ESC
    // boundary, so `feed` parks it under partial state instead of
    // leaking it as a keyboard residue. But the byte must not stay
    // parked forever — `finalize()` is the idle drain that releases
    // it back to the keyboard parser when no follow-up arrives.
    let mut p = StdinAnsiParser::new();
    let out = p.feed(b"\x1b");
    assert!(
        out.residue.is_empty(),
        "lone ESC must not leak immediately: {:?}",
        out.residue
    );
    assert!(
        out.has_partial_state,
        "lone ESC must mark has_partial_state so the caller schedules a finalize tick"
    );
    assert_eq!(p.pending_partial(), PendingPartial::LoneEsc);
    let drained = p.finalize_fast_partial();
    assert_eq!(
        drained,
        vec![0x1b],
        "finalize must release the parked ESC as keyboard residue"
    );
    // Subsequent finalize is a no-op once the parker is empty.
    assert!(p.finalize_fast_partial().is_empty());
    assert_eq!(p.pending_partial(), PendingPartial::None);
}

#[test]
fn fragmented_osc_does_not_finalize_partial() {
    // Inverse case: a real fragmented host-reply (ESC then `]...`
    // arrived in two chunks with no idle between them) must NOT be
    // released by finalize. The key signal is timing — if the second
    // chunk arrives quickly enough the idle path is never taken, and
    // the OSC completes normally. We exercise that order here.
    let full = b"\x1b]11;rgb:0000/0000/0000\x1b\\";
    let mut p = StdinAnsiParser::new();
    let r1 = p.feed(&full[..1]);
    assert!(r1.residue.is_empty());
    assert!(r1.has_partial_state);
    let r2 = p.feed(&full[1..]);
    assert!(r2.residue.is_empty(), "tail must complete the OSC");
    assert_eq!(r1.replies.len() + r2.replies.len(), 1);
    assert!(
        p.finalize_force().is_empty(),
        "no partial left after completion"
    );
}

#[test]
fn partial_osc_overflow_falls_back_to_residue() {
    // An unterminated OSC larger than the cap must not grow memory
    // unbounded. After the cap is hit the buffered bytes flush to
    // residue and parsing resumes from a clean state.
    let mut p = StdinAnsiParser::new();
    let _ = p.feed(b"\x1b]52;c;");
    let chunk = vec![b'A'; 64 * 1024];
    let mut total_residue = 0usize;
    for _ in 0..20 {
        let out = p.feed(&chunk);
        total_residue += out.residue.len();
    }
    assert!(
        total_residue > 0,
        "overflowed partial buffer should flush to residue, not silently grow"
    );
}

#[test]
fn osc_99_routes_into_desktop_notifications() {
    // OSC 99 is the desktop-notification response. It must surface in
    // ParseOutput.desktop_notifications (where the stdin handler routes
    // it as InputInstruction::DesktopNotificationResponse), NOT in
    // residue (which would never reach the keyboard parser anyway,
    // since the scrubber strips OSC bytes).
    let mut p = StdinAnsiParser::new();
    let out = p.feed(b"\x1b]99;notification body\x1b\\");
    assert!(out.residue.is_empty(), "OSC 99 must not leak to residue");
    assert!(out.replies.is_empty(), "OSC 99 is not a HostReply variant");
    assert_eq!(out.desktop_notifications.len(), 1);
    assert_eq!(out.desktop_notifications[0], b"notification body".to_vec());
}

#[test]
fn osc_99_does_not_leak_into_an_open_forwarding_window() {
    let mut parser = StdinAnsiParser::new();
    parser.open_forward(7, BACKGROUND_QUERY);
    let mut chunk = Vec::new();
    chunk.extend_from_slice(b"\x1b]99;i=p1.myid;\x1b\\");
    chunk.extend_from_slice(b"\x1b]11;rgb:1111/1111/1111\x1b\\");
    chunk.extend_from_slice(b"\x1b[c");
    let out = parser.feed(&chunk);
    assert_eq!(out.desktop_notifications.len(), 1);
    let (token, reply_bytes) = out.completed_forward.unwrap();
    assert_eq!(token, 7);
    assert!(
        reply_bytes.windows(4).any(|w| w == b"]11;"),
        "the reply the pane asked for is forwarded: {:?}",
        reply_bytes
    );
    assert!(
        !reply_bytes.windows(4).any(|w| w == b"]99;"),
        "the notification response is not: {:?}",
        reply_bytes
    );
}

#[test]
fn fragmented_osc_99_emits_one_notification() {
    // Cross-chunk regression: OSC 99 split across two feed() calls
    // must still emit exactly one notification, with no leak into
    // residue.
    let full = b"\x1b]99;hello world\x1b\\";
    for split in 1..full.len() {
        let mut p = StdinAnsiParser::new();
        let r1 = p.feed(&full[..split]);
        let r2 = p.feed(&full[split..]);
        assert!(r1.residue.is_empty(), "split at {}: c1 residue", split);
        assert!(r2.residue.is_empty(), "split at {}: c2 residue", split);
        let total = r1.desktop_notifications.len() + r2.desktop_notifications.len();
        assert_eq!(total, 1, "split at {}: exactly one notification", split);
    }
}

#[test]
fn malformed_osc_still_does_not_eat_following_keyboard_bytes() {
    // Pre-existing invariant. An unterminated OSC followed (in a later
    // chunk) by plain keyboard input — the keyboard input must reach
    // residue intact once the OSC closes via proper flush.
    let mut p = StdinAnsiParser::new();
    let _ = p.feed(b"\x1b]10;partial");
    let _ = p.feed(b"\x1b\\");
    let out = p.feed(b"hello");
    assert_eq!(out.residue, b"hello");
}

#[test]
fn cross_chunk_osc_assembles_across_feeds() {
    // An OSC 11 reply split across two `feed()` calls. The inner
    // `InputParser` buffers OSC state across calls, so the second
    // chunk's terminator completes the sequence and the parser
    // emits a single classified reply. The first chunk produces no
    // reply; what lands in residue on the first chunk is byte-level
    // scrubber behaviour and intentionally not pinned here (see the
    // follow-up chunked_residue tests for those shapes).
    let mut parser = StdinAnsiParser::new();
    let first = parser.feed(b"\x1b]11;rgb:ffff/");
    assert!(
        first.replies.is_empty(),
        "first chunk must not classify a reply yet: {:?}",
        first.replies
    );

    let second = parser.feed(b"ffff/ffff\x1b\\");
    assert_eq!(
        second.replies.len(),
        1,
        "second chunk completes the OSC; parser emits one reply: {:?}",
        second.replies
    );
    match &second.replies[0] {
        HostReply::BackgroundColor(s) => assert_eq!(s, "rgb:ffff/ffff/ffff"),
        other => panic!("expected BackgroundColor, got {:?}", other),
    }
}

#[test]
fn matching_reply_matrix_with_forward_active() {
    // Pixel and color replies update both cached state and the pane's buffer
    // Mode 2027 has separate ownership tests because pane replies must not
    // update Zellij's startup capability state
    let cases: Vec<MatchingReplyCase<'_>> = vec![
        (
            FOREGROUND_QUERY,
            b"\x1b]10;rgb:1111/2222/3333\x1b\\",
            |r| matches!(r, HostReply::ForegroundColor(_)),
            "OSC 10",
        ),
        (
            b"\x1b]4;9;?\x1b\\",
            b"\x1b]4;9;rgb:4444/5555/6666\x1b\\",
            |r| matches!(r, HostReply::ColorRegisters(_)),
            "OSC 4",
        ),
        (
            TEXT_AREA_QUERY,
            b"\x1b[4;720;1280t",
            |r| matches!(r, HostReply::PixelDimensions(_)),
            "CSI 14t reply",
        ),
        (
            CHARACTER_CELL_QUERY,
            b"\x1b[6;18;9t",
            |r| matches!(r, HostReply::PixelDimensions(_)),
            "CSI 16t reply",
        ),
    ];
    for (query, bytes, is_expected_variant, label) in cases {
        let mut parser = StdinAnsiParser::new();
        parser.open_forward(11, query);
        let out = parser.feed(bytes);
        assert_eq!(
            out.replies.len(),
            1,
            "{}: should classify exactly one reply (got {:?})",
            label,
            out.replies
        );
        assert!(
            is_expected_variant(&out.replies[0]),
            "{}: wrong variant {:?}",
            label,
            out.replies[0]
        );
        assert!(
            out.completed_forward.is_none(),
            "{}: no barrier yet, slot must stay open",
            label
        );
        let (token, raw) = parser
            .close_forward_on_timeout(11)
            .expect("forward slot should still be open");
        assert_eq!(token, 11, "{}: token preserved", label);
        assert_eq!(raw, bytes, "{}: only the matching reply is retained", label);
    }
}

#[test]
fn palette_forward_requires_the_queried_register() {
    let mut parser = StdinAnsiParser::new();
    parser.open_forward(9, b"\x1b]4;9;?\x07");
    let out = parser.feed(b"\x1b]4;8;rgb:1111/1111/1111\x1b\\");
    assert_eq!(out.replies.len(), 1);
    let out = parser.feed(b"\x1b]4;9;rgb:2222/2222/2222\x07");
    assert_eq!(out.replies.len(), 1);
    let (_, bytes) = parser.close_forward_on_timeout(9).unwrap();
    assert_eq!(
        bytes, b"\x1b]4;9;rgb:2222/2222/2222\x1b\\",
        "a BEL-terminated query must accept only its matching palette register"
    );
}

#[test]
fn unrecognised_forward_query_fails_closed() {
    let mut parser = StdinAnsiParser::new();
    parser.open_forward(2026, b"\x1b[?2026$p");
    let out = parser.feed(
        b"\x1b[4;720;1280t\
          \x1b[6;18;9t\
          \x1b]10;rgb:1111/1111/1111\x1b\\\
          \x1b]11;rgb:2222/2222/2222\x1b\\\
          \x1b]4;9;rgb:3333/3333/3333\x1b\\\
          \x1b[?2026;2$y\
          \x1b[?997;1n\
          \x1b[?65;1c",
    );
    assert_eq!(
        out.replies.len(),
        8,
        "unknown queries must not prevent recognised reports updating cache"
    );
    let (token, bytes) = out.completed_forward.unwrap();
    assert_eq!(token, 2026);
    assert!(bytes.is_empty());
}

#[test]
fn primary_da_barrier_accepts_extended_forms() {
    // The barrier is "any CSI reply with final byte `c`". Real hosts
    // emit parameters (`\x1b[?62;1;6c`) or the secondary-DA-esque
    // prefix (`\x1b[>0;276;0c`). Both must close the forward window
    // the same way the bare `\x1b[c` does.
    for barrier in [
        b"\x1b[c".as_ref(),
        b"\x1b[?62;1;6c".as_ref(),
        b"\x1b[>0;276;0c".as_ref(),
    ] {
        let mut parser = StdinAnsiParser::new();
        parser.open_forward(5, BACKGROUND_QUERY);
        let mut chunk = Vec::new();
        chunk.extend_from_slice(b"\x1b]11;rgb:aaaa/bbbb/cccc\x1b\\");
        chunk.extend_from_slice(barrier);
        let out = parser.feed(&chunk);
        let (token, reply_bytes) = out
            .completed_forward
            .expect("every Primary-DA reply form must close the forward window");
        assert_eq!(token, 5);
        assert!(
            reply_bytes.windows(4).any(|w| w == b"]11;"),
            "OSC 11 should be present in the forwarded buffer for barrier {:?}",
            std::str::from_utf8(barrier).unwrap_or("<non-utf8>")
        );
        assert!(parser.active_forward_token().is_none());
    }
}

// =====================================================================
// Re-entry guard on `open_forward`
// =====================================================================

#[test]
#[should_panic(expected = "while slot for token")]
fn open_forward_debug_asserts_on_reentry() {
    // In debug builds (which is where tests run) the guard fires. This
    // catches a misbehaving server that dispatches a second forward
    // before receiving the first's completion — a scenario that should
    // be impossible given `forward_in_flight` serialization, but the
    // parser asserts it anyway so regressions surface in CI.
    let mut parser = StdinAnsiParser::new();
    parser.open_forward(1, BACKGROUND_QUERY);
    parser.open_forward(2, BACKGROUND_QUERY); // panics via debug_assert!
}

// =====================================================================
// `schedule_forward_timeout` — async timer, driven by paused tokio clock
// =====================================================================

/// Build a paused current-thread runtime with `enable_time()`. With
/// `start_paused(true)` the clock only advances when we explicitly
/// call `tokio::time::advance`, so tests don't wall-clock sleep.
fn paused_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("paused runtime build must succeed")
}

#[test]
fn timer_fires_after_deadline_and_closes_slot() {
    let rt = paused_runtime();
    let parser = Arc::new(Mutex::new(StdinAnsiParser::new()));
    parser.lock().unwrap().open_forward(7, BACKGROUND_QUERY);

    let captured: Arc<Mutex<Option<(u32, Vec<u8>)>>> = Arc::new(Mutex::new(None));
    let captured_clone = captured.clone();
    schedule_forward_timeout(
        rt.handle(),
        parser.clone(),
        7,
        Duration::from_millis(500),
        move |token, bytes| {
            *captured_clone.lock().unwrap() = Some((token, bytes));
        },
    );

    // Drive the runtime enough to run the just-spawned task up to its
    // sleep point, then jump past the deadline.
    rt.block_on(async {
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(600)).await;
        // One more yield so the woken task can complete synchronously.
        tokio::task::yield_now().await;
    });

    let (token, bytes) = captured
        .lock()
        .unwrap()
        .take()
        .expect("timer must have invoked on_timeout");
    assert_eq!(token, 7);
    assert!(
        bytes.is_empty(),
        "nothing was fed to the parser → buffer is empty"
    );
    assert!(
        parser.lock().unwrap().active_forward_token().is_none(),
        "slot must have been cleared by the timer"
    );
}

#[test]
fn timer_is_noop_when_barrier_already_closed_the_slot() {
    let rt = paused_runtime();
    let parser = Arc::new(Mutex::new(StdinAnsiParser::new()));
    parser.lock().unwrap().open_forward(11, BACKGROUND_QUERY);

    let fired: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));
    let fired_clone = fired.clone();
    schedule_forward_timeout(
        rt.handle(),
        parser.clone(),
        11,
        Duration::from_millis(500),
        move |_, _| {
            *fired_clone.lock().unwrap() = true;
        },
    );

    // Before the deadline, simulate the barrier arriving: feed a reply
    // and the Primary-DA barrier; the parser's `completed_forward`
    // path clears the slot.
    {
        let mut p = parser.lock().unwrap();
        let mut chunk = Vec::new();
        chunk.extend_from_slice(b"\x1b]11;rgb:0/0/0\x1b\\");
        chunk.extend_from_slice(b"\x1b[c");
        let out = p.feed(&chunk);
        assert!(out.completed_forward.is_some(), "barrier should close slot");
    }

    // Now let the timer wake up — token-guard idempotency should make
    // it a no-op.
    rt.block_on(async {
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(600)).await;
        tokio::task::yield_now().await;
    });

    assert!(
        !*fired.lock().unwrap(),
        "timer must not invoke on_timeout once the barrier has closed the slot"
    );
}

#[test]
fn timer_is_noop_when_slot_holds_a_different_token() {
    // This models re-entry *after* the server has moved on: the old
    // timer's token no longer matches the active slot, so
    // `close_forward_on_timeout(old_token)` returns None and the
    // callback doesn't fire.
    let rt = paused_runtime();
    let parser = Arc::new(Mutex::new(StdinAnsiParser::new()));
    parser.lock().unwrap().open_forward(1, BACKGROUND_QUERY);

    let fired: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));
    let fired_clone = fired.clone();
    schedule_forward_timeout(
        rt.handle(),
        parser.clone(),
        1,
        Duration::from_millis(500),
        move |_, _| {
            *fired_clone.lock().unwrap() = true;
        },
    );

    // Close slot for token 1 via the barrier path, then open a fresh
    // slot for a different token. The earlier spawned timer is still
    // sleeping and holds a snapshot of token=1.
    {
        let mut p = parser.lock().unwrap();
        let mut chunk = Vec::new();
        chunk.extend_from_slice(b"\x1b[c");
        let _ = p.feed(&chunk); // close via barrier
        p.open_forward(2, BACKGROUND_QUERY);
    }

    rt.block_on(async {
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(600)).await;
        tokio::task::yield_now().await;
    });

    assert!(
        !*fired.lock().unwrap(),
        "stale timer must not close the new slot"
    );
    assert_eq!(
        parser.lock().unwrap().active_forward_token(),
        Some(2),
        "new slot untouched"
    );
}

#[test]
fn timer_preserves_accumulated_reply_bytes_on_timeout() {
    // If the host went silent after emitting partial replies, the
    // timer still has to flush whatever landed in the buffer so the
    // pane sees *something* — empty is fine, partial is better.
    let rt = paused_runtime();
    let parser = Arc::new(Mutex::new(StdinAnsiParser::new()));
    parser.lock().unwrap().open_forward(22, BACKGROUND_QUERY);

    // Simulate a single OSC 11 reply arriving before the host goes
    // silent.
    {
        let mut p = parser.lock().unwrap();
        let _ = p.feed(b"\x1b]11;rgb:1234/5678/9abc\x1b\\");
    }

    let captured: Arc<Mutex<Option<(u32, Vec<u8>)>>> = Arc::new(Mutex::new(None));
    let captured_clone = captured.clone();
    schedule_forward_timeout(
        rt.handle(),
        parser.clone(),
        22,
        Duration::from_millis(500),
        move |t, b| {
            *captured_clone.lock().unwrap() = Some((t, b));
        },
    );

    rt.block_on(async {
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(600)).await;
        tokio::task::yield_now().await;
    });

    let (token, bytes) = captured.lock().unwrap().take().expect("timer must fire");
    assert_eq!(token, 22);
    assert!(
        bytes.windows(4).any(|w| w == b"]11;"),
        "buffered OSC 11 bytes must appear in the flushed payload: {:?}",
        bytes
    );
}

#[test]
fn host_theme_dsr_997_dark_in_one_chunk() {
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b[?997;1n");
    assert!(residue.is_empty(), "DSR 997 reply must be fully consumed");
    assert_eq!(replies.len(), 1);
    match &replies[0] {
        HostReply::HostTerminalThemeChanged(mode) => {
            assert_eq!(*mode, zellij_utils::data::HostTerminalThemeMode::Dark);
        },
        other => panic!("expected HostTerminalThemeChanged, got {:?}", other),
    }
}

#[test]
fn host_theme_dsr_997_light_in_one_chunk() {
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b[?997;2n");
    assert!(residue.is_empty());
    match &replies[0] {
        HostReply::HostTerminalThemeChanged(mode) => {
            assert_eq!(*mode, zellij_utils::data::HostTerminalThemeMode::Light);
        },
        other => panic!("expected HostTerminalThemeChanged, got {:?}", other),
    }
}

#[test]
fn host_theme_dsr_997_across_chunk_boundaries() {
    // Same coverage philosophy as fragmented_csi_report_does_not_leak:
    // split the DSR at every internal byte position and assert the
    // parser still emits exactly one HostReply with no leaked residue.
    let full = b"\x1b[?997;1n";
    for split in 1..full.len() {
        let mut p = StdinAnsiParser::new();
        let r1 = p.feed(&full[..split]);
        let r2 = p.feed(&full[split..]);
        assert!(
            r1.residue.is_empty(),
            "split at {}: chunk 1 leaked residue {:?}",
            split,
            r1.residue
        );
        assert!(
            r2.residue.is_empty(),
            "split at {}: chunk 2 leaked residue {:?}",
            split,
            r2.residue
        );
        let total = r1.replies.len() + r2.replies.len();
        assert_eq!(total, 1, "split at {}: got {} replies", split, total);
        let reply = r1.replies.into_iter().chain(r2.replies).next().unwrap();
        match reply {
            HostReply::HostTerminalThemeChanged(mode) => {
                assert_eq!(mode, zellij_utils::data::HostTerminalThemeMode::Dark);
            },
            other => panic!("expected HostTerminalThemeChanged, got {:?}", other),
        }
    }
}

#[test]
fn host_theme_dsr_997_unknown_param_dropped() {
    let mut parser = StdinAnsiParser::new();
    // CSI ?997;3n is not a defined Dark/Light value; the parser
    // recognises the CSI shape (final byte n) but
    // `from_csi_report` rejects unknown payloads, so no HostReply is
    // produced and no residue leaks (the bytes were consumed by termwiz).
    let out = parser.feed(b"\x1b[?997;3n");
    assert!(
        out.replies.is_empty(),
        "unknown ?997;N value must not classify"
    );
}

// =====================================================================
// Regression test: a Kitty keyboard-protocol event arriving on the
// client's stdin must not wedge the parser. Before the fix, such an
// event (`\x1b[<keycode>;<mods>u`) sat at the head of termwiz's
// internal buffer because parse_csi_report rejects the unwhitelisted
// final byte 'u' AND the keymap returned `Found::NeedData` (it's a
// possible prefix of registered key sequences). Every host reply that
// arrived behind it was silently swallowed, stalling host-color
// forwards until session timeout. This was confirmed via WEDGE-CANDIDATE
// log entries from three independent users on Kitty, Ghostty, and
// Konsole — all triggered by the same `\x1b[<digits>;<digits>u` shape.
//
// Captured triggers from real logs:
//   `\x1b[57414;129u`  (Kitty user, repro-logs/third-commit/zellij(4).log)
//   `\x1b[27;129u`     (Ghostty user, ...zellij(5).log)
//   `\x1b[102;133u`    (Konsole user, ...zellij_0.45_new-2.log)
// =====================================================================

#[test]
fn kitty_kbd_event_does_not_wedge_subsequent_forward_reply() {
    let kbd_events: Vec<&[u8]> = vec![
        b"\x1b[57414;129u", // captured from Kitty user
        b"\x1b[27;129u",    // captured from Ghostty user
        b"\x1b[102;133u",   // captured from Konsole user
        b"\x1b[A",          // legacy CSI key (not Kitty kbd) — sanity
    ];

    for kbd in &kbd_events {
        let pretty = String::from_utf8_lossy(kbd).replace('\x1b', "ESC");
        let mut parser = StdinAnsiParser::new();

        // Pre-wedge: keypress arrives before the forward goes out.
        let _ = parser.feed(kbd);

        // Forward dispatched — slot opens for token=42.
        parser.open_forward(42, BACKGROUND_QUERY);

        // Host's reply arrives in two chunks (matches captured wire:
        // OSC 11 reply 25B, then DA1 barrier 10B).
        let _ = parser.feed(b"\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\");
        let out = parser.feed(b"\x1b[?62;52;c");

        let (token, bytes) = out.completed_forward.unwrap_or_else(|| {
            panic!(
                "BARRIER never closed slot for kbd-event prelude {:?} — \
                 termwiz wedge regression",
                pretty
            )
        });
        assert_eq!(token, 42, "wrong token closed for prelude {:?}", pretty);
        assert!(
            !bytes.is_empty(),
            "OSC payload was lost behind the kbd event for prelude {:?}",
            pretty
        );
    }
}

use crate::keyboard_parser::{KittyKeyboardParser, KittyParseOutcome};
use zellij_utils::data::BareKey;
use zellij_utils::vendored::termwiz::input::{
    InputEvent, InputParser, KeyCode, KeyEvent, Modifiers,
};

fn assert_held_across_idle(parser: &mut StdinAnsiParser) {
    assert_eq!(
        parser.pending_partial(),
        PendingPartial::ReplyInProgress,
        "a payload-bearing partial must report ReplyInProgress while held"
    );
    assert!(
        parser.finalize_fast_partial().is_empty(),
        "the short idle finalize must NOT drain a reply-in-progress partial"
    );
    assert_eq!(
        parser.pending_partial(),
        PendingPartial::ReplyInProgress,
        "the partial must still be held after a lone-esc finalize"
    );
}

#[test]
fn fragmented_osc4_reply_is_retained_not_leaked() {
    let mut p = StdinAnsiParser::new();
    let r1 = p.feed(b"\x1b]4;1;rgb:1111");
    assert!(
        r1.residue.is_empty(),
        "incomplete OSC 4 must not leak: {:?}",
        r1.residue
    );
    assert!(r1.replies.is_empty());
    assert_held_across_idle(&mut p);

    let r2 = p.feed(b"/2222/3333\x1b\\");
    assert!(
        r2.residue.is_empty(),
        "completion must not leak: {:?}",
        r2.residue
    );
    assert_eq!(r2.replies.len(), 1, "the rejoined OSC 4 classifies once");
    match &r2.replies[0] {
        HostReply::ColorRegisters(regs) => {
            assert_eq!(regs[0].0, 1);
            assert_eq!(regs[0].1, "rgb:1111/2222/3333");
        },
        other => panic!("expected ColorRegisters, got {:?}", other),
    }
    assert_eq!(p.pending_partial(), PendingPartial::None);
}

#[test]
fn fragmented_osc11_reply_is_retained_across_idle() {
    let mut p = StdinAnsiParser::new();
    let r1 = p.feed(b"\x1b]11;rgb:0000/00");
    assert!(r1.residue.is_empty());
    assert_held_across_idle(&mut p);

    let r2 = p.feed(b"00/0000\x1b\\");
    assert!(r2.residue.is_empty());
    assert_eq!(r2.replies.len(), 1);
    matches!(r2.replies[0], HostReply::BackgroundColor(_));
}

#[test]
fn esc_companion_chord_is_not_held_as_reply() {
    let mut whole = StdinAnsiParser::new();
    let out = whole.feed(b"\x1ba");
    assert_eq!(out.residue, b"\x1ba");
    assert!(out.replies.is_empty());

    let mut split = StdinAnsiParser::new();
    let r1 = split.feed(b"\x1b");
    assert!(
        r1.residue.is_empty(),
        "lone ESC must park until disambiguated"
    );
    assert_eq!(split.pending_partial(), PendingPartial::LoneEsc);
    let r2 = split.feed(b"a");
    let mut combined = r1.residue.clone();
    combined.extend_from_slice(&r2.residue);
    assert_eq!(combined, b"\x1ba");
    assert!(r2.replies.is_empty());
}

#[test]
fn fragmented_ctrl_arrow_is_retained_then_passed_through() {
    let mut p = StdinAnsiParser::new();
    let r1 = p.feed(b"\x1b[1;5");
    assert!(r1.residue.is_empty(), "incomplete CSI must not leak");
    assert_held_across_idle(&mut p);

    let r2 = p.feed(b"C");
    assert_eq!(r2.residue, b"\x1b[1;5C", "the arrow reassembles intact");
    assert!(r2.replies.is_empty(), "a cursor key is never a host reply");
}

#[test]
fn fragmented_sgr_mouse_is_retained_then_passed_through() {
    let mut p = StdinAnsiParser::new();
    let r1 = p.feed(b"\x1b[<0;12;3");
    assert!(r1.residue.is_empty());
    assert_held_across_idle(&mut p);
    let r2 = p.feed(b"4M");
    assert_eq!(r2.residue, b"\x1b[<0;12;34M");
    assert!(r2.replies.is_empty());
}

#[test]
fn focus_event_is_residue_not_reply() {
    let mut whole = StdinAnsiParser::new();
    let out = whole.feed(b"\x1b[I");
    assert_eq!(out.residue, b"\x1b[I");
    assert!(out.replies.is_empty());

    let mut split = StdinAnsiParser::new();
    let r1 = split.feed(b"\x1b[");
    assert!(r1.residue.is_empty());
    let r2 = split.feed(b"I");
    let mut combined = r1.residue.clone();
    combined.extend_from_slice(&r2.residue);
    assert_eq!(combined, b"\x1b[I");
    assert!(r2.replies.is_empty());
}

#[test]
fn kitty_keyboard_variants_whole_and_fragmented() {
    let variants: Vec<&[u8]> = vec![
        b"\x1b[97u",
        b"\x1b[97;5u",
        b"\x1b[97;1:3u",
        b"\x1b[97:65;5u",
        b"\x1b[97;5;65u",
        b"\x1b[1;5A",
        b"\x1b[1;2H",
        b"\x1b[1;2P",
        b"\x1b[1;2S",
        b"\x1b[2;5~",
        b"\x1b[3;5~",
        b"\x1b[15;2~",
        b"\x1b[27u",
        b"\x1b[57362u",
        b"\x1b[Z",
    ];
    for seq in variants {
        let pretty = String::from_utf8_lossy(seq).replace('\x1b', "ESC");

        let mut whole = StdinAnsiParser::new();
        let out = whole.feed(seq);
        assert_eq!(
            out.residue, seq,
            "{}: whole residue must equal the sequence",
            pretty
        );
        assert!(out.replies.is_empty(), "{}: a key is never a reply", pretty);

        for split in 2..seq.len() {
            let mut p = StdinAnsiParser::new();
            let r1 = p.feed(&seq[..split]);
            assert!(
                r1.residue.is_empty(),
                "{} split at {}: prefix must be held, not leaked: {:?}",
                pretty,
                split,
                r1.residue
            );
            let expected_class = if split == 2 {
                PendingPartial::BareIntroducer
            } else {
                PendingPartial::ReplyInProgress
            };
            assert_eq!(
                p.pending_partial(),
                expected_class,
                "{} split at {}: unexpected partial classification",
                pretty,
                split
            );
            if split > 2 {
                assert!(
                    p.finalize_fast_partial().is_empty(),
                    "{} split at {}: idle must not drain the held key",
                    pretty,
                    split
                );
            }
            let r2 = p.feed(&seq[split..]);
            let mut combined = r1.residue.clone();
            combined.extend_from_slice(&r2.residue);
            assert_eq!(
                combined, seq,
                "{} split at {}: reassembled residue must equal the sequence",
                pretty, split
            );
            assert!(
                r1.replies.is_empty() && r2.replies.is_empty(),
                "{} split at {}: never classified as a reply",
                pretty,
                split
            );
        }
    }
}

fn keys_from_flushed_bytes(bytes: &[u8]) -> Vec<InputEvent> {
    let mut parser = InputParser::new();
    parser.parse_as_vec(bytes, false)
}

fn alt_char(c: char) -> InputEvent {
    InputEvent::Key(KeyEvent {
        key: KeyCode::Char(c),
        modifiers: Modifiers::ALT,
    })
}

#[test]
fn a_bare_osc_introducer_is_fast_flushed_as_alt_close_bracket() {
    let mut p = StdinAnsiParser::new();
    let out = p.feed(b"\x1b]");
    assert!(
        out.residue.is_empty(),
        "the introducer parks until disambiguated: {:?}",
        out.residue
    );
    assert_eq!(
        p.pending_partial(),
        PendingPartial::BareIntroducer,
        "a body-less ESC ] belongs to the fast-flush class"
    );
    assert!(
        !p.pending_partial().uses_reply_flush_guard(),
        "a bare introducer must not wait behind the long reply guard"
    );
    let drained = p.finalize_fast_partial();
    assert_eq!(
        drained,
        b"\x1b]".to_vec(),
        "the fast finalize must release the introducer"
    );
    assert_eq!(
        p.pending_partial(),
        PendingPartial::None,
        "the parser holds nothing after the fast flush"
    );
    assert_eq!(
        keys_from_flushed_bytes(&drained),
        vec![alt_char(']')],
        "the flushed bytes must decode as Alt+], not garbage"
    );
}

#[test]
fn a_bare_csi_introducer_is_fast_flushed_as_alt_open_bracket() {
    let mut p = StdinAnsiParser::new();
    let out = p.feed(b"\x1b[");
    assert!(
        out.residue.is_empty(),
        "the introducer parks until disambiguated: {:?}",
        out.residue
    );
    assert_eq!(
        p.pending_partial(),
        PendingPartial::BareIntroducer,
        "a body-less ESC [ belongs to the fast-flush class"
    );
    assert!(!p.pending_partial().uses_reply_flush_guard());
    let drained = p.finalize_fast_partial();
    assert_eq!(drained, b"\x1b[".to_vec());
    assert_eq!(p.pending_partial(), PendingPartial::None);
    assert_eq!(
        keys_from_flushed_bytes(&drained),
        vec![alt_char('[')],
        "the flushed bytes must decode as Alt+[, not garbage"
    );
}

#[test]
fn a_bare_csi_introducer_waits_for_the_reply_body_while_replies_are_expected() {
    let mut p = StdinAnsiParser::new();
    p.open_own_query_batch();
    let r1 = p.feed(b"\x1b[4;600;800t\x1b[");
    assert!(r1.residue.is_empty());
    assert!(
        p.pending_partial().uses_reply_flush_guard(),
        "an introducer held while replies are expected must get the long guard"
    );
    assert!(
        p.finalize_fast_partial().is_empty(),
        "the fast flush must not release the introducer of an expected reply"
    );

    let r2 = p.feed(b"6;25;12t");
    assert!(
        r2.residue.is_empty(),
        "the reply body must not reach the keyboard as text: {:?}",
        String::from_utf8_lossy(&r2.residue)
    );
    assert!(r2
        .replies
        .iter()
        .any(|reply| matches!(reply, HostReply::PixelDimensions(_))));
}

#[test]
fn a_bare_csi_introducer_is_fast_flushed_once_expected_replies_have_arrived() {
    let mut p = StdinAnsiParser::new();
    p.open_own_query_batch();
    let _ = p.feed(b"\x1b[?62;22c");
    assert!(!p.awaiting_replies());
    let _ = p.feed(b"\x1b[");
    assert_eq!(p.pending_partial(), PendingPartial::BareIntroducer);
    assert_eq!(p.finalize_fast_partial(), b"\x1b[".to_vec());
}

#[test]
fn a_fast_flushed_introducer_does_not_complete_a_reply_in_the_classifier() {
    let mut p = StdinAnsiParser::new();
    let _ = p.feed(b"\x1b[");
    assert_eq!(p.finalize_fast_partial(), b"\x1b[".to_vec());
    let out = p.feed(b"6;25;12t");
    assert!(
        out.replies.is_empty(),
        "bytes already handed to the keyboard must not also be applied as a reply: {:?}",
        out.replies
    );
}

#[test]
fn startup_replies_arriving_while_a_pane_query_is_forwarded_stay_with_zellij() {
    let mut p = StdinAnsiParser::new();
    p.open_own_query_batch();
    p.open_forward(7, BACKGROUND_QUERY);

    let startup = p.feed(
        b"\x1b[?997;1n\x1b[4;600;800t\x1b[6;25;12t\x1b]11;rgb:1111/1313/1313\x1b\\\x1b]10;rgb:ffff/ffff/ffff\x1b\\\x1b[?2026;2$y\x1b[?62;22c",
    );
    assert!(startup.residue.is_empty());
    assert!(
        startup.completed_forward.is_none(),
        "zellij's own barrier must not close the pane's slot"
    );
    assert!(
        startup.replies.len() >= 5,
        "zellij still consumes its own replies"
    );
    assert_eq!(p.active_forward_token(), Some(7));

    let pane = p.feed(b"\x1b]11;rgb:2222/2323/2323\x1b\\\x1b[?62;22c");
    assert_eq!(
        pane.completed_forward,
        Some((7, b"\x1b]11;rgb:2222/2323/2323\x1b\\".to_vec())),
        "the pane receives exactly the reply to its own query"
    );
    assert!(!p.awaiting_replies());
}

#[test]
fn resize_pixel_requery_replies_are_not_handed_to_a_forwarding_pane() {
    let mut p = StdinAnsiParser::new();
    p.open_own_query_batch();
    p.open_forward(3, b"\x1b[16t");
    let first = p.feed(b"\x1b[4;600;800t\x1b[6;25;12t\x1b[?62;22c");
    assert!(first.completed_forward.is_none());
    let second = p.feed(b"\x1b[6;25;12t\x1b[?62;22c");
    assert_eq!(
        second.completed_forward,
        Some((3, b"\x1b[6;25;12t".to_vec()))
    );
}

#[test]
fn a_late_reply_for_an_abandoned_forward_is_dropped_not_given_to_the_next_pane() {
    let mut p = StdinAnsiParser::new();
    p.open_forward(1, BACKGROUND_QUERY);
    assert_eq!(p.close_forward_on_timeout(1), Some((1, Vec::new())));
    p.open_forward(2, b"\x1b]10;?\x1b\\");

    let late = p.feed(b"\x1b]11;rgb:1111/1313/1313\x1b\\\x1b[?62;22c");
    assert!(late.residue.is_empty());
    assert!(
        late.completed_forward.is_none(),
        "the abandoned slot's barrier must not complete another pane's slot"
    );
    assert_eq!(p.active_forward_token(), Some(2));

    let own = p.feed(b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\\x1b[?62;22c");
    assert_eq!(
        own.completed_forward,
        Some((2, b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\".to_vec()))
    );
}

#[test]
fn a_host_theme_notification_is_not_given_to_the_forwarding_pane() {
    let mut p = StdinAnsiParser::new();
    p.open_forward(5, BACKGROUND_QUERY);
    let out = p.feed(b"\x1b[?997;2n\x1b]11;rgb:1111/1313/1313\x1b\\\x1b[?62;22c");
    assert!(out
        .replies
        .iter()
        .any(|reply| matches!(reply, HostReply::HostTerminalThemeChanged(_))));
    assert_eq!(
        out.completed_forward,
        Some((5, b"\x1b]11;rgb:1111/1313/1313\x1b\\".to_vec()))
    );
}

#[test]
fn an_introducer_with_a_body_byte_keeps_the_long_reply_guard() {
    for prefix in [b"\x1b]4".as_ref(), b"\x1b[?".as_ref()] {
        let pretty = String::from_utf8_lossy(prefix).replace('\x1b', "ESC");
        let mut p = StdinAnsiParser::new();
        let out = p.feed(prefix);
        assert!(out.residue.is_empty(), "{}: must not leak", pretty);
        assert_eq!(
            p.pending_partial(),
            PendingPartial::ReplyInProgress,
            "{}: one body byte crosses the tier boundary",
            pretty
        );
        assert!(p.pending_partial().uses_reply_flush_guard());
        assert!(
            p.finalize_fast_partial().is_empty(),
            "{}: the fast flush must not touch a payload-bearing partial",
            pretty
        );
        assert_eq!(p.pending_partial(), PendingPartial::ReplyInProgress);
    }
}

#[test]
fn the_flush_path_is_selected_by_classification_not_by_wall_clock() {
    let cases: Vec<(&[u8], PendingPartial, bool)> = vec![
        (b"\x1b", PendingPartial::LoneEsc, false),
        (b"\x1b[", PendingPartial::BareIntroducer, false),
        (b"\x1b]", PendingPartial::BareIntroducer, false),
        (b"\x1b[1;5", PendingPartial::ReplyInProgress, true),
        (b"\x1b]4;1;rg", PendingPartial::ReplyInProgress, true),
    ];
    for (bytes, expected_class, guarded) in cases {
        let pretty = String::from_utf8_lossy(bytes).replace('\x1b', "ESC");
        let mut p = StdinAnsiParser::new();
        let _ = p.feed(bytes);
        assert_eq!(
            p.pending_partial(),
            expected_class,
            "{}: unexpected classification",
            pretty
        );
        assert_eq!(
            p.pending_partial().uses_reply_flush_guard(),
            guarded,
            "{}: the guard tier is decided by the classification alone",
            pretty
        );
        assert_eq!(
            p.finalize_fast_partial().is_empty(),
            guarded,
            "{}: the fast finalize drains exactly the unguarded classes",
            pretty
        );
    }
}

#[test]
fn an_osc_reply_fragmented_at_exactly_the_introducer_is_still_stripped() {
    let mut p = StdinAnsiParser::new();
    let r1 = p.feed(b"\x1b]");
    assert!(r1.residue.is_empty(), "the introducer must not leak");
    assert_eq!(p.pending_partial(), PendingPartial::BareIntroducer);

    let r2 = p.feed(b"4;1;rgb:1111/2222/3333\x1b\\");
    assert!(
        r2.residue.is_empty(),
        "a reply rejoined before any idle finalize must never leak as keys: {:?}",
        r2.residue
    );
    assert_eq!(r2.replies.len(), 1, "the rejoined OSC 4 classifies once");
    match &r2.replies[0] {
        HostReply::ColorRegisters(regs) => {
            assert_eq!(regs[0].0, 1);
            assert_eq!(regs[0].1, "rgb:1111/2222/3333");
        },
        other => panic!("expected ColorRegisters, got {:?}", other),
    }
    assert_eq!(p.pending_partial(), PendingPartial::None);
}

#[test]
fn a_csi_report_fragmented_at_exactly_the_introducer_is_still_stripped() {
    let mut p = StdinAnsiParser::new();
    let r1 = p.feed(b"\x1b[");
    assert!(r1.residue.is_empty());
    assert_eq!(p.pending_partial(), PendingPartial::BareIntroducer);

    let r2 = p.feed(b"?2026;1$y");
    assert!(
        r2.residue.is_empty(),
        "a DECRPM rejoined before any idle finalize must not leak: {:?}",
        r2.residue
    );
    assert_eq!(r2.replies.len(), 1);
    match &r2.replies[0] {
        HostReply::SynchronizedOutput(Some(_)) => {},
        other => panic!("unexpected reply: {:?}", other),
    }
    assert_eq!(p.pending_partial(), PendingPartial::None);
}

#[test]
fn kitty_ctrl_a_trace_yields_one_event_not_a_literal_u() {
    let mut p = StdinAnsiParser::new();
    let r1 = p.feed(b"\x1b[97;5");
    assert!(r1.residue.is_empty());
    assert_held_across_idle(&mut p);
    let r2 = p.feed(b"u");
    assert_eq!(r2.residue, b"\x1b[97;5u");

    let mut kitty = KittyKeyboardParser::new();
    match kitty.feed(&r2.residue) {
        KittyParseOutcome::Complete(key) => {
            assert!(
                key.is_key_with_ctrl_modifier(BareKey::Char('a')),
                "expected Ctrl-a, got {:?}",
                key
            );
        },
        other => panic!("expected a complete Ctrl-a, got {:?}", other),
    }
}

#[test]
fn bracketed_paste_preserves_embedded_escape_content() {
    let mut p = StdinAnsiParser::new();
    let mut chunk = Vec::new();
    chunk.extend_from_slice(b"\x1b[200~");
    chunk.extend_from_slice(b"echo \x1b]0;hi\x1b\\ done");
    chunk.extend_from_slice(b"\x1b[201~");
    let out = p.feed(&chunk);
    assert!(
        out.replies.is_empty(),
        "paste content must not classify as a reply: {:?}",
        out.replies
    );
    assert!(
        out.desktop_notifications.is_empty(),
        "an OSC inside a paste is literal, not a notification"
    );
    assert_eq!(
        out.residue, chunk,
        "the entire paste body, including the embedded OSC, passes through verbatim"
    );
    assert!(
        out.residue.windows(6).any(|w| w == b"\x1b]0;hi"),
        "the embedded OSC bytes must survive in residue"
    );
}

#[test]
fn paste_embedded_osc_is_not_eaten_when_fragmented() {
    let full: Vec<u8> = b"\x1b[200~A\x1b]11;rgb:0/0/0\x1b\\B\x1b[201~".to_vec();
    for split in 1..full.len() {
        let mut p = StdinAnsiParser::new();
        let r1 = p.feed(&full[..split]);
        let r2 = p.feed(&full[split..]);
        let mut combined = r1.residue.clone();
        combined.extend_from_slice(&r2.residue);
        assert_eq!(
            combined, full,
            "split at {}: paste body (with embedded OSC) must pass through whole",
            split
        );
        assert!(
            r1.replies.is_empty() && r2.replies.is_empty(),
            "split at {}: embedded OSC must not classify as a reply",
            split
        );
    }
}

#[test]
fn paste_markers_fragmented_still_toggle_paste_mode() {
    for (head, tail) in [(b"\x1b[20".as_ref(), b"0~".as_ref())] {
        let mut p = StdinAnsiParser::new();
        let r1 = p.feed(head);
        assert!(r1.residue.is_empty(), "fragmented start marker is held");
        let r2 = p.feed(tail);
        let mut start = r1.residue.clone();
        start.extend_from_slice(&r2.residue);
        assert_eq!(
            start, b"\x1b[200~",
            "start marker passes through to residue"
        );

        let body = p.feed(b"\x1b]0;x\x1b\\");
        assert_eq!(body.residue, b"\x1b]0;x\x1b\\");
        assert!(body.replies.is_empty());
    }
    for (head, tail) in [(b"\x1b[20".as_ref(), b"1~".as_ref())] {
        let mut p = StdinAnsiParser::new();
        let _ = p.feed(b"\x1b[200~body");
        let r1 = p.feed(head);
        let r2 = p.feed(tail);
        let mut end = r1.residue.clone();
        end.extend_from_slice(&r2.residue);
        assert_eq!(end, b"\x1b[201~", "end marker passes through to residue");

        let after = p.feed(b"\x1b]11;rgb:1/2/3\x1b\\");
        assert!(after.residue.is_empty());
        assert_eq!(after.replies.len(), 1);
    }
}

#[test]
fn last_resort_force_drain_recovers_a_never_terminated_partial() {
    let mut p = StdinAnsiParser::new();
    let r1 = p.feed(b"\x1b]4;1;rgb:incomplete");
    assert!(r1.residue.is_empty());
    assert_eq!(p.pending_partial(), PendingPartial::ReplyInProgress);

    let r2 = p.feed(b"and-more");
    assert!(r2.residue.is_empty());
    assert_eq!(p.pending_partial(), PendingPartial::ReplyInProgress);

    let drained = p.finalize_force();
    assert!(
        drained.windows(14).any(|w| w == b"rgb:incomplete"),
        "force-drain must recover the buffered partial: {:?}",
        drained
    );
    assert!(
        drained.windows(8).any(|w| w == b"and-more"),
        "force-drain must recover bytes appended before the guard: {:?}",
        drained
    );
    assert_eq!(
        p.pending_partial(),
        PendingPartial::None,
        "the buffer is empty after a force-drain"
    );
}

#[test]
fn kitty_probe_ok_reply_classifies_true() {
    let mut parser = StdinAnsiParser::new();
    parser.expect_kitty_probe_reply();
    let (replies, residue) = feed_once(&mut parser, b"\x1b_Gi=31;OK\x1b\\");
    assert!(residue.is_empty(), "probe reply must be fully consumed");
    assert_eq!(replies.len(), 1);
    match &replies[0] {
        HostReply::KittyGraphicsSupport(supported) => assert!(*supported),
        other => panic!("unexpected reply: {:?}", other),
    }
}

#[test]
fn kitty_probe_error_reply_classifies_false() {
    let mut parser = StdinAnsiParser::new();
    parser.expect_kitty_probe_reply();
    let (replies, residue) = feed_once(&mut parser, b"\x1b_Gi=31;ENOTSUPPORTED:query failed\x1b\\");
    assert!(residue.is_empty());
    assert_eq!(replies.len(), 1);
    match &replies[0] {
        HostReply::KittyGraphicsSupport(supported) => assert!(!*supported),
        other => panic!("unexpected reply: {:?}", other),
    }
}

#[test]
fn kitty_probe_absence_resolves_false_on_barrier() {
    let mut parser = StdinAnsiParser::new();
    parser.expect_kitty_probe_reply();
    let (replies, residue) = feed_once(&mut parser, b"\x1b[?62;4;52c");
    assert!(residue.is_empty());
    let kitty_replies: Vec<bool> = replies
        .iter()
        .filter_map(|r| match r {
            HostReply::KittyGraphicsSupport(supported) => Some(*supported),
            _ => None,
        })
        .collect();
    assert_eq!(kitty_replies, vec![false]);
}

#[test]
fn primary_da_with_sixel_attribute_classifies_sixel_support_true() {
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b[?62;4;52c");
    assert!(residue.is_empty());
    let sixel_replies: Vec<bool> = replies
        .iter()
        .filter_map(|r| match r {
            HostReply::SixelSupport(supported) => Some(*supported),
            _ => None,
        })
        .collect();
    assert_eq!(sixel_replies, vec![true]);
}

#[test]
fn primary_da_without_sixel_attribute_classifies_sixel_support_false() {
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b[?62;22c");
    assert!(residue.is_empty());
    let sixel_replies: Vec<bool> = replies
        .iter()
        .filter_map(|r| match r {
            HostReply::SixelSupport(supported) => Some(*supported),
            _ => None,
        })
        .collect();
    assert_eq!(sixel_replies, vec![false]);
}

#[test]
fn primary_da_sixel_attribute_is_not_matched_as_a_substring() {
    let mut parser = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut parser, b"\x1b[?64;14;21;22c");
    assert!(residue.is_empty());
    let sixel_replies: Vec<bool> = replies
        .iter()
        .filter_map(|r| match r {
            HostReply::SixelSupport(supported) => Some(*supported),
            _ => None,
        })
        .collect();
    assert_eq!(sixel_replies, vec![false]);
}

#[test]
fn kitty_probe_reply_then_barrier_emits_exactly_one_reply() {
    let mut parser = StdinAnsiParser::new();
    parser.expect_kitty_probe_reply();
    let mut chunk = Vec::new();
    chunk.extend_from_slice(b"\x1b_Gi=31;OK\x1b\\");
    chunk.extend_from_slice(b"\x1b[?62;4;52c");
    let (replies, residue) = feed_once(&mut parser, &chunk);
    assert!(residue.is_empty());
    let kitty_replies: Vec<bool> = replies
        .iter()
        .filter_map(|r| match r {
            HostReply::KittyGraphicsSupport(supported) => Some(*supported),
            _ => None,
        })
        .collect();
    assert_eq!(kitty_replies, vec![true]);
}

#[test]
fn kitty_probe_reply_fragmented_across_feeds() {
    let full = b"\x1b_Gi=31;OK\x1b\\";
    for split in 1..full.len() {
        let mut parser = StdinAnsiParser::new();
        parser.expect_kitty_probe_reply();
        let r1 = parser.feed(&full[..split]);
        let r2 = parser.feed(&full[split..]);
        assert!(
            r1.residue.is_empty(),
            "split at {}: chunk 1 residue {:?}",
            split,
            r1.residue
        );
        assert!(
            r2.residue.is_empty(),
            "split at {}: chunk 2 residue {:?}",
            split,
            r2.residue
        );
        assert_eq!(
            r1.replies.len() + r2.replies.len(),
            1,
            "split at {}: exactly one reply across both chunks",
            split
        );
        let reply = r1.replies.into_iter().chain(r2.replies).next().unwrap();
        match reply {
            HostReply::KittyGraphicsSupport(supported) => assert!(supported),
            other => panic!("split at {}: unexpected reply {:?}", split, other),
        }
    }
}

fn zlib_replies(replies: &[HostReply]) -> Vec<bool> {
    replies
        .iter()
        .filter_map(|r| match r {
            HostReply::KittyZlibSupport(supported) => Some(*supported),
            _ => None,
        })
        .collect()
}

fn graphics_replies(replies: &[HostReply]) -> Vec<bool> {
    replies
        .iter()
        .filter_map(|r| match r {
            HostReply::KittyGraphicsSupport(supported) => Some(*supported),
            _ => None,
        })
        .collect()
}

fn parser_expecting_both_kitty_probes() -> StdinAnsiParser {
    let mut parser = StdinAnsiParser::new();
    parser.expect_kitty_probe_reply();
    parser.expect_kitty_zlib_probe_reply();
    parser
}

#[test]
fn kitty_zlib_probe_ok_reply_classifies_true() {
    let mut parser = parser_expecting_both_kitty_probes();
    let (replies, residue) = feed_once(&mut parser, b"\x1b_Gi=32;OK\x1b\\");
    assert!(residue.is_empty());
    assert_eq!(zlib_replies(&replies), vec![true]);
    assert!(graphics_replies(&replies).is_empty());
}

#[test]
fn kitty_zlib_probe_error_reply_classifies_false() {
    let mut parser = parser_expecting_both_kitty_probes();
    let (replies, residue) = feed_once(
        &mut parser,
        b"\x1b_Gi=32;ENODATA:Insufficient image data\x1b\\",
    );
    assert!(residue.is_empty());
    assert_eq!(zlib_replies(&replies), vec![false]);
}

#[test]
fn kitty_zlib_probe_absence_resolves_false_on_barrier() {
    let mut parser = parser_expecting_both_kitty_probes();
    let (replies, residue) = feed_once(&mut parser, b"\x1b_Gi=31;OK\x1b\\\x1b[?62;22c");
    assert!(residue.is_empty());
    assert_eq!(graphics_replies(&replies), vec![true]);
    assert_eq!(zlib_replies(&replies), vec![false]);
}

#[test]
fn both_kitty_probe_replies_in_one_chunk_are_classified_in_order() {
    let mut parser = parser_expecting_both_kitty_probes();
    let (replies, residue) = feed_once(
        &mut parser,
        b"\x1b_Gi=31;OK\x1b\\\x1b_Gi=32;OK\x1b\\\x1b[?62;22c",
    );
    assert!(residue.is_empty());
    assert_eq!(graphics_replies(&replies), vec![true]);
    assert_eq!(zlib_replies(&replies), vec![true]);
    let graphics_position = replies
        .iter()
        .position(|r| matches!(r, HostReply::KittyGraphicsSupport(_)))
        .unwrap();
    let zlib_position = replies
        .iter()
        .position(|r| matches!(r, HostReply::KittyZlibSupport(_)))
        .unwrap();
    assert!(graphics_position < zlib_position);
}

#[test]
fn kitty_zlib_probe_reply_fragmented_across_feeds() {
    let full = b"\x1b_Gi=32;OK\x1b\\";
    for split in 1..full.len() {
        let mut parser = parser_expecting_both_kitty_probes();
        let r1 = parser.feed(&full[..split]);
        let r2 = parser.feed(&full[split..]);
        assert!(r1.residue.is_empty(), "split at {}", split);
        assert!(r2.residue.is_empty(), "split at {}", split);
        let replies: Vec<HostReply> = r1.replies.into_iter().chain(r2.replies).collect();
        assert_eq!(zlib_replies(&replies), vec![true], "split at {}", split);
    }
}

#[test]
fn kitty_zlib_reply_outside_probe_window_is_not_classified() {
    let mut parser = StdinAnsiParser::new();
    let out = parser.feed(b"\x1b_Gi=32;OK\x1b\\");
    assert!(out.replies.is_empty());
    assert!(out.residue.is_empty());
}

#[test]
fn apc_outside_probe_window_is_not_classified() {
    let mut parser = StdinAnsiParser::new();
    let out = parser.feed(b"\x1b_Gi=31;OK\x1b\\");
    assert!(out.replies.is_empty());
}

#[test]
fn unsolicited_kitty_graphics_reply_never_becomes_keyboard_input() {
    let mut parser = StdinAnsiParser::new();
    parser.expect_kitty_probe_reply();
    let out = parser.feed(b"\x1b_Gi=31;OK\x1b\\");
    assert_eq!(out.replies.len(), 1);

    let out = parser.feed(b"\x1b_Gi=2000000000;OK\x1b\\");
    assert!(
        out.residue.is_empty(),
        "a host reply to our own image transmission must not be typed into the focused pane, got: {:?}",
        out.residue
    );
    assert!(out.replies.is_empty());

    let mut fragmented = StdinAnsiParser::new();
    fragmented.expect_kitty_probe_reply();
    let _ = fragmented.feed(b"\x1b_Gi=31;OK\x1b\\");
    let first = fragmented.feed(b"\x1b_Gi=2000000");
    let second = fragmented.feed(b"000;OK\x1b\\");
    assert!(first.residue.is_empty() && second.residue.is_empty());
}

#[test]
fn non_kitty_apc_sequences_are_left_alone() {
    let mut parser = StdinAnsiParser::new();
    parser.expect_kitty_probe_reply();
    let out = parser.feed(b"\x1b_Xsomething\x1b\\");
    assert!(
        !out.residue.is_empty(),
        "only kitty graphics APCs may be swallowed"
    );
}

#[test]
fn unsolicited_theme_notification_classifies_without_outstanding_query() {
    let mut p = StdinAnsiParser::new();
    let out = p.feed(b"\x1b[?997;1n");
    assert!(
        out.residue.is_empty(),
        "the notification must not leak as residue"
    );
    assert_eq!(out.replies.len(), 1);
    match &out.replies[0] {
        HostReply::HostTerminalThemeChanged(mode) => {
            assert_eq!(*mode, zellij_utils::data::HostTerminalThemeMode::Dark);
        },
        other => panic!("expected HostTerminalThemeChanged, got {:?}", other),
    }
}

fn announce_frame_and_payload() -> (Vec<u8>, Vec<u8>) {
    use zellij_utils::nested_session::{
        encode_frame, encode_payload, NestedSessionCapability, NestedSessionMessage,
    };
    let message = NestedSessionMessage::Announce {
        session_name: "guest-session".to_owned(),
        capabilities: vec![NestedSessionCapability::NestedControl],
    };
    (encode_frame(&message), encode_payload(&message))
}

#[test]
fn nested_frame_in_one_chunk_is_extracted_with_no_residue() {
    let (frame, payload) = announce_frame_and_payload();
    let mut p = StdinAnsiParser::new();
    let out = p.feed(&frame);
    assert_eq!(out.nested_frames, vec![payload]);
    assert!(out.residue.is_empty(), "residue: {:?}", out.residue);
    assert_eq!(p.pending_partial(), PendingPartial::None);
}

#[test]
fn nested_frame_split_at_every_boundary_is_extracted() {
    let (frame, payload) = announce_frame_and_payload();
    for split_at in 1..frame.len() {
        let mut p = StdinAnsiParser::new();
        let first = p.feed(&frame[..split_at]);
        let second = p.feed(&frame[split_at..]);
        let mut extracted = first.nested_frames.clone();
        extracted.extend(second.nested_frames.clone());
        assert_eq!(extracted, vec![payload.clone()], "split at {}", split_at);
        assert!(
            first.residue.is_empty() && second.residue.is_empty(),
            "split at {}: residue {:?} / {:?}",
            split_at,
            first.residue,
            second.residue
        );
    }
}

#[test]
fn keystrokes_around_nested_frame_survive_as_residue() {
    let (frame, payload) = announce_frame_and_payload();
    let mut chunk = b"abc".to_vec();
    chunk.extend_from_slice(&frame);
    chunk.extend_from_slice(b"def");
    let mut p = StdinAnsiParser::new();
    let out = p.feed(&chunk);
    assert_eq!(out.nested_frames, vec![payload]);
    assert_eq!(out.residue, b"abcdef".to_vec());
}

#[test]
fn nested_frame_with_garbage_base64_is_stripped_without_payload() {
    let mut p = StdinAnsiParser::new();
    let out = p.feed(b"\x1bP26661n!!!not-base64!!!\x1b\\");
    assert!(out.nested_frames.is_empty());
    assert!(out.residue.is_empty(), "residue: {:?}", out.residue);
}

#[test]
fn foreign_dcs_passes_through_untouched() {
    let foreign_dcs = b"\x1bP1$qm\x1b\\q".to_vec();
    let mut p = StdinAnsiParser::new();
    let out = p.feed(&foreign_dcs);
    assert!(out.nested_frames.is_empty());
    assert_eq!(out.residue, foreign_dcs);
}

#[test]
fn lone_esc_claimed_by_frame_prepass_reroutes_on_next_chunk() {
    let mut p = StdinAnsiParser::new();
    let first = p.feed(b"\x1b");
    assert!(first.residue.is_empty());
    assert!(first.has_partial_state);
    assert_eq!(p.pending_partial(), PendingPartial::LoneEsc);
    let second = p.feed(b"abc");
    assert_eq!(second.residue, b"\x1babc".to_vec());
    assert_eq!(p.pending_partial(), PendingPartial::None);
}

#[test]
fn unterminated_frame_header_prefix_is_released_by_force_drain() {
    let mut p = StdinAnsiParser::new();
    let out = p.feed(b"\x1bP26");
    assert!(out.residue.is_empty());
    assert!(out.has_partial_state);
    assert_eq!(p.pending_partial(), PendingPartial::ReplyInProgress);
    assert_eq!(p.finalize_force(), b"\x1bP26".to_vec());
    assert_eq!(p.pending_partial(), PendingPartial::None);
}

#[test]
fn two_nested_frames_in_one_chunk_are_both_extracted() {
    let (frame, payload) = announce_frame_and_payload();
    let mut chunk = frame.clone();
    chunk.extend_from_slice(&frame);
    let mut p = StdinAnsiParser::new();
    let out = p.feed(&chunk);
    assert_eq!(out.nested_frames, vec![payload.clone(), payload]);
    assert!(out.residue.is_empty());
}

#[test]
fn clipboard_forward_is_closed_by_the_hosts_osc_52_reply() {
    let mut parser = StdinAnsiParser::new();
    parser.open_clipboard_forward(9);
    let out = parser.feed(b"\x1b]52;c;aGVsbG8=\x1b\\");
    assert_eq!(
        out.completed_clipboard_forward,
        Some((9, b"\x1b]52;c;aGVsbG8=\x1b\\".to_vec())),
        "the host's reply must be relayed verbatim (re-serialized with ST)"
    );
    assert!(out.residue.is_empty(), "clipboard data must never be typed");
    assert!(parser.active_clipboard_forward_token().is_none());
}

#[test]
fn clipboard_forward_is_closed_by_the_first_key_press() {
    let mut parser = StdinAnsiParser::new();
    parser.open_clipboard_forward(4);
    let out = parser.feed(b"a");
    assert_eq!(out.completed_clipboard_forward, Some((4, Vec::new())));
    assert_eq!(out.residue, b"a", "the key itself must still reach the app");
    assert!(parser.active_clipboard_forward_token().is_none());
}

#[test]
fn clipboard_forward_survives_host_reports_and_resizes() {
    let mut parser = StdinAnsiParser::new();
    parser.open_clipboard_forward(11);
    let out = parser.feed(b"\x1b[4;720;1280t");
    assert!(out.completed_clipboard_forward.is_none());
    let out = parser.feed(b"\x1b]11;rgb:0000/0000/0000\x1b\\");
    assert!(out.completed_clipboard_forward.is_none());
    let out = parser.feed(b"\x1b[?62;52c");
    assert!(
        out.completed_clipboard_forward.is_none(),
        "the Primary-DA barrier must not close a clipboard window"
    );
    assert_eq!(parser.active_clipboard_forward_token(), Some(11));
}

#[test]
fn a_reply_arriving_before_the_keypress_wins() {
    let mut parser = StdinAnsiParser::new();
    parser.open_clipboard_forward(2);
    let mut input = Vec::new();
    input.extend_from_slice(b"\x1b]52;c;d29ybGQ=\x1b\\");
    input.extend_from_slice(b"x");
    let out = parser.feed(&input);
    assert_eq!(
        out.completed_clipboard_forward,
        Some((2, b"\x1b]52;c;d29ybGQ=\x1b\\".to_vec()))
    );
    assert_eq!(out.residue, b"x");
}

#[test]
fn clipboard_and_barrier_forwards_are_independent() {
    let mut parser = StdinAnsiParser::new();
    parser.open_clipboard_forward(1);
    parser.open_forward(2, BACKGROUND_QUERY);
    let out = parser.feed(b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\\x1b[?62;52c");
    assert_eq!(
        out.completed_forward,
        Some((2, b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\".to_vec()))
    );
    assert!(out.completed_clipboard_forward.is_none());
    assert_eq!(parser.active_clipboard_forward_token(), Some(1));
}

#[test]
fn clipboard_reply_is_not_accumulated_into_a_barrier_slot() {
    let mut parser = StdinAnsiParser::new();
    parser.open_clipboard_forward(1);
    parser.open_forward(2, BACKGROUND_QUERY);
    let out = parser.feed(b"\x1b]52;c;aGk=\x1b\\");
    assert_eq!(
        out.completed_clipboard_forward,
        Some((1, b"\x1b]52;c;aGk=\x1b\\".to_vec()))
    );
    let out = parser.feed(b"\x1b[?62;52c");
    assert_eq!(
        out.completed_forward,
        Some((2, Vec::new())),
        "the clipboard payload must not leak into the barrier slot"
    );
}

#[test]
fn taking_the_clipboard_slot_hands_the_token_over() {
    let mut parser = StdinAnsiParser::new();
    parser.open_clipboard_forward(6);
    assert_eq!(
        parser.take_active_clipboard_forward(),
        Some((6, Vec::new()))
    );
    assert!(parser.active_clipboard_forward_token().is_none());
    assert_eq!(parser.take_active_clipboard_forward(), None);
}

#[test]
fn clipboard_timeout_only_fires_for_the_open_token() {
    let mut parser = StdinAnsiParser::new();
    parser.open_clipboard_forward(3);
    assert_eq!(parser.close_clipboard_forward_on_timeout(4), None);
    assert_eq!(
        parser.close_clipboard_forward_on_timeout(3),
        Some((3, Vec::new()))
    );
    assert_eq!(parser.close_clipboard_forward_on_timeout(3), None);
}

fn grapheme_cluster_replies(replies: &[HostReply]) -> Vec<u8> {
    replies
        .iter()
        .filter_map(|r| match r {
            HostReply::GraphemeClusterMode(value) => Some(*value),
            _ => None,
        })
        .collect()
}

fn startup_parser() -> StdinAnsiParser {
    let mut parser = StdinAnsiParser::new();
    parser.open_own_query_batch();
    parser.expect_grapheme_cluster_mode_reply();
    parser
}

#[test]
fn grapheme_cluster_mode_replies_are_classified_with_their_value() {
    for value in 0u8..=4 {
        let mut parser = startup_parser();
        let reply = format!("\x1b[?2027;{}$y\x1b[?62;22c", value);
        let out = parser.feed(reply.as_bytes());
        assert!(out.residue.is_empty(), "value {}: {:?}", value, out.residue);
        assert_eq!(
            grapheme_cluster_replies(&out.replies),
            vec![value],
            "value {} must be reported once and not resettled by the barrier",
            value
        );
    }
}

#[test]
fn grapheme_cluster_mode_reply_parses_from_csi_report() {
    match HostReply::from_csi_report(b"\x1b[?2027;3$y") {
        Some(HostReply::GraphemeClusterMode(3)) => {},
        other => panic!("unexpected reply: {:?}", other),
    }
    assert!(HostReply::from_csi_report(b"\x1b[?2027;5$y").is_none());
}

#[test]
fn grapheme_cluster_mode_reply_split_across_two_reads_is_classified() {
    let mut parser = startup_parser();
    let first = parser.feed(b"\x1b[?20");
    assert!(first.residue.is_empty());
    assert!(grapheme_cluster_replies(&first.replies).is_empty());
    let second = parser.feed(b"27;1$y\x1b[?62;22c");
    assert!(second.residue.is_empty());
    assert_eq!(grapheme_cluster_replies(&second.replies), vec![1]);
}

#[test]
fn grapheme_cluster_mode_without_reply_before_the_barrier_settles_as_unsupported() {
    let mut parser = startup_parser();
    let out = parser.feed(b"\x1b[?2026;2$y\x1b[?62;22c");
    assert!(out.residue.is_empty());
    assert_eq!(grapheme_cluster_replies(&out.replies), vec![0]);
    let later = parser.feed(b"\x1b[?62;22c");
    assert!(
        grapheme_cluster_replies(&later.replies).is_empty(),
        "the probe settles only once"
    );
}

#[test]
fn grapheme_cluster_mode_is_not_reported_when_it_was_never_asked() {
    let mut parser = StdinAnsiParser::new();
    let out = parser.feed(b"\x1b[?62;22c");
    assert!(grapheme_cluster_replies(&out.replies).is_empty());
}

#[test]
fn grapheme_cluster_mode_reply_never_reaches_keyboard_input() {
    let mut parser = startup_parser();
    let out = parser.feed(b"a\x1b[?2027;2$yb\x1b[Ac\x1b[?62;22c");
    assert_eq!(out.residue, b"ab\x1b[Ac");
    assert_eq!(grapheme_cluster_replies(&out.replies), vec![2]);
    let unsolicited = parser.feed(b"x\x1b[?2027;1$yy");
    assert_eq!(unsolicited.residue, b"xy");
    assert!(grapheme_cluster_replies(&unsolicited.replies).is_empty());
}

#[test]
fn grapheme_cluster_mode_reply_in_a_forwarded_pane_batch_is_forwarded() {
    let mut parser = StdinAnsiParser::new();
    parser.open_forward(9, GRAPHEME_CLUSTER_QUERY);
    let out = parser.feed(b"\x1b[?2027;1$y\x1b[?62;22c");
    assert!(out.residue.is_empty());
    assert!(
        grapheme_cluster_replies(&out.replies).is_empty(),
        "the pane's reply must not be consumed by zellij"
    );
    assert_eq!(out.completed_forward, Some((9, b"\x1b[?2027;1$y".to_vec())));
}

#[test]
fn grapheme_cluster_mode_replies_are_split_between_zellij_and_a_forwarding_pane() {
    let mut parser = startup_parser();
    parser.open_forward(4, GRAPHEME_CLUSTER_QUERY);
    let own = parser.feed(b"\x1b[?2027;2$y\x1b[?62;22c");
    assert_eq!(grapheme_cluster_replies(&own.replies), vec![2]);
    assert!(own.completed_forward.is_none());
    let pane = parser.feed(b"\x1b[?2027;1$y\x1b[?62;22c");
    assert!(grapheme_cluster_replies(&pane.replies).is_empty());
    assert_eq!(
        pane.completed_forward,
        Some((4, b"\x1b[?2027;1$y".to_vec()))
    );
}

#[test]
fn grapheme_cluster_mode_is_not_settled_by_a_pane_barrier() {
    let mut parser = StdinAnsiParser::new();
    parser.open_forward(3, GRAPHEME_CLUSTER_QUERY);
    parser.open_own_query_batch();
    parser.expect_grapheme_cluster_mode_reply();
    let pane = parser.feed(b"\x1b[?62;22c");
    assert!(grapheme_cluster_replies(&pane.replies).is_empty());
    assert_eq!(pane.completed_forward, Some((3, Vec::new())));
    let own = parser.feed(b"\x1b[?62;22c");
    assert_eq!(grapheme_cluster_replies(&own.replies), vec![0]);
}

#[test]
fn grapheme_cluster_forward_filters_unrelated_reports_and_keeps_latest_match() {
    for value in 0u8..=4 {
        let mut parser = StdinAnsiParser::new();
        parser.open_forward(9, GRAPHEME_CLUSTER_QUERY);
        let first = parser.feed(b"\x1b[?2027;2$y\x1b[?2026;2$y\x1b]11;rgb:1111/2222/3333\x1b\\");
        assert!(first.residue.is_empty());
        assert!(first.completed_forward.is_none());
        assert!(grapheme_cluster_replies(&first.replies).is_empty());

        let expected = format!("\x1b[?2027;{}$y", value);
        let out = parser.feed(format!("{}\x1b[?62;22c", expected).as_bytes());
        assert!(out.residue.is_empty());
        assert!(grapheme_cluster_replies(&out.replies).is_empty());
        assert_eq!(out.completed_forward, Some((9, expected.into_bytes())));
    }
}

#[test]
fn unrelated_grapheme_report_does_not_contaminate_color_or_settle_startup_probe() {
    let mut parser = StdinAnsiParser::new();
    parser.open_forward(5, BACKGROUND_QUERY);
    parser.open_own_query_batch();
    parser.expect_grapheme_cluster_mode_reply();

    let pane = parser.feed(b"\x1b]11;rgb:1111/2222/3333\x1b\\\x1b[?2027;2$y\x1b[?62;22c");
    assert!(pane.residue.is_empty());
    assert!(grapheme_cluster_replies(&pane.replies).is_empty());
    assert_eq!(
        pane.completed_forward,
        Some((5, b"\x1b]11;rgb:1111/2222/3333\x1b\\".to_vec()))
    );

    let own = parser.feed(b"\x1b[?2027;3$y\x1b[?62;22c");
    assert_eq!(grapheme_cluster_replies(&own.replies), vec![3]);
    assert!(own.completed_forward.is_none());
    assert!(!parser.awaiting_replies());
}

#[test]
fn program_status_support_updates_client_state_without_entering_a_color_forward() {
    for support in [
        b"\x1b]7501;?\x1b\\".as_slice(),
        b"\x1b]7501;?:state=busy\x07".as_slice(),
    ] {
        let mut parser = StdinAnsiParser::new();
        parser.open_forward(7501, BACKGROUND_QUERY);
        let out = parser.feed(support);
        assert!(out.residue.is_empty());
        assert!(out
            .replies
            .iter()
            .any(|reply| matches!(reply, HostReply::ProgramStatusSupport)));
        assert!(out.completed_forward.is_none());

        let color = b"\x1b]11;rgb:1111/2222/3333\x1b\\";
        let mut response = color.to_vec();
        response.extend_from_slice(b"\x1b[?62;22c");
        let out = parser.feed(&response);
        assert!(out.residue.is_empty());
        assert_eq!(out.completed_forward, Some((7501, color.to_vec())));
    }
}

#[test]
fn a_terminal_name_reply_is_classified_and_stripped() {
    let mut p = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut p, b"a\x1bP>|Zellij(0.47.0)\x1b\\b");
    assert_eq!(residue, b"ab".to_vec());
    assert!(
        matches!(replies.as_slice(), [HostReply::TerminalName(name)] if name == "Zellij(0.47.0)"),
        "{:?}",
        replies
    );
}

#[test]
fn a_terminal_name_reply_split_across_reads_is_classified_once_complete() {
    let mut p = StdinAnsiParser::new();
    let first = p.feed(b"\x1bP>|Zel");
    assert!(first.residue.is_empty());
    assert!(first.replies.is_empty());
    assert!(first.has_partial_state);
    let second = p.feed(b"lij(0.47.0)\x1b\\x");
    assert_eq!(second.residue, b"x".to_vec());
    assert!(
        matches!(second.replies.as_slice(), [HostReply::TerminalName(name)] if name == "Zellij(0.47.0)"),
        "{:?}",
        second.replies
    );
}

#[test]
fn another_terminals_name_reply_is_stripped_too() {
    let mut p = StdinAnsiParser::new();
    let (replies, residue) = feed_once(&mut p, b"\x1bP>|iTerm2 3.5.0\x1b\\");
    assert!(residue.is_empty(), "residue: {:?}", residue);
    assert!(
        matches!(replies.as_slice(), [HostReply::TerminalName(name)] if name == "iTerm2 3.5.0"),
        "{:?}",
        replies
    );
}

#[test]
fn a_terminal_name_reply_prefix_is_released_quickly_when_no_reply_is_expected() {
    let mut p = StdinAnsiParser::new();
    let out = p.feed(b"\x1bP>");
    assert!(out.residue.is_empty());
    assert!(out.has_partial_state);
    assert_eq!(p.pending_partial(), PendingPartial::BareIntroducer);
    assert_eq!(p.finalize_fast_partial(), b"\x1bP>".to_vec());
    assert_eq!(p.pending_partial(), PendingPartial::None);
}

#[test]
fn a_terminal_name_reply_prefix_is_held_while_startup_replies_are_expected() {
    let mut p = StdinAnsiParser::new();
    p.open_own_query_batch();
    p.feed(b"\x1bP>");
    assert_eq!(p.pending_partial(), PendingPartial::ReplyInProgress);
    let out = p.feed(b"|xterm(390)\x1b\\");
    assert!(out.residue.is_empty(), "residue: {:?}", out.residue);
    assert!(
        matches!(out.replies.as_slice(), [HostReply::TerminalName(name)] if name == "xterm(390)"),
        "{:?}",
        out.replies
    );
}
