/// Removes bracketed paste begin/end markers (`\x1b[200~`, `\x1b[201~`) in a single
/// linear pass, including nested markers that only become contiguous after an inner
/// marker is removed.
pub fn without_paste_markers(bytes: Vec<u8>) -> Vec<u8> {
    const MARKERS: [&[u8]; 2] = [b"\x1b[200~", b"\x1b[201~"];
    let mut out = Vec::with_capacity(bytes.len());
    for byte in bytes {
        out.push(byte);
        if byte == b'~' {
            for marker in MARKERS {
                if out.ends_with(marker) {
                    out.truncate(out.len() - marker.len());
                    break;
                }
            }
        }
    }
    out
}

/// Drops C0 control bytes other than tab, LF and CR, and DEL from pasted text.
///
/// With default tty settings (`ISIG`, `IXON`), control bytes such as `^C` or `^S`
/// are acted on by the pane's tty before the running program finishes reading a
/// bracketed paste. Bytes below `0x80` never appear inside multi-byte UTF-8
/// sequences, so valid UTF-8 stays valid.
pub fn without_control_bytes(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.retain(|b| !matches!(b, 0x00..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x7f));
    bytes
}

/// Removes embedded bracketed-paste markers and dangerous control bytes from pasted text.
pub fn sanitize_paste_bytes(bytes: Vec<u8>) -> Vec<u8> {
    without_control_bytes(without_paste_markers(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_tab_lf_cr_from_control_range() {
        let all: Vec<u8> = (0u8..=0x7f).collect();
        let mut expected = b"\t\n\r".to_vec();
        expected.extend(0x20u8..=0x7e);
        assert_eq!(without_control_bytes(all), expected);
    }

    #[test]
    fn keeps_utf8_text_intact() {
        assert_eq!(
            without_control_bytes("π ≥ 𝜏\u{3}\u{13}€\u{7f}".as_bytes().to_vec()),
            "π ≥ 𝜏€".as_bytes().to_vec()
        );
    }

    #[test]
    fn sanitize_removes_markers_and_control_bytes() {
        assert_eq!(
            sanitize_paste_bytes(b"echo one\x03\n\x1b[201~echo two\x13\t\r".to_vec()),
            b"echo one\necho two\t\r".to_vec()
        );
    }

    #[test]
    fn removes_nested_markers_in_one_pass() {
        assert_eq!(
            without_paste_markers(b"\x1b[20\x1b[201~1~echo".to_vec()),
            b"echo".to_vec()
        );
        assert_eq!(
            without_paste_markers(b"\x1b[200\x1b[201~~echo".to_vec()),
            b"echo".to_vec()
        );
    }
}
