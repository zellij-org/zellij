use std::path::{Path, PathBuf};

use crate::render::scene::SceneInputs;
use anyhow::{Context, Result};

pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

pub fn goldens_dir() -> PathBuf {
    fixtures_dir().join("goldens")
}

pub fn golden_path(fixture: &Path) -> PathBuf {
    goldens_dir().join(format!("{}.dump", stem_of(fixture)))
}

pub fn png_golden_path(fixture: &Path) -> PathBuf {
    goldens_dir().join(format!("{}.png", stem_of(fixture)))
}

pub fn stream_goldens_dir() -> PathBuf {
    goldens_dir().join("stream")
}

pub fn stream_golden_path(stream: &Path, extension: &str) -> PathBuf {
    stream_goldens_dir().join(format!(
        "{}.{}",
        stream
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unnamed".to_owned()),
        extension
    ))
}

fn stem_of(fixture: &Path) -> String {
    fixture
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unnamed".to_owned())
}

pub fn corpus() -> Result<Vec<PathBuf>> {
    let dir = fixtures_dir();
    let mut fixtures: Vec<PathBuf> = std::fs::read_dir(&dir)
        .with_context(|| format!("failed to read {:?}", dir))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    fixtures.sort();
    Ok(fixtures)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::atlas::GlyphCache;
    use crate::render::image_io;
    use crate::render::image_io::Image;
    use crate::render::scene;
    use crate::testing::differential;
    use crate::testing::headless::Headless;
    use crate::testing::replay;
    use crate::text::font::{FontStack, DEFAULT_FONT_SIZE};
    use zellij_utils::ipc::ServerToClientMsg;

    const LIGATING_GOLDENS: &[(&str, &[&str])] = &[
        ("blink", &["..."]),
        ("cursor-shapes", &["..."]),
        ("glyph-torture", &["..."]),
        ("grapheme-clusters", &["..."]),
        ("kitty-graphics", &["..."]),
        ("kitty-pane-open", &["..."]),
        ("osc-signals", &["..."]),
        ("panes-and-tabs", &["..."]),
        ("scroll-regions", &["..."]),
        ("sixel-graphics", &["..."]),
        ("sixel-pane-open", &["..."]),
        ("smoke", &["..."]),
        ("styling", &["..."]),
        ("wide-chars", &["..."]),
        ("stream/fish_paste_multiline", &["\\\\\\\\"]),
        ("stream/git_diff_scrollup", &["*", "::"]),
        ("stream/grid_copy_wrapped", &["!?"]),
        ("stream/htop", &["|||||", "||||||", "|||||||", "|||||||||||||||||||||||||||||||||||||"]),
        ("stream/htop_right_scrolling", &["//", "|||||||", "|||||||||", "||||||||||", "|||||||||||||||||||||||||||||||||||||"]),
        ("stream/htop_scrolling", &["//", "|||||||||||||||||||||||||||||||||||||", "||||||||||||||||||||||||||||||||||||||||||"]),
        ("stream/ncmpcpp-wide-chars", &["!!", "=================>", "==========>"]),
        ("stream/vim_overwrite", &["!!!"]),
        ("stream/vttest1-0", &["*", "*++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++*", "++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++"]),
        ("stream/vttest1-1", &["*", "*++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++*", "++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++++"]),
        ("stream/vttest2-6", &[".."]),
        ("stream/vttest2-7", &[".."]),
        ("stream/vttest2-8", &[".."]),
        ("stream/vttest2-9", &[".."]),
        ("stream/vttest3-0", &["*", "<=>"]),
        ("stream/vttest8-1", &["..."]),
    ];

    fn should_update() -> bool {
        std::env::var_os("UPDATE_GOLDENS").is_some()
    }

    #[test]
    fn the_fixture_corpus_is_recorded_as_render_frames() {
        let mut unusable = Vec::new();
        for path in corpus().unwrap() {
            let fixture = crate::testing::fixture::read(&path).unwrap();
            for message in &fixture.messages {
                match &message.msg {
                    ServerToClientMsg::Render { .. } => {
                        unusable.push(format!("{:?} carries an ANSI render payload", path));
                        break;
                    },
                    ServerToClientMsg::RenderFrame { frame } => {
                        if let Err(e) = zellij_utils::structured_render::decode(frame) {
                            unusable.push(format!(
                                "{:?} carries a frame this build rejects: {}",
                                path, e
                            ));
                            break;
                        }
                    },
                    _ => {},
                }
            }
        }
        assert!(
            unusable.is_empty(),
            "the fixture corpus is not readable by this build; re-record it with \
             fixtures/capture.sh: {}",
            unusable.join(", ")
        );
    }

    fn shaping_cache() -> GlyphCache {
        GlyphCache::new(
            FontStack::build(&crate::text::font::FontOptions {
                family: None,
                size: DEFAULT_FONT_SIZE,
                system_fonts: false,
                ligatures: true,
                ..crate::text::font::FontOptions::default()
            })
            .unwrap(),
        )
    }

    fn ligating_goldens() -> Vec<(String, Vec<String>)> {
        let mut cache = shaping_cache();
        let mut found = Vec::new();

        for fixture in corpus().unwrap() {
            let outcome = replay::replay_file(&fixture).unwrap();
            let sequences = scene::test_helpers::ligating_sequences(&outcome.state, &mut cache);
            if !sequences.is_empty() {
                found.push((stem_of(&fixture), sequences));
            }
        }
        for stream in differential::stream_corpus().unwrap() {
            let state = stream_state(&stream);
            let sequences = scene::test_helpers::ligating_sequences(&state, &mut cache);
            if !sequences.is_empty() {
                found.push((
                    format!("stream/{}", stream.file_name().unwrap().to_string_lossy()),
                    sequences,
                ));
            }
        }
        found
    }

    fn ink_run_across(rendered: &Image, boundary: u32, from: u32, to: u32) -> u32 {
        let mut longest = 0;
        for y in 0..rendered.height {
            let mut run = 0;
            let mut best = 0;
            let mut crosses = false;
            for x in from..to {
                let pixel = rendered.pixel(x, y);
                if pixel[0] as u32 + pixel[1] as u32 + pixel[2] as u32 > 120 {
                    run += 1;
                    if x == boundary || x + 1 == boundary {
                        crosses = true;
                    }
                    if crosses {
                        best = best.max(run);
                    }
                } else {
                    run = 0;
                    crosses = false;
                }
            }
            longest = longest.max(best);
        }
        longest
    }

    fn arrow_rendered(gpu: &mut crate::testing::headless::GpuLease, ligatures: bool) -> Image {
        let mut cache = GlyphCache::new(
            FontStack::build(&crate::text::font::FontOptions {
                family: None,
                size: DEFAULT_FONT_SIZE,
                system_fonts: false,
                ligatures,
                ..crate::text::font::FontOptions::default()
            })
            .unwrap(),
        );
        let state =
            crate::testing::painter::Painter::state(1, 4, |painter| painter.text(0, 0, "a->b"));
        let built = scene::test_helpers::build(&state, &mut cache);
        gpu.get().render(&built, cache.atlases()).unwrap()
    }

    #[test]
    fn an_arrow_is_continuous_ink_across_its_two_cells_only_when_ligatures_are_on() {
        let Some(mut gpu) = Headless::exclusive() else {
            return;
        };
        let ligated = arrow_rendered(&mut gpu, true);
        let plain = arrow_rendered(&mut gpu, false);

        let ligated_stem = ink_run_across(&ligated, 16, 8, 24);
        let plain_stem = ink_run_across(&plain, 16, 8, 24);
        assert!(
            ligated_stem >= 12,
            "the arrow did not span its two cells: {} px of stem",
            ligated_stem
        );
        assert!(
            plain_stem < ligated_stem,
            "the unshaped hyphen already spanned the cell boundary: {} px",
            plain_stem
        );
    }

    #[test]
    fn with_the_option_off_no_fixture_ever_reaches_the_shaper() {
        let mut cache = GlyphCache::new(
            FontStack::build(&crate::text::font::FontOptions {
                family: None,
                size: DEFAULT_FONT_SIZE,
                system_fonts: false,
                ligatures: false,
                ..crate::text::font::FontOptions::default()
            })
            .unwrap(),
        );
        for fixture in corpus().unwrap() {
            let outcome = replay::replay_file(&fixture).unwrap();
            let _ = scene::test_helpers::build(&outcome.state, &mut cache);
        }
        for stream in differential::stream_corpus().unwrap() {
            let state = stream_state(&stream);
            let _ = scene::test_helpers::build(&state, &mut cache);
        }
        assert_eq!(
            cache.shaped_runs(),
            0,
            "the shaper was consulted with ligatures off"
        );
    }

    #[test]
    #[ignore]
    fn print_the_ligating_goldens_as_a_table() {
        for (name, sequences) in ligating_goldens() {
            let listed: Vec<String> = sequences
                .iter()
                .map(|sequence| format!("{:?}", sequence))
                .collect();
            println!("        (\"{}\", &[{}]),", name, listed.join(", "));
        }
    }

    #[test]
    fn exactly_the_recorded_goldens_carry_a_ligating_sequence() {
        let found = ligating_goldens();
        let printed: Vec<String> = found
            .iter()
            .map(|(name, sequences)| format!("{} {}", name, sequences.join(" ")))
            .collect();
        let expected: Vec<String> = LIGATING_GOLDENS
            .iter()
            .map(|(name, sequences)| format!("{} {}", name, sequences.join(" ")))
            .collect();
        assert_eq!(
            printed, expected,
            "the set of goldens whose text ligates changed; a golden that renders \
             differently without a sequence named here is a defect"
        );
    }

    #[test]
    fn the_corpus_is_not_empty() {
        assert!(
            !corpus().unwrap().is_empty(),
            "no fixtures found in {:?}",
            fixtures_dir()
        );
    }

    #[test]
    fn every_fixture_replays_to_its_golden_dump() {
        let mut failures = Vec::new();

        for fixture in corpus().unwrap() {
            let outcome = replay::replay_file(&fixture)
                .unwrap_or_else(|e| panic!("failed to replay {:?}: {:?}", fixture, e));
            let dumped = outcome.state.dump();
            let golden = golden_path(&fixture);

            if should_update() {
                std::fs::create_dir_all(goldens_dir()).unwrap();
                std::fs::write(&golden, &dumped).unwrap();
                continue;
            }

            let expected = match std::fs::read_to_string(&golden) {
                Ok(expected) => expected,
                Err(_) => {
                    failures.push(format!(
                        "{:?} has no golden at {:?}; regenerate with UPDATE_GOLDENS=1",
                        fixture, golden
                    ));
                    continue;
                },
            };

            if expected != dumped {
                failures.push(format!(
                    "{:?} diverges from {:?} at {}; regenerate with UPDATE_GOLDENS=1",
                    fixture,
                    golden,
                    first_difference(&expected, &dumped)
                ));
            }
        }

        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn a_warm_atlas_renders_the_same_pixels_as_a_cold_one() {
        let Some(mut gpu) = Headless::exclusive() else {
            return;
        };
        let corpus = corpus().unwrap();
        let subject = corpus
            .iter()
            .find(|path| path.file_name().unwrap() == "smoke.jsonl")
            .expect("the corpus carries smoke.jsonl");
        let outcome = replay::replay_file(subject).unwrap();
        let headless = gpu.get();

        let mut cold = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
        let built = scene::test_helpers::build(&outcome.state, &mut cold);
        let from_cold = headless.render(&built, cold.atlases()).unwrap();

        let mut warm = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
        for fixture in corpus.iter().filter(|path| *path != subject) {
            let other = replay::replay_file(fixture).unwrap();
            let _ = scene::test_helpers::build(&other.state, &mut warm);
        }
        let built = scene::test_helpers::build(&outcome.state, &mut warm);
        let from_warm = headless.render(&built, warm.atlases()).unwrap();

        assert_eq!(
            from_cold.pixels, from_warm.pixels,
            "a glyph must not change appearance because of what else the atlas holds; \
             the PNG goldens are rendered warm and would otherwise be unreproducible alone"
        );
    }

    #[test]
    fn a_flushed_atlas_renders_the_same_pixels_as_a_cold_one() {
        let Some(mut gpu) = Headless::exclusive() else {
            return;
        };
        let corpus = corpus().unwrap();
        let subject = corpus
            .iter()
            .find(|path| path.file_name().unwrap() == "smoke.jsonl")
            .expect("the corpus carries smoke.jsonl");
        let outcome = replay::replay_file(subject).unwrap();
        let headless = gpu.get();

        let mut cold = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
        let built = scene::test_helpers::build(&outcome.state, &mut cold);
        let from_cold = headless.render(&built, cold.atlases()).unwrap();

        let mut flushed = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
        for fixture in corpus.iter().filter(|path| *path != subject) {
            let other = replay::replay_file(fixture).unwrap();
            let _ = scene::test_helpers::build(&other.state, &mut flushed);
        }
        flushed.flush();
        assert_eq!(flushed.entries(), 0);
        let built = scene::test_helpers::build(&outcome.state, &mut flushed);
        let after_flush = headless.render(&built, flushed.atlases()).unwrap();

        assert_eq!(
            from_cold.pixels, after_flush.pixels,
            "a flushed cache must re-rasterize the screen exactly as a cold one would"
        );
    }

    #[test]
    fn every_fixture_renders_to_its_golden_png() {
        let Some(mut gpu) = Headless::exclusive() else {
            return;
        };
        let mut cache = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
        let headless = gpu.get();
        let mut failures = Vec::new();

        for fixture in corpus().unwrap() {
            let outcome = replay::replay_file(&fixture)
                .unwrap_or_else(|e| panic!("failed to replay {:?}: {:?}", fixture, e));
            let built = scene::test_helpers::build(&outcome.state, &mut cache);
            let rendered = headless
                .render(&built, cache.atlases())
                .unwrap_or_else(|e| panic!("failed to render {:?}: {:?}", fixture, e));
            let golden = png_golden_path(&fixture);

            if should_update() {
                image_io::test_helpers::write(&golden, &rendered).unwrap();
                continue;
            }

            let expected = match image_io::test_helpers::read(&golden) {
                Ok(expected) => expected,
                Err(_) => {
                    failures.push(format!(
                        "{:?} has no golden at {:?}; regenerate with UPDATE_GOLDENS=1",
                        fixture, golden
                    ));
                    continue;
                },
            };

            if let Some(difference) =
                compare_with_one_redraw(&fixture, &expected, &rendered, || {
                    redrawn(headless, &built, cache.atlases())
                })
            {
                failures.push(format!(
                    "{:?} diverges from {:?} at {}; regenerate with UPDATE_GOLDENS=1",
                    fixture, golden, difference
                ));
            }
        }

        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn every_application_stream_replays_to_its_golden_dump() {
        let mut failures = Vec::new();
        if should_update() {
            std::fs::create_dir_all(stream_goldens_dir()).unwrap();
        }

        for stream in differential::stream_corpus().unwrap() {
            let dumped = stream_state(&stream).dump();
            let golden = stream_golden_path(&stream, "dump");

            if should_update() {
                std::fs::write(&golden, &dumped).unwrap();
                continue;
            }

            match std::fs::read_to_string(&golden) {
                Ok(expected) if expected == dumped => {},
                Ok(expected) => failures.push(format!(
                    "{:?} diverges from {:?} at {}; regenerate with UPDATE_GOLDENS=1",
                    stream,
                    golden,
                    first_difference(&expected, &dumped)
                )),
                Err(_) => failures.push(format!(
                    "{:?} has no golden at {:?}; regenerate with UPDATE_GOLDENS=1",
                    stream, golden
                )),
            }
        }

        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn every_application_stream_renders_to_its_golden_png() {
        let Some(mut gpu) = Headless::exclusive() else {
            return;
        };
        let mut cache = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
        let headless = gpu.get();
        let mut failures = Vec::new();
        if should_update() {
            std::fs::create_dir_all(stream_goldens_dir()).unwrap();
        }

        for stream in differential::stream_corpus().unwrap() {
            let state = stream_state(&stream);
            let built = scene::test_helpers::build(&state, &mut cache);
            let rendered = headless
                .render(&built, cache.atlases())
                .unwrap_or_else(|e| panic!("failed to render {:?}: {:?}", stream, e));
            let golden = stream_golden_path(&stream, "png");

            if should_update() {
                image_io::test_helpers::write(&golden, &rendered).unwrap();
                continue;
            }

            match image_io::test_helpers::read(&golden) {
                Ok(expected) => {
                    if let Some(difference) =
                        compare_with_one_redraw(&stream, &expected, &rendered, || {
                            redrawn(headless, &built, cache.atlases())
                        })
                    {
                        failures.push(format!(
                            "{:?} diverges from {:?} at {}; regenerate with UPDATE_GOLDENS=1",
                            stream, golden, difference
                        ));
                    }
                },
                Err(_) => failures.push(format!(
                    "{:?} has no golden at {:?}; regenerate with UPDATE_GOLDENS=1",
                    stream, golden
                )),
            }
        }

        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    fn stream_state(stream: &Path) -> crate::emulation::terminal::TerminalState {
        let bytes = std::fs::read(stream).expect("a readable stream");
        let dialects = crate::testing::equivalence::dialects_of(
            &bytes,
            differential::STREAM_ROWS,
            differential::STREAM_COLS,
            4096,
        );
        crate::testing::equivalence::state_of(
            &dialects.frames,
            differential::STREAM_ROWS,
            differential::STREAM_COLS,
        )
    }

    #[test]
    fn the_sixel_fixture_decodes_to_the_colors_its_driver_emitted() {
        let fixture = fixtures_dir().join("sixel-graphics.jsonl");
        let outcome = replay::replay_file(&fixture).unwrap();
        let chunks: Vec<_> = outcome.state.sixels().chunks().collect();

        let mut widths: Vec<u32> = chunks.iter().map(|chunk| chunk.width).collect();
        widths.sort_unstable();
        assert_eq!(
            widths,
            vec![24, 32, 32, 40],
            "the recorded sixel geometry changed"
        );
        let rgb = chunks
            .iter()
            .find(|chunk| chunk.width == 32 && chunk.height == 36)
            .expect("the rgb image is missing");
        let bands = [
            [255u8, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ];
        for expected in bands {
            assert!(
                rgb.image
                    .pixels
                    .chunks_exact(4)
                    .any(|pixel| pixel == expected),
                "the rgb image carries no {:?} band",
                expected
            );
        }
    }

    const HIDPI_FIXTURE: &str = "glyph-torture";
    const HIDPI_SCALE: f32 = 2.0;

    #[test]
    fn the_torture_fixture_renders_at_a_doubled_font_size() {
        let Some(mut gpu) = Headless::exclusive() else {
            return;
        };
        let fixture = fixtures_dir().join(format!("{}.jsonl", HIDPI_FIXTURE));
        let golden = goldens_dir().join(format!("{}@{}x.png", HIDPI_FIXTURE, HIDPI_SCALE as u32));

        let mut cache =
            GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE * HIDPI_SCALE).unwrap());
        let outcome = replay::replay_file(&fixture)
            .unwrap_or_else(|e| panic!("failed to replay {:?}: {:?}", fixture, e));
        let built = scene::test_helpers::build(&outcome.state, &mut cache);
        let rendered = gpu.get().render(&built, cache.atlases()).unwrap();

        if should_update() {
            image_io::test_helpers::write(&golden, &rendered).unwrap();
            return;
        }

        let expected = image_io::test_helpers::read(&golden).unwrap_or_else(|_| {
            panic!(
                "{:?} has no golden; regenerate with UPDATE_GOLDENS=1",
                golden
            )
        });
        let single = image_io::test_helpers::read(&png_golden_path(&fixture)).unwrap();
        assert_eq!(
            (rendered.width, rendered.height),
            (single.width * 2, single.height * 2),
            "doubling the font size did not double the frame"
        );
        if let Some(difference) = compare(&expected, &rendered) {
            panic!(
                "{:?} diverges from {:?} at {}; regenerate with UPDATE_GOLDENS=1",
                fixture, golden, difference
            );
        }
    }

    const CHANNEL_TOLERANCE: u8 = 2;

    fn exceeds_tolerance(expected: &[u8], actual: &[u8]) -> bool {
        const BLOCK: usize = 256;
        expected
            .chunks(BLOCK)
            .zip(actual.chunks(BLOCK))
            .any(|(expected, actual)| {
                expected != actual
                    && expected
                        .iter()
                        .zip(actual)
                        .any(|(a, b)| a.abs_diff(*b) > CHANNEL_TOLERANCE)
            })
    }

    fn compare(expected: &Image, actual: &Image) -> Option<String> {
        if expected.width != actual.width || expected.height != actual.height {
            return Some(format!(
                "size: golden {}x{} vs render {}x{}",
                expected.width, expected.height, actual.width, actual.height
            ));
        }

        if !exceeds_tolerance(&expected.pixels, &actual.pixels) {
            return None;
        }

        let mut first_beyond_tolerance = None;
        let mut beyond_tolerance = 0usize;
        let mut within_tolerance = 0usize;
        let mut worst = 0u8;

        for y in 0..expected.height {
            for x in 0..expected.width {
                let (golden, rendered) = (expected.pixel(x, y), actual.pixel(x, y));
                let deviation = golden
                    .iter()
                    .zip(rendered.iter())
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap_or(0);
                worst = worst.max(deviation);

                if deviation > CHANNEL_TOLERANCE {
                    beyond_tolerance += 1;
                    first_beyond_tolerance.get_or_insert((x, y, golden, rendered));
                } else if deviation > 0 {
                    within_tolerance += 1;
                }
            }
        }

        let (x, y, golden, rendered) = first_beyond_tolerance?;
        Some(format!(
            "pixel ({}, {}): golden {:?} vs render {:?}; {} pixels exceed the {} ULP tolerance \
             ({} within it), worst channel deviation {}",
            x, y, golden, rendered, beyond_tolerance, CHANNEL_TOLERANCE, within_tolerance, worst
        ))
    }

    fn compare_with_one_redraw(
        what: &Path,
        expected: &Image,
        first: &Image,
        redraw: impl FnOnce() -> Image,
    ) -> Option<String> {
        let first_difference = compare(expected, first)?;
        match compare(expected, &redraw()) {
            None => {
                eprintln!(
                    "zellij-terminal: {:?} differed from its golden at {} but matched when drawn \
                     again from a fresh upload, so the GPU produced different pixels for the same work",
                    what, first_difference
                );
                None
            },
            Some(difference) => Some(difference),
        }
    }

    fn redrawn(
        headless: &mut Headless,
        built: &scene::test_helpers::Scene,
        atlases: crate::render::atlas::Atlases<'_>,
    ) -> Image {
        headless.forget_uploads();
        headless.render(built, atlases).unwrap()
    }

    #[test]
    fn the_comparison_absorbs_one_ulp_per_blend_a_pixel_takes_but_no_more() {
        let image = |value: u8| Image {
            width: 1,
            height: 1,
            pixels: vec![value, 0, 0, 255],
        };
        assert!(compare(&image(40), &image(41)).is_none());
        assert!(compare(&image(40), &image(42)).is_none());
        assert!(compare(&image(40), &image(43)).is_some());
    }

    #[test]
    fn a_size_change_is_reported_rather_than_compared() {
        let golden = Image {
            width: 1,
            height: 1,
            pixels: vec![0, 0, 0, 255],
        };
        let rendered = Image {
            width: 2,
            height: 1,
            pixels: vec![0, 0, 0, 255, 0, 0, 0, 255],
        };
        assert!(
            compare(&golden, &rendered).is_some_and(|difference| difference.starts_with("size:"))
        );
    }

    fn first_difference(expected: &str, actual: &str) -> String {
        for (index, (expected_line, actual_line)) in
            expected.lines().zip(actual.lines()).enumerate()
        {
            if expected_line != actual_line {
                return format!(
                    "line {}:\n  golden: {}\n  replay: {}",
                    index + 1,
                    expected_line,
                    actual_line
                );
            }
        }
        format!(
            "line count: golden {} vs replay {}",
            expected.lines().count(),
            actual.lines().count()
        )
    }

    mod retained_path {
        use super::*;
        use crate::emulation::color::Paints;
        use crate::emulation::terminal::TerminalState;
        use crate::render::retained::RetainedScene;
        use crate::render::scene::{BlinkPhase, CursorOptions};

        fn frames_of(fixture: &Path) -> (usize, usize, (u32, u32), Vec<Vec<u8>>) {
            let fixture = crate::testing::fixture::read(fixture).expect("a readable fixture");
            let mut frames = Vec::new();
            for message in &fixture.messages {
                match &message.msg {
                    ServerToClientMsg::RenderFrame { frame } => frames.push(frame.clone()),
                    ServerToClientMsg::Exit { .. } => break,
                    _ => {},
                }
            }
            (
                fixture.header.rows,
                fixture.header.cols,
                (
                    fixture.header.cell_width as u32,
                    fixture.header.cell_height as u32,
                ),
                frames,
            )
        }

        fn refreshed(retained: &mut RetainedScene, state: &TerminalState, cache: &mut GlyphCache) {
            retained.refresh(
                SceneInputs {
                    state: state,
                    bidi: zellij_utils::input::terminal::BidiMode::Ltr,
                    phase: BlinkPhase::On,
                    paints: &Paints::default(),
                    cursor: CursorOptions::default(),
                    hovered_link: None,
                    preedit: None,
                },
                cache,
            );
        }

        fn whole(state: &TerminalState, cache: &mut GlyphCache) -> RetainedScene {
            let mut retained = RetainedScene::new();
            refreshed(&mut retained, state, cache);
            retained
        }

        fn fingerprint(image: &Image) -> u64 {
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            for byte in &image.pixels {
                hash ^= *byte as u64;
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash
        }

        #[test]
        fn every_fixture_renders_to_its_golden_png_through_the_retained_renderer() {
            let Some(mut gpu) = Headless::exclusive() else {
                return;
            };
            let mut cache = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
            let headless = gpu.get();
            let mut failures = Vec::new();

            for fixture in corpus().unwrap() {
                let outcome = replay::replay_file(&fixture).unwrap();
                let retained = whole(&outcome.state, &mut cache);
                let rendered = headless
                    .render_retained(&retained, cache.atlases())
                    .unwrap_or_else(|e| panic!("failed to render {:?}: {:?}", fixture, e));
                let golden = png_golden_path(&fixture);
                let expected = image_io::test_helpers::read(&golden)
                    .unwrap_or_else(|e| panic!("{:?} has no golden: {:?}", fixture, e));
                if let Some(difference) =
                    compare_with_one_redraw(&fixture, &expected, &rendered, || {
                        headless.forget_uploads();
                        headless
                            .render_retained(&retained, cache.atlases())
                            .unwrap()
                    })
                {
                    failures.push(format!(
                        "{:?} diverges from {:?} at {} through the retained renderer",
                        fixture, golden, difference
                    ));
                }
            }

            assert!(failures.is_empty(), "{}", failures.join("\n"));
        }

        #[test]
        fn every_application_stream_renders_to_its_golden_png_through_the_retained_renderer() {
            let Some(mut gpu) = Headless::exclusive() else {
                return;
            };
            let mut cache = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
            let headless = gpu.get();
            let mut failures = Vec::new();

            for stream in differential::stream_corpus().unwrap() {
                let state = stream_state(&stream);
                let retained = whole(&state, &mut cache);
                let rendered = headless
                    .render_retained(&retained, cache.atlases())
                    .unwrap_or_else(|e| panic!("failed to render {:?}: {:?}", stream, e));
                let golden = stream_golden_path(&stream, "png");
                let expected = image_io::test_helpers::read(&golden)
                    .unwrap_or_else(|e| panic!("{:?} has no golden: {:?}", stream, e));
                if let Some(difference) =
                    compare_with_one_redraw(&stream, &expected, &rendered, || {
                        headless.forget_uploads();
                        headless
                            .render_retained(&retained, cache.atlases())
                            .unwrap()
                    })
                {
                    failures.push(format!(
                        "{:?} diverges from {:?} at {} through the retained renderer",
                        stream, golden, difference
                    ));
                }
            }

            assert!(failures.is_empty(), "{}", failures.join("\n"));
        }

        fn retained_walk(
            headless: &mut Headless,
            rows: usize,
            cols: usize,
            cell: (u32, u32),
            frames: &[Vec<u8>],
        ) -> Vec<u64> {
            retained_images(headless, rows, cols, cell, frames, |_, image| {
                fingerprint(&image)
            })
        }

        fn retained_images<T>(
            headless: &mut Headless,
            rows: usize,
            cols: usize,
            cell: (u32, u32),
            frames: &[Vec<u8>],
            mut keep: impl FnMut(usize, Image) -> T,
        ) -> Vec<T> {
            let mut cache = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
            let mut state = TerminalState::new(rows, cols);
            state.set_cell_size(cell.0, cell.1);
            let mut retained = RetainedScene::new();
            let mut kept = Vec::with_capacity(frames.len());
            for frame in frames {
                let Ok(applied) = state.apply_frame(frame) else {
                    continue;
                };
                retained.mark(&applied.damage);
                refreshed(&mut retained, &state, &mut cache);
                let image = headless
                    .render_retained(&retained, cache.atlases())
                    .unwrap();
                kept.push(keep(kept.len(), image));
            }
            kept
        }

        fn rebuilt_walk(
            headless: &mut Headless,
            rows: usize,
            cols: usize,
            cell: (u32, u32),
            frames: &[Vec<u8>],
        ) -> Vec<u64> {
            rebuilt_images(headless, rows, cols, cell, frames, |_, image| {
                fingerprint(&image)
            })
        }

        fn rebuilt_images<T>(
            headless: &mut Headless,
            rows: usize,
            cols: usize,
            cell: (u32, u32),
            frames: &[Vec<u8>],
            mut keep: impl FnMut(usize, Image) -> T,
        ) -> Vec<T> {
            let mut cache = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
            let mut state = TerminalState::new(rows, cols);
            state.set_cell_size(cell.0, cell.1);
            let mut kept = Vec::with_capacity(frames.len());
            for frame in frames {
                let Ok(_) = state.apply_frame(frame) else {
                    continue;
                };
                let built = scene::test_helpers::build(&state, &mut cache);
                let image = headless.render(&built, cache.atlases()).unwrap();
                kept.push(keep(kept.len(), image));
            }
            kept
        }

        fn image_at(images: Vec<Option<Image>>, index: usize) -> Image {
            images
                .into_iter()
                .nth(index)
                .flatten()
                .expect("the frame that differed is rendered again")
        }

        fn describe_difference(headless: &mut Headless, fixture: &Path, index: usize) -> String {
            let (rows, cols, cell, frames) = frames_of(fixture);
            let keep_one = |at: usize, image: Image| (at == index).then_some(image);
            let held = image_at(
                retained_images(headless, rows, cols, cell, &frames, keep_one),
                index,
            );
            let built = image_at(
                rebuilt_images(headless, rows, cols, cell, &frames, keep_one),
                index,
            );
            let stem = format!(
                "{}-frame-{}",
                fixture.file_stem().unwrap_or_default().to_string_lossy(),
                index
            );
            let directory = std::env::temp_dir();
            let held_path = directory.join(format!("{}-retained.png", stem));
            let built_path = directory.join(format!("{}-rebuilt.png", stem));
            let _ = image_io::test_helpers::write(&held_path, &held);
            let _ = image_io::test_helpers::write(&built_path, &built);
            let differing: Vec<usize> = held
                .pixels
                .chunks_exact(4)
                .zip(built.pixels.chunks_exact(4))
                .enumerate()
                .filter(|(_, (a, b))| a != b)
                .map(|(pixel, _)| pixel)
                .collect();
            let Some(first) = differing.first() else {
                return format!(
                    "{:?} frame {} differed once and matched when drawn again, so the GPU \
                     produced different pixels for the same work",
                    fixture, index
                );
            };
            let (x, y) = (*first as u32 % held.width, *first as u32 / held.width);
            format!(
                "{:?} frame {} draws different pixels when the scene is retained: {} pixels \
                 differ, the first at ({}, {}) in cell row {} column {}, retained {:?} against \
                 rebuilt {:?}; both images are in {:?} and {:?}",
                fixture,
                index,
                differing.len(),
                x,
                y,
                y / cell.1.max(1),
                x / cell.0.max(1),
                &held.pixels[first * 4..first * 4 + 4],
                &built.pixels[first * 4..first * 4 + 4],
                held_path,
                built_path
            )
        }

        fn first_differing_frame(
            headless: &mut Headless,
            rows: usize,
            cols: usize,
            cell: (u32, u32),
            frames: &[Vec<u8>],
        ) -> Option<usize> {
            let retained = retained_walk(headless, rows, cols, cell, frames);
            let rebuilt = rebuilt_walk(headless, rows, cols, cell, frames);
            retained
                .iter()
                .zip(rebuilt.iter())
                .position(|(held, built)| held != built)
        }

        #[test]
        fn every_fixture_draws_the_same_pixels_one_frame_at_a_time_as_from_scratch() {
            let Some(mut gpu) = Headless::exclusive() else {
                return;
            };
            let headless = gpu.get();
            let mut failures = Vec::new();

            for fixture in corpus().unwrap() {
                let (rows, cols, cell, frames) = frames_of(&fixture);
                let first_difference = first_differing_frame(headless, rows, cols, cell, &frames)
                    .and_then(|_| first_differing_frame(headless, rows, cols, cell, &frames));
                if let Some(index) = first_difference {
                    failures.push(describe_difference(headless, &fixture, index));
                }
            }

            assert!(failures.is_empty(), "{}", failures.join("\n"));
        }

        #[test]
        fn every_application_stream_draws_the_same_pixels_one_frame_at_a_time_as_from_scratch() {
            let Some(mut gpu) = Headless::exclusive() else {
                return;
            };
            let headless = gpu.get();
            let cell = (
                crate::testing::reference::CELL_WIDTH as u32,
                crate::testing::reference::CELL_HEIGHT as u32,
            );
            let mut failures = Vec::new();

            for stream in differential::stream_corpus().unwrap() {
                let bytes = std::fs::read(&stream).expect("a readable stream");
                let frames = crate::testing::equivalence::dialects_of(
                    &bytes,
                    differential::STREAM_ROWS,
                    differential::STREAM_COLS,
                    4096,
                )
                .frames;
                let retained = retained_walk(
                    headless,
                    differential::STREAM_ROWS,
                    differential::STREAM_COLS,
                    cell,
                    &frames,
                );
                let rebuilt = rebuilt_walk(
                    headless,
                    differential::STREAM_ROWS,
                    differential::STREAM_COLS,
                    cell,
                    &frames,
                );
                for (index, (held, built)) in retained.iter().zip(rebuilt.iter()).enumerate() {
                    if held != built {
                        failures.push(format!(
                            "{:?} frame {} draws different pixels when the scene is retained",
                            stream, index
                        ));
                    }
                }
            }

            assert!(failures.is_empty(), "{}", failures.join("\n"));
        }

        const PADDED_FIXTURE: &str = "styling";
        const PADDED_LINE_HEIGHT: f32 = 1.25;
        const PADDED_SLACK: (u32, u32) = (5, 7);

        fn padded_golden(name: &str) -> PathBuf {
            goldens_dir().join(format!("{}@{}.png", PADDED_FIXTURE, name))
        }

        fn padded_render(
            headless: &mut Headless,
            padding_color: zellij_utils::input::terminal::PaddingColor,
        ) -> Image {
            use crate::render::renderer::Frame;
            use crate::render::scene::{padding_rects, Margins, Transparency};
            use crate::text::font::{CellAdjust, FontOptions};
            use zellij_utils::input::terminal::PaddingColor;

            let fixture = fixtures_dir().join(format!("{}.jsonl", PADDED_FIXTURE));
            let mut cache = GlyphCache::new(
                FontStack::build(&FontOptions {
                    system_fonts: false,
                    cell: CellAdjust {
                        line_height: PADDED_LINE_HEIGHT,
                        ..CellAdjust::default()
                    },
                    ..FontOptions::default()
                })
                .unwrap(),
            );
            let metrics = cache.metrics();
            let outcome = replay::replay_file(&fixture)
                .unwrap_or_else(|e| panic!("failed to replay {:?}: {:?}", fixture, e));
            let size = outcome.state.size();
            let padding = Margins {
                left: 10,
                top: 6,
                right: 10,
                bottom: 6,
            };
            let (grid_width, grid_height) = (
                metrics.width * size.cols as u32,
                metrics.height * size.rows as u32,
            );
            let target = (
                grid_width + padding.left + padding.right + PADDED_SLACK.0,
                grid_height + padding.top + padding.bottom + PADDED_SLACK.1,
            );
            let fit =
                crate::window::fit_grid(target, (metrics.width, metrics.height), padding, true);
            assert_eq!((fit.cols, fit.rows), (size.cols, size.rows));
            let (left, top) = (fit.origin.0 as u32, fit.origin.1 as u32);
            let margins = match padding_color {
                PaddingColor::Background => Vec::new(),
                PaddingColor::Extend => padding_rects(
                    &outcome.state,
                    &Paints::default(),
                    metrics,
                    Transparency::OPAQUE,
                    Margins {
                        left,
                        top,
                        right: target.0 - left - grid_width,
                        bottom: target.1 - top - grid_height,
                    },
                ),
            };
            let retained = whole(&outcome.state, &mut cache);
            headless
                .render_retained_framed(
                    &retained,
                    cache.atlases(),
                    target,
                    Frame {
                        origin: fit.origin,
                        margins: &margins,
                        layer: None,
                    },
                )
                .unwrap()
        }

        #[test]
        fn a_padded_taller_cell_renders_to_its_golden_png() {
            use zellij_utils::input::terminal::PaddingColor;

            let Some(mut gpu) = Headless::exclusive() else {
                return;
            };
            let headless = gpu.get();
            let mut failures = Vec::new();
            for (name, color) in [
                ("padded", PaddingColor::Background),
                ("padded-extend", PaddingColor::Extend),
            ] {
                let golden = padded_golden(name);
                let rendered = padded_render(headless, color);
                if should_update() {
                    image_io::test_helpers::write(&golden, &rendered).unwrap();
                    continue;
                }
                let Ok(expected) = image_io::test_helpers::read(&golden) else {
                    failures.push(format!(
                        "{:?} has no golden; regenerate with UPDATE_GOLDENS=1",
                        golden
                    ));
                    continue;
                };
                if let Some(difference) = compare(&expected, &rendered) {
                    failures.push(format!(
                        "{:?} diverges at {}; regenerate with UPDATE_GOLDENS=1",
                        golden, difference
                    ));
                }
            }
            assert!(failures.is_empty(), "{}", failures.join("\n"));
        }

        #[test]
        fn a_pane_caught_mid_slide_renders_to_its_golden_png() {
            use crate::render::renderer::Frame;

            let Some(mut gpu) = Headless::exclusive() else {
                return;
            };
            let headless = gpu.get();
            let mut cache = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
            let (retained, layer) = crate::render::scroll_animation::sample::mid_slide(&mut cache);
            assert!(!layer.is_empty());
            let rendered = headless
                .render_retained_framed(
                    &retained,
                    cache.atlases(),
                    (retained.width(), retained.height()),
                    Frame {
                        origin: (0, 0),
                        margins: &[],
                        layer: Some(&layer),
                    },
                )
                .unwrap();
            let golden = goldens_dir().join("smooth-scroll@mid-slide.png");
            if should_update() {
                image_io::test_helpers::write(&golden, &rendered).unwrap();
                return;
            }
            let expected = image_io::test_helpers::read(&golden).unwrap_or_else(|_| {
                panic!(
                    "{:?} has no golden; regenerate with UPDATE_GOLDENS=1",
                    golden
                )
            });
            if let Some(difference) = compare(&expected, &rendered) {
                panic!(
                    "{:?} diverges at {}; regenerate with UPDATE_GOLDENS=1",
                    golden, difference
                );
            }
        }

        #[test]
        fn arabic_bidi_renders_to_its_golden_png() {
            use crate::emulation::screen_buffer::CursorShape;
            use crate::testing::painter::Painter;
            use crate::text::font::FontOptions;
            use zellij_utils::structured_render::{
                GeometryRecord, PaneRect, ATTR_BOLD, PANE_FRAMED,
            };

            let Some(mut gpu) = Headless::exclusive() else {
                return;
            };
            let headless = gpu.get();
            let mut cache =
                GlyphCache::new(FontStack::with_arabic_test_face(&FontOptions::default()).unwrap());
            let geometry = GeometryRecord {
                panes: vec![PaneRect {
                    x: 0,
                    y: 0,
                    cols: 26,
                    rows: 6,
                    top: 1,
                    bottom: 1,
                    left: 1,
                    right: 1,
                    flags: PANE_FRAMED,
                }],
            };
            let state = Painter::state(6, 26, |painter| {
                painter.geometry(&geometry);
                painter.styled(
                    0,
                    0,
                    "┌ عنوان عربي ────────────┐",
                    |cell| {
                        cell.attrs |= ATTR_BOLD;
                    },
                );
                painter.text(1, 0, "│ ");
                painter.text(1, 2, "مرحب");
                painter.cluster(1, 6, "اً", 1);
                painter.text(1, 7, " و سلام");
                painter.text(1, 25, "│");
                painter.text(2, 0, "│ مـحـمـد");
                painter.text(2, 25, "│");
                painter.text(3, 0, "│ > مرحبا world 123");
                painter.text(3, 25, "│");
                painter.text(4, 0, "│ سلام");
                painter.text(4, 25, "│");
                painter.text(5, 0, "└────────────────────────┘");
                painter.cursor(4, 3, CursorShape::Beam);
            });
            let retained = whole(&state, &mut cache);
            let rendered = headless
                .render_retained(&retained, cache.atlases())
                .unwrap();
            let golden = goldens_dir().join("arabic-bidi.png");
            if should_update() {
                image_io::test_helpers::write(&golden, &rendered).unwrap();
                return;
            }
            let expected = image_io::test_helpers::read(&golden).unwrap_or_else(|_| {
                panic!(
                    "{:?} has no golden; regenerate with UPDATE_GOLDENS=1",
                    golden
                )
            });
            if let Some(difference) = compare(&expected, &rendered) {
                panic!(
                    "{:?} diverges at {}; regenerate with UPDATE_GOLDENS=1",
                    golden, difference
                );
            }
        }

        #[test]
        fn padding_leaves_the_grid_pixels_as_they_are_and_only_moves_them() {
            use crate::render::renderer::Frame;

            let Some(mut gpu) = Headless::exclusive() else {
                return;
            };
            let headless = gpu.get();
            let mut cache = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
            let background = Paints::default().background;
            let (left, top, right, bottom) = (9u32, 5u32, 4u32, 6u32);
            let mut failures = Vec::new();

            for fixture in corpus().unwrap() {
                let outcome = replay::replay_file(&fixture).unwrap();
                let retained = whole(&outcome.state, &mut cache);
                let (width, height) = (retained.width(), retained.height());
                let plain = headless
                    .render_retained_framed(
                        &retained,
                        cache.atlases(),
                        (width, height),
                        Frame::default(),
                    )
                    .unwrap();
                let padded_size = (width + left + right, height + top + bottom);
                let padded = headless
                    .render_retained_framed(
                        &retained,
                        cache.atlases(),
                        padded_size,
                        Frame {
                            origin: (left as i32, top as i32),
                            margins: &[],
                            layer: None,
                        },
                    )
                    .unwrap();

                let pixel = |image: &Image, x: u32, y: u32| {
                    let at = ((y * image.width + x) * 4) as usize;
                    [image.pixels[at], image.pixels[at + 1], image.pixels[at + 2]]
                };
                let shifted = (0..height).all(|y| {
                    (0..width).all(|x| pixel(&plain, x, y) == pixel(&padded, x + left, y + top))
                });
                if !shifted {
                    failures.push(format!(
                        "{:?}: the padded grid is not the plain grid moved",
                        fixture
                    ));
                }
                let border = (0..padded_size.1).all(|y| {
                    (0..padded_size.0).all(|x| {
                        let inside = x >= left && x < left + width && y >= top && y < top + height;
                        inside || pixel(&padded, x, y) == background
                    })
                });
                if !border {
                    failures.push(format!(
                        "{:?}: something was drawn into the padding",
                        fixture
                    ));
                }
            }
            assert!(failures.is_empty(), "{}", failures.join("\n"));
        }
    }
}
