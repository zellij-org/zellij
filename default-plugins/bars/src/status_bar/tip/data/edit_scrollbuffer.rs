use crate::painting::{PaintStyle, Painted, PaintedLine};
use crate::status_bar::unstyled_len;

use crate::painting::Ink;
use crate::status_bar::{action_key, style_key_with_modifier, LinePart};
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

pub fn edit_scrollbuffer_full(help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(0);

    let mut bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("Search through the scrollbuffer using your default "),
        PaintStyle::new().fg(green_color).bold().paint("$EDITOR"),
        PaintStyle::new().paint(" with "),
    ];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

pub fn edit_scrollbuffer_medium(help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(0);

    let mut bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("Search the scrollbuffer using your "),
        PaintStyle::new().fg(green_color).bold().paint("$EDITOR"),
        PaintStyle::new().paint(" with "),
    ];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

pub fn edit_scrollbuffer_short(help: &ModeInfo) -> LinePart {
    let green_color = Ink::Emphasis(0);

    let mut bits = vec![
        PaintStyle::new().paint(" Search using "),
        PaintStyle::new().fg(green_color).bold().paint("$EDITOR"),
        PaintStyle::new().paint(" with "),
    ];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

fn add_keybinds<'a>(help: &'a ModeInfo) -> Vec<Painted<'a>> {
    let to_pane = action_key(
        &help.get_mode_keybinds(),
        &[Action::SwitchToMode {
            input_mode: InputMode::Scroll,
        }],
    );
    let edit_buffer = action_key(
        &help.get_keybinds_for_mode(InputMode::Scroll),
        &[
            Action::EditScrollback { ansi: false },
            Action::SwitchToMode {
                input_mode: InputMode::Normal,
            },
        ],
    );

    if edit_buffer.is_empty() {
        return vec![PaintStyle::new().bold().paint("UNBOUND")];
    }

    let mut bits = vec![];
    bits.extend(style_key_with_modifier(&to_pane));
    bits.push(PaintStyle::new().paint(", "));
    bits.extend(style_key_with_modifier(&edit_buffer));
    bits
}
