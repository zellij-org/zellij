use super::fixtures::*;
use super::harness::{Bar, Report};
use insta::assert_snapshot;
use std::collections::HashMap;
use zellij_tile::prelude::*;

const LOOKS: [(Theme, bool); 6] = [
    (Theme::Rgb, false),
    (Theme::Rgb, true),
    (Theme::EightBit, false),
    (Theme::EightBit, true),
    (Theme::RgbWithHover, false),
    (Theme::RgbWithHover, true),
];

#[test]
fn compact_bar_every_mode() {
    let mut report = Report::new();
    for (theme, simplified_ui) in [(Theme::Rgb, false), (Theme::EightBit, true)] {
        for mode in ALL_MODES {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.simplified_ui = simplified_ui;
                s.mode = mode;
            });
            let mut bar = Bar::compact_bar(scene);
            report.add(
                &format!("{:?}, simplified_ui {}, {:?}", theme, simplified_ui, mode),
                bar.screen(1, 120),
            );
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn compact_bar_tabs_in_every_state() {
    let mut report = Report::new();
    for (theme, simplified_ui) in LOOKS {
        for active in [0, 3] {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.simplified_ui = simplified_ui;
                s.tabs = tabs_in_every_state(active);
            });
            let mut bar = Bar::compact_bar(scene);
            report.add(
                &format!(
                    "{:?}, simplified_ui {}, active tab {}",
                    theme, simplified_ui, active
                ),
                bar.screen(1, 220),
            );
        }
        for (index, tabs) in busy_active_tab_states().into_iter().enumerate() {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.simplified_ui = simplified_ui;
                s.tabs = tabs;
            });
            let mut bar = Bar::compact_bar(scene);
            report.add(
                &format!(
                    "{:?}, simplified_ui {}, case {}",
                    theme, simplified_ui, index
                ),
                bar.screen(1, 100),
            );
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn compact_bar_width_sweep_with_many_tabs() {
    let mut report = Report::new();
    for (active, simplified_ui, mode) in [
        (0, false, InputMode::Normal),
        (5, false, InputMode::Pane),
        (9, false, InputMode::Locked),
        (5, true, InputMode::Normal),
    ] {
        let scene = Scene::default().with(|s| {
            s.tabs = numbered_tabs(10, active);
            s.simplified_ui = simplified_ui;
            s.mode = mode;
        });
        let mut bar = Bar::compact_bar(scene);
        report.add(
            &format!(
                "active {}, simplified_ui {}, {:?}",
                active, simplified_ui, mode
            ),
            bar.width_sweep(1, (4..=170).step_by(4)),
        );
    }
    let scene = Scene::default().with(|s| s.tabs = numbered_tabs(20003, 10001));
    let mut bar = Bar::compact_bar(scene);
    report.add("more tabs than can be counted", bar.screen(1, 90));
    assert_snapshot!(report.finish());
}

