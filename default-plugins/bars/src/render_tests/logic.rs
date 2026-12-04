use super::fixtures::*;
use super::harness::{Bar, Report};
use insta::assert_snapshot;
use zellij_tile::prelude::*;

fn layout_scenes() -> Vec<(&'static str, Scene)> {
    vec![
        ("three tabs", Scene::default()),
        (
            "simplified three tabs",
            Scene::default().with(|s| s.simplified_ui = true),
        ),
        (
            "collapsed tabs",
            Scene::default().with(|s| s.tabs = numbered_tabs(12, 6)),
        ),
        (
            "tabs in every state",
            Scene::default().with(|s| s.tabs = tabs_in_every_state(4)),
        ),
        (
            "breadcrumbs",
            Scene::default().with(|s| {
                s.host_fullscreen = true;
                s.session_ancestry = vec!["outer".to_owned()];
            }),
        ),
        (
            "dimmed",
            Scene::default().with(|s| {
                s.session_dimmed = true;
                s.tabs = numbered_tabs(12, 6);
            }),
        ),
        (
            "pane mode",
            Scene::default().with(|s| s.mode = InputMode::Pane),
        ),
        (
            "wide characters",
            Scene::default().with(|s| s.tabs = tabs(&["日本語", "e\u{301}e\u{301}", "abc"], 1)),
        ),
    ]
}

#[test]
fn tab_bar_click_targets_and_regions() {
    let mut report = Report::new();
    for (title, scene) in layout_scenes() {
        for cols in [120, 60] {
            let mut bar = Bar::tab_bar(scene.clone());
            report.add(
                &format!("{}, width {}", title, cols),
                bar.screen_and_columns(1, cols),
            );
        }
    }
    let mut bar = Bar::tab_bar(Scene::default());
    bar.broadcast(Event::SessionCountsUpdate(SessionCounts {
        running: 1,
        resumable_matching: 0,
    }));
    bar.broadcast(Event::GlobalAttentionUpdate(GlobalAttention::default()));
    bar.send(Event::ActivePaneScroll(Some((2, 9))));
    report.add(
        "session indicator and scroll",
        bar.screen_and_columns(1, 120),
    );
    assert_snapshot!(report.finish());
}

#[test]
fn compact_bar_click_targets_and_regions() {
    let mut report = Report::new();
    for (title, scene) in layout_scenes() {
        for cols in [120, 60] {
            let mut bar = Bar::compact_bar(scene.clone());
            report.add(
                &format!("{}, width {}", title, cols),
                bar.screen_and_columns(1, cols),
            );
        }
    }
    let mut bar = Bar::compact_bar_with_tooltip_key(Scene::default());
    bar.broadcast(Event::SessionCountsUpdate(SessionCounts {
        running: 1,
        resumable_matching: 0,
    }));
    bar.broadcast(Event::GlobalAttentionUpdate(GlobalAttention::default()));
    report.add(
        "tooltip key and session indicator",
        bar.screen_and_columns(1, 140),
    );
    assert_snapshot!(report.finish());
}

#[test]
fn status_bar_click_regions() {
    let mut report = Report::new();
    for (preset, mode) in [
        (Preset::Default, InputMode::Normal),
        (Preset::Default, InputMode::Pane),
        (Preset::Default, InputMode::Locked),
        (Preset::Default, InputMode::Resize),
        (Preset::UnlockFirst, InputMode::Normal),
    ] {
        for cols in [200, 100, 60] {
            let scene = Scene::default().with(|s| {
                s.preset = preset;
                s.mode = mode;
                if preset == Preset::UnlockFirst {
                    s.base_mode = Some(InputMode::Locked);
                }
            });
            let mut bar = Bar::status_bar(scene);
            report.add(
                &format!("{:?}, {:?}, width {}", preset, mode, cols),
                bar.screen_and_columns(1, cols),
            );
        }
    }
    assert_snapshot!(report.finish());
}

#[test]
fn compact_tooltip_click_regions() {
    let mut report = Report::new();
    for mode in [InputMode::Resize, InputMode::Pane] {
        let mut bar = Bar::compact_tooltip(Scene::default().with(|s| s.mode = mode));
        report.add(&format!("{:?}", mode), bar.screen_and_columns(16, 60));
    }
    let scene = Scene::default().with(|s| {
        s.preset = Preset::UnlockFirst;
        s.base_mode = Some(InputMode::Locked);
        s.mode = InputMode::Normal;
    });
    let mut bar = Bar::compact_tooltip(scene);
    report.add("Normal", bar.screen_and_columns(3, 200));
    assert_snapshot!(report.finish());
}
