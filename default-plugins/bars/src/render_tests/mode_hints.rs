use super::fixtures::*;
use super::harness::{Bar, Report};
use insta::assert_snapshot;
use zellij_tile::prelude::*;

#[test]
fn mode_hints_in_every_mode() {
    let mut report = Report::new();
    for (theme, preset) in [
        (Theme::Rgb, Preset::Default),
        (Theme::EightBit, Preset::UnlockFirst),
    ] {
        for mode in ALL_MODES {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.preset = preset;
                s.mode = mode;
            });
            let mode_info = scene.mode_info();
            let (cols, rows) = crate::mode_hints::wanted_size(&mode_info);
            let mut bar = Bar::mode_hints(scene);
            report.add(
                &format!("{:?}, {:?}, {:?}", theme, preset, mode),
                bar.screen(rows, cols),
            );
        }
    }
    let mut bar = Bar::mode_hints(Scene::default().with(|s| s.mode = InputMode::Pane));
    report.add("too small for content", bar.screen(2, 4));
    report.add("narrow", bar.screen(6, 10));
    assert_snapshot!(report.finish());
}
