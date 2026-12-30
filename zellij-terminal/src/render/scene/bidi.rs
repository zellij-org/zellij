use swash::text::Codepoint;
use unicode_bidi::{bidi_class, BidiClass, Level, ParagraphBidiInfo};
use zellij_utils::input::terminal::BidiMode;
use zellij_utils::structured_render::GeometryRecord;

use crate::emulation::screen_buffer::Occupancy;
use crate::render::scene::RowCell;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BidiRegion {
    WholeGrid,
    Content(usize),
    FrameTitle(usize),
}

#[derive(Clone, Copy)]
pub(super) struct BidiCell {
    pub(super) ch: char,
    pub(super) occupancy: Occupancy,
    pub(super) held: bool,
    pub(super) cluster: bool,
    pub(super) continuation: bool,
    pub(super) unit_end: usize,
}

pub(super) trait BidiSource {
    fn ch(&self) -> char;
    fn occupancy(&self) -> Occupancy;
    fn held(&self) -> bool;
    fn cluster(&self) -> bool;
    fn unit_end(&self) -> usize;
}

impl BidiSource for RowCell {
    fn ch(&self) -> char {
        self.cell.character()
    }

    fn occupancy(&self) -> Occupancy {
        self.occupancy
    }

    fn held(&self) -> bool {
        self.held
    }

    fn cluster(&self) -> bool {
        self.cluster
    }

    fn unit_end(&self) -> usize {
        self.unit_end
    }
}

impl BidiSource for BidiCell {
    fn ch(&self) -> char {
        self.ch
    }

    fn occupancy(&self) -> Occupancy {
        self.occupancy
    }

    fn held(&self) -> bool {
        self.held
    }

    fn cluster(&self) -> bool {
        self.cluster
    }

    fn unit_end(&self) -> usize {
        self.unit_end
    }
}

#[derive(Default)]
pub(super) struct RowBidi {
    has_rtl: bool,
    visual_to_logical: Vec<usize>,
    logical_to_visual: Vec<usize>,
    rtl: Vec<bool>,
    text: String,
    units: Vec<(usize, usize, usize)>,
}

impl RowBidi {
    pub(super) fn clear(&mut self) {
        self.has_rtl = false;
    }

    pub(super) fn compute<C: BidiSource>(
        &mut self,
        cells: &[C],
        geometry: &GeometryRecord,
        row: usize,
        mode: BidiMode,
    ) {
        self.clear();
        if !mode.is_enabled() {
            return;
        }
        let cols = cells.len();
        if !segment_has_rtl(cells) {
            return;
        }

        let mut col = 0;
        while col < cols {
            let Some(region) = bidi_region_of(cells, geometry, row, col) else {
                col += 1;
                continue;
            };
            let start = col;
            col += 1;
            while col < cols && bidi_region_of(cells, geometry, row, col) == Some(region) {
                col += 1;
            }
            let end = col;

            if !segment_has_rtl(&cells[start..end]) {
                continue;
            }

            if !self.has_rtl {
                self.has_rtl = true;
                self.visual_to_logical.clear();
                self.visual_to_logical.extend(0..cols);
                self.logical_to_visual.clear();
                self.logical_to_visual.extend(0..cols);
                self.rtl.clear();
                self.rtl.resize(cols, false);
            }

            self.reorder_segment(cells, start, end, mode);
        }
    }

    fn reorder_segment<C: BidiSource>(
        &mut self,
        cells: &[C],
        start: usize,
        end: usize,
        mode: BidiMode,
    ) {
        // Keep leading indentation and trailing terminal padding spaces at their
        // original columns so auto-RTL lines stay aligned with the terminal layout
        // instead of jumping across wide panes.
        let mut content_start = start;
        while content_start < end && is_plain_space(&cells[content_start]) {
            content_start += 1;
        }
        let mut content_end = end;
        while content_end > content_start && is_plain_space(&cells[content_end - 1]) {
            content_end -= 1;
        }
        if content_start >= content_end {
            return;
        }

        self.text.clear();
        self.units.clear();

        let mut col = content_start;
        while col < content_end {
            let unit_end = if cells[col].occupancy() == Occupancy::WideTail {
                col + 1
            } else {
                cells[col].unit_end().clamp(col + 1, content_end)
            };
            let ch = if cells[col].occupancy() == Occupancy::WideTail {
                ' '
            } else {
                cells[col].ch()
            };
            let byte_offset = self.text.len();
            self.text.push(ch);
            self.units.push((byte_offset, col, unit_end));
            col = unit_end;
        }

        let default_level = match mode {
            BidiMode::Ltr => Some(Level::ltr()),
            BidiMode::Auto => None,
            BidiMode::Off => return,
        };
        let is_separator = |ch| bidi_class(ch) == BidiClass::B;
        let mut visual = content_start;
        let mut paragraph_start = 0;
        for paragraph in self.text.split_inclusive(is_separator) {
            let text = paragraph.trim_end_matches(is_separator);
            if !text.is_empty() {
                let bidi = ParagraphBidiInfo::new(text, default_level);
                let (levels, runs) = bidi.visual_runs(0..text.len());
                for run in runs {
                    let is_rtl = levels[run.start].is_rtl();
                    let first = self.units.partition_point(|&(byte_offset, _, _)| {
                        byte_offset < paragraph_start + run.start
                    });
                    let last = self.units.partition_point(|&(byte_offset, _, _)| {
                        byte_offset < paragraph_start + run.end
                    });

                    let slice = &self.units[first..last];
                    if is_rtl {
                        for &(_, unit_start, unit_end) in slice.iter().rev() {
                            for logical in unit_start..unit_end {
                                self.visual_to_logical[visual] = logical;
                                self.logical_to_visual[logical] = visual;
                                self.rtl[visual] = true;
                                visual += 1;
                            }
                        }
                    } else {
                        for &(_, unit_start, unit_end) in slice {
                            for logical in unit_start..unit_end {
                                self.visual_to_logical[visual] = logical;
                                self.logical_to_visual[logical] = visual;
                                self.rtl[visual] = false;
                                visual += 1;
                            }
                        }
                    }
                }
            }
            if text.len() < paragraph.len() {
                // Leave the separator in place so shaping cannot join across it.
                let separator = self
                    .units
                    .partition_point(|&(offset, _, _)| offset < paragraph_start + text.len());
                visual = self.units[separator].2;
            }
            paragraph_start += paragraph.len();
        }
    }

    pub(super) fn has_rtl(&self) -> bool {
        self.has_rtl
    }

    pub(super) fn logical_col(&self, visual_col: usize) -> usize {
        if self.has_rtl {
            self.visual_to_logical[visual_col]
        } else {
            visual_col
        }
    }

    pub(super) fn visual_col(&self, logical_col: usize) -> usize {
        if self.has_rtl {
            self.logical_to_visual[logical_col]
        } else {
            logical_col
        }
    }

