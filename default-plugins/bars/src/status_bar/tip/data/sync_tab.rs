use crate::status_bar::unstyled_len;
use nu_ansi_term::{AnsiString, AnsiStrings, Style};

use crate::status_bar::{action_key, style_key_with_modifier, LinePart};
use zellij_tile::prelude::{actions::Action, *};

macro_rules! strings {
    ($ANSIStrings:expr) => {{
        let strings: &[AnsiString] = $ANSIStrings;

        let ansi_strings = AnsiStrings(strings);

        LinePart {
            part: format!("{}", ansi_strings),
            len: unstyled_len(&ansi_strings),
            ..Default::default()
        }
    }};
}

pub fn sync_tab_full(help: &ModeInfo) -> LinePart {
    let mut bits = vec![
        Style::new().paint(" Tip: "),
        Style::new().paint("Sync a tab and write keyboard input to all its panes with "),
    ];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

pub fn sync_tab_medium(help: &ModeInfo) -> LinePart {
    let mut bits = vec![
        Style::new().paint(" Tip: "),
        Style::new().paint("Sync input to panes in a tab with "),
    ];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

pub fn sync_tab_short(help: &ModeInfo) -> LinePart {
    let mut bits = vec![Style::new().paint(" Sync input in a tab with ")];
    bits.extend(add_keybinds(help));
    strings!(&bits)
}

fn add_keybinds<'a>(help: &'a ModeInfo) -> Vec<AnsiString<'a>> {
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
        return vec![Style::new().bold().paint("UNBOUND")];
    }

    let mut bits = vec![];
    bits.extend(style_key_with_modifier(&to_tab, &help.style.colors, None));
    bits.push(Style::new().paint(", "));
    bits.extend(style_key_with_modifier(
        &sync_tabs,
        &help.style.colors,
        None,
    ));
    bits
}
