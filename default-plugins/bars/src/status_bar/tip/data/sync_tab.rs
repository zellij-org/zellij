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

pub fn sync_tab_full(help: &ModeInfo) -> LinePart {
    let mut bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("Sync a tab and write keyboard input to all its panes with "),
    ];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

pub fn sync_tab_medium(help: &ModeInfo) -> LinePart {
    let mut bits = vec![
        PaintStyle::new().paint(" Tip: "),
        PaintStyle::new().paint("Sync input to panes in a tab with "),
    ];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

pub fn sync_tab_short(help: &ModeInfo) -> LinePart {
    let mut bits = vec![PaintStyle::new().paint(" Sync input in a tab with ")];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

fn add_keybinds<'a>(help: &'a ModeInfo) -> Vec<Painted<'a>> {
    let to_tab = action_key(
        &help.get_mode_keybinds(),
        &[Action::SwitchToMode {
            input_mode: InputMode::Tab,
        }],
    );
    let sync_tabs = action_key(
        &help.get_keybinds_for_mode(InputMode::Tab),
        &[
            Action::ToggleActiveSyncTab,
            Action::SwitchToMode {
                input_mode: InputMode::Normal,
            },
        ],
    );

    if sync_tabs.is_empty() {
        return vec![PaintStyle::new().bold().paint("UNBOUND")];
    }

    let mut bits = vec![];
    bits.extend(style_key_with_modifier(&to_tab));
    bits.push(PaintStyle::new().paint(", "));
    bits.extend(style_key_with_modifier(&sync_tabs));
    bits
}
