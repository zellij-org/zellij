use crate::painting::{PaintStyle, Painted, PaintedLine};
use crate::status_bar::unstyled_len;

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

pub fn floating_panes_mouse_full(help: &ModeInfo) -> LinePart {
    let mut bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("Toggle floating panes with "),
    ];
    bits.extend(add_keybinds(help));
    bits.push(PaintStyle::new().paint(" and move them with keyboard or mouse"));
    strings!(&bits)
}

pub fn floating_panes_mouse_medium(help: &ModeInfo) -> LinePart {
    let mut bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("Toggle floating panes with "),
    ];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

pub fn floating_panes_mouse_short(help: &ModeInfo) -> LinePart {
    let mut bits = add_keybinds(help);
    bits.push(PaintStyle::new().paint(" => floating panes"));
    strings!(&bits)
}

fn add_keybinds<'a>(help: &'a ModeInfo) -> Vec<Painted<'a>> {
    let to_pane = action_key(
        &help.get_mode_keybinds(),
        &[Action::SwitchToMode {
            input_mode: InputMode::Pane,
        }],
    );
    let floating_toggle = action_key(
        &help.get_keybinds_for_mode(InputMode::Pane),
        &[
            Action::ToggleFloatingPanes,
            Action::SwitchToMode {
                input_mode: InputMode::Normal,
            },
        ],
    );

    if floating_toggle.is_empty() {
        return vec![PaintStyle::new().bold().paint("UNBOUND")];
    }

    let mut bits = vec![];
    bits.extend(style_key_with_modifier(&to_pane));
    bits.push(PaintStyle::new().paint(", "));
    bits.extend(style_key_with_modifier(&floating_toggle));
    bits
}