    pub(super) fn is_rtl(&self, visual_col: usize) -> bool {
        self.has_rtl && self.rtl[visual_col]
    }

    pub(super) fn display_char(&self, visual_col: usize, ch: char) -> char {
        if self.is_rtl(visual_col) {
            ch.mirror().unwrap_or(ch)
        } else {
            ch
        }
    }
}

fn is_plain_space<C: BidiSource>(entry: &C) -> bool {
    entry.occupancy() == Occupancy::Single && entry.ch() == ' ' && !entry.cluster()
}

fn is_box_drawing(ch: char) -> bool {
    matches!(ch, '\u{2500}'..='\u{257f}')
}

fn bidi_region_of<C: BidiSource>(
    cells: &[C],
    geometry: &GeometryRecord,
    row: usize,
    col: usize,
) -> Option<BidiRegion> {
    bidi_region_at(geometry, row, col, cells[col].held(), cells[col].ch())
}

pub(super) fn bidi_region_at(
    geometry: &GeometryRecord,
    row: usize,
    col: usize,
    held: bool,
    ch: char,
) -> Option<BidiRegion> {
    if held {
        return None;
    }
    if geometry.panes.is_empty() {
        return Some(BidiRegion::WholeGrid);
    }
    let x = u16::try_from(col).ok()?;
    let y = u16::try_from(row).ok()?;
    let index = geometry
        .panes
        .iter()
        .rposition(|pane| pane.contains(x, y))?;
    let pane = &geometry.panes[index];
    if pane.content_contains(x, y) {
        return Some(BidiRegion::Content(index));
    }
    let in_top_frame = pane.framed()
        && y < pane.content_y()
        && x >= pane.content_x()
        && x < pane.content_x().saturating_add(pane.content_cols());
    if in_top_frame && !is_box_drawing(ch) {
        return Some(BidiRegion::FrameTitle(index));
    }
    None
}

fn segment_has_rtl<C: BidiSource>(cells: &[C]) -> bool {
    cells
        .iter()
        .any(|entry| entry.occupancy() != Occupancy::WideTail && is_rtl_trigger(entry.ch()))
}

