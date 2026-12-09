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

    pub fn shape_rtl(&mut self, font: FontId, cells: &[&str]) -> Rc<[ShapedGlyph]> {
        if cells.is_empty() {
            return Rc::from([]);
        }
        let mut key = String::with_capacity(cells.iter().map(|cell| cell.len() + 1).sum());
        for (index, cell) in cells.iter().enumerate() {
            if index > 0 {
                key.push('\u{1e}');
            }
            key.push_str(cell);
        }
        if let Some(cached) = self
            .shaped
            .get(&(font, Shaping::RtlRun))
            .and_then(|runs| runs.get(&key))
        {
            return Rc::clone(cached);
        }
        let shaped: Rc<[ShapedGlyph]> = self.shape_rtl_uncached(font, cells).into();
        if self.shaped.values().map(HashMap::len).sum::<usize>() >= MAX_SHAPED_RUNS {
            self.shaped.clear();
        }
        self.shaped
            .entry((font, Shaping::RtlRun))
            .or_default()
            .insert(key, Rc::clone(&shaped));
        shaped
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
            Shaping::RtlRun => self.shape_rtl_uncached(font, &[text]),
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

    pub(super) fn shape_rtl_uncached(&mut self, font: FontId, cells: &[&str]) -> Vec<ShapedGlyph> {
        let Some(face) = self.faces.get(font.0).copied() else {
            return Vec::new();
        };
        let script = cells
            .iter()
            .map(|cell| script_of(cell))
            .find(|script| !matches!(script, Script::Common | Script::Inherited | Script::Unknown))
            .unwrap_or(Script::Arabic);
        let charmap = face.charmap();
        let coords = &self.coords[font.0];
        let mut shaper = self
            .shaping
            .builder(face)
            .script(script)
            .direction(Direction::RightToLeft)
            .size(self.size)
            .normalized_coords(coords.iter())
            .build();

        let mut cluster = CharCluster::new();
        let mut parser = Parser::new(
            script,
            cells
                .iter()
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
            id: u16,
            x: f32,
            y: f32,
            advance: f32,
        }
        struct RawCluster {
            cell: usize,
            span: usize,
            glyphs: Vec<RawGlyph>,
        }

        // swash shapes RTL clusters in logical order (first letter at index 0), while
        // mark offsets inside each cluster are relative to that cluster's left-to-right
        // pen progression. Reversing at cluster granularity yields visual left-to-right
        // order while keeping GPOS mark anchors aligned with their base glyph.
        let mut clusters: Vec<RawCluster> = Vec::new();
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
                let advance = if glyph.info.is_mark() {
                    0.0
                } else {
                    glyph.advance
                };
                items.push(RawGlyph {
                    id: glyph.id,
                    x: glyph.x,
                    y: glyph.y,
                    advance,
                });
            }
            if !items.is_empty() {
                clusters.push(RawCluster {
                    cell,
                    span,
                    glyphs: items,
                });
            }
        });

        let mut glyphs = Vec::new();
        let mut pen = 0.0f32;
        for cluster in clusters.into_iter().rev() {
            for glyph in cluster.glyphs {
                glyphs.push(ShapedGlyph {
                    cell: cluster.cell,
                    span: cluster.span,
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

    fn arabic_stack_and_font() -> Option<(FontStack, FontId)> {
        let mut stack = FontStack::build(&FontOptions {
            size: DEFAULT_FONT_SIZE,
            system_fonts: true,
            ..FontOptions::default()
        })
        .ok()?;
        let font = stack.lookup(FaceStyle::Regular, 'م')?.font;
        Some((stack, font))
    }

    #[test]
    fn shape_rtl_handles_empty_and_invalid_font() {
        let mut stack = FontStack::embedded(DEFAULT_FONT_SIZE).unwrap();
        let primary = stack.primary_of(FaceStyle::Regular);
        assert!(stack.shape_rtl(primary, &[]).is_empty());
        assert!(stack.shape_rtl(FontId(9999), &["م", "ر"]).is_empty());
    }

    #[test]
    fn shape_rtl_joins_arabic_letters_in_visual_order() {
        let Some((mut stack, font)) = arabic_stack_and_font() else {
            return;
        };
        let isolated_meem = stack.lookup(FaceStyle::Regular, 'م').unwrap().glyph;
        let glyphs = stack.shape_rtl(font, &["م", "ر", "ح", "ب", "ا"]);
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
        let Some((mut stack, font)) = arabic_stack_and_font() else {
            return;
        };
        let glyphs = stack.shape_rtl(font, &["س", "ل", "ا", "م"]);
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
        let Some((mut stack, font)) = arabic_stack_and_font() else {
            return;
        };
        let plain = stack.shape_rtl(font, &["م", "ر", "ح", "ب", "ا"]);
        let vocalized = stack.shape_rtl(font, &["مَ", "رْ", "حَ", "بً", "ا"]);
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
        let Some((mut stack, font)) = arabic_stack_and_font() else {
            return;
        };
        let joined = stack.shape_rtl(font, &["ب", "ب"]);
        let separated = stack.shape_rtl(font, &["ب\u{200c}", "ب"]);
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
}
