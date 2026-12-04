use super::fixtures::*;
use super::harness::{Bar, Report};
use insta::assert_snapshot;
use zellij_tile::prelude::*;

const TIP_NAMES: [&str; 10] = [
    "quicknav",
    "floating_panes_mouse",
    "send_mouse_clicks_to_terminal",
    "move_focus_hjkl_tab_switch",
    "zellij_setup_check",
    "use_mouse",
    "sync_tab",
    "edit_scrollbuffer",
    "compact_layout",
    "move_tabs",
];

fn base_mode_for(preset: Preset) -> InputMode {
    match preset {
        Preset::UnlockFirst => InputMode::Locked,
        _ => InputMode::Normal,
    }
}

#[test]
fn every_tip_name_is_known() {
    let mut known: Vec<&str> = crate::status_bar::tip_names();
    known.sort_unstable();
    let mut listed = TIP_NAMES.to_vec();
    listed.sort_unstable();
    assert_eq!(known, listed);
}

#[test]
fn status_bar_every_mode_with_each_preset() {
    let mut report = Report::new();
    for preset in [Preset::Default, Preset::UnlockFirst] {
        for mode in ALL_MODES {
            let scene = Scene::default().with(|s| {
                s.preset = preset;
                s.mode = mode;
                s.base_mode = Some(base_mode_for(preset));
            });
            let mut bar = Bar::status_bar(scene);
            report.add(&format!("{:?}, {:?}", preset, mode), bar.screen(1, 220));
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn status_bar_every_mode_in_other_looks() {
    let mut report = Report::new();
    for (theme, simplified_ui) in [
        (Theme::EightBit, false),
        (Theme::RgbWithHover, false),
        (Theme::Rgb, true),
        (Theme::EightBit, true),
    ] {
        for mode in ALL_MODES {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.simplified_ui = simplified_ui;
                s.mode = mode;
            });
            let mut bar = Bar::status_bar(scene);
            report.add(
                &format!("{:?}, simplified_ui {}, {:?}", theme, simplified_ui, mode),
                bar.screen(1, 220),
            );
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn status_bar_width_sweep() {
    let mut report = Report::new();
    for (preset, mode) in [
        (Preset::Default, InputMode::Normal),
        (Preset::Default, InputMode::Locked),
        (Preset::Default, InputMode::Pane),
        (Preset::Default, InputMode::Tab),
        (Preset::Default, InputMode::Resize),
        (Preset::Default, InputMode::Search),
        (Preset::Default, InputMode::Session),
        (Preset::Default, InputMode::Tmux),
        (Preset::UnlockFirst, InputMode::Locked),
        (Preset::UnlockFirst, InputMode::Normal),
        (Preset::UnlockFirst, InputMode::Pane),
    ] {
        for simplified_ui in [false, true] {
            let scene = Scene::default().with(|s| {
                s.preset = preset;
                s.mode = mode;
                s.base_mode = Some(base_mode_for(preset));
                s.simplified_ui = simplified_ui;
            });
            let mut bar = Bar::status_bar(scene);
            report.add(
                &format!("{:?}, {:?}, simplified_ui {}", preset, mode, simplified_ui),
                bar.width_sweep(1, (6..=220).step_by(6)),
            );
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn status_bar_without_keybindings() {
    let mut report = Report::new();
    for mode in [InputMode::Normal, InputMode::Pane, InputMode::Locked] {
        let scene = Scene::default().with(|s| {
            s.preset = Preset::Empty;
            s.mode = mode;
        });
        let mut bar = Bar::status_bar(scene.clone());
        report.add(&format!("one line, {:?}", mode), bar.screen(1, 160));
        let mut bar = Bar::classic_status_bar(scene);
        report.add(&format!("classic, {:?}", mode), bar.screen(2, 160));
    }
    assert_snapshot!(report.finish());
}

fn message_scenes() -> Vec<(&'static str, Scene, Vec<Event>)> {
    let fullscreen = |mode: InputMode| {
        Scene::default().with(move |s| {
            s.mode = mode;
            let tab = s.active_tab_mut();
            tab.is_fullscreen_active = true;
            tab.panes_to_hide = 3;
        })
    };
    let floating = |mode: InputMode| {
        Scene::default().with(move |s| {
            s.mode = mode;
            let tab = s.active_tab_mut();
            tab.are_floating_panes_visible = true;
            tab.selectable_floating_panes_count = 2;
        })
    };
    vec![
        (
            "copied to a command",
            Scene::default(),
            vec![Event::CopyToClipboard(CopyDestination::Command)],
        ),
        (
            "copied to the primary selection",
            Scene::default(),
            vec![Event::CopyToClipboard(CopyDestination::Primary)],
        ),
        (
            "copied to the system clipboard",
            Scene::default(),
            vec![Event::CopyToClipboard(CopyDestination::System)],
        ),
        (
            "clipboard failure",
            Scene::default(),
            vec![Event::SystemClipboardFailure],
        ),
        (
            "clipboard message cleared by input",
            Scene::default(),
            vec![
                Event::CopyToClipboard(CopyDestination::System),
                Event::InputReceived,
            ],
        ),
        (
            "descended into a nested session",
            Scene::default().with(|s| {
                s.session_dimmed = true;
                s.nested_ascend_keys = vec![key("Ctrl o"), key("Esc")];
            }),
            vec![],
        ),
        (
            "descended into a nested session without ascend keys",
            Scene::default().with(|s| s.session_dimmed = true),
            vec![],
        ),
        (
            "ascended to the host session",
            Scene::default().with(|s| {
                s.session_ascended = true;
                s.nested_descend_keys = vec![key("Ctrl o")];
            }),
            vec![],
        ),
        (
            "fullscreen in normal mode",
            fullscreen(InputMode::Normal),
            vec![],
        ),
        (
            "fullscreen in locked mode",
            fullscreen(InputMode::Locked),
            vec![],
        ),
        (
            "fullscreen in pane mode",
            fullscreen(InputMode::Pane),
            vec![],
        ),
        (
            "floating in normal mode",
            floating(InputMode::Normal),
            vec![],
        ),
        (
            "floating in locked mode",
            floating(InputMode::Locked),
            vec![],
        ),
        ("floating in pane mode", floating(InputMode::Pane), vec![]),
        (
            "a single pane",
            Scene::default().with(|s| s.active_tab_mut().selectable_tiled_panes_count = 1),
            vec![],
        ),
        (
            "a single pane in pane mode",
            Scene::default().with(|s| {
                s.mode = InputMode::Pane;
                s.active_tab_mut().selectable_tiled_panes_count = 1;
            }),
            vec![],
        ),
        (
            "a previous session to go back to",
            Scene::default(),
            vec![Event::SessionHistoryUpdate(SessionHistoryInfo {
                current: "my-session".to_owned(),
                previous: Some("other-session".to_owned()),
                ..Default::default()
            })],
        ),
        (
            "marking a pane group",
            Scene::default(),
            vec![Event::ModeUpdate(ModeInfo {
                currently_marking_pane_group: Some(true),
                ..Scene::default().mode_info()
            })],
        ),
        (
            "bars are hidden",
            Scene::default().with(|s| s.mode = InputMode::Pane),
            vec![Event::ModeUpdate(ModeInfo {
                hidden_bars: HiddenBars::All,
                ..Scene::default()
                    .with(|s| s.mode = InputMode::Pane)
                    .mode_info()
            })],
        ),
        (
            "no active tab",
            Scene::default().with(|s| s.tabs = vec![]),
            vec![],
        ),
    ]
}

#[test]
fn status_bar_messages_one_line() {
    let mut report = Report::new();
    for (title, scene, events) in message_scenes() {
        for theme in [Theme::Rgb, Theme::EightBit] {
            let mut bar = Bar::status_bar(scene.clone().with(|s| s.theme = theme));
            for event in events.clone() {
                bar.send(event);
            }
            report.add(
                &format!("{}, {:?}", title, theme),
                bar.width_sweep(1, [200, 90, 50, 24, 10]),
            );
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn status_bar_messages_classic() {
    let mut report = Report::new();
    for (title, scene, events) in message_scenes() {
        for theme in [Theme::Rgb, Theme::EightBit] {
            let mut bar = Bar::classic_status_bar(scene.clone().with(|s| s.theme = theme));
            for event in events.clone() {
                bar.send(event);
            }
            report.add(
                &format!("{}, {:?}, two rows", title, theme),
                bar.width_sweep(2, [200, 90, 50, 24, 10]),
            );
            report.add(
                &format!("{}, {:?}, one row", title, theme),
                bar.screen(1, 200),
            );
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn classic_status_bar_every_mode() {
    let mut report = Report::new();
    for preset in [Preset::Default, Preset::UnlockFirst] {
        for (theme, simplified_ui) in [
            (Theme::Rgb, false),
            (Theme::EightBit, false),
            (Theme::Rgb, true),
        ] {
            for mode in ALL_MODES {
                let scene = Scene::default().with(|s| {
                    s.preset = preset;
                    s.mode = mode;
                    s.base_mode = Some(base_mode_for(preset));
                    s.theme = theme;
                    s.simplified_ui = simplified_ui;
                });
                let mut bar = Bar::classic_status_bar(scene);
                let title = format!(
                    "{:?}, {:?}, simplified_ui {}, {:?}",
                    preset, theme, simplified_ui, mode
                );
                report.add(&format!("{}, two rows", title), bar.screen(2, 220));
                report.add(&format!("{}, one row", title), bar.screen(1, 220));
            }
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn classic_status_bar_width_sweep() {
    let mut report = Report::new();
    for (preset, mode, simplified_ui) in [
        (Preset::Default, InputMode::Normal, false),
        (Preset::Default, InputMode::Normal, true),
        (Preset::Default, InputMode::Locked, false),
        (Preset::Default, InputMode::Pane, false),
        (Preset::Default, InputMode::Tmux, false),
        (Preset::UnlockFirst, InputMode::Locked, false),
        (Preset::UnlockFirst, InputMode::Normal, true),
        (Preset::UnlockFirst, InputMode::Tab, false),
    ] {
        let scene = Scene::default().with(|s| {
            s.preset = preset;
            s.mode = mode;
            s.base_mode = Some(base_mode_for(preset));
            s.simplified_ui = simplified_ui;
        });
        let mut bar = Bar::classic_status_bar(scene);
        report.add(
            &format!("{:?}, {:?}, simplified_ui {}", preset, mode, simplified_ui),
            bar.width_sweep(2, (5..=220).step_by(5)),
        );
    }
    let swap_layout = Scene::default().with(|s| {
        let tab = s.active_tab_mut();
        tab.active_swap_layout_name = Some("vertical".to_owned());
    });
    let mut bar = Bar::classic_status_bar(swap_layout.clone());
    report.add("swap layout", bar.width_sweep(2, (20..=220).step_by(10)));
    let mut bar = Bar::classic_status_bar(swap_layout.with(|s| {
        s.active_tab_mut().is_swap_layout_dirty = true;
        s.mode = InputMode::Locked;
    }));
    report.add("dirty swap layout while locked", bar.screen(2, 220));
    assert_snapshot!(report.finish());
}

#[test]
fn classic_status_bar_tips() {
    let mut report = Report::new();
    for tip in TIP_NAMES {
        for (theme, preset) in [
            (Theme::Rgb, Preset::Default),
            (Theme::EightBit, Preset::UnlockFirst),
        ] {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.preset = preset;
            });
            let mut bar = Bar::classic_status_bar(scene);
            bar.tip(tip);
            report.add(
                &format!("{}, {:?}, {:?}", tip, theme, preset),
                bar.width_sweep(2, (10..=240).step_by(10)),
            );
        }
    }
    let mut bar = Bar::classic_status_bar(Scene::default());
    bar.tip("no-such-tip");
    report.add("unknown tip", bar.screen(2, 200));
    assert_snapshot!(report.finish());
}

#[test]
fn status_bar_hover() {
    let mut report = Report::new();
    for (theme, mode, simplified_ui) in [
        (Theme::Rgb, InputMode::Normal, false),
        (Theme::RgbWithHover, InputMode::Normal, false),
        (Theme::EightBit, InputMode::Normal, true),
        (Theme::Rgb, InputMode::Pane, false),
        (Theme::RgbWithHover, InputMode::Resize, false),
        (Theme::Rgb, InputMode::Tab, true),
        (Theme::Rgb, InputMode::Locked, false),
    ] {
        let scene = Scene::default().with(|s| {
            s.theme = theme;
            s.mode = mode;
            s.simplified_ui = simplified_ui;
            s.active_tab_mut().are_floating_panes_visible = mode == InputMode::Normal;
        });
        let mut bar = Bar::status_bar(scene);
        report.add(
            &format!("{:?}, {:?}, simplified_ui {}", theme, mode, simplified_ui),
            bar.hover_sweep(1, 200),
        );
    }
    let scene = Scene::default().with(|s| {
        s.preset = Preset::UnlockFirst;
        s.base_mode = Some(InputMode::Locked);
        s.mode = InputMode::Normal;
    });
    let mut bar = Bar::status_bar(scene);
    report.add("unlock-first, normal", bar.hover_sweep(1, 200));
    assert_snapshot!(report.finish());
}
