use crate::emulation::screen_buffer::Occupancy;
use crate::render::atlas::{AtlasEntry, GlyphCache, Lookup};
use crate::render::scene::bidi::{bidi_region_at, BidiRegion, RowBidi};
use crate::render::scene::CellPaint;
use crate::render::scene::GlyphQuad;
use crate::render::scene::RowCell;
use crate::render::scene::RowContext;
use crate::render::scene::RowScene;
use crate::render::scene::Run;
use crate::render::scene::RunKey;
use crate::render::scene::WHOLE_GRID;
use crate::text::font::{CellMetrics, FaceStyle, FontId, GlyphContent, ShapedGlyph};
use swash::text::{Codepoint, Script};
use zellij_utils::structured_render::GeometryRecord;

pub(super) fn run_key(
    cache: &mut GlyphCache,
    entry: &RowCell,
    geometry: &GeometryRecord,
    row: usize,
    col: usize,
    cursor: Option<(usize, usize)>,
) -> Option<RunKey> {
    if entry.occupancy != Occupancy::Single
        || !entry.paint.draw_glyph
        || entry.composing
        || entry.held
        || entry.complex
    {
        return None;
    }
    let character = entry.cell.character();
    if !is_shapeable(character) {
        return None;
    }
    if cursor == Some((row, col)) {
        return None;
    }
    let region = region_of(geometry, row, col)?;
    let font = cache.face_of(entry.paint.style, character)?;
    if font != cache.primary_of(entry.paint.style) {
        return None;
    }
    Some(RunKey {
        style: entry.paint.style,
        region,
        font,
    })
}

pub(super) fn is_shapeable(character: char) -> bool {
    character.is_ascii_graphic()
}

pub(super) fn region_of(geometry: &GeometryRecord, row: usize, col: usize) -> Option<usize> {
    if geometry.panes.is_empty() {
        return Some(WHOLE_GRID);
    }
    let x = u16::try_from(col).ok()?;
    let y = u16::try_from(row).ok()?;
    geometry
        .panes
        .iter()
        .rposition(|pane| pane.content_contains(x, y))
}

pub(super) fn next_run(keys: &[Option<RunKey>], from: usize) -> Option<(usize, usize, RunKey)> {
    let mut start = from;
    while start < keys.len() {
        let Some(key) = keys[start] else {
            start += 1;
            continue;
        };
        let mut end = start;
        while end + 1 < keys.len() && keys[end + 1] == Some(key) {
            end += 1;
        }
        if end > start {
            return Some((start, end, key));
        }
        start = end + 1;
    }
    None
}

#[derive(Clone, Copy)]
pub(super) struct ShapedRun<'a> {
    pub(super) run: &'a Run,
    pub(super) glyphs: &'a [ShapedGlyph],
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_run_mapped(
    out: &mut RowScene,
    cache: &mut GlyphCache,
    ShapedRun { run, glyphs }: ShapedRun<'_>,
    cells: &[RowCell],
    bidi: &RowBidi,
    origin_y: i32,
    metrics: CellMetrics,
    shaped: &mut [bool],
) {
    let width = run.end - run.start + 1;
    if !tiles_the_run(glyphs, width) {
        return;
    }

    let left = (run.start as u32 * metrics.width) as i32;
    let right = ((run.end + 1) as u32 * metrics.width) as i32;
    let baseline = origin_y + metrics.baseline as i32;
    let first_paint = cells[bidi.logical_col(run.start)].paint;
    let one_paint = (run.start..=run.end)
        .all(|visual| cells[bidi.logical_col(visual)].paint == first_paint)
        .then_some(first_paint);

    for glyph in glyphs.iter() {
        let Lookup::Rendered(rendered) = cache.shaped_glyph(run.font, glyph.glyph, 1) else {
            continue;
        };
        let pen = left + (glyph.cell as u32 * metrics.width) as i32 + glyph.dx;
        let y = baseline - glyph.dy - rendered.entry.top;
        let x = pen + rendered.entry.left;

        match one_paint {
            Some(paint) => {
                if let Some((x, entry)) = clipped(rendered.entry, x, left, right) {
                    push_run_glyph(out, x, y, entry, rendered.content, &paint);
                }
            },
            None => {
                let touched =
                    touched_cells(x, rendered.entry.width, metrics.width, run.start, run.end);
                for visual in touched {
                    let cell_left = (visual as u32 * metrics.width) as i32;
                    let cell_right = cell_left + metrics.width as i32;
                    if let Some((x, entry)) = clipped(rendered.entry, x, cell_left, cell_right) {
                        let paint = &cells[bidi.logical_col(visual)].paint;
                        push_run_glyph(out, x, y, entry, rendered.content, paint);
                    }
                }
            },
        }
    }

    for handled in shaped[run.start..=run.end].iter_mut() {
        *handled = true;
    }
}