#[test]
fn compact_bar_sessions_and_nesting() {
    let mut report = Report::new();
    let cases: Vec<(&str, Scene)> = vec![
        (
            "no session name",
            Scene::default().with(|s| s.session_name = None),
        ),
        (
            "hidden session name",
            Scene::default().with(|s| s.hide_session_name = true),
        ),
        (
            "renaming the session",
            Scene::default().with(|s| s.mode = InputMode::RenameSession),
        ),
        (
            "renaming a tab to nothing yet",
            Scene::default().with(|s| {
                s.mode = InputMode::RenameTab;
                s.active_tab_mut().name = String::new();
            }),
        ),
        (
            "breadcrumbs",
            Scene::default().with(|s| {
                s.host_fullscreen = true;
                s.session_ancestry = vec!["outer".to_owned(), "middle".to_owned()];
            }),
        ),
        (
            "breadcrumbs with a hidden session name",
            Scene::default().with(|s| {
                s.host_fullscreen = true;
                s.hide_session_name = true;
                s.session_ancestry = vec!["outer".to_owned()];
            }),
        ),
        (
            "descended with ascend keys",
            Scene::default().with(|s| {
                s.session_dimmed = true;
                s.host_fullscreen = true;
                s.session_ancestry = vec!["outer".to_owned()];
                s.nested_ascend_keys = vec![key("Ctrl o"), key("Alt Esc")];
            }),
        ),
        (
            "descended without ascend keys",
            Scene::default().with(|s| s.session_dimmed = true),
        ),
        (
            "ascended with descend keys",
            Scene::default().with(|s| {
                s.session_ascended = true;
                s.nested_descend_keys = vec![key("Ctrl o")];
                s.tabs = tabs_in_every_state(1);
            }),
        ),
        (
            "ascended without descend keys",
            Scene::default().with(|s| s.session_ascended = true),
        ),
    ];
    for (title, scene) in cases {
        for theme in [Theme::Rgb, Theme::EightBit] {
            let mut bar = Bar::compact_bar(scene.clone().with(|s| s.theme = theme));
            report.add(
                &format!("{}, {:?}", title, theme),
                bar.width_sweep(1, [200, 90, 60, 45, 36, 28, 20]),
            );
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn compact_bar_clipboard_messages() {
    let mut report = Report::new();
    for theme in [Theme::Rgb, Theme::EightBit] {
        for event in [
            Event::CopyToClipboard(CopyDestination::Command),
            Event::CopyToClipboard(CopyDestination::Primary),
            Event::CopyToClipboard(CopyDestination::System),
            Event::SystemClipboardFailure,
        ] {
            let mut bar = Bar::compact_bar(Scene::default().with(|s| s.theme = theme));
            bar.send(event.clone());
            report.add(&format!("{:?}, {:?}", theme, event), bar.screen(1, 100));
            bar.send(Event::InputReceived);
            report.add(
                &format!("{:?}, {:?}, then input", theme, event),
                bar.screen(1, 100),
            );
        }
    }
    assert_snapshot!(report.finish());
}

fn tooltip_pane(id: u32, framed: bool) -> PaneManifest {
    let mut panes = HashMap::new();
    panes.insert(
        0,
        vec![PaneInfo {
            id,
            is_plugin: true,
            pane_x: 0,
            pane_content_x: if framed { 1 } else { 0 },
            ..Default::default()
        }],
    );
    PaneManifest { panes }
}

#[test]
fn compact_bar_tooltip_indicator_and_session_indicator() {
    let mut report = Report::new();
    for (theme, simplified_ui) in LOOKS {
        for dimmed in [false, true] {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.simplified_ui = simplified_ui;
                s.session_dimmed = dimmed;
            });
            let mut bar = Bar::compact_bar_with_tooltip_key(scene);
            let title = format!(
                "{:?}, simplified_ui {}, dimmed {}",
                theme, simplified_ui, dimmed
            );
            report.add(&format!("{}, tooltip closed", title), bar.screen(1, 140));
            bar.add_slot(2, &[("role", "compact-bar"), ("is_tooltip", "true")]);
            bar.send(Event::PaneUpdate(tooltip_pane(2, true)));
            report.add(&format!("{}, tooltip open", title), bar.screen(1, 140));
            bar.send(Event::PaneUpdate(tooltip_pane(2, false)));
            report.add(
                &format!("{}, tooltip pane without frame", title),
                bar.screen(1, 140),
            );
        }
    }
    let mut bar = Bar::compact_bar_with_tooltip_key(Scene::default());
    bar.broadcast(Event::SessionCountsUpdate(SessionCounts {
        running: 2,
        resumable_matching: 0,
    }));
    bar.broadcast(Event::GlobalAttentionUpdate(GlobalAttention {
        current_session: "my-session".to_owned(),
        ..Default::default()
    }));
    report.add(
        "tooltip key and session indicator",
        bar.width_sweep(1, [160, 80, 60, 50, 44]),
    );
    report.add(
        "tooltip key and session indicator, hovering",
        bar.hover_sweep(1, 160),
    );
    let mut bar = Bar::compact_bar(Scene::default().with(|s| s.simplified_ui = true));
    bar.broadcast(Event::SessionCountsUpdate(SessionCounts {
        running: 2,
        resumable_matching: 0,
    }));
    bar.broadcast(Event::GlobalAttentionUpdate(GlobalAttention::default()));
    bar.pipe(crate::session_indicator::PANEL_SIZE_PIPE, Some("manager"));
    report.add(
        "session indicator with the manager open",
        bar.screen(1, 120),
    );
    assert_snapshot!(report.finish());
}

#[test]
fn compact_bar_hover_and_drag() {
    let mut report = Report::new();
    for (theme, simplified_ui) in LOOKS {
        for mode in [InputMode::Normal, InputMode::Pane] {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.simplified_ui = simplified_ui;
                s.mode = mode;
                s.tabs = numbered_tabs(4, 1);
                s.host_fullscreen = true;
                s.session_ancestry = vec!["outer".to_owned()];
            });
            let mut bar = Bar::compact_bar(scene);
            let title = format!("{:?}, simplified_ui {}, {:?}", theme, simplified_ui, mode);
            report.add(&title, bar.hover_sweep(1, 100));
            let column = bar.column_of(1, 100, "Tab #3");
            bar.mouse(Mouse::LeftClick(0, column));
            report.add(&format!("{}, dragging Tab #3", title), bar.screen(1, 100));
            bar.mouse(Mouse::Release(0, column));
        }
    }
    let scene = Scene::default().with(|s| s.tabs = numbered_tabs(12, 6));
    let mut bar = Bar::compact_bar(scene);
    report.add("hovering collapsed tab markers", bar.hover_sweep(1, 70));
    assert_snapshot!(report.finish());
}

