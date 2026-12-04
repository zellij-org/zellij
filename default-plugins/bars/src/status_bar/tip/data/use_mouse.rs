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

pub fn use_mouse_full(_help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(2);

    strings!(&[
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().fg(green_color).bold().paint("Use the mouse"),
        PaintStyle::new().paint(" to switch pane focus, scroll through the pane scrollbuffer, switch or scroll through the tabs."),
    ])
}

pub fn use_mouse_medium(_help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(2);

    strings!(&[
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new()
            .fg(green_color)
            .bold()
            .paint("Use the mouse"),
        PaintStyle::new().paint(" to switch pane/tabs or scroll through the pane scrollbuffer."),
    ])
}

pub fn use_mouse_short(_help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(2);

    strings!(&[
        PaintStyle::new()
            .fg(green_color)
            .bold()
            .paint(" Use the mouse"),
        PaintStyle::new().paint(" to switch pane/tabs or scroll."),
    ])
}
