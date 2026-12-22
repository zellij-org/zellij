use super::fixtures::*;
use super::harness::{Bar, Report};
use insta::assert_snapshot;
use std::collections::BTreeMap;
use zellij_tile::prelude::*;

const THEMES: [Theme; 3] = [Theme::Rgb, Theme::EightBit, Theme::RgbWithHover];

fn looks() -> Vec<(String, Theme, bool)> {
    let mut looks = vec![];
    for theme in THEMES {
        for simplified_ui in [false, true] {
            looks.push((
                format!("{:?}, simplified_ui: {}", theme, simplified_ui),
                theme,
                simplified_ui,
            ));
        }
    }
    looks
}

#[test]
fn tab_bar_tabs_in_every_state() {
    let mut report = Report::new();
    for (look, theme, simplified_ui) in looks() {
        for active in [0, 3] {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.simplified_ui = simplified_ui;
                s.tabs = tabs_in_every_state(active);
            });
            let mut bar = Bar::tab_bar(scene);
            report.add(
                &format!("{}, active tab {}", look, active),
                bar.screen(1, 200),
            );
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn tab_bar_active_tab_decorations() {
    let mut report = Report::new();
    for (look, theme, simplified_ui) in looks() {
        for (index, tabs) in busy_active_tab_states().into_iter().enumerate() {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.simplified_ui = simplified_ui;
                s.tabs = tabs;
            });
            let mut bar = Bar::tab_bar(scene);
            report.add(&format!("{}, case {}", look, index), bar.screen(1, 90));
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn tab_bar_dimmed_sessions() {
    let mut report = Report::new();
    for (look, theme, simplified_ui) in looks() {
        for (dimmed, ascended) in [(true, false), (false, true)] {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.simplified_ui = simplified_ui;
                s.session_dimmed = dimmed;
                s.session_ascended = ascended;
                s.tabs = tabs_in_every_state(2);
            });
            let mut bar = Bar::tab_bar(scene);
            bar.send(Event::ActivePaneScroll(Some((4, 120))));
            report.add(
                &format!("{}, dimmed {}, ascended {}", look, dimmed, ascended),
                bar.screen(1, 200),
            );
            report.add(
                &format!("{}, dimmed {}, ascended {}, narrow", look, dimmed, ascended),
                bar.screen(1, 60),
            );
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn tab_bar_width_sweep_with_many_tabs() {
    let mut report = Report::new();
    for (active, simplified_ui) in [(0, false), (5, false), (9, false), (5, true)] {
        let scene = Scene::default().with(|s| {
            s.tabs = numbered_tabs(10, active);
            s.simplified_ui = simplified_ui;
        });
        let mut bar = Bar::tab_bar(scene);
        report.add(
            &format!("active {}, simplified_ui {}", active, simplified_ui),
            bar.width_sweep(1, (4..=160).step_by(4)),
        );
    }
    assert_snapshot!(report.finish());
}

#[test]
fn tab_bar_with_more_tabs_than_can_be_counted() {
    let scene = Scene::default().with(|s| s.tabs = numbered_tabs(20003, 10001));
    let mut bar = Bar::tab_bar(scene);
    assert_snapshot!(bar.screen(1, 80));
}

#[test]
fn tab_bar_session_names_and_breadcrumbs() {
    let mut report = Report::new();
    let cases: Vec<(&str, Scene)> = vec![
        ("named session", Scene::default()),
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
            "renaming the session to nothing yet",
            Scene::default().with(|s| {
                s.mode = InputMode::RenameSession;
                s.session_name = Some(String::new());
            }),
        ),
        (
            "renaming the session while the name is hidden",
            Scene::default().with(|s| {
                s.mode = InputMode::RenameSession;
                s.hide_session_name = true;
            }),
        ),
        (
            "renaming a tab to nothing yet",
            Scene::default().with(|s| {
                s.mode = InputMode::RenameTab;
                s.active_tab_mut().name = String::new();
            }),
        ),
        (
            "renaming a tab",
            Scene::default().with(|s| s.mode = InputMode::RenameTab),
        ),
        (
            "breadcrumbs",
            Scene::default().with(|s| {
                s.host_fullscreen = true;
                s.session_ancestry = vec!["outer".to_owned(), "middle".to_owned()];
            }),
        ),
        (
            "breadcrumbs without a session name",
            Scene::default().with(|s| {
                s.host_fullscreen = true;
                s.session_name = None;
                s.session_ancestry = vec!["outer".to_owned()];
            }),
        ),
        (
            "breadcrumbs while dimmed",
            Scene::default().with(|s| {
                s.host_fullscreen = true;
                s.session_dimmed = true;
                s.session_ancestry = vec!["outer".to_owned()];
            }),
        ),
        (
            "ancestry without fullscreen host",
            Scene::default().with(|s| s.session_ancestry = vec!["outer".to_owned()]),
        ),
        (
            "dimmed with a session name",
            Scene::default().with(|s| s.session_dimmed = true),
        ),
    ];
    for (title, scene) in cases {
        for theme in [Theme::Rgb, Theme::EightBit] {
            let mut bar = Bar::tab_bar(scene.clone().with(|s| s.theme = theme));
            report.add(&format!("{}, {:?}", title, theme), bar.screen(1, 120));
            report.add(
                &format!("{}, {:?}, narrow", title, theme),
                bar.screen(1, 34),
            );
        }
    }
    assert_snapshot!(report.finish());
}

fn hint(text: &str, emphasis: usize) -> StyledText {
    let mut indices = vec![vec![]; emphasis + 1];
    indices[emphasis] = (0..text.chars().count().min(4)).collect();
    StyledText {
        text: text.to_owned(),
        indices,
    }
}

fn hint_variants() -> BTreeMap<usize, StyledText> {
    let mut variants = BTreeMap::new();
    variants.insert(10, hint("Short hint", 0));
    variants.insert(40, hint("A much longer hint with more words in it", 2));
    variants
}

#[test]
fn tab_bar_scroll_indicator_and_hints() {
    let mut report = Report::new();
    for theme in [Theme::Rgb, Theme::EightBit] {
        for dimmed in [false, true] {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.session_dimmed = dimmed;
            });
            let mut bar = Bar::tab_bar(scene);
            let title = format!("{:?}, dimmed {}", theme, dimmed);
            bar.send(Event::ActivePaneScroll(Some((12, 345))));
            report.add(
                &format!("{}, scrolled", title),
                bar.width_sweep(1, [140, 60, 45, 30]),
            );
            bar.send(Event::ActivePaneScroll(Some((0, 345))));
            report.add(
                &format!("{}, scrolled to the bottom", title),
                bar.screen(1, 100),
            );
            bar.send(Event::ActivePaneScroll(None));
            bar.send(Event::HintText(hint_variants()));
            report.add(
                &format!("{}, hint", title),
                bar.width_sweep(1, [140, 60, 45, 30, 20]),
            );
            bar.send(Event::ActivePaneScroll(Some((3, 30))));
            report.add(
                &format!("{}, hint while scrolled", title),
                bar.screen(1, 140),
            );
            bar.send(Event::InputReceived);
            report.add(
                &format!("{}, hint cleared by input", title),
                bar.screen(1, 140),
            );
            bar.send(Event::HintText(hint_variants()));
            bar.send(Event::HintText(BTreeMap::new()));
            report.add(
                &format!("{}, hint cleared by an empty hint", title),
                bar.screen(1, 140),
            );
        }
    }
    let scene = Scene::default().with(|s| s.pane_frame_style = Some(PaneFrameStyle::Full));
    let mut bar = Bar::tab_bar(scene);
    bar.send(Event::HintText(hint_variants()));
    report.add(
        "hints are not shown with full pane frames",
        bar.screen(1, 140),
    );
    assert_snapshot!(report.finish());
}