#[test]
fn compact_tooltip_in_each_mode() {
    let mut report = Report::new();
    for (theme, simplified_ui) in [
        (Theme::Rgb, false),
        (Theme::EightBit, true),
        (Theme::RgbWithHover, false),
    ] {
        for mode in [
            InputMode::Pane,
            InputMode::Tab,
            InputMode::Resize,
            InputMode::Move,
            InputMode::Scroll,
            InputMode::Search,
            InputMode::Session,
        ] {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.simplified_ui = simplified_ui;
                s.mode = mode;
            });
            let mut bar = Bar::compact_tooltip(scene);
            let title = format!("{:?}, simplified_ui {}, {:?}", theme, simplified_ui, mode);
            report.add(&title, bar.screen(18, 60));
        }
        let scene = Scene::default().with(|s| {
            s.theme = theme;
            s.simplified_ui = simplified_ui;
            s.preset = Preset::UnlockFirst;
            s.base_mode = Some(InputMode::Locked);
            s.mode = InputMode::Normal;
        });
        let mut bar = Bar::compact_tooltip(scene);
        report.add(
            &format!("{:?}, simplified_ui {}, Normal", theme, simplified_ui),
            bar.width_sweep(3, [200, 120, 80, 40]),
        );
    }
    assert_snapshot!(report.finish());
}

#[test]
fn compact_tooltip_hover() {
    let mut report = Report::new();
    let scene = Scene::default().with(|s| s.mode = InputMode::Resize);
    let mut bar = Bar::compact_tooltip(scene);
    report.add(
        "resize",
        bar.hover_sweep_rows(10, 50, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
    );
    let scene = Scene::default().with(|s| {
        s.preset = Preset::UnlockFirst;
        s.base_mode = Some(InputMode::Locked);
        s.mode = InputMode::Normal;
    });
    let mut bar = Bar::compact_tooltip(scene);
    report.add("normal", bar.hover_sweep_rows(3, 200, &[1]));
    assert_snapshot!(report.finish());
}
