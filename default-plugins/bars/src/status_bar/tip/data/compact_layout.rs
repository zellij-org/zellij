use crate::painting::{PaintStyle, Painted, PaintedLine};
use crate::status_bar::unstyled_len;

use crate::painting::Ink;
use crate::status_bar::LinePart;
use crate::status_bar::{action_key, style_key_with_modifier};
use zellij_tile::prelude::{actions::Action, *};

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

pub fn compact_layout_full(help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(0);

    let mut bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("UI taking up too much space? Start Zellij with "),
        PaintStyle::new()
            .fg(green_color)
            .bold()
            .paint("zellij -l compact"),
        PaintStyle::new().paint(" or remove pane frames with "),
    ];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

pub fn compact_layout_medium(help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(0);

    let mut bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("To save screen space, start Zellij with "),
        PaintStyle::new()
            .fg(green_color)
            .bold()
            .paint("zellij -l compact"),
        PaintStyle::new().paint(" or remove frames with "),
    ];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

pub fn compact_layout_short(help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(0);

    let mut bits = vec![
        PaintStyle::new().paint(" Save screen space, start with: "),
        PaintStyle::new()
            .fg(green_color)
            .bold()
            .paint("zellij -l compact"),
        PaintStyle::new().paint(" or remove frames with "),
    ];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

fn add_keybinds<'a>(help: &'a ModeInfo) -> Vec<Painted<'a>> {
    let to_pane = action_key(
        &help.get_mode_keybinds(),
        &[Action::SwitchToMode {
            input_mode: InputMode::Pane,
        }],
    );
    let pane_frames = action_key(
        &help.get_keybinds_for_mode(InputMode::Pane),
        &[
            Action::TogglePaneFrames,
            Action::SwitchToMode {
                input_mode: InputMode::Normal,
            },
        ],
    );

    if pane_frames.is_empty() {
        return vec![PaintStyle::new().bold().paint("UNBOUND")];
    }

    let mut bits = vec![];
    bits.extend(style_key_with_modifier(&to_pane));
    bits.push(PaintStyle::new().paint(", "));
    bits.extend(style_key_with_modifier(&pane_frames));
    bits
}