fn attention(remote_problems: Vec<String>) -> GlobalAttention {
    GlobalAttention {
        current_session: "my-session".to_owned(),
        remote_problems,
        ..Default::default()
    }
}

#[test]
fn tab_bar_session_indicator() {
    let mut report = Report::new();
    for simplified_ui in [false, true] {
        let scene = Scene::default().with(|s| s.simplified_ui = simplified_ui);
        let mut bar = Bar::tab_bar(scene);
        bar.broadcast(Event::SessionCountsUpdate(SessionCounts {
            running: 3,
            resumable_matching: 0,
            enabled: true,
        }));
        bar.broadcast(Event::GlobalAttentionUpdate(attention(vec![])));
        let title = format!("simplified_ui {}", simplified_ui);
        report.add(&title, bar.width_sweep(1, [140, 60, 40, 32, 28]));
        bar.send(Event::ActivePaneScroll(Some((7, 70))));
        report.add(
            &format!("{}, scrolled", title),
            bar.width_sweep(1, [140, 64, 52, 44, 36]),
        );
        bar.send(Event::ActivePaneScroll(None));
        bar.send(Event::SessionHistoryUpdate(SessionHistoryInfo {
            current: "my-session".to_owned(),
            home: Some("home-box".to_owned()),
            ..Default::default()
        }));
        report.add(&format!("{}, away from home", title), bar.screen(1, 140));
        bar.broadcast(Event::GlobalAttentionUpdate(attention(vec![
            "server-a is unreachable".to_owned(),
        ])));
        report.add(&format!("{}, remote problem", title), bar.screen(1, 160));
        bar.pipe(crate::session_indicator::PANEL_SIZE_PIPE, Some("card"));
        report.add(&format!("{}, panel open", title), bar.screen(1, 160));
        report.add(&format!("{}, hovering", title), bar.hover_sweep(1, 160));
    }
    assert_snapshot!(report.finish());
}

#[test]
fn tab_bar_hover_and_drag() {
    let mut report = Report::new();
    for (look, theme, simplified_ui) in looks() {
        let scene = Scene::default().with(|s| {
            s.theme = theme;
            s.simplified_ui = simplified_ui;
            s.tabs = numbered_tabs(4, 1);
            s.host_fullscreen = true;
            s.session_ancestry = vec!["outer".to_owned()];
        });
        let mut bar = Bar::tab_bar(scene);
        report.add(&look, bar.hover_sweep(1, 90));
        let column = bar.column_of(1, 90, "Tab #3");
        bar.mouse(Mouse::LeftClick(0, column));
        report.add(&format!("{}, dragging Tab #3", look), bar.screen(1, 90));
        bar.mouse(Mouse::Release(0, column));
        report.add(&format!("{}, released", look), bar.screen(1, 90));
    }
    let scene = Scene::default().with(|s| s.tabs = numbered_tabs(12, 6));
    let mut bar = Bar::tab_bar(scene);
    report.add("hovering collapsed tab markers", bar.hover_sweep(1, 70));
    assert_snapshot!(report.finish());
}

#[test]
fn tab_bar_without_mode_info_or_tabs_draws_nothing() {
    let mut bar = Bar::new(
        &[("role", "tab-bar")],
        Scene::default().with(|s| s.tabs = vec![]),
    );
    assert_eq!(bar.raw(1, 80), "");
}
