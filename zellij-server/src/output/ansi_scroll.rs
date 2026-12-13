//! ANSI SU moves physical rows, including the margins of a framed pane. Start
//! from what this particular client received, after clipping and highlighting.
use super::{CharacterChunk, RowShift};
use std::fmt::Write;
use zellij_utils::pane_size::Size;

#[derive(Debug, Default)]
pub(crate) struct AnsiScrollState {
    size: Size,
    rows: Vec<CachedRow>,
    link_open: bool,
}

impl AnsiScrollState {
    pub fn resize(&mut self, size: Size) {
        if self.size != size {
            self.size = size;
            self.invalidate();
        }
    }

    // OSC 8 is independent of SGR. A cursor move and SGR reset do not close a
    // hyperlink, so a row that inherits or leaves an open link must be painted.
    pub(super) fn track_links(&mut self, ansi: &str) {
        if let Some((_, link)) = ansi.rsplit_once("\x1b]8;") {
            self.link_open = !(link.starts_with(";\x1b\\") || link.starts_with(";\x07"));
        }
    }

    pub(super) fn observe_sideband(&mut self, instructions: &[String]) {
        for instruction in instructions {
            if !super::preserves_ansi_rows(instruction) {
                self.invalidate();
                self.track_links(instruction);
            }
        }
    }

    pub fn invalidate(&mut self) {
        self.rows.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Span {
    Full,
    Interior,
    Left,
    Right,
    Partial,
}

// Text and attributes following the initial cursor-position and SGR reset.
#[derive(Default, Debug)]
struct CachedRow {
    body: Option<(Span, String)>,
    left: Option<String>,
    right: Option<String>,
}

impl CachedRow {
    fn text(&self, span: Span) -> Option<&str> {
        match span {
            Span::Full | Span::Interior => self
                .body
                .as_ref()
                .filter(|(s, _)| *s == span)
                .map(|(_, s)| s.as_str()),
            Span::Left => self.left.as_deref(),
            Span::Right => self.right.as_deref(),
            Span::Partial => None,
        }
    }

    fn record(&mut self, span: Span, text: &str) {
        match span {
            Span::Full | Span::Interior => {
                if span == Span::Full {
                    self.left = None;
                    self.right = None;
                }
                let (previous, buf) = self.body.get_or_insert_with(|| (span, String::new()));
                *previous = span;
                text.clone_into(buf);
            },
            Span::Left | Span::Right => {
                if matches!(self.body, Some((Span::Full, _))) {
                    self.body = None;
                }
                let edge = if span == Span::Left {
                    &mut self.left
                } else {
                    &mut self.right
                };
                text.clone_into(edge.get_or_insert_with(String::new));
            },
            // A clipped chunk or overlay can invalidate the body and either edge.
            Span::Partial => *self = Self::default(),
        }
    }
}

struct RowWrite {
    y: usize,
    start: usize,
    text: usize,
    span: Span,
    shift: Option<RowShift>,
}

pub(super) struct AnsiScrollFrame<'a> {
    state: &'a mut AnsiScrollState,
    writes: Vec<RowWrite>,
}

impl<'a> AnsiScrollFrame<'a> {
    pub fn new(state: &'a mut AnsiScrollState) -> Self {
        Self {
            state,
            writes: Vec::new(),
        }
    }

    pub fn record(&mut self, chunk: &CharacterChunk, start: usize, text: usize) {
        let cols = self.state.size.cols;
        let span = if chunk.erase_first {
            Span::Partial
        } else {
            match (chunk.x, chunk.width()) {
                (0, w) if w == cols => Span::Full,
                (1, w) if w + 2 == cols => Span::Interior,
                (0, 1) => Span::Left,
                (x, 1) if x + 1 == cols => Span::Right,
                _ => Span::Partial,
            }
        };
        self.writes.push(RowWrite {
            y: chunk.y,
            start,
            text,
            span,
            shift: chunk.row_shift,
        });
    }

    fn scroll_region(&self) -> Option<RowShift> {
        let size = self.state.size;
        let shift = self.writes.iter().find_map(|w| {
            w.shift.filter(|s| {
                s.moved
                    && s.lines > 0
                    && s.lines < s.height
                    && s.top + s.height <= size.rows
                    && match w.span {
                        Span::Full => s.x == 0 && s.width == size.cols,
                        Span::Interior => s.x == 1 && s.width + 2 == size.cols,
                        _ => false,
                    }
            })
        })?;
        let framed = shift.x == 1;
        let body = if framed { Span::Interior } else { Span::Full };
        // For framed panes require both edges to be explicitly painted on every
        // row. In particular this restores the borders on newly exposed rows.
        let mut coverage = vec![0u8; shift.height];
        for w in &self.writes {
            if !(shift.top..shift.top + shift.height).contains(&w.y) {
                continue;
            }
            let bit = match w.span {
                Span::Left if framed => 2,
                Span::Right if framed => 4,
                span if span == body && w.shift.is_some_and(|s| s.entry() == shift.entry()) => 1,
                _ => return None,
            };
            let row = &mut coverage[w.y - shift.top];
            if *row & bit != 0 {
                return None;
            }
            *row |= bit;
        }
        let complete = if framed { 7 } else { 1 };
        coverage.iter().all(|&row| row == complete).then_some(shift)
    }

    pub fn finish(self, ansi: &mut String) {
        let end = |index: usize| {
            self.writes
                .get(index + 1)
                .map_or(ansi.len(), |next| next.start)
        };
        let shift = self.scroll_region().filter(|shift| {
            self.writes.iter().enumerate().any(|(i, w)| {
                w.shift
                    .is_some_and(|s| s.moved && s.entry() == shift.entry())
                    && w.y + shift.lines < shift.top + shift.height
                    && self
                        .state
                        .rows
                        .get(w.y + shift.lines)
                        .and_then(|r| r.text(w.span))
                        == Some(&ansi[w.text..end(i)])
            })
        });
        self.state
            .rows
            .resize_with(self.state.size.rows, CachedRow::default);
        if let Some(shift) = shift {
            let region = &mut self.state.rows[shift.top..shift.top + shift.height];
            region.rotate_left(shift.lines);
            region[shift.height - shift.lines..].fill_with(CachedRow::default);
        }
        let mut omit = Vec::new();
        for (i, w) in self.writes.iter().enumerate() {
            let text = &ansi[w.text..end(i)];
            let inherited_link = self.state.link_open;
            self.state.track_links(text);
            if let Some(row) = self.state.rows.get_mut(w.y) {
                if inherited_link || self.state.link_open {
                    *row = CachedRow::default();
                    continue;
                }
                // Keep the last write so sideband instructions inherit the same
                // terminal cursor, rendition and hyperlink state as a repaint.
                if shift.is_some() && i + 1 < self.writes.len() && row.text(w.span) == Some(text) {
                    omit.push(w.start..end(i));
                } else {
                    row.record(w.span, text);
                }
            }
        }
        if let Some(shift) = shift {
            let mut result = String::new();
            write!(
                result,
                "\x1b[{};{}r\x1b[{}S\x1b[r",
                shift.top + 1,
                shift.top + shift.height,
                shift.lines
            )
            .unwrap();
            let mut copied = 0;
            for range in omit {
                result.push_str(&ansi[copied..range.start]);
                copied = range.end;
            }
            result.push_str(&ansi[copied..]);
            *ansi = result;
        }
    }
}
