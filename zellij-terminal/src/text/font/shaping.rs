use crate::text::font::is_joining_control;
use crate::text::font::script_of;
use crate::text::font::FontFeature;
use crate::text::font::FontId;
use crate::text::font::FontStack;
use crate::text::font::Glyph;
use crate::text::font::ShapedGlyph;
use crate::text::font::Shaping;
use crate::text::font::LIGATURE_FEATURES;
use crate::text::font::MAX_SHAPED_RUNS;
use std::collections::HashMap;
use std::rc::Rc;
use swash::shape::Direction;
use swash::tag_from_bytes;
use swash::text::cluster::{CharCluster, Parser, Token};
use swash::text::Script;

pub(super) fn effective_features(requested: &[FontFeature], ligatures: bool) -> Vec<FontFeature> {
    if requested.is_empty() {
        return Vec::new();
    }
    let mut features = Vec::new();
    if !ligatures {
        for tag in LIGATURE_FEATURES {
            if !requested.iter().any(|feature| &feature.tag == tag) {
                features.push(FontFeature {
                    tag: *tag,
                    value: 0,
                });
            }
        }
    }
    features.extend_from_slice(requested);
    features
}

impl FontStack {
    pub fn shape(&mut self, font: FontId, text: &str) -> Rc<[ShapedGlyph]> {
        self.shape_as(font, text, Shaping::Run)
    }

    pub fn shape_cluster(&mut self, font: FontId, text: &str) -> Rc<[ShapedGlyph]> {
        self.shape_as(font, text, Shaping::Cluster)
    }

    pub fn shape_rtl(&mut self, font: FontId, text: &str) -> Rc<[ShapedGlyph]> {
        if text.is_empty() {
            return Rc::from([]);
        }
        self.shape_as(font, text, Shaping::RtlRun)
    }

    pub(super) fn shape_as(
        &mut self,
        font: FontId,
        text: &str,
        shaping: Shaping,
    ) -> Rc<[ShapedGlyph]> {
        if let Some(cached) = self
            .shaped
            .get(&(font, shaping))
            .and_then(|runs| runs.get(text))
        {
            return Rc::clone(cached);
        }
        let shaped: Rc<[ShapedGlyph]> = match shaping {
            Shaping::Run => self.shape_uncached(font, text),
            Shaping::Cluster => self.shape_cluster_uncached(font, text),
            Shaping::RtlRun => self.shape_rtl_uncached(font, text),
        }
        .into();
        if self.shaped.values().map(HashMap::len).sum::<usize>() >= MAX_SHAPED_RUNS {
            self.shaped.clear();
        }
        self.shaped
            .entry((font, shaping))
            .or_default()
            .insert(text.to_owned(), Rc::clone(&shaped));
        shaped
    }

    pub(super) fn shape_cluster_uncached(&mut self, font: FontId, text: &str) -> Vec<ShapedGlyph> {
        let Some(face) = self.faces.get(font.0).copied() else {
            return Vec::new();
        };
        let features: &[FontFeature] = if self.is_primary(font) {
            &self.features
        } else {
            &[]
        };
        let coords = &self.coords[font.0];
        let mut shaper = self
            .shaping
            .builder(face)
            .script(script_of(text))
            .direction(Direction::LeftToRight)
            .size(self.size)
            .features(
                features
                    .iter()
                    .map(|feature| (tag_from_bytes(&feature.tag), feature.value)),
            )
            .normalized_coords(coords.iter())
            .build();
        shaper.add_str(text);
        let mut glyphs = Vec::new();
        let mut pen = 0.0f32;
        shaper.shape_with(|shaped| {
            for glyph in shaped.glyphs {
                glyphs.push(ShapedGlyph {
                    cell: 0,
                    span: 1,
                    glyph: glyph.id,
                    dx: (pen + glyph.x).round() as i32,
                    dy: glyph.y.round() as i32,
                    advance: glyph.advance.round() as i32,
                });
                pen += glyph.advance;
            }
        });
        glyphs
    }