pub(super) fn touched_cells(
    x: i32,
    width: u32,
    cell_width: u32,
    start: usize,
    end: usize,
) -> std::ops::RangeInclusive<usize> {
    let first = (x.max(0) as u32 / cell_width) as usize;
    let last = ((x + width as i32 - 1).max(0) as u32 / cell_width) as usize;
    first.max(start)..=last.min(end)
}

pub(super) fn push_run_glyph(
    out: &mut RowScene,
    x: i32,
    y: i32,
    entry: AtlasEntry,
    content: GlyphContent,
    paint: &CellPaint,
) {
    let quad = GlyphQuad {
        x,
        y,
        entry,
        color: match content {
            GlyphContent::Mask => paint.foreground,
            GlyphContent::Color => paint.tint,
        },
    };
    match content {
        GlyphContent::Mask => out.glyphs.push(quad),
        GlyphContent::Color if !paint.hidden => out.color_glyphs.push(quad),
        GlyphContent::Color => {},
    }
}

pub(super) fn tiles_the_run(glyphs: &[ShapedGlyph], cells: usize) -> bool {
    let mut next = 0;
    let mut cluster: Option<usize> = None;
    for glyph in glyphs {
        if cluster == Some(glyph.cell) {
            continue;
        }
        if glyph.cell != next {
            return false;
        }
        next = glyph.cell + glyph.span;
        cluster = Some(glyph.cell);
    }
    next == cells
}

