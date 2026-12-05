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

pub fn mouse_click_to_terminal_full(_help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(2);
    let orange_color = Ink::Emphasis(0);

    strings!(&[
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().fg(orange_color).bold().paint("Shift"),
        PaintStyle::new().paint(" + <"),
        PaintStyle::new()
            .fg(green_color)
            .bold()
            .paint("mouse-click"),
        PaintStyle::new()
            .paint("> bypasses Zellij and sends the mouse click directly to the terminal."),
    ])
}

pub fn mouse_click_to_terminal_medium(_help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(2);
    let orange_color = Ink::Emphasis(0);
    strings!(&[
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().fg(orange_color).bold().paint("Shift"),
        PaintStyle::new().paint(" + <"),
        PaintStyle::new()
            .fg(green_color)
            .bold()
            .paint("mouse-click"),
        PaintStyle::new().paint("> sends the click directly to the terminal."),
    ])
}

pub fn mouse_click_to_terminal_short(_help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(2);
    let orange_color = Ink::Emphasis(0);

    strings!(&[
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().fg(orange_color).bold().paint("Shift"),
        PaintStyle::new().paint(" + <"),
        PaintStyle::new()
            .fg(green_color)
            .bold()
            .paint("mouse-click"),
        PaintStyle::new().paint("> => sends click to terminal."),
    ])
}