pub(super) fn is_rtl_trigger(ch: char) -> bool {
    if ch.is_ascii() {
        return false;
    }
    matches!(
        bidi_class(ch),
        BidiClass::R | BidiClass::AL | BidiClass::RLE | BidiClass::RLO | BidiClass::RLI
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emulation::color::Paints;
    use crate::render::scene::{mark_units, paint_of};
    use zellij_utils::structured_render::{PaneRect, WireCell, PANE_FRAMED};

    fn row_from(text: &str) -> Vec<RowCell> {
        let paints = Paints::default();
        let mut cells: Vec<RowCell> = text
            .chars()
            .map(|ch| {
                let cell = WireCell {
                    ch: ch as u32,
                    ..WireCell::BLANK
                };
                RowCell {
                    cell,
                    occupancy: Occupancy::Single,
                    paint: paint_of(cell, Occupancy::Single, &paints, None),
                    explicit_background: false,
                    inverted_by_cursor: false,
                    composing: false,
                    held: false,
                    cluster: false,
                    continuation: false,
                    complex: false,
                    unit_end: 0,
                }
            })
            .collect();
        mark_units(&mut cells);
        cells
    }

    fn visual_string(cells: &[RowCell], bidi: &RowBidi) -> String {
        (0..cells.len())
            .map(|visual| {
                let logical = bidi.logical_col(visual);
                bidi.display_char(visual, cells[logical].cell.character())
            })
            .collect()
    }

    #[test]
    fn ascii_row_takes_fast_path_with_identity_mapping() {
        let cells = row_from("hello world");
        let mut bidi = RowBidi::default();
        bidi.compute(
            &row_from("سلام"),
            &GeometryRecord::default(),
            0,
            BidiMode::Ltr,
        );
        assert!(bidi.has_rtl());
        bidi.compute(&cells, &GeometryRecord::default(), 0, BidiMode::Ltr);
        assert!(!bidi.has_rtl());
        assert_eq!(visual_string(&cells, &bidi), "hello world");
        for col in 0..cells.len() {
            assert_eq!(bidi.logical_col(col), col);
            assert_eq!(bidi.visual_col(col), col);
            assert!(!bidi.is_rtl(col));
        }
    }

    #[test]
    fn empty_row_does_not_panic() {
        let mut bidi = RowBidi::default();
        bidi.compute::<RowCell>(&[], &GeometryRecord::default(), 0, BidiMode::Ltr);
        assert!(!bidi.has_rtl());
    }

    #[test]
    fn pure_arabic_reorders_right_to_left_while_keeping_trailing_spaces() {
        let cells = row_from("مرحبا بالعالم   ");
        let mut bidi = RowBidi::default();
        bidi.compute(&cells, &GeometryRecord::default(), 0, BidiMode::Ltr);
        assert!(bidi.has_rtl());
        assert_eq!(visual_string(&cells, &bidi), "ملاعلاب ابحرم   ");
        assert_eq!(bidi.visual_col(0), 12); // 'م' at logical 0 moves to visual 12
        assert_eq!(bidi.logical_col(12), 0);
        assert!(bidi.is_rtl(0));
        assert!(bidi.is_rtl(12));
        assert!(!bidi.is_rtl(13));
    }

    #[test]
    fn mixed_english_arabic_and_digits_preserve_ltr_base_flow() {
        let cells = row_from("Hello مرحبا world");
        let mut bidi = RowBidi::default();
        bidi.compute(&cells, &GeometryRecord::default(), 0, BidiMode::Ltr);
        assert!(bidi.has_rtl());
        assert_eq!(visual_string(&cells, &bidi), "Hello ابحرم world");
        assert!(!bidi.is_rtl(0));
        assert!(bidi.is_rtl(6));
        assert!(!bidi.is_rtl(11));

        // UAX #9 Rule W2: digits after an Arabic letter resolve as AN (level 2),
        // so they sit to the left of the Arabic word while staying '123' LTR.
        let with_digits = row_from("Hello مرحبا 123 world");
        bidi.compute(&with_digits, &GeometryRecord::default(), 0, BidiMode::Ltr);
        assert_eq!(visual_string(&with_digits, &bidi), "Hello 123 ابحرم world");
        assert!(!bidi.is_rtl(6)); // '1' is level 2 (LTR)
        assert!(bidi.is_rtl(10)); // 'ا' is level 1 (RTL)
    }

    #[test]
    fn arabic_with_embedded_digits_keeps_digits_ltr_inside_rtl_phrase() {
        let cells = row_from("العدد 123 هنا");
        let mut bidi = RowBidi::default();
        bidi.compute(&cells, &GeometryRecord::default(), 0, BidiMode::Ltr);
        assert!(bidi.has_rtl());
        assert_eq!(visual_string(&cells, &bidi), "انه 123 ددعلا");
    }

    #[test]
    fn paired_brackets_mirror_inside_rtl_context() {
        let cells = row_from("مرحبا (اختبار) عالم");
        let mut bidi = RowBidi::default();
        bidi.compute(&cells, &GeometryRecord::default(), 0, BidiMode::Ltr);
        assert!(bidi.has_rtl());
        assert_eq!(visual_string(&cells, &bidi), "ملاع (رابتخا) ابحرم");
    }

    #[test]
    fn paragraph_separator_keeps_rtl_paragraphs_in_sequence() {
        let cells = row_from("سلام\u{2029}مرحبا");
        let mut bidi = RowBidi::default();
        bidi.compute(&cells, &GeometryRecord::default(), 0, BidiMode::Ltr);

        assert_eq!(visual_string(&cells, &bidi), "مالس\u{2029}ابحرم");
        assert_eq!(bidi.visual_col(4), 4);
    }

    #[test]
    fn side_by_side_panes_reorder_independently_without_crossing_border() {
        // Left pane: cols 0..7 (content cols 1..6), border at 0 and 6
        // Right pane: cols 7..14 (content cols 8..13), border at 7 and 13
        let geometry = GeometryRecord {
            panes: vec![
                PaneRect {
                    x: 0,
                    y: 0,
                    cols: 7,
                    rows: 3,
                    top: 1,
                    bottom: 1,
                    left: 1,
                    right: 1,
                    flags: PANE_FRAMED,
                },
                PaneRect {
                    x: 7,
                    y: 0,
                    cols: 7,
                    rows: 3,
                    top: 1,
                    bottom: 1,
                    left: 1,
                    right: 1,
                    flags: PANE_FRAMED,
                },
            ],
        };
        let cells = row_from("│مرحبا││سلام │");
        let mut bidi = RowBidi::default();
        bidi.compute(&cells, &geometry, 1, BidiMode::Ltr);
        assert!(bidi.has_rtl());
        assert_eq!(visual_string(&cells, &bidi), "│ابحرم││مالس │");
        // Borders stay fixed at columns 0, 6, 7, 13
        for border in [0, 6, 7, 13] {
            assert_eq!(bidi.logical_col(border), border);
            assert_eq!(bidi.visual_col(border), border);
            assert!(!bidi.is_rtl(border));
        }
    }

    #[test]
    fn floating_pane_frames_stay_above_reordered_tiled_content() {
        let geometry = GeometryRecord {
            panes: vec![
                PaneRect {
                    x: 0,
                    y: 0,
                    cols: 14,
                    rows: 3,
                    top: 0,
                    bottom: 0,
                    left: 0,
                    right: 0,
                    flags: 0,
                },
                PaneRect {
                    x: 4,
                    y: 0,
                    cols: 6,
                    rows: 3,
                    top: 1,
                    bottom: 1,
                    left: 1,
                    right: 1,
                    flags: PANE_FRAMED | zellij_utils::structured_render::PANE_FLOATING,
                },
            ],
        };
        let cells = row_from("سلام│test│ abc");
        let mut bidi = RowBidi::default();
        bidi.compute(&cells, &geometry, 1, BidiMode::Ltr);

        assert_eq!(visual_string(&cells, &bidi), "مالس│test│ abc");
        assert_eq!(bidi.visual_col(4), 4);
        assert_eq!(bidi.visual_col(9), 9);
    }

    #[test]
    fn wide_cjk_character_stays_paired_next_to_arabic() {
        let paints = Paints::default();
        let make = |ch: char, width: u8, occupancy: Occupancy| {
            let cell = WireCell {
                ch: ch as u32,
                width,
                ..WireCell::BLANK
            };
            RowCell {
                cell,
                occupancy,
                paint: paint_of(cell, occupancy, &paints, None),
                explicit_background: false,
                inverted_by_cursor: false,
                composing: false,
                held: false,
                cluster: false,
                continuation: false,
                complex: false,
                unit_end: 0,
            }
        };
        // "مرحبا 中 عالم" where 中 occupies cols 6 (WideHead) and 7 (WideTail)
        let mut cells = vec![
            make('م', 1, Occupancy::Single),
            make('ر', 1, Occupancy::Single),
            make('ح', 1, Occupancy::Single),
            make('ب', 1, Occupancy::Single),
            make('ا', 1, Occupancy::Single),
            make(' ', 1, Occupancy::Single),
            make('中', 2, Occupancy::WideHead),
            make(' ', 1, Occupancy::WideTail),
            make(' ', 1, Occupancy::Single),
            make('ع', 1, Occupancy::Single),
            make('ا', 1, Occupancy::Single),
            make('ل', 1, Occupancy::Single),
            make('م', 1, Occupancy::Single),
        ];
        mark_units(&mut cells);
        let mut bidi = RowBidi::default();
        bidi.compute(&cells, &GeometryRecord::default(), 0, BidiMode::Ltr);
        assert!(bidi.has_rtl());
        // WideHead (6) must stay immediately followed by WideTail (7)
        let v_head = bidi.visual_col(6);
        let v_tail = bidi.visual_col(7);
        assert_eq!(v_tail, v_head + 1);
        assert_eq!(bidi.logical_col(v_head), 6);
        assert_eq!(bidi.logical_col(v_tail), 7);
    }

    #[test]
    fn scene_draws_arabic_glyphs_right_to_left_and_maps_cursors() {
        use crate::emulation::screen_buffer::CursorShape;
        use crate::render::atlas::GlyphCache;
        use crate::render::scene::test_helpers::build_at;
        use crate::render::scene::{BlinkPhase, CursorOptions};
        use crate::testing::painter::Painter;
        use crate::text::font::{FontOptions, FontStack, DEFAULT_FONT_SIZE};

        let stack = FontStack::with_arabic_test_face(&FontOptions {
            size: DEFAULT_FONT_SIZE,
            ..FontOptions::default()
        })
        .unwrap();
        let mut cache = GlyphCache::new(stack);
        let cell_w = cache.metrics().width as i32;
        let cell_h = cache.metrics().height;

        // Place block cursor on logical col 0 ('م' in "مرحبا") -> visual col 4
        let state = Painter::state(1, 10, |painter| {
            painter.text(0, 0, "مرحبا");
            painter.cursor(0, 0, CursorShape::Block);
        });
        let scene = build_at(
            &state,
            &mut cache,
            BlinkPhase::On,
            &Paints::default(),
            CursorOptions::default(),
            None,
            None,
        );
        let block = scene
            .rects
            .iter()
            .find(|rect| rect.width == cell_w as u32 && rect.height == cell_h)
            .expect("block cursor rect should be emitted");
        assert_eq!(block.x, 4 * cell_w);

        // Place beam cursor on logical col 1 ('ر' in "مرحبا") -> visual col 3, right edge
        let state = Painter::state(1, 10, |painter| {
            painter.text(0, 0, "مرحبا");
            painter.cursor(0, 1, CursorShape::Beam);
        });
        let scene = build_at(
            &state,
            &mut cache,
            BlinkPhase::On,
            &Paints::default(),
            CursorOptions::default(),
            None,
            None,
        );
        let beam = scene
            .cursor_rects
            .iter()
            .find(|rect| rect.height == cell_h && rect.width < cell_w as u32)
            .expect("beam cursor rect should be emitted");
        assert_eq!(beam.x, 4 * cell_w - beam.width as i32);

        // Beam cursor on an LTR cell stays on the left edge
        let state = Painter::state(1, 10, |painter| {
            painter.text(0, 0, "> مرحبا");
            painter.cursor(0, 0, CursorShape::Beam);
        });
        let scene = build_at(
            &state,
            &mut cache,
            BlinkPhase::On,
            &Paints::default(),
            CursorOptions::default(),
            None,
            None,
        );
        let ltr_beam = scene
            .cursor_rects
            .iter()
            .find(|rect| rect.height == cell_h && rect.width < cell_w as u32)
            .expect("LTR beam cursor rect should be emitted");
        assert_eq!(ltr_beam.x, 0);
    }

    #[test]
    fn scene_keeps_pane_borders_fixed_around_arabic_content() {
        use crate::render::atlas::GlyphCache;
        use crate::render::scene::test_helpers::build;
        use crate::testing::painter::Painter;
        use crate::text::font::{FontOptions, FontStack, DEFAULT_FONT_SIZE};

        let geometry = GeometryRecord {
            panes: vec![
                PaneRect {
                    x: 0,
                    y: 0,
                    cols: 7,
                    rows: 3,
                    top: 1,
                    bottom: 1,
                    left: 1,
                    right: 1,
                    flags: PANE_FRAMED,
                },
                PaneRect {
                    x: 7,
                    y: 0,
                    cols: 7,
                    rows: 3,
                    top: 1,
                    bottom: 1,
                    left: 1,
                    right: 1,
                    flags: PANE_FRAMED,
                },
            ],
        };
        let stack = FontStack::with_arabic_test_face(&FontOptions {
            size: DEFAULT_FONT_SIZE,
            ..FontOptions::default()
        })
        .unwrap();
        let mut cache = GlyphCache::new(stack);
        let cell_w = cache.metrics().width as i32;
        let state = Painter::state(3, 14, |painter| {
            painter.geometry(&geometry);
            painter.text(1, 0, "│مرحبا││سلام │");
        });
        let scene = build(&state, &mut cache);
        // Border glyphs/rects stay at cols 0, 6, 7, 13 (box-drawing '│' is a sprite)
        let border_entry = match cache.glyph(crate::text::font::FaceStyle::Regular, '│', 1) {
            crate::render::atlas::Lookup::Rendered(rendered) => rendered.entry,
            other => panic!("expected border glyph, got {:?}", other),
        };
        let mut border_cols: Vec<i32> = scene
            .glyphs
            .iter()
            .filter(|q| q.entry == border_entry)
            .map(|q| q.x / cell_w)
            .collect();
        border_cols.sort_unstable();
        assert_eq!(border_cols, vec![0, 6, 7, 13]);
    }

    #[test]
    fn scene_shapes_arabic_words_ligatures_and_harakat_even_with_ligatures_off() {
        use crate::render::atlas::{GlyphCache, Lookup};
        use crate::render::scene::test_helpers::build;
        use crate::testing::painter::Painter;
        use crate::text::font::{FaceStyle, FontOptions, FontStack, DEFAULT_FONT_SIZE};

        let stack = FontStack::with_arabic_test_face(&FontOptions {
            size: DEFAULT_FONT_SIZE,
            ligatures: false,
            ..FontOptions::default()
        })
        .unwrap();
        let mut cache = GlyphCache::new(stack);
        let metrics = cache.metrics();
        let cell_w = metrics.width as i32;
        let cell_h = metrics.height as i32;

        // 1. "سلام" should form the 'لا' ligature -> 3 glyphs, all inside [0, 4*cell_w] x [0, cell_h]
        let isolated_lam = match cache.glyph(FaceStyle::Regular, 'ل', 1) {
            Lookup::Rendered(rendered) => rendered.entry,
            other => panic!("expected isolated lam: {:?}", other),
        };
        let state = Painter::state(1, 8, |painter| painter.text(0, 0, "سلام"));
        let scene = build(&state, &mut cache);
        assert_eq!(
            scene.glyphs.len(),
            3,
            "expected 3 shaped glyphs for 'سلام' (س + لا + م), got {}",
            scene.glyphs.len()
        );
        assert!(
            scene.glyphs.iter().all(|q| q.entry != isolated_lam),
            "lam should be ligated into لا, not drawn isolated"
        );
        for quad in &scene.glyphs {
            assert!(quad.x >= 0 && quad.x + quad.entry.width as i32 <= 4 * cell_w);
            assert!(quad.y >= 0 && quad.y + quad.entry.height as i32 <= cell_h);
        }

        // 2. "مَرْحَبًا" with combining harakat clusters -> shaped joined with marks (> 5 glyphs)
        let state = Painter::state(1, 8, |painter| {
            painter.cluster(0, 0, "مَ", 1);
            painter.cluster(0, 1, "رْ", 1);
            painter.cluster(0, 2, "حَ", 1);
            painter.cluster(0, 3, "بً", 1);
            painter.text(0, 4, "ا");
        });
        let scene = build(&state, &mut cache);
        assert!(
            scene.glyphs.len() > 5,
            "expected base letters + harakat glyphs, got {}",
            scene.glyphs.len()
        );
        for quad in &scene.glyphs {
            assert!(quad.x >= 0 && quad.x + quad.entry.width as i32 <= 5 * cell_w);
            assert!(quad.y >= 0 && quad.y + quad.entry.height as i32 <= cell_h);
        }
    }

    #[test]
    fn scene_preserves_joining_with_per_word_colors_and_block_cursor() {
        use crate::emulation::screen_buffer::CursorShape;
        use crate::render::atlas::GlyphCache;
        use crate::render::scene::test_helpers::build_at;
        use crate::render::scene::{BlinkPhase, CursorOptions};
        use crate::testing::painter::Painter;
        use crate::text::font::{FontOptions, FontStack, DEFAULT_FONT_SIZE};
        use zellij_utils::structured_render::WireColor;

        let stack = FontStack::with_arabic_test_face(&FontOptions {
            size: DEFAULT_FONT_SIZE,
            ..FontOptions::default()
        })
        .unwrap();
        let mut cache = GlyphCache::new(stack);
        let paints = Paints::default();
        let red = WireColor::Indexed(1).pack();
        let green = WireColor::Indexed(2).pack();

        // Foreground-only color change between two words in "مرحبا سلام"
        let state = Painter::state(1, 12, |painter| {
            painter.styled(0, 0, "مرحبا", |cell| cell.fg = green);
            painter.text(0, 5, " ");
            painter.styled(0, 6, "سلام", |cell| cell.fg = red);
        });
        let scene = build_at(
            &state,
            &mut cache,
            BlinkPhase::On,
            &paints,
            CursorOptions::default(),
            None,
            None,
        );
        let expected_green = paints.foreground(green);
        let expected_red = paints.foreground(red);
        assert!(scene.glyphs.iter().any(|q| q.color == expected_green));
        assert!(scene.glyphs.iter().any(|q| q.color == expected_red));
        // "مرحبا" (5) + "سلام" (3 with لا ligature) = 8 visible glyphs (space emits none)
        assert_eq!(scene.glyphs.len(), 8);

        // Block cursor inside "سلام" keeps the لا ligature intact (does not break the run)
        let state = Painter::state(1, 8, |painter| {
            painter.text(0, 0, "سلام");
            painter.cursor(0, 1, CursorShape::Block);
        });
        let scene = build_at(
            &state,
            &mut cache,
            BlinkPhase::On,
            &paints,
            CursorOptions::default(),
            None,
            None,
        );
        assert!(!scene.glyphs.is_empty());
        assert!(
            scene.glyphs.iter().any(|q| q.color == paints.background),
            "glyph pixels over block cursor should use inverted foreground"
        );
    }

    #[test]
    fn concealing_one_half_of_lam_alef_leaves_only_the_other_letter_visible() {
        use crate::render::atlas::GlyphCache;
        use crate::render::scene::test_helpers::build;
        use crate::testing::painter::Painter;
        use crate::text::font::{FontOptions, FontStack};
        use zellij_utils::structured_render::ATTR_HIDDEN;

        let stack = FontStack::with_arabic_test_face(&FontOptions::default()).unwrap();
        let mut cache = GlyphCache::new(stack);
        let background = Paints::default().background;
        for (concealed_col, visible) in [(0, "ا"), (1, "ل")] {
            let state = Painter::state(1, 4, |painter| {
                for (col, letter) in ["ل", "ا"].into_iter().enumerate() {
                    painter.styled(0, col, letter, |cell| {
                        if col == concealed_col {
                            cell.attrs |= ATTR_HIDDEN;
                        }
                    });
                }
            });
            let solo = build(
                &Painter::state(1, 4, |painter| painter.text(0, 0, visible)),
                &mut cache,
            );
            let expected_entries: Vec<_> = solo.glyphs.iter().map(|quad| quad.entry).collect();
            let scene = build(&state, &mut cache);
            let visible_entries: Vec<_> = scene
                .glyphs
                .iter()
                .filter(|quad| quad.color != background)
                .map(|quad| quad.entry)
                .collect();
            assert_eq!(visible_entries, expected_entries);
        }
    }

    #[test]
    fn scene_handles_single_arabic_letter_and_missing_font_safely() {
        use crate::render::atlas::GlyphCache;
        use crate::render::scene::test_helpers::build;
        use crate::testing::painter::Painter;
        use crate::text::font::{FontStack, DEFAULT_FONT_SIZE};

        // Embedded-only stack has no Arabic glyphs -> emits tofu without panicking
        let mut embedded = GlyphCache::new(FontStack::embedded(DEFAULT_FONT_SIZE).unwrap());
        let state = Painter::state(1, 6, |painter| painter.text(0, 0, "مرحبا"));
        let scene = build(&state, &mut embedded);
        assert!(!scene.rects.is_empty());
        assert!(scene.glyphs.is_empty());

        // A single letter can be drawn through the Arabic fallback.
        let stack = FontStack::with_arabic_test_face(&crate::text::font::FontOptions {
            size: DEFAULT_FONT_SIZE,
            ..Default::default()
        })
        .unwrap();
        let mut cache = GlyphCache::new(stack);
        let state = Painter::state(1, 4, |painter| painter.text(0, 0, "م"));
        let scene = build(&state, &mut cache);
        assert!(!scene.glyphs.is_empty());
    }

    #[test]
    fn ltr_mode_keeps_prompts_and_tables_fixed_while_auto_detects_rtl_paragraphs() {
        let mut bidi = RowBidi::default();

        // Default LTR base direction keeps "> " unmirrored on the left and keeps
        // Arabic-first table columns in left-to-right column order.
        let prompt = row_from("> مرحبا   ");
        bidi.compute(&prompt, &GeometryRecord::default(), 0, BidiMode::Ltr);
        assert_eq!(visual_string(&prompt, &bidi), "> ابحرم   ");
        assert!(!bidi.is_rtl(0));
        assert_eq!(bidi.visual_col(2), 6); // 'م' -> visual 6

        let table = row_from("مرحبا   foo");
        bidi.compute(&table, &GeometryRecord::default(), 0, BidiMode::Ltr);
        assert_eq!(visual_string(&table, &bidi), "ابحرم   foo");

        // Auto mode detects RTL paragraph direction from the first strong character.
        bidi.compute(&prompt, &GeometryRecord::default(), 0, BidiMode::Auto);
        assert_eq!(visual_string(&prompt, &bidi), "ابحرم <   ");

        let line2 = row_from("تجربة في zellij terminal:   ");
        bidi.compute(&line2, &GeometryRecord::default(), 0, BidiMode::Auto);
        assert!(bidi.has_rtl());
        assert_eq!(visual_string(&line2, &bidi), ":zellij terminal يف ةبرجت   ");

        let bullet = row_from("  • تم تشغيل zellij مع BiDi و swash (اختبار 123).   ");
        bidi.compute(&bullet, &GeometryRecord::default(), 0, BidiMode::Auto);
        assert_eq!(
            visual_string(&bullet, &bidi),
            "  .(123 رابتخا) swash و BiDi عم zellij ليغشت مت •   "
        );
        assert_eq!(bidi.logical_col(0), 0);
        assert_eq!(bidi.logical_col(1), 1);
        assert!(!bidi.is_rtl(0));
        assert!(!bidi.is_rtl(1));

        let cmd = row_from("$ printf 'مرحبا'");
        bidi.compute(&cmd, &GeometryRecord::default(), 0, BidiMode::Auto);
        assert_eq!(visual_string(&cmd, &bidi), "$ printf 'ابحرم'");

        // Off mode leaves cells in logical order.
        bidi.compute(&prompt, &GeometryRecord::default(), 0, BidiMode::Off);
        assert!(!bidi.has_rtl());
        assert_eq!(visual_string(&prompt, &bidi), "> مرحبا   ");
    }

    #[test]
    fn scene_typing_arabic_prompt_and_cursor_shapes_align_visually() {
        use crate::emulation::screen_buffer::CursorShape;
        use crate::render::atlas::GlyphCache;
        use crate::render::scene::test_helpers::build_at;
        use crate::render::scene::{BlinkPhase, CursorOptions};
        use crate::testing::painter::Painter;
        use crate::text::font::{FontOptions, FontStack, DEFAULT_FONT_SIZE};

        let stack = FontStack::with_arabic_test_face(&FontOptions {
            size: DEFAULT_FONT_SIZE,
            ..FontOptions::default()
        })
        .unwrap();
        let mut cache = GlyphCache::new(stack);
        let cell_w = cache.metrics().width as i32;
        let cell_h = cache.metrics().height;

        // Typing at prompt "> مرحبا" with cursor on trailing space (logical col 7 -> visual col 7)
        let state = Painter::state(1, 16, |painter| {
            painter.text(0, 0, "> مرحبا");
            painter.cursor(0, 7, CursorShape::Block);
        });
        let scene = build_at(
            &state,
            &mut cache,
            BlinkPhase::On,
            &Paints::default(),
            CursorOptions::default(),
            None,
            None,
        );
        let block = scene
            .rects
            .iter()
            .find(|r| r.width == cell_w as u32 && r.height == cell_h)
            .expect("trailing block cursor should render");
        assert_eq!(block.x, 7 * cell_w);

        // LTR base direction on "> مرحبا" keeps "> " at cols 0..2 and puts logical col 2 ('م') at visual col 6
        let state = Painter::state(1, 16, |painter| {
            painter.text(0, 0, "> مرحبا");
            painter.cursor(0, 2, CursorShape::Underline);
        });
        let scene = build_at(
            &state,
            &mut cache,
            BlinkPhase::On,
            &Paints::default(),
            CursorOptions::default(),
            None,
            None,
        );
        let underline = scene
            .cursor_rects
            .iter()
            .find(|r| r.width == cell_w as u32 && r.height < cell_h)
            .expect("underline cursor should render");
        assert_eq!(underline.x, 6 * cell_w);

        // Hollow (unfocused) cursor on logical col 2 ('م' -> visual col 6) emits 4 border rects at 6*cell_w
        let state = Painter::state(1, 16, |painter| {
            painter.text(0, 0, "> مرحبا");
            painter.cursor(0, 2, CursorShape::Block);
        });
        let scene = build_at(
            &state,
            &mut cache,
            BlinkPhase::On,
            &Paints::default(),
            CursorOptions {
                hollow: true,
                ..CursorOptions::default()
            },
            None,
            None,
        );
        let hollow_rects: Vec<&crate::render::scene::Rect> = scene
            .cursor_rects
            .iter()
            .filter(|r| r.x >= 6 * cell_w && r.x < 7 * cell_w)
            .collect();
        assert_eq!(hollow_rects.len(), 4);
    }

    #[test]
    fn scene_joins_arabic_letters_across_tatweel() {
        use crate::render::atlas::{GlyphCache, Lookup};
        use crate::render::scene::test_helpers::build;
        use crate::testing::painter::Painter;
        use crate::text::font::{FaceStyle, FontOptions, FontStack, DEFAULT_FONT_SIZE};

        let stack = FontStack::with_arabic_test_face(&FontOptions {
            size: DEFAULT_FONT_SIZE,
            ..FontOptions::default()
        })
        .unwrap();
        let mut cache = GlyphCache::new(stack);
        let font = cache.face_of(FaceStyle::Regular, 'م').unwrap();
        let (scale_milli, _) = cache.rtl_fit(font);
        let isolated_meem_id = FontStack::with_arabic_test_face(&FontOptions::default())
            .unwrap()
            .lookup(FaceStyle::Regular, 'م')
            .unwrap()
            .glyph;
        let Lookup::Rendered(isolated_meem) =
            cache.raw_glyph_scaled(font, isolated_meem_id, scale_milli)
        else {
            panic!("expected isolated meem glyph");
        };

        let state = Painter::state(1, 10, |painter| painter.text(0, 0, "مـحـمـد"));
        let scene = build(&state, &mut cache);
        assert!(scene.rects.is_empty(), "tatweel word must not emit tofu");
        assert_eq!(scene.glyphs.len(), 7);
        assert!(
            scene.glyphs.iter().all(|q| q.entry != isolated_meem.entry),
            "letters adjacent to tatweel must use joined forms instead of isolated forms"
        );
    }

    #[test]
    fn single_arabic_letter_uses_same_scale_and_baseline_as_joined_words() {
        use crate::render::atlas::GlyphCache;
        use crate::render::scene::test_helpers::build;
        use crate::testing::painter::Painter;
        use crate::text::font::{FontOptions, FontStack, DEFAULT_FONT_SIZE};

        let stack = FontStack::with_arabic_test_face(&FontOptions {
            size: DEFAULT_FONT_SIZE,
            ..FontOptions::default()
        })
        .unwrap();
        let mut cache = GlyphCache::new(stack);
        let cell_w = cache.metrics().width as i32;

        // "Hello و مرحبا" has an isolated single-letter word 'و' next to a joined word
        // (separated by English so 'و' forms its own 1-cell RTL run: "Hello و world مرحبا").
        let state = Painter::state(1, 20, |painter| painter.text(0, 0, "a و b وو"));
        let scene = build(&state, &mut cache);

        let solo_waw = scene
            .glyphs
            .iter()
            .find(|q| q.x >= 2 * cell_w && q.x < 3 * cell_w)
            .expect("expected glyph for single-letter 'و'");
        let run_waws: Vec<_> = scene.glyphs.iter().filter(|q| q.x >= 6 * cell_w).collect();
        assert_eq!(run_waws.len(), 2);
        assert_eq!(
            solo_waw.entry, run_waws[0].entry,
            "single-letter word must rasterize at the same scale as a multi-letter run"
        );
        assert_eq!(
            solo_waw.y, run_waws[0].y,
            "single-letter word must share the same baseline as a multi-letter run"
        );
    }

    #[test]
    fn pane_frame_title_reorders_and_joins_arabic_while_keeping_borders_fixed() {
        use crate::render::atlas::GlyphCache;
        use crate::render::scene::test_helpers::build;
        use crate::testing::painter::Painter;
        use crate::text::font::{FontOptions, FontStack, DEFAULT_FONT_SIZE};
        use zellij_utils::structured_render::{ATTR_BOLD, PANE_FLOATING};

        let geometry = GeometryRecord {
            panes: vec![PaneRect {
                x: 0,
                y: 0,
                cols: 20,
                rows: 3,
                top: 1,
                bottom: 1,
                left: 1,
                right: 1,
                flags: PANE_FRAMED | PANE_FLOATING,
            }],
        };
        let row = row_from("╭ سلام ──── [■] ───╮");
        let mut bidi = RowBidi::default();
        bidi.compute(&row, &geometry, 0, BidiMode::Ltr);
        assert!(bidi.has_rtl());
        assert_eq!(visual_string(&row, &bidi), "╭ مالس ──── [■] ───╮");
        // Corners, horizontal border bars, and pin indicator stay fixed
        for fixed in [0, 7, 8, 9, 10, 12, 13, 14, 19] {
            assert_eq!(bidi.visual_col(fixed), fixed);
        }

        // Scene rendering shapes the Arabic title with the لا ligature (3 glyphs for "سلام")
        let stack = FontStack::with_arabic_test_face(&FontOptions {
            size: DEFAULT_FONT_SIZE,
            ..FontOptions::default()
        })
        .unwrap();
        let mut cache = GlyphCache::new(stack);
        let cell_w = cache.metrics().width as i32;
        let state = Painter::state(3, 20, |painter| {
            painter.geometry(&geometry);
            painter.styled(
                0,
                0,
                "╭ سلام ──── [■] ───╮",
                |cell| {
                    cell.attrs |= ATTR_BOLD;
                },
            );
        });
        let scene = build(&state, &mut cache);
        let title_glyphs: Vec<_> = scene
            .glyphs
            .iter()
            .filter(|q| q.x >= 2 * cell_w && q.x < 6 * cell_w)
            .collect();
        assert_eq!(
            title_glyphs.len(),
            3,
            "Arabic pane title 'سلام' should shape with the لا ligature (3 glyphs), got {:?}",
            title_glyphs
        );
    }

    #[test]
    fn scene_keeps_multi_space_arabic_columns_separated_and_handles_mixed_prompt() {
        use crate::render::atlas::GlyphCache;
        use crate::render::scene::test_helpers::build;
        use crate::testing::painter::Painter;
        use crate::text::font::{FontOptions, FontStack, DEFAULT_FONT_SIZE};

        let stack = FontStack::with_arabic_test_face(&FontOptions {
            size: DEFAULT_FONT_SIZE,
            ..FontOptions::default()
        })
        .unwrap();
        let mut cache = GlyphCache::new(stack);
        let cell_w = cache.metrics().width as i32;

        // Multi-space padding ("مرحبا     سلام"): visual order has "سلام" at cols 0..4,
        // 5 spaces at cols 4..9, "مرحبا" at cols 9..14. Splitting on 2+ spaces keeps "مرحبا"
        // anchored at visual col 9 instead of collapsing the column gap.
        let state = Painter::state(1, 20, |painter| painter.text(0, 0, "مرحبا     سلام"));
        let scene = build(&state, &mut cache);
        assert!(
            scene.glyphs.iter().any(|q| q.x >= 9 * cell_w),
            "second column Arabic word should stay anchored at col 9+, got {:?}",
            scene.glyphs.iter().map(|q| q.x).collect::<Vec<_>>()
        );

        // Mixed prompt with English, digits, mirrored brackets, and Arabic
        let mixed = Painter::state(1, 40, |painter| {
            painter.text(0, 0, "> مرحبا world 123 (اختبار)");
        });
        let mixed_scene = build(&mixed, &mut cache);
        assert!(!mixed_scene.glyphs.is_empty());

        // ZWNJ cluster inside Arabic-script word ("شناسه‌ها") renders without tofu
        let zwnj = Painter::state(1, 12, |painter| {
            painter.text(0, 0, "شناس");
            painter.cluster(0, 4, "ه\u{200c}", 1);
            painter.text(0, 5, "ها");
        });
        let zwnj_scene = build(&zwnj, &mut cache);
        assert_eq!(
            zwnj_scene.rects.len(),
            0,
            "ZWNJ word should not emit tofu rects"
        );
        assert_eq!(zwnj_scene.glyphs.len(), 7);
    }

    #[test]
    fn tall_arabic_fallback_keeps_both_fatha_marks_inside_the_row() {
        use crate::render::atlas::GlyphCache;
        use crate::render::scene::test_helpers::build;
        use crate::testing::painter::Painter;
        use crate::text::font::{FontOptions, FontStack};

        let font = FontStack::with_test_fallback(
            &FontOptions::default(),
            include_bytes!("../../../fixtures/fonts/NotoNastaliqUrdu-Test.ttf"),
            "Noto Nastaliq Urdu test subset",
        )
        .unwrap();
        let mut cache = GlyphCache::new(font);
        let height = cache.metrics().height as i32;
        let state = Painter::state(1, 4, |painter| {
            painter.cluster(0, 0, "مَ", 1);
            painter.cluster(0, 1, "مَ", 1);
        });
        let scene = build(&state, &mut cache);

        assert_eq!(scene.glyphs.len(), 4, "two base glyphs and two fatha marks");
        assert!(scene
            .glyphs
            .iter()
            .all(|glyph| glyph.y >= 0 && glyph.y + glyph.entry.height as i32 <= height));
    }

    #[test]
    fn proportional_arabic_overflow_shrinks_word_instead_of_clipping_letters() {
        use crate::render::atlas::{GlyphCache, Lookup};
        use crate::render::scene::test_helpers::build;
        use crate::testing::painter::Painter;
        use crate::text::font::{FaceStyle, FontOptions, FontStack};

        let font = FontStack::with_test_fallback(
            &FontOptions::default(),
            include_bytes!("../../../fixtures/fonts/DejaVuSans-ArabicTest.ttf"),
            "DejaVu Sans proportional Arabic test subset",
        )
        .unwrap();
        let mut cache = GlyphCache::new(font);
        let metrics = cache.metrics();
        let cell_w = metrics.width as i32;
        let cell_h = metrics.height as i32;
        let face = cache.face_of(FaceStyle::Regular, 'س').unwrap();
        let (base_scale, _) = cache.rtl_fit(face);

        // Overflowing words ("سمش" and "شمس") shrink to fit all 3 letters unclipped inside their cells.
        for word in ["سمش", "شمس"] {
            let word_text = word
                .chars()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join("\u{1e}");
            let word_shaped = cache.shape_rtl(face, &word_text);
            let word_base_advance = word_shaped
                .iter()
                .map(|g| g.dx + g.advance)
                .max()
                .unwrap_or(0);
            assert!(
                word_base_advance > 3 * cell_w,
                "expected '{word}' ({word_base_advance}px) to overflow 3 cells ({}px) at base scale {base_scale}",
                3 * cell_w
            );

            let state = Painter::state(1, 6, |painter| painter.text(0, 0, word));
            let scene = build(&state, &mut cache);
            assert!(scene.rects.is_empty(), "must not emit tofu for {word}");
            assert_eq!(
                scene.glyphs.len(),
                3,
                "all 3 letters of '{word}' must be drawn without dropping any"
            );
            for quad in &scene.glyphs {
                assert!(
                    quad.x >= 0 && quad.x + quad.entry.width as i32 <= 3 * cell_w,
                    "glyph {:?} of '{word}' escaped 3-cell run bounds [0, {}]",
                    quad,
                    3 * cell_w
                );
                assert!(
                    quad.y >= 0 && quad.y + quad.entry.height as i32 <= cell_h,
                    "glyph {:?} of '{word}' escaped row height [0, {cell_h}]",
                    quad
                );
                assert!(
                    quad.entry.width >= 4,
                    "letter of '{word}' was severely clipped: {:?}",
                    quad
                );
            }
            // The leftmost glyph (final letter) must not be clipped on its left edge.
            let leftmost = scene.glyphs.iter().min_by_key(|q| q.x).unwrap();
            let final_glyph_id = word_shaped.first().unwrap().glyph;
            let expected_scale =
                (((base_scale as f32 * (3 * cell_w) as f32 / word_base_advance as f32) / 25.0)
                    .floor() as u32
                    * 25)
                    .clamp(base_scale.min(100), base_scale);
            let Lookup::Rendered(expected_final) =
                cache.raw_glyph_scaled(face, final_glyph_id, expected_scale)
            else {
                panic!("expected final glyph of '{word}' at shrunk scale {expected_scale}");
            };
            assert_eq!(
                leftmost.entry.width, expected_final.entry.width,
                "final letter of '{word}' was clipped (got {}px, full {}px)",
                leftmost.entry.width, expected_final.entry.width
            );
        }

        // Words that fit within their cells (including single-letter 'و') keep the per-font scale.
        // Two spaces break the RTL runs while UAX #9 places 'و' at visual col 0 and "مرحبا" at 3..8.
        let fitting = Painter::state(1, 10, |painter| painter.text(0, 0, "مرحبا  و"));
        let scene = build(&fitting, &mut cache);
        let waw_id = cache.shape_rtl(face, "و")[0].glyph;
        let Lookup::Rendered(base_waw) = cache.raw_glyph_scaled(face, waw_id, base_scale) else {
            panic!("expected isolated waw at base scale {base_scale}");
        };
        let rendered_waw = scene
            .glyphs
            .iter()
            .find(|q| q.x < cell_w)
            .expect("expected single-letter 'و' at visual col 0");
        assert_eq!(
            (rendered_waw.entry.y, rendered_waw.entry.height),
            (base_waw.entry.y, base_waw.entry.height),
            "single-letter word 'و' must use the unshrunk per-font rtl_fit atlas glyph"
        );
        assert!(
            rendered_waw.entry.x >= base_waw.entry.x
                && rendered_waw.entry.x + rendered_waw.entry.width
                    <= base_waw.entry.x + base_waw.entry.width,
            "single-letter word 'و' came from a different atlas entry than base scale {base_scale}"
        );
        let marhaba_shaped = cache.shape_rtl(face, "م\u{1e}ر\u{1e}ح\u{1e}ب\u{1e}ا");
        let marhaba_quads: Vec<_> = scene.glyphs.iter().filter(|q| q.x >= 3 * cell_w).collect();
        assert_eq!(marhaba_quads.len(), marhaba_shaped.len());
        for (quad, shaped_glyph) in marhaba_quads.iter().zip(marhaba_shaped.iter()) {
            let Lookup::Rendered(expected) =
                cache.raw_glyph_scaled(face, shaped_glyph.glyph, base_scale)
            else {
                panic!("expected glyph of 'مرحبا' at base scale {base_scale}");
            };
            assert_eq!(
                quad.entry, expected.entry,
                "fitting word 'مرحبا' must keep the per-font rtl_fit scale without clipping"
            );
        }
    }

    #[test]
    fn calt_spacer_font_renders_arabic_at_base_scale_without_shrinking() {
        use crate::render::atlas::{GlyphCache, Lookup};
        use crate::render::scene::test_helpers::build;
        use crate::testing::painter::Painter;
        use crate::text::font::{FaceStyle, FontOptions, FontStack};

        let font = FontStack::with_test_fallback(
            &FontOptions::default(),
            include_bytes!("../../../fixtures/fonts/ArabicCaltTest.ttf"),
            "Arabic calt spacer test subset",
        )
        .unwrap();
        let mut cache = GlyphCache::new(font);
        let metrics = cache.metrics();
        let cell_w = metrics.width as i32;
        let face = cache.face_of(FaceStyle::Regular, 'ب').unwrap();
        let (base_scale, _) = cache.rtl_fit(face);

        for word in ["ب", "صق", "ابحرم", "مرحبا"] {
            let letter_count = word.chars().count();
            let word_text = word
                .chars()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join("\u{1e}");
            let shaped = cache.shape_rtl(face, &word_text);
            assert_eq!(
                shaped.len(),
                letter_count,
                "calt must not insert spacer glyphs for '{word}': {:?}",
                shaped
            );
            let base_advance = shaped.iter().map(|g| g.dx + g.advance).max().unwrap_or(0);
            assert!(
                base_advance <= letter_count as i32 * cell_w,
                "'{word}' ({base_advance}px) must fit its {letter_count} cells ({}px) at base scale {base_scale}",
                letter_count as i32 * cell_w
            );

            let state = Painter::state(1, 8, |painter| painter.text(0, 0, word));
            let scene = build(&state, &mut cache);
            assert!(scene.rects.is_empty(), "must not emit tofu for '{word}'");
            assert_eq!(
                scene.glyphs.len(),
                letter_count,
                "all {letter_count} letters of '{word}' must render without spacer quads"
            );
            for (quad, shaped_glyph) in scene.glyphs.iter().zip(shaped.iter()) {
                let Lookup::Rendered(expected) =
                    cache.raw_glyph_scaled(face, shaped_glyph.glyph, base_scale)
                else {
                    panic!("expected glyph of '{word}' at base scale {base_scale}");
                };
                assert_eq!(
                    (quad.entry.y, quad.entry.height),
                    (expected.entry.y, expected.entry.height),
                    "'{word}' must render at normal base scale {base_scale}, not shrunk"
                );
                assert!(
                    quad.entry.x >= expected.entry.x
                        && quad.entry.x + quad.entry.width
                            <= expected.entry.x + expected.entry.width,
                    "'{word}' quad came from a different scale than base scale {base_scale}"
                );
            }
        }
    }

    #[test]
    fn headless_draws_ink_for_the_arabic_ligature() {
        use crate::render::atlas::GlyphCache;
        use crate::render::scene::test_helpers::build;
        use crate::testing::headless::Headless;
        use crate::testing::painter::Painter;
        use crate::text::font::{FontOptions, FontStack};

        let Some(mut gpu) = Headless::exclusive() else {
            return;
        };
        let stack = FontStack::with_arabic_test_face(&FontOptions::default()).unwrap();
        let mut cache = GlyphCache::new(stack);
        let state = Painter::state(1, 4, |painter| painter.text(0, 0, "لا"));
        let scene = build(&state, &mut cache);
        let [ligature] = scene.glyphs.as_slice() else {
            panic!("expected one lam-alef glyph, found {}", scene.glyphs.len());
        };
        assert!(scene.rects.is_empty(), "Arabic must render without tofu");

        let rendered = gpu.get().render(&scene, cache.atlases()).unwrap();
        let width = rendered.width as usize;
        let left = ligature.x as usize;
        let top = ligature.y as usize;
        let has_ligature_ink = (top..top + ligature.entry.height as usize).any(|y| {
            (left..left + ligature.entry.width as usize)
                .any(|x| rendered.pixels[(y * width + x) * 4] > 100)
        });
        assert!(has_ligature_ink, "expected ink in the Arabic glyph bounds");
    }
}
