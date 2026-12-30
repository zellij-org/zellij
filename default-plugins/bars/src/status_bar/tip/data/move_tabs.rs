use crate::painting::{PaintStyle, Painted, PaintedLine};
use crate::status_bar::unstyled_len;

use crate::painting::Ink;
use zellij_tile::prelude::*;

use crate::status_bar::LinePart;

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

pub fn move_tabs_full(_help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(2);

    let bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("Wrong order of tabs? You can move them to left and right with: "),
        PaintStyle::new().fg(green_color).bold().paint("Alt + i"),
        PaintStyle::new().paint(" (left) and "),
        PaintStyle::new().fg(green_color).bold().paint("Alt + o"),
        PaintStyle::new().paint(" (right)"),
    ];
    strings!(&bits)
}

pub fn move_tabs_medium(_help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(2);

    let bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("You can move tabs to left and right with: "),
        PaintStyle::new().fg(green_color).bold().paint("Alt + i"),
        PaintStyle::new().paint(" (left) and "),
        PaintStyle::new().fg(green_color).bold().paint("Alt + o"),
        PaintStyle::new().paint(" (right)"),
    ];
    strings!(&bits)
}

pub fn move_tabs_short(_help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(2);

    let bits = vec![
        PaintStyle::new().paint(" Move tabs with: "),
        PaintStyle::new().fg(green_color).bold().paint("Alt + i"),
        PaintStyle::new().paint(" (left) and "),
        PaintStyle::new().fg(green_color).bold().paint("Alt + o"),
        PaintStyle::new().paint(" (right)"),
    ];
    strings!(&bits)
}
