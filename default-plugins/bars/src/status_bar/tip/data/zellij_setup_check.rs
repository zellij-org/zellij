use crate::painting::{PaintStyle, Painted, PaintedLine};
use crate::status_bar::unstyled_len;

use crate::painting::Ink;
use crate::status_bar::LinePart;
use zellij_tile::prelude::*;

macro_rules! strings {
    ($PaintedLine:expr) => {{
        let strings: &[Painted] = $PaintedLine;

        let ansi_strings = PaintedLine(strings);

        LinePart {
            part: format!("{}", ansi_strings),
            len: unstyled_len(&ansi_strings),
            ..Default::default()
        }
    }};
}

pub fn zellij_setup_check_full(_help: &ModeInfo) -> LinePart {
    let orange_color = Ink::Emphasis(0);

    strings!(&[
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("Having issues with Zellij? Try running "),
        PaintStyle::new()
            .fg(orange_color)
            .bold()
            .paint("zellij setup --check"),
    ])
}

pub fn zellij_setup_check_medium(_help: &ModeInfo) -> LinePart {
    let orange_color = Ink::Emphasis(0);

    strings!(&[
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("Run "),
        PaintStyle::new()
            .fg(orange_color)
            .bold()
            .paint("zellij setup --check"),
        PaintStyle::new().paint(" to find issues"),
    ])
}

pub fn zellij_setup_check_short(_help: &ModeInfo) -> LinePart {
    let orange_color = Ink::Emphasis(0);

    strings!(&[
        PaintStyle::new().paint(" Run "),
        PaintStyle::new()
            .fg(orange_color)
            .bold()
            .paint("zellij setup --check"),
        PaintStyle::new().paint(" to find issues"),
    ])
}