pub(super) fn clipped(
    entry: AtlasEntry,
    x: i32,
    left: i32,
    right: i32,
) -> Option<(i32, AtlasEntry)> {
    let mut entry = entry;
    let mut x = x;
    if x < left {
        let trim = u32::try_from(left - x).ok()?;
        if trim >= entry.width {
            return None;
        }
        entry.x += trim;
        entry.width -= trim;
        x = left;
    }
    let overflow = (x + entry.width as i32) - right;
    if overflow > 0 {
        let trim = u32::try_from(overflow).ok()?;
        if trim >= entry.width {
            return None;
        }
        entry.width -= trim;
    }
    Some((x, entry))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RtlRunKey {
    pub(super) style: FaceStyle,
    pub(super) region: BidiRegion,
    pub(super) font: FontId,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RtlSlot {
    Letter(RtlRunKey),
    Space {
        style: FaceStyle,
        region: BidiRegion,
    },
    Punct {
        ch: char,
        style: FaceStyle,
        region: BidiRegion,
    },
}

fn is_arabic_letter(character: char) -> bool {
    character.script() == Script::Arabic || character == '\u{0640}'
}

pub(super) fn rtl_slot(
    cache: &mut GlyphCache,
    cells: &[RowCell],
    bidi: &RowBidi,
    geometry: &GeometryRecord,
    row: usize,
    visual: usize,
) -> Option<RtlSlot> {
    if !bidi.is_rtl(visual) {
        return None;
    }
    let logical = bidi.logical_col(visual);
    let entry = &cells[logical];
    if entry.occupancy != Occupancy::Single
        || !entry.paint.draw_glyph
        || entry.composing
        || entry.held
        || entry.continuation
        || entry.paint.hidden
    {
        return None;
    }
    if entry.complex && entry.unit_end > logical + 1 {
        return None;
    }
    let character = entry.cell.character();
    let region = bidi_region_at(geometry, row, visual, entry.held, character)?;
    if character == ' ' && !entry.cluster {
        return Some(RtlSlot::Space {
            style: entry.paint.style,
            region,
        });
    }
    if matches!(character, '\u{060c}' | '\u{061b}' | '\u{061f}') && !entry.cluster {
        return Some(RtlSlot::Punct {
            ch: character,
            style: entry.paint.style,
            region,
        });
    }
    if !is_arabic_letter(character) {
        return None;
    }
    let font = cache.face_of(entry.paint.style, character)?;
    Some(RtlSlot::Letter(RtlRunKey {
        style: entry.paint.style,
        region,
        font,
    }))
}

pub(super) fn next_rtl_run(
    cache: &GlyphCache,
    slots: &[Option<RtlSlot>],
    from: usize,
) -> Option<(usize, usize, RtlRunKey)> {
    let mut start = from;
    while start < slots.len() {
        let Some(RtlSlot::Letter(key)) = slots[start] else {
            start += 1;
            continue;
        };
        let can_bridge_space = cache.covers_char(key.font, ' ');
        let mut end = start;
        let mut probe = start + 1;
        let mut pending_spaces = 0usize;
        while probe < slots.len() {
            match slots[probe] {
                Some(RtlSlot::Letter(next_key)) if next_key == key => {
                    end = probe;
                    probe += 1;
                    pending_spaces = 0;
                },
                Some(RtlSlot::Space { style, region })
                    if can_bridge_space
                        && pending_spaces == 0
                        && style == key.style
                        && region == key.region =>
                {
                    pending_spaces = 1;
                    probe += 1;
                },
                Some(RtlSlot::Punct { ch, style, region })
                    if style == key.style
                        && region == key.region
                        && cache.covers_char(key.font, ch) =>
                {
                    pending_spaces = 0;
                    probe += 1;
                },
                _ => break,
            }
        }
        return Some((start, end, key));
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_rtl_run(
    out: &mut RowScene,
    context: &RowContext<'_>,
    cache: &mut GlyphCache,
    cells: &[RowCell],
    bidi: &RowBidi,
    rtl_text: &mut String,
    row: usize,
    start: usize,
    end: usize,
    key: RtlRunKey,
    origin_y: i32,
    shaped: &mut [bool],
) {
    rtl_text.clear();
    for (index, visual) in (start..=end).rev().enumerate() {
        if index > 0 {
            rtl_text.push('\u{1e}');
        }
        let logical = bidi.logical_col(visual);
        context.push_text_to(row, logical, rtl_text);
    }
    let glyphs = cache.shape_rtl(key.font, rtl_text);
    if glyphs.is_empty() || glyphs.iter().any(|glyph| glyph.glyph == 0) {
        return;
    }

    let metrics = context.metrics;
    let left = (start as u32 * metrics.width) as i32;
    let right = ((end + 1) as u32 * metrics.width) as i32;
    let top = origin_y;
    let bottom = origin_y + metrics.height as i32;
    let run_width = (right - left).max(1);
    let (base_scale_milli, fitted_baseline) = cache.rtl_fit(key.font);
    let base_advance = glyphs
        .iter()
        .map(|glyph| glyph.dx + glyph.advance)
        .max()
        .unwrap_or(0);
    let (scale_milli, shrink) = if base_advance > run_width {
        let ratio = run_width as f32 / base_advance as f32;
        let shrunk = ((base_scale_milli as f32 * ratio) / 25.0).floor() as u32 * 25;
        let clamped = shrunk.clamp(base_scale_milli.min(100), base_scale_milli);
        (clamped, clamped as f32 / base_scale_milli as f32)
    } else {
        (base_scale_milli, 1.0)
    };
    let scaled_advance = if scale_milli == base_scale_milli {
        base_advance
    } else {
        (base_advance as f32 * shrink).round() as i32
    };
    let is_space = |cell_index: usize| {
        end.checked_sub(cell_index)
            .filter(|&visual| visual >= start)
            .is_some_and(|visual| {
                let entry = &cells[bidi.logical_col(visual)];
                entry.cell.character() == ' ' && !entry.cluster
            })
    };
    let slack = (run_width - scaled_advance).max(0);
    let space_count = glyphs.iter().filter(|glyph| is_space(glyph.cell)).count();
    let extra_per_space = if space_count > 0 && slack > 0 {
        (slack as f32 / space_count as f32).min(metrics.width as f32)
    } else {
        0.0
    };
    let used_slack = (extra_per_space * space_count as f32).round() as i32;
    let x_offset = if scaled_advance <= run_width {
        (slack - used_slack).max(0) / 2
    } else {
        run_width - scaled_advance
    };

    let baseline = origin_y + fitted_baseline as i32;
    let first_paint = cells[bidi.logical_col(start)].paint;
    let one_paint = (start..=end)
        .all(|visual| cells[bidi.logical_col(visual)].paint == first_paint)
        .then_some(first_paint);
    let same_background = one_paint.is_some()
        || (start..=end).all(|visual| {
            cells[bidi.logical_col(visual)].paint.background == first_paint.background
        });

    let mut extra_dx = 0.0f32;
    for glyph in glyphs.iter() {
        if is_space(glyph.cell) {
            extra_dx += extra_per_space;
            continue;
        }
        let Lookup::Rendered(rendered) = cache.raw_glyph_scaled(key.font, glyph.glyph, scale_milli)
        else {
            continue;
        };
        let dx = if scale_milli == base_scale_milli {
            glyph.dx
        } else {
            (glyph.dx as f32 * shrink).round() as i32
        };
        let dy = if scale_milli == base_scale_milli {
            glyph.dy
        } else {
            (glyph.dy as f32 * shrink).round() as i32
        };
        let x = left + x_offset + dx + extra_dx.round() as i32 + rendered.entry.left;
        let y = baseline - dy - rendered.entry.top;

        if let Some(paint) = one_paint {
            if let Some((cx, cy, entry)) =
                clipped_box(rendered.entry, x, y, left, right, top, bottom)
            {
                push_run_glyph(out, cx, cy, entry, rendered.content, &paint);
            }
        } else if same_background {
            let src_visual = end.saturating_sub(glyph.cell).max(start);
            let paint = &cells[bidi.logical_col(src_visual)].paint;
            if let Some((cx, cy, entry)) =
                clipped_box(rendered.entry, x, y, left, right, top, bottom)
            {
                push_run_glyph(out, cx, cy, entry, rendered.content, paint);
            }
        } else {
            let touched = touched_cells(x, rendered.entry.width, metrics.width, start, end);
            for visual in touched {
                let cell_left = (visual as u32 * metrics.width) as i32;
                let cell_right = cell_left + metrics.width as i32;
                if let Some((cx, cy, entry)) =
                    clipped_box(rendered.entry, x, y, cell_left, cell_right, top, bottom)
                {
                    let paint = &cells[bidi.logical_col(visual)].paint;
                    push_run_glyph(out, cx, cy, entry, rendered.content, paint);
                }
            }
        }
    }

    for handled in shaped[start..=end].iter_mut() {
        *handled = true;
    }
}

fn clipped_box(
    entry: AtlasEntry,
    x: i32,
    y: i32,
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
) -> Option<(i32, i32, AtlasEntry)> {
    let (x, mut entry) = clipped(entry, x, left, right)?;
    let mut y = y;
    if y < top {
        let trim = u32::try_from(top - y).ok()?;
        if trim >= entry.height {
            return None;
        }
        entry.y += trim;
        entry.height -= trim;
        y = top;
    }
    let overflow = (y + entry.height as i32) - bottom;
    if overflow > 0 {
        let trim = u32::try_from(overflow).ok()?;
        if trim >= entry.height {
            return None;
        }
        entry.height -= trim;
    }
    Some((x, y, entry))
}
