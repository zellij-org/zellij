/// Pasted text is data. With default settings a pane's tty acts on control
/// bytes such as ^C, ^Z, ^\ and ^S as it receives them, whatever the program
/// has read of the bracketed paste so far: after a pasted ^C, bash's readline
/// can drop the paste and read the rest as typed input. Keep only tab, LF and
/// CR from the control range. Bytes below 0x80 never occur inside a
/// multi-byte UTF-8 sequence, so UTF-8 text stays valid.
pub fn without_control_bytes(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.retain(|&byte| !is_filtered_control_byte(byte));
    bytes
}

pub fn is_filtered_control_byte(byte: u8) -> bool {
    matches!(byte, 0x00..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x7f)
}

#[cfg(test)]
mod tests {
    use super::without_control_bytes;

    #[test]
    fn keeps_only_tab_lf_cr_from_the_control_range() {
        let all: Vec<u8> = (0u8..=0x7f).collect();
        let mut expected = b"\t\n\r".to_vec();
        expected.extend(0x20u8..=0x7e);
        assert_eq!(without_control_bytes(all), expected);
    }

    #[test]
    fn keeps_utf8_text_intact() {
        assert_eq!(
            without_control_bytes("π ≥ 𝜏\u{3}\u{13}€\u{85}".as_bytes().to_vec()),
            "π ≥ 𝜏€\u{85}".as_bytes().to_vec()
        );
    }
}