    pub(super) fn with_features(&mut self, nominal: Glyph, character: char) -> Glyph {
        if self.features.is_empty() || !self.is_primary(nominal.font) {
            return nominal;
        }
        let Some(face) = self.faces.get(nominal.font.0).copied() else {
            return nominal;
        };
        let mut text = [0u8; 4];
        let text = character.encode_utf8(&mut text);
        let coords = &self.coords[nominal.font.0];
        let mut shaper = self
            .shaping
            .builder(face)
            .script(script_of(text))
            .direction(Direction::LeftToRight)
            .size(self.size)
            .features(
                self.features
                    .iter()
                    .map(|feature| (tag_from_bytes(&feature.tag), feature.value)),
            )
            .normalized_coords(coords.iter())
            .build();
        shaper.add_str(text);
        let mut shaped = Vec::new();
        shaper.shape_with(|cluster| shaped.extend(cluster.glyphs.iter().map(|glyph| glyph.id)));
        match shaped[..] {
            [glyph] if glyph != 0 => Glyph {
                font: nominal.font,
                glyph,
            },
            _ => nominal,
        }
    }

    pub(super) fn shaping_text<'a>(
        &self,
        font: FontId,
        text: &'a str,
    ) -> std::borrow::Cow<'a, str> {
        let unmapped_control =
            |character: char| is_joining_control(character) && self.map(font, character).is_none();
        if text.chars().any(unmapped_control) {
            std::borrow::Cow::Owned(
                text.chars()
                    .filter(|character| !unmapped_control(*character))
                    .collect(),
            )
        } else {
            std::borrow::Cow::Borrowed(text)
        }
    }

    pub(super) fn shape_uncached(&mut self, font: FontId, text: &str) -> Vec<ShapedGlyph> {
        let Some(face) = self.faces.get(font.0).copied() else {
            return Vec::new();
        };
        let charmap = face.charmap();
        let coords = &self.coords[font.0];
        let mut shaper = self
            .shaping
            .builder(face)
            .script(Script::Latin)
            .direction(Direction::LeftToRight)
            .size(self.size)
            .features(
                self.features
                    .iter()
                    .map(|feature| (tag_from_bytes(&feature.tag), feature.value)),
            )
            .normalized_coords(coords.iter())
            .build();
        let natural = self.placement.natural_width as f32;
        let stretch = self.metrics.width as i32 - self.placement.natural_width as i32;

        let mut cluster = CharCluster::new();
        let mut parser = Parser::new(
            Script::Latin,
            text.chars().enumerate().map(|(index, character)| Token {
                ch: character,
                offset: index as u32,
                len: 1,
                info: character.into(),
                data: 0,
            }),
        );
        while parser.next(&mut cluster) {
            cluster.map(|character| charmap.map(character));
            shaper.add_cluster(&cluster);
        }

        let mut glyphs = Vec::new();
        shaper.shape_with(|shaped| {
            let cell = shaped.source.start as usize;
            let span = (shaped.source.end as usize).saturating_sub(cell).max(1);
            let mut pen = 0.0f32;
            for glyph in shaped.glyphs {
                let cells_in = if stretch != 0 && natural > 0.0 {
                    (pen / natural).round() as i32
                } else {
                    0
                };
                glyphs.push(ShapedGlyph {
                    cell,
                    span,
                    glyph: glyph.id,
                    dx: (pen + glyph.x).round() as i32 + cells_in * stretch,
                    dy: glyph.y.round() as i32,
                    advance: glyph.advance.round() as i32,
                });
                pen += glyph.advance;
            }
        });
        glyphs
    }

    pub(super) fn shape_rtl_uncached(&mut self, font: FontId, text: &str) -> Vec<ShapedGlyph> {
        let Some(face) = self.faces.get(font.0).copied() else {
            return Vec::new();
        };
        let script = text
            .split('\u{1e}')
            .map(script_of)
            .find(|script| !matches!(script, Script::Common | Script::Inherited | Script::Unknown))
            .unwrap_or(Script::Arabic);
        let (scale_milli, _) = self.rtl_fit(font);
        let scaled_size = self.size * (scale_milli as f32 / 1000.0);
        let charmap = face.charmap();
        let coords = &self.coords[font.0];
        let user_features: &[FontFeature] = if self.is_primary(font) {
            &self.features
        } else {
            &[]
        };
        let mut shaper = self
            .shaping
            .builder(face)
            .script(script)
            .direction(Direction::RightToLeft)
            .size(scaled_size)
            .features(
                std::iter::once((tag_from_bytes(b"calt"), 0)).chain(
                    user_features
                        .iter()
                        .map(|feature| (tag_from_bytes(&feature.tag), feature.value)),
                ),
            )
            .normalized_coords(coords.iter())
            .build();

        let mut cluster = CharCluster::new();
        let mut parser = Parser::new(
            script,
            text.split('\u{1e}')
                .enumerate()
                .flat_map(|(cell_index, cell_text)| {
                    cell_text
                        .chars()
                        .enumerate()
                        .map(move |(char_pos, ch)| Token {
                            ch,
                            offset: cell_index as u32,
                            len: u8::from(char_pos == 0),
                            info: ch.into(),
                            data: 0,
                        })
                }),
        );
        while parser.next(&mut cluster) {
            cluster.map(|character| charmap.map(character));
            shaper.add_cluster(&cluster);
        }

        struct RawGlyph {
            cell: usize,
            span: usize,
            id: u16,
            x: f32,
            y: f32,
            advance: f32,
            is_mark: bool,
        }

        // swash shapes RTL clusters in logical order (first letter at index 0), while
        // GPOS mark offsets are relative to the preceding base glyph's pen progression.
        // Keeping mark-only clusters (such as mark-attached lam-alef halves across two
        // cells) attached to their preceding base cluster before reversing yields visual
        // left-to-right order with every mark anchor aligned to its base glyph.
        let mut clusters: Vec<Vec<RawGlyph>> = Vec::new();
        shaper.shape_with(|shaped| {
            let cell = shaped.source.start as usize;
            let span = (shaped.source.end as usize).saturating_sub(cell).max(1);
            let mut items = Vec::with_capacity(shaped.glyphs.len());
            for glyph in shaped.glyphs {
                if glyph.id == 0 && glyph.advance == 0.0 {
                    continue;
                }
                // swash 0.2 adds hmtx advance_width before copying GPOS MARK_ATTACH
                // into glyph flags, giving attached marks a full monospace advance in
                // monospace fallback fonts (e.g. DejaVu Sans Mono). Attached marks must
                // not advance the pen.
                let is_mark = glyph.info.is_mark();
                let advance = if is_mark { 0.0 } else { glyph.advance };
                items.push(RawGlyph {
                    cell,
                    span,
                    id: glyph.id,
                    x: glyph.x,
                    y: glyph.y,
                    advance,
                    is_mark,
                });
            }
            if !items.is_empty() {
                if items[0].is_mark {
                    if let Some(prev) = clusters.last_mut() {
                        prev.extend(items);
                        return;
                    }
                }
                clusters.push(items);
            }
        });

        let mut glyphs = Vec::new();
        let mut pen = 0.0f32;
        for cluster in clusters.into_iter().rev() {
            for glyph in cluster {
                glyphs.push(ShapedGlyph {
                    cell: glyph.cell,
                    span: glyph.span,
                    glyph: glyph.id,
                    dx: (pen + glyph.x).round() as i32,
                    dy: glyph.y.round() as i32,
                    advance: glyph.advance.round() as i32,
                });
                pen += glyph.advance;
            }
        }
        glyphs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::font::{FaceStyle, FontOptions, DEFAULT_FONT_SIZE};

    fn arabic_stack_and_font() -> (FontStack, FontId) {
        let mut stack = FontStack::with_arabic_test_face(&FontOptions::default()).unwrap();
        let font = stack.lookup(FaceStyle::Regular, 'م').unwrap().font;
        (stack, font)
    }

    fn rtl_run(cells: &[&str]) -> String {
        cells.join("\u{1e}")
    }

    #[test]
    fn shape_rtl_handles_empty_and_invalid_font() {
        let mut stack = FontStack::embedded(DEFAULT_FONT_SIZE).unwrap();
        let primary = stack.primary_of(FaceStyle::Regular);
        assert!(stack.shape_rtl(primary, "").is_empty());
        assert!(stack
            .shape_rtl(FontId(9999), &rtl_run(&["م", "ر"]))
            .is_empty());
    }

    #[test]
    fn shape_rtl_joins_arabic_letters_in_visual_order() {
        let (mut stack, font) = arabic_stack_and_font();
        let isolated_meem = stack.lookup(FaceStyle::Regular, 'م').unwrap().glyph;
        let glyphs = stack.shape_rtl(font, &rtl_run(&["م", "ر", "ح", "ب", "ا"]));
        assert_eq!(glyphs.len(), 5);
        // Visual left-to-right order: logical cells 4, 3, 2, 1, 0
        let cell_order: Vec<usize> = glyphs.iter().map(|g| g.cell).collect();
        assert_eq!(cell_order, vec![4, 3, 2, 1, 0]);
        // Initial 'م' (at logical cell 0, rightmost visual glyph) differs from isolated 'م'
        let shaped_meem = glyphs.last().unwrap().glyph;
        assert_ne!(shaped_meem, isolated_meem);
        assert_ne!(shaped_meem, 0);
    }

    #[test]
    fn shape_rtl_forms_lam_alef_ligature_spanning_two_cells() {
        let (mut stack, font) = arabic_stack_and_font();
        let glyphs = stack.shape_rtl(font, &rtl_run(&["س", "ل", "ا", "م"]));
        // 'س' + 'لا' (ligature over cells 1..3) + 'م' = 3 glyphs instead of 4
        assert_eq!(glyphs.len(), 3, "expected lam-alef ligature: {:?}", glyphs);
        let ligature = glyphs
            .iter()
            .find(|g| g.cell == 1 && g.span == 2)
            .expect("expected lam-alef ligature covering logical cells 1..3");
        assert_ne!(ligature.glyph, 0);
    }

    #[test]
    fn shape_rtl_preserves_arabic_diacritics_attached_to_cells() {
        let (mut stack, font) = arabic_stack_and_font();
        let plain = stack.shape_rtl(font, &rtl_run(&["م", "ر", "ح", "ب", "ا"]));
        let vocalized = stack.shape_rtl(font, &rtl_run(&["مَ", "رْ", "حَ", "بً", "ا"]));
        // 5 base letters + 4 harakat marks = 9 glyphs
        assert!(
            vocalized.len() > plain.len(),
            "expected diacritic mark glyphs to be preserved: {:?}",
            vocalized
        );
        assert!(vocalized.iter().all(|g| g.glyph != 0));
        // Marks belong to their base letter's cell index (0, 1, 2, 3)
        for cell in 0..4 {
            assert!(
                vocalized.iter().filter(|g| g.cell == cell).count() >= 2,
                "expected base + mark glyph for cell {cell}: {:?}",
                vocalized
            );
        }
        // Attached combining marks must not inflate total run advance beyond the base letters
        let plain_advance: i32 = plain.iter().map(|g| g.advance).sum();
        let vocalized_advance: i32 = vocalized.iter().map(|g| g.advance).sum();
        assert_eq!(
            vocalized_advance, plain_advance,
            "attached harakat should have zero advance: {:?}",
            vocalized
        );
    }

    #[test]
    fn shape_rtl_respects_zwnj_to_break_joining() {
        let (mut stack, font) = arabic_stack_and_font();
        let joined = stack.shape_rtl(font, &rtl_run(&["ب", "ب"]));
        let separated = stack.shape_rtl(font, &rtl_run(&["ب\u{200c}", "ب"]));
        assert_eq!(joined.len(), 2);
        assert_eq!(
            separated.len(),
            2,
            "ZWNJ should not leave a tofu glyph: {:?}",
            separated
        );
        assert_ne!(
            joined[0].glyph, separated[0].glyph,
            "ZWNJ should prevent contextual joining between adjacent letters"
        );
        assert_ne!(joined[1].glyph, separated[1].glyph);
    }

    #[test]
    fn shape_rtl_joins_arabic_letters_through_tatweel() {
        let (mut stack, font) = arabic_stack_and_font();
        let isolated_meem = stack.lookup(FaceStyle::Regular, 'م').unwrap().glyph;
        let glyphs = stack.shape_rtl(
            font,
            &rtl_run(&["م", "\u{0640}", "ح", "\u{0640}", "م", "\u{0640}", "د"]),
        );
        assert_eq!(glyphs.len(), 7);
        assert!(glyphs.iter().all(|g| g.glyph != 0));
        let initial_meem = glyphs.iter().find(|g| g.cell == 0).unwrap().glyph;
        assert_ne!(
            initial_meem, isolated_meem,
            "tatweel must keep neighboring Arabic letters joined"
        );
    }

    #[test]
    fn shape_rtl_disables_calt_spacers_while_keeping_rlig_and_joining() {
        const CALT_SPACER_FONT: &[u8] =
            include_bytes!("../../../fixtures/fonts/ArabicCaltTest.ttf");
        let mut stack = FontStack::with_test_fallback(
            &FontOptions::default(),
            CALT_SPACER_FONT,
            "Arabic calt spacer test subset",
        )
        .unwrap();
        let font = stack.lookup(FaceStyle::Regular, 'ب').unwrap().font;
        let isolated_beh = stack.lookup(FaceStyle::Regular, 'ب').unwrap().glyph;

        // Lone 'ب' and 'صق' must produce one glyph per letter without calt LIG spacers.
        let lone_beh = stack.shape_rtl(font, "ب");
        assert_eq!(
            lone_beh.len(),
            1,
            "calt must not insert a spacer glyph for lone 'ب': {:?}",
            lone_beh
        );
        assert_eq!(lone_beh[0].glyph, isolated_beh);

        let sad_qaf = stack.shape_rtl(font, &rtl_run(&["ص", "ق"]));
        assert_eq!(
            sad_qaf.len(),
            2,
            "calt must not insert a spacer glyph for 'صق': {:?}",
            sad_qaf
        );

        // 'ابحرم' and 'مرحبا' must shape one glyph per letter with joined contextual 'ب'.
        for (word, cells, beh_cell) in [
            ("ابحرم", &["ا", "ب", "ح", "ر", "م"][..], 1usize),
            ("مرحبا", &["م", "ر", "ح", "ب", "ا"][..], 3usize),
        ] {
            let shaped = stack.shape_rtl(font, &rtl_run(cells));
            assert_eq!(
                shaped.len(),
                5,
                "calt must not insert spacer glyphs in '{word}': {:?}",
                shaped
            );
            let shaped_beh = shaped
                .iter()
                .find(|g| g.cell == beh_cell)
                .expect("expected glyph for 'ب'")
                .glyph;
            assert_ne!(
                shaped_beh, isolated_beh,
                "'ب' in '{word}' must use its joined contextual form, not isolated"
            );
        }

        // Required ligatures (rlig) must remain enabled when calt is disabled, and
        // mark-attached lam-alef halves across two cells must align on the same dx.
        let isolated_alef = stack.lookup(FaceStyle::Regular, 'ا').unwrap().glyph;
        let lam_alef = stack.shape_rtl(font, &rtl_run(&["ل", "ا"]));
        let lam = lam_alef.iter().find(|g| g.cell == 0).expect("lam glyph");
        let alef = lam_alef.iter().find(|g| g.cell == 1).expect("alef glyph");
        assert_ne!(
            alef.glyph, isolated_alef,
            "rlig lam-alef must remain active with calt disabled: {:?}",
            lam_alef
        );
        assert_eq!(
            alef.dx, lam.dx,
            "mark-attached alef half of 'لا' must align with its lam base: {:?}",
            lam_alef
        );

        let salam = stack.shape_rtl(font, &rtl_run(&["س", "ل", "ا", "م"]));
        let salam_lam = salam.iter().find(|g| g.cell == 1).expect("lam in سلام");
        let salam_alef = salam.iter().find(|g| g.cell == 2).expect("alef in سلام");
        assert_eq!(
            salam_alef.dx, salam_lam.dx,
            "mark-attached alef in 'سلام' must stay aligned with lam, not shift onto meem: {:?}",
            salam
        );
    }

    #[test]
    fn shape_rtl_applies_user_font_features_only_to_primary_face() {
        const CALT_SPACER_FONT: &[u8] =
            include_bytes!("../../../fixtures/fonts/ArabicCaltTest.ttf");
        const MONO_ARABIC_FONT: &[u8] =
            include_bytes!("../../../fixtures/fonts/DejaVuSansMono-ArabicTest.ttf");

        let primary_test_stack = |options: &FontOptions, bytes: &'static [u8], name: &str| {
            let mut stack = FontStack::with_test_fallback(options, bytes, name).unwrap();
            let font = stack.fallbacks.remove(0);
            stack.primary = [font; 4];
            (stack, font)
        };

        // Even as the primary face, calt defaults to off so LIG spacers are not inserted.
        let (mut primary_default, primary_calt_font) = primary_test_stack(
            &FontOptions::default(),
            CALT_SPACER_FONT,
            "Arabic calt spacer test subset",
        );
        assert_eq!(
            primary_default.shape_rtl(primary_calt_font, "ب").len(),
            1,
            "primary RTL face must still disable calt by default"
        );

        // Explicit '+calt' applies when the face is primary, triggering the font's spacer lookup.
        let (mut primary_with_calt, primary_calt_font) = primary_test_stack(
            &FontOptions {
                features: vec![FontFeature::parse("+calt").unwrap()],
                ..FontOptions::default()
            },
            CALT_SPACER_FONT,
            "Arabic calt spacer test subset",
        );
        let beh_with_calt = primary_with_calt.shape_rtl(primary_calt_font, "ب");
        assert_eq!(
            beh_with_calt.len(),
            2,
            "fixture must insert a LIG spacer glyph when +calt applies to the primary face: {:?}",
            beh_with_calt
        );

        // Primary-oriented features (e.g. ligatures=false + '+calt' for coding arrows) must not
        // leak into a fallback Arabic face; calt=0 remains enforced for fallback faces.
        let mut fallback_with_calt = FontStack::with_test_fallback(
            &FontOptions {
                ligatures: false,
                features: vec![FontFeature::parse("+calt").unwrap()],
                ..FontOptions::default()
            },
            CALT_SPACER_FONT,
            "Arabic calt spacer test subset",
        )
        .unwrap();
        let fallback_calt_font = fallback_with_calt
            .lookup(FaceStyle::Regular, 'ب')
            .unwrap()
            .font;
        let beh_fallback = fallback_with_calt.shape_rtl(fallback_calt_font, "ب");
        assert_eq!(
            beh_fallback.len(),
            1,
            "'+calt' for the primary font must not leak into a fallback Arabic face: {:?}",
            beh_fallback
        );

        // User '-liga' applies to a primary face (disabling 'لأ' while keeping required 'لا')
        // and does not leak into a fallback face.
        let (mut primary_mono_default, mono_font) = primary_test_stack(
            &FontOptions::default(),
            MONO_ARABIC_FONT,
            "DejaVu Sans Mono Arabic test subset",
        );
        assert_eq!(
            primary_mono_default
                .shape_rtl(mono_font, &rtl_run(&["ل", "أ"]))
                .len(),
            1,
            "default mono font should ligate 'لأ' via liga"
        );

        let (mut primary_no_liga, no_liga_font) = primary_test_stack(
            &FontOptions {
                features: vec![FontFeature::parse("-liga").unwrap()],
                ..FontOptions::default()
            },
            MONO_ARABIC_FONT,
            "DejaVu Sans Mono Arabic test subset",
        );
        assert_eq!(
            primary_no_liga
                .shape_rtl(no_liga_font, &rtl_run(&["ل", "أ"]))
                .len(),
            2,
            "user '-liga' must apply when shaping the primary face"
        );
        assert_eq!(
            primary_no_liga
                .shape_rtl(no_liga_font, &rtl_run(&["ل", "ا"]))
                .len(),
            1,
            "required rlig ('لا') must stay enabled when '-liga' is set"
        );

        let mut fallback_no_liga = FontStack::with_arabic_test_face(&FontOptions {
            features: vec![FontFeature::parse("-liga").unwrap()],
            ..FontOptions::default()
        })
        .unwrap();
        let fallback_mono = fallback_no_liga
            .lookup(FaceStyle::Regular, 'ل')
            .unwrap()
            .font;
        assert_eq!(
            fallback_no_liga
                .shape_rtl(fallback_mono, &rtl_run(&["ل", "أ"]))
                .len(),
            1,
            "user '-liga' for the primary face must not leak into a fallback Arabic face"
        );
    }
}
