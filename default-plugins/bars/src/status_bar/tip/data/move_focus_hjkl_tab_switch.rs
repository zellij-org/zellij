use crate::painting::{PaintStyle, Painted, PaintedLine};
use crate::status_bar::unstyled_len;

use crate::status_bar::{action_key_group, style_key_with_modifier, LinePart};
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

pub fn move_focus_hjkl_tab_switch_full(help: &ModeInfo) -> LinePart {
    let mut bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("When changing focus with "),
    ];
    bits.extend(add_keybinds(help));
    bits.push(PaintStyle::new().paint(" moving off screen left/right focuses the next tab."));
    strings!(&bits)
}

pub fn move_focus_hjkl_tab_switch_medium(help: &ModeInfo) -> LinePart {
    let mut bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("Changing focus with "),
    ];
    bits.extend(add_keybinds(help));
    bits.push(PaintStyle::new().paint(" off screen focuses the next tab."));
    strings!(&bits)
}

pub fn move_focus_hjkl_tab_switch_short(help: &ModeInfo) -> LinePart {
    let mut bits = add_keybinds(help);
    bits.push(PaintStyle::new().paint(" off screen edge focuses next tab."));
    strings!(&bits)
}

fn add_keybinds<'a>(help: &'a ModeInfo) -> Vec<Painted<'a>> {
    let pane_keymap = help.get_keybinds_for_mode(InputMode::Pane);
    let move_focus_keys = action_key_group(
        &pane_keymap,
        &[
            &[Action::MoveFocusOrTab {
                direction: Direction::Left,
            }],
            &[Action::MoveFocusOrTab {
                direction: Direction::Right,
            }],
        ],
    );

    let mut arrows = vec![];
    let mut letters = vec![];
    for key in move_focus_keys.into_iter() {
        let key_str = key.to_string();
        if key_str.contains('←')
            || key_str.contains('↓')
            || key_str.contains('↑')
            || key_str.contains('→')
        {
            arrows.push(key);
        } else {
            letters.push(key);
        }
    }
    let arrows = style_key_with_modifier(&arrows);
    let letters = style_key_with_modifier(&letters);
    if arrows.is_empty() && letters.is_empty() {
        vec![PaintStyle::new().bold().paint("UNBOUND")]
    } else if arrows.is_empty() || letters.is_empty() {
        arrows.into_iter().chain(letters.into_iter()).collect()
    } else {
        arrows
            .into_iter()
            .chain(vec![PaintStyle::new().paint(" or ")].into_iter())
            .chain(letters.into_iter())
            .collect()
    }
}
