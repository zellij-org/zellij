//! Tables with a cursor. The cursor stays on its row as rows come and go,
//! scrolling uses zellij-tile's `ScrollView`, and the selected row's details
//! can show under the table.

use zellij_tile::prelude::*;

/// How a whole table cell is styled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Dim,
    Error,
    Success,
    /// One of the theme's emphasis colors.
    Emphasis(usize),
}

/// A table cell: its text, and how to style all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub tone: Tone,
}

impl Cell {
    pub fn plain(text: impl Into<String>) -> Self {
        Cell {
            text: text.into(),
            tone: Tone::Plain,
        }
    }

    pub fn dim(text: impl Into<String>) -> Self {
        Cell {
            tone: Tone::Dim,
            ..Cell::plain(text)
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Cell {
            tone: Tone::Error,
            ..Cell::plain(text)
        }
    }

    pub fn success(text: impl Into<String>) -> Self {
        Cell {
            tone: Tone::Success,
            ..Cell::plain(text)
        }
    }

    pub fn emphasis(text: impl Into<String>, index: usize) -> Self {
        Cell {
            tone: Tone::Emphasis(index),
            ..Cell::plain(text)
        }
    }

    /// Error-colored when `alarm` holds, plain otherwise.
    pub fn alarm_if(text: impl Into<String>, alarm: bool) -> Self {
        if alarm {
            Cell::error(text)
        } else {
            Cell::plain(text)
        }
    }

    fn into_text(self, selected: bool) -> Text {
        let text = Text::from(self.text);
        let text = match self.tone {
            Tone::Plain => text,
            Tone::Dim => text.dim_all(),
            Tone::Error => text.error_color_all(),
            Tone::Success => text.success_color_all(),
            Tone::Emphasis(index) => text.color_all(index),
        };
        if selected {
            text.selected()
        } else {
            text
        }
    }
}

/// One table row: a key that names it across refreshes, and its cells.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub key: String,
    pub cells: Vec<Cell>,
    /// What each column sorts by; a table whose rows have none doesn't sort.
    pub sort: Vec<SortKey>,
}

impl Row {
    pub fn new(key: impl Into<String>, cells: Vec<Cell>) -> Self {
        Row {
            key: key.into(),
            cells,
            sort: vec![],
        }
    }

    /// One key per column.
    pub fn sorted_by(mut self, sort: Vec<SortKey>) -> Self {
        self.sort = sort;
        self
    }

    /// Some cell contains `query`, which is lowercase.
    fn matches(&self, query: &str) -> bool {
        self.cells
            .iter()
            .any(|cell| cell.text.to_lowercase().contains(query))
    }
}

/// What a column sorts by. Numbers sort largest first, text A to Z with its
/// numbers in order; reversing the sort flips either.
#[derive(Debug, Clone, PartialEq)]
pub enum SortKey {
    /// The column doesn't sort.
    None,
    Text(String),
    Number(f64),
}

impl SortKey {
    pub fn text(text: impl Into<String>) -> Self {
        SortKey::Text(text.into())
    }

    pub fn number(n: impl Into<f64>) -> Self {
        SortKey::Number(n.into())
    }

    /// The column's first order.
    fn order(&self, other: &SortKey) -> std::cmp::Ordering {
        match (self, other) {
            (SortKey::Number(a), SortKey::Number(b)) => b.total_cmp(a),
            (SortKey::Text(a), SortKey::Text(b)) => natural_order(a, b),
            _ => std::cmp::Ordering::Equal,
        }
    }
}

/// Text order that ignores case and puts numbers in their order:
/// `terminal_2` before `terminal_10`.
fn natural_order(a: &str, b: &str) -> std::cmp::Ordering {
    let mut a = a.chars().peekable();
    let mut b = b.chars().peekable();
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |chars: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                        digits.push(digit);
                    }
                    digits.trim_start_matches('0').to_string()
                };
                let (x, y) = (number(&mut a), number(&mut b));
                let order = x.len().cmp(&y.len()).then_with(|| x.cmp(&y));
                if order.is_ne() {
                    return order;
                }
            },
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order.is_ne() {
                    return order;
                }
                a.next();
                b.next();
            },
        }
    }
}

/// The column a table is sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sort {
    column: usize,
    reversed: bool,
}

/// A table's cursor, scroll position, sort and filter.
#[derive(Debug, Default)]
pub struct TableState {
    /// The selected row's key: the cursor follows it when rows move.
    selected: Option<String>,
    /// The selected row's place at the last render, and where the cursor
    /// goes if its row is gone.
    index: usize,
    /// Rows shown at the last render, after the filter.
    len: usize,
    /// Rows at the last render, before the filter.
    total: usize,
    /// Rows a page holds, from the last render.
    page: usize,
    scroll: ScrollView,
    /// `None`: the table's own order.
    sort: Option<Sort>,
    /// The columns that sort, from the last render with rows.
    sortable: Vec<usize>,
    /// Rows must contain this, ignoring case.
    filter: String,
}

impl TableState {
    pub fn index(&self) -> usize {
        self.index
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn total(&self) -> usize {
        self.total
    }

    pub fn selected_key(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    pub fn set_filter(&mut self, filter: &str) {
        self.filter = filter.to_string();
    }

    pub fn sorts(&self) -> bool {
        !self.sortable.is_empty()
    }

    pub fn is_sorted(&self) -> bool {
        self.sort.is_some()
    }

    /// Sorts by the next column that sorts, then back to the table's own
    /// order after the last one.
    pub fn cycle_sort(&mut self) -> bool {
        let next = match self.sort {
            None => self.sortable.first().copied(),
            Some(sort) => self
                .sortable
                .iter()
                .copied()
                .find(|column| *column > sort.column),
        };
        self.sort = next.map(|column| Sort {
            column,
            reversed: false,
        });
        self.sorts()
    }

    pub fn reverse_sort(&mut self) -> bool {
        match &mut self.sort {
            Some(sort) => {
                sort.reversed = !sort.reversed;
                true
            },
            None => false,
        }
    }

    /// The rows to show: those that match the filter, in sort order. Each
    /// comes with its index in `rows`.
    fn arrange(&mut self, rows: Vec<Row>) -> (Vec<usize>, Vec<Row>) {
        self.total = rows.len();
        if let Some(first) = rows.first() {
            self.sortable = (0..first.sort.len())
                .filter(|column| first.sort[*column] != SortKey::None)
                .collect();
        }
        if self
            .sort
            .is_some_and(|sort| !self.sortable.contains(&sort.column))
        {
            self.sort = None;
        }
        let query = self.filter.to_lowercase();
        let mut shown: Vec<(usize, Row)> = rows
            .into_iter()
            .enumerate()
            .filter(|(_, row)| query.is_empty() || row.matches(&query))
            .collect();
        if let Some(sort) = self.sort {
            // Stable: equal rows keep the table's own order.
            shown.sort_by(|(_, a), (_, b)| {
                let order = match (a.sort.get(sort.column), b.sort.get(sort.column)) {
                    (Some(a), Some(b)) => a.order(b),
                    _ => std::cmp::Ordering::Equal,
                };
                if sort.reversed {
                    order.reverse()
                } else {
                    order
                }
            });
        }
        shown.into_iter().unzip()
    }

    /// `header`, with an arrow on the column the table is sorted by: `▼`
    /// for largest or last first.
    fn marked_header(&self, header: &[&str], rows: &[Row]) -> Vec<String> {
        let mut header: Vec<String> = header.iter().map(|title| title.to_string()).collect();
        if let Some(sort) = self.sort {
            let numeric = rows
                .first()
                .and_then(|row| row.sort.get(sort.column))
                .is_some_and(|key| matches!(key, SortKey::Number(_)));
            if let Some(title) = header.get_mut(sort.column) {
                title.push_str(if numeric != sort.reversed {
                    " ▼"
                } else {
                    " ▲"
                });
            }
        }
        header
    }

    pub fn move_by(&mut self, delta: isize) {
        self.index = self.index.saturating_add_signed(delta);
        self.selected = None;
    }

    pub fn page_by(&mut self, pages: isize) {
        self.move_by(pages.saturating_mul(self.page.max(1) as isize));
    }

    pub fn home(&mut self) {
        self.index = 0;
        self.selected = None;
    }

    pub fn end(&mut self) {
        self.index = usize::MAX;
        self.selected = None;
    }

    /// Puts the cursor on its row among `rows`, or where it was if that row
    /// is gone. With `follow_first`, a cursor on the first row stays there,
    /// on the newest row of a table that grows at the top. Returns the
    /// selected row's index.
    pub fn select(&mut self, rows: &[Row], follow_first: bool) -> Option<usize> {
        self.len = rows.len();
        if rows.is_empty() {
            self.selected = None;
            return None;
        }
        if !(follow_first && self.index == 0) {
            if let Some(key) = &self.selected {
                if let Some(index) = rows.iter().position(|row| &row.key == key) {
                    self.index = index;
                }
            }
        }
        self.index = self.index.min(rows.len() - 1);
        self.selected = Some(rows[self.index].key.clone());
        Some(self.index)
    }

    /// Hands a mouse event to the table as last drawn: the scroll bar
    /// first, then its rows.
    pub fn handle_mouse(&mut self, mouse: Mouse) -> MouseResult {
        match self.scroll.handle_mouse(mouse) {
            UiResponse::Changed(_) => {
                self.cursor_into_view();
                return MouseResult::Handled;
            },
            UiResponse::NotHandled => {},
            _ => return MouseResult::Handled,
        }
        match mouse {
            Mouse::LeftClick(line, column) | Mouse::DoubleClick(line, column) => {
                match self.row_at(line, column) {
                    Some(row) => {
                        self.index = row;
                        self.selected = None;
                        MouseResult::Clicked
                    },
                    None => MouseResult::NotHandled,
                }
            },
            _ => MouseResult::NotHandled,
        }
    }

    /// The row drawn at `line`, left of the scroll bar.
    fn row_at(&self, line: isize, column: usize) -> Option<usize> {
        let area = self.scroll.last_area()?;
        if column < area.x || column >= area.x + self.scroll.content_width() {
            return None;
        }
        self.scroll.row_at(line)
    }

    /// The scroll bar moved the rows: the cursor goes along, keeping to the
    /// rows in view and clear of the margin the next draw keeps around it,
    /// or that draw would scroll back to it.
    fn cursor_into_view(&mut self) {
        let visible = self.scroll.visible_range();
        if visible.is_empty() {
            return;
        }
        let margin = SCROLL_MARGIN.min(self.scroll.viewport_height().saturating_sub(1) / 2);
        let low = if visible.start == 0 {
            0
        } else {
            visible.start + margin
        };
        let high = if visible.end == self.scroll.total_rows() {
            visible.end - 1
        } else {
            (visible.end - 1).saturating_sub(margin)
        };
        if low > high {
            return;
        }
        let index = self.index.clamp(low, high);
        if index != self.index {
            self.index = index;
            self.selected = None;
        }
    }
}

/// The margin `ScrollView::ensure_visible` keeps around the cursor.
const SCROLL_MARGIN: usize = 2;

/// What a mouse event did to a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseResult {
    NotHandled,
    /// The table scrolled, or its scroll bar changed under the pointer.
    Handled,
    /// A row was clicked, and the cursor put on it.
    Clicked,
}

/// Draws `rows` under `header` at line `y` in at most `height` lines, the
/// `cursor` row highlighted, with a scroll bar when they don't fit. Returns
/// the lines used.
pub fn draw_rows(
    state: &mut TableState,
    header: &[&str],
    rows: Vec<Row>,
    cursor: Option<usize>,
    y: usize,
    height: usize,
    cols: usize,
) -> usize {
    if rows.is_empty() || height < 2 {
        // Not drawn: no clicks or scrolling where it was last time.
        state.scroll.clear_area();
        return 0;
    }
    let viewport = height - 1;
    state.page = viewport;
    state.scroll.set_total_rows(rows.len());
    state.scroll.layout(0, y + 1, cols, viewport);
    if let Some(cursor) = cursor {
        state.scroll.ensure_visible(cursor);
    }
    let visible = state.scroll.visible_range();
    let shown = visible.len();
    let cells = rows
        .into_iter()
        .enumerate()
        .skip(visible.start)
        .take(shown)
        .map(|(index, row)| {
            let selected = cursor == Some(index);
            row.cells.into_iter().map(|cell| (cell, selected)).collect()
        })
        .collect();
    print_table(header, cells, y, state.scroll.content_width());
    state.scroll.render_indicators();
    shown + 1
}

/// The selected row's details: a title and labelled values, shown whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    pub title: String,
    pub fields: Vec<(&'static str, String)>,
}

impl Details {
    pub fn new(title: impl Into<String>) -> Self {
        Details {
            title: title.into(),
            fields: vec![],
        }
    }

    /// Adds a field; empty values are left out.
    pub fn field(mut self, label: &'static str, value: impl Into<String>) -> Self {
        let value = value.into();
        if !value.is_empty() {
            self.fields.push((label, value));
        }
        self
    }

    /// A rule with the title, then a line per field, long values wrapped
    /// under themselves.
    pub fn lines(&self, cols: usize) -> Vec<Text> {
        let title = format!("── {} ", self.title);
        let rule = "─".repeat(cols.saturating_sub(title.chars().count()));
        let title_at: Vec<usize> = (3..3 + self.title.chars().count()).collect();
        let mut out = vec![Text::from(format!("{title}{rule}"))
            .dim_all()
            .color_indices(2, title_at)];
        let label_width = self
            .fields
            .iter()
            .map(|(label, _)| label.chars().count())
            .max()
            .unwrap_or(0)
            + 2;
        let value_width = cols.saturating_sub(label_width).max(16);
        for (label, value) in &self.fields {
            for (n, line) in wrap(value, value_width).into_iter().enumerate() {
                let prefix = if n == 0 {
                    format!("{label:<label_width$}")
                } else {
                    " ".repeat(label_width)
                };
                let label_at = (0..label.chars().count()).collect();
                out.push(Text::from(format!("{prefix}{line}")).dim_indices(label_at));
            }
        }
        out
    }
}

/// Prints the details panel at `y` in at most `height` lines. When it is cut
/// short, the last line says how much is left.
pub fn draw_details(lines: Vec<Text>, y: usize, height: usize, cols: usize) {
    if height == 0 {
        return;
    }
    let total = lines.len();
    let cut = total > height;
    let keep = if cut { height - 1 } else { total };
    for (i, line) in lines.into_iter().take(keep).enumerate() {
        print_text_with_coordinates(line, 0, y + i, Some(cols), None);
    }
    if cut {
        let more = Text::from(format!("… {} more lines", total - keep)).dim_all();
        print_text_with_coordinates(more, 0, y + keep, Some(cols), None);
    }
}

/// How `available` lines split between a table that needs `table` lines and
/// details that need `details`, with a blank line between. The table keeps
/// at least its header and a row; the details get the rest, or half if both
/// want more.
pub fn split(available: usize, table: usize, details: usize) -> (usize, usize) {
    const GAP: usize = 1;
    if table + GAP + details <= available {
        return (table, details);
    }
    let room = available.saturating_sub(GAP);
    let details = details
        .min((room / 2).max(room.saturating_sub(table)))
        .min(room.saturating_sub(2.min(table)));
    (room - details, details)
}

/// A table with its cursor, and the selected row's details under it when
/// `details` gives them. `follow_first` keeps a cursor on the first row
/// there, for tables that grow at the top, while they're in their own order.
pub struct Interactive<'a> {
    pub header: &'a [&'a str],
    pub rows: Vec<Row>,
    pub follow_first: bool,
}

/// Draws `table` at `y` in `height` lines, filtered and sorted as `state`
/// says. `details` turns a row's index in `table.rows` into its details,
/// when the panel is open.
pub fn draw(
    state: &mut TableState,
    table: Interactive,
    details: Option<&dyn Fn(usize) -> Details>,
    y: usize,
    height: usize,
    cols: usize,
) {
    let (origins, rows) = state.arrange(table.rows);
    let selected = state.select(&rows, table.follow_first && !state.is_sorted());
    let details = selected
        .zip(details)
        .map(|(index, details)| details(origins[index]).lines(cols));
    let needed = rows.len() + 1;
    let (table_height, details_height) = match &details {
        Some(lines) => split(height, needed, lines.len()),
        None => (height, 0),
    };
    let header = state.marked_header(table.header, &rows);
    let header: Vec<&str> = header.iter().map(String::as_str).collect();
    let used = draw_rows(state, &header, rows, selected, y, table_height, cols);
    if let Some(lines) = details {
        draw_details(lines, y + used + 1, details_height, cols);
    }
}

/// Tables one under another with one cursor across them, in table `focus`,
/// and the selected row's details under them all when `details` turns a
/// table and its row's index into them. Each table is filtered and sorted
/// as its state says. Returns the table the cursor is in (the first one with
/// rows, if `focus` has none) and the line the details start on, if they
/// were drawn with a field.
pub fn draw_group(
    tables: Vec<(&[&str], Vec<Row>)>,
    states: &mut [TableState],
    focus: usize,
    details: Option<&dyn Fn(usize, usize) -> Details>,
    y: usize,
    height: usize,
    cols: usize,
) -> (usize, Option<usize>) {
    struct Arranged {
        header: Vec<String>,
        origins: Vec<usize>,
        rows: Vec<Row>,
        selected: Option<usize>,
    }
    let arranged: Vec<Arranged> = tables
        .into_iter()
        .zip(states.iter_mut())
        .map(|((header, rows), state)| {
            let (origins, rows) = state.arrange(rows);
            let selected = state.select(&rows, false);
            Arranged {
                header: state.marked_header(header, &rows),
                origins,
                rows,
                selected,
            }
        })
        .collect();
    let has_cursor = |table: &Arranged| table.selected.is_some();
    let focus = if arranged.get(focus).is_some_and(has_cursor) {
        focus
    } else {
        arranged.iter().position(has_cursor).unwrap_or(focus)
    };
    let detail_lines = arranged
        .get(focus)
        .and_then(|table| table.selected.map(|index| table.origins[index]))
        .zip(details)
        .map(|(origin, details)| details(focus, origin).lines(cols));
    let needs: Vec<usize> = arranged
        .iter()
        .map(|table| {
            if table.rows.is_empty() {
                0
            } else {
                table.rows.len() + 1
            }
        })
        .collect();
    let gaps = needs
        .iter()
        .filter(|need| **need > 0)
        .count()
        .saturating_sub(1);
    let (tables_height, details_height) = match &detail_lines {
        Some(lines) => split(height, needs.iter().sum::<usize>() + gaps, lines.len()),
        None => (height, 0),
    };
    let heights = share(&needs, tables_height);
    let mut top = y;
    for (index, (table, state)) in arranged.into_iter().zip(states.iter_mut()).enumerate() {
        let cursor = if index == focus { table.selected } else { None };
        let header: Vec<&str> = table.header.iter().map(String::as_str).collect();
        let used = draw_rows(
            state,
            &header,
            table.rows,
            cursor,
            top,
            heights[index],
            cols,
        );
        if used > 0 {
            top += used + 1;
        }
    }
    let mut details_at = None;
    if let Some(lines) = detail_lines {
        draw_details(lines, top, details_height, cols);
        // The title, then at least one field.
        details_at = (details_height >= 2).then_some(top);
    }
    (focus, details_at)
}

/// Lines for `available`, shared between tables that need `needs` lines
/// each, with a blank line between tables. A table that needs less than an
/// equal share gets what it needs; the others split what's left.
pub fn share(needs: &[usize], available: usize) -> Vec<usize> {
    let gaps = needs
        .iter()
        .filter(|need| **need > 0)
        .count()
        .saturating_sub(1);
    let mut room = available.saturating_sub(gaps);
    let mut out = vec![0; needs.len()];
    let mut open: Vec<usize> = (0..needs.len()).filter(|i| needs[*i] > 0).collect();
    while !open.is_empty() {
        let fair = room / open.len();
        let (fits, rest): (Vec<usize>, Vec<usize>) = open.iter().partition(|i| needs[**i] <= fair);
        if fits.is_empty() {
            let mut extra = room - fair * open.len();
            for i in open {
                out[i] = fair + usize::from(extra > 0);
                extra = extra.saturating_sub(1);
            }
            break;
        }
        for i in fits {
            out[i] = needs[i];
            room -= needs[i];
        }
        open = rest;
    }
    out
}

/// The header and rows with the last column cut to the width the other
/// columns leave in `cols`. Zellij's table drops a column that doesn't fit
/// whole instead of cutting it, so a long last cell would hide its column.
fn fit_last_column(
    cols: usize,
    header: &[&str],
    mut rows: Vec<Vec<(Cell, bool)>>,
) -> (Vec<String>, Vec<Vec<(Cell, bool)>>) {
    let leading = header.len().saturating_sub(1);
    let mut widths: Vec<usize> = header[..leading]
        .iter()
        .map(|cell| cell.chars().count())
        .collect();
    for row in &rows {
        for (width, (cell, _)) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.text.chars().count());
        }
    }
    // Each column takes its width plus a space, the last one included.
    let used: usize = widths.iter().map(|width| width + 1).sum();
    let last_width = cols.saturating_sub(used + 1);
    let mut header: Vec<String> = header.iter().map(|cell| cell.to_string()).collect();
    if let Some(last) = header.last_mut() {
        *last = truncate(last, last_width);
    }
    for row in &mut rows {
        if let Some((last, _)) = row.get_mut(leading) {
            last.text = truncate(&last.text, last_width);
        }
    }
    (header, rows)
}

/// A table at line `y` whose last column is cut to fit `cols`. Each cell
/// comes with whether its row is selected.
fn print_table(header: &[&str], rows: Vec<Vec<(Cell, bool)>>, y: usize, cols: usize) {
    let height = rows.len() + 1;
    let (header, rows) = fit_last_column(cols, header, rows);
    let header = header
        .into_iter()
        .map(|cell| Text::from(cell).color_all(2))
        .collect();
    let mut table = Table::new().add_styled_row(header);
    for row in rows {
        table = table.add_styled_row(
            row.into_iter()
                .map(|(cell, selected)| cell.into_text(selected))
                .collect(),
        );
    }
    print_table_with_coordinates(table, 0, y, Some(cols), Some(height));
}

/// Cuts `s` to `max` characters, ending in `…` when it was longer.
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    if max > 0 {
        out.push('…');
    }
    out
}

/// `s` in lines of at most `width` characters, broken at spaces where it
/// can be and at its own line breaks.
pub fn wrap(s: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = vec![];
    for paragraph in s.lines() {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let mut word = word.to_string();
            loop {
                let line_len = line.chars().count();
                let word_len = word.chars().count();
                let needed = if line.is_empty() {
                    word_len
                } else {
                    line_len + 1 + word_len
                };
                if needed <= width {
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(&word);
                    break;
                }
                if !line.is_empty() {
                    out.push(std::mem::take(&mut line));
                    continue;
                }
                // A word longer than the line: break it.
                let head: String = word.chars().take(width).collect();
                word = word.chars().skip(width).collect();
                out.push(head);
                if word.is_empty() {
                    break;
                }
            }
        }
        out.push(line);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(keys: &[&str]) -> Vec<Row> {
        keys.iter()
            .map(|key| Row::new(*key, vec![Cell::plain(*key)]))
            .collect()
    }

    #[test]
    fn the_cursor_follows_its_row() {
        let mut state = TableState::default();
        assert_eq!(state.select(&rows(&["a", "b", "c"]), false), Some(0));
        state.move_by(1);
        assert_eq!(state.select(&rows(&["a", "b", "c"]), false), Some(1));
        assert_eq!(
            state.select(&rows(&["x", "a", "b", "c"]), false),
            Some(2),
            "b moved down"
        );
        assert_eq!(
            state.select(&rows(&["x", "a", "c"]), false),
            Some(2),
            "b is gone: the same place"
        );
        assert_eq!(state.select(&rows(&["x"]), false), Some(0), "clamped");
        assert_eq!(state.select(&[], false), None);
    }

    #[test]
    fn following_the_first_row_stays_on_the_newest() {
        let mut state = TableState::default();
        state.select(&rows(&["3", "2", "1"]), true);
        assert_eq!(state.select(&rows(&["4", "3", "2", "1"]), true), Some(0));
        state.move_by(1);
        assert_eq!(state.select(&rows(&["4", "3", "2", "1"]), true), Some(1));
        assert_eq!(
            state.select(&rows(&["5", "4", "3", "2", "1"]), true),
            Some(2),
            "off the first row, the cursor keeps its record"
        );
    }

    #[test]
    fn paging_and_ends_clamp_to_the_rows() {
        let mut state = TableState {
            page: 10,
            ..Default::default()
        };
        let many = rows(&["a", "b", "c", "d", "e"]);
        state.page_by(1);
        assert_eq!(state.select(&many, false), Some(4));
        state.home();
        assert_eq!(state.select(&many, false), Some(0));
        state.end();
        assert_eq!(state.select(&many, false), Some(4));
        state.move_by(-2);
        assert_eq!(state.select(&many, false), Some(2));
    }

    fn plugin(name: &str, memory: f64) -> Row {
        Row::new(
            name,
            vec![Cell::plain(name), Cell::plain(format!("{memory}"))],
        )
        .sorted_by(vec![SortKey::text(name), SortKey::number(memory)])
    }

    fn plugins() -> Vec<Row> {
        vec![
            plugin("tab-bar", 2.0),
            plugin("zjstatus", 9.0),
            plugin("Room", 2.0),
        ]
    }

    fn keys(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|row| row.key.as_str()).collect()
    }

    #[test]
    fn sorting_cycles_through_the_columns_then_back() {
        let mut state = TableState::default();
        let (_, rows) = state.arrange(plugins());
        assert_eq!(keys(&rows), ["tab-bar", "zjstatus", "Room"], "own order");
        assert!(state.sorts());
        state.cycle_sort();
        let (origins, rows) = state.arrange(plugins());
        assert_eq!(keys(&rows), ["Room", "tab-bar", "zjstatus"], "A to Z");
        assert_eq!(origins, [2, 0, 1]);
        assert_eq!(state.marked_header(&["Name", "Memory"], &rows)[0], "Name ▲");
        state.cycle_sort();
        let (_, rows) = state.arrange(plugins());
        assert_eq!(
            keys(&rows),
            ["zjstatus", "tab-bar", "Room"],
            "largest first; equal ones keep their order"
        );
        assert_eq!(
            state.marked_header(&["Name", "Memory"], &rows)[1],
            "Memory ▼"
        );
        state.reverse_sort();
        let (_, rows) = state.arrange(plugins());
        assert_eq!(keys(&rows), ["tab-bar", "Room", "zjstatus"]);
        assert_eq!(
            state.marked_header(&["Name", "Memory"], &rows)[1],
            "Memory ▲"
        );
        state.cycle_sort();
        assert!(!state.is_sorted(), "back to the table's own order");
    }

    #[test]
    fn a_table_without_sort_keys_doesnt_sort() {
        let mut state = TableState::default();
        state.arrange(rows(&["a", "b"]));
        assert!(!state.sorts());
        state.cycle_sort();
        assert!(!state.is_sorted());
    }

    #[test]
    fn the_filter_keeps_matching_rows_and_counts_them() {
        let mut state = TableState::default();
        state.set_filter("TAB");
        let (origins, rows) = state.arrange(plugins());
        assert_eq!(keys(&rows), ["tab-bar"], "any cell, ignoring case");
        assert_eq!(origins, [0]);
        assert_eq!(state.total(), 3);
        state.set_filter("9");
        assert_eq!(keys(&state.arrange(plugins()).1), ["zjstatus"]);
    }

    #[test]
    fn text_sorts_numbers_in_order() {
        use std::cmp::Ordering::*;
        assert_eq!(natural_order("terminal_2", "terminal_10"), Less);
        assert_eq!(natural_order("terminal_10", "terminal_9"), Greater);
        assert_eq!(natural_order("Room", "room"), Equal);
        assert_eq!(natural_order("a007", "a7"), Equal);
        assert_eq!(natural_order("tab", "tab-bar"), Less);
    }

    /// A table of `total` rows drawn at line 3, its rows from line 4, in a
    /// viewport of 10 rows and 80 columns.
    fn laid_out(total: usize) -> TableState {
        let mut state = TableState::default();
        state.scroll.set_total_rows(total);
        state.scroll.layout(0, 4, 80, 10);
        state
    }

    #[test]
    fn a_click_puts_the_cursor_on_the_row() {
        let mut state = laid_out(100);
        assert_eq!(
            state.handle_mouse(Mouse::LeftClick(6, 10)),
            MouseResult::Clicked
        );
        assert_eq!(state.index(), 2);
        assert_eq!(
            state.handle_mouse(Mouse::LeftClick(3, 10)),
            MouseResult::NotHandled,
            "the header"
        );
        assert_eq!(
            state.handle_mouse(Mouse::LeftClick(20, 10)),
            MouseResult::NotHandled,
            "below the rows"
        );
        state.scroll.set_offset(40);
        state.handle_mouse(Mouse::DoubleClick(4, 0));
        assert_eq!(state.index(), 40, "rows count from the scroll offset");
    }

    #[test]
    fn scrolling_takes_the_cursor_along_clear_of_the_margin() {
        let mut state = laid_out(100);
        state.scroll.set_offset(30);
        state.cursor_into_view();
        assert_eq!(state.index(), 32, "below the top margin");
        state.scroll.set_offset(0);
        state.cursor_into_view();
        assert_eq!(state.index(), 7, "above the bottom margin");
        state.home();
        state.cursor_into_view();
        assert_eq!(state.index(), 0, "no margin at the very top");
        state.scroll.set_offset(90);
        state.end();
        state.index = 99;
        state.cursor_into_view();
        assert_eq!(state.index(), 99, "nor at the very bottom");
    }

    #[test]
    fn details_get_what_they_need_or_half() {
        assert_eq!(split(30, 10, 8), (10, 8), "both fit");
        assert_eq!(split(30, 40, 8), (21, 8), "a long table cedes room");
        assert_eq!(split(30, 40, 40), (15, 14), "both long: about half");
        assert_eq!(split(30, 3, 40), (3, 26), "a short table leaves the rest");
        assert_eq!(split(4, 10, 10), (2, 1), "the table keeps a row");
    }

    #[test]
    fn tables_share_lines_fairly() {
        assert_eq!(share(&[9, 3, 4], 30), vec![9, 3, 4], "all fit");
        assert_eq!(share(&[20, 3, 20], 30), vec![13, 3, 12]);
        assert_eq!(
            share(&[0, 5, 9], 10),
            vec![0, 5, 4],
            "no gap for an empty one"
        );
    }

    #[test]
    fn details_wrap_long_values_under_themselves() {
        let details = Details::new("plugin_7")
            .field("Location", "file:/a/very/long/path/to/zjstatus.wasm")
            .field("Empty", "")
            .field("Id", "7");
        let lines: Vec<String> = details
            .lines(30)
            .iter()
            .map(|line| line.content().to_string())
            .collect();
        assert_eq!(lines[0], format!("── plugin_7 {}", "─".repeat(18)));
        assert_eq!(lines[1], "Location  file:/a/very/long/pa");
        assert_eq!(lines[2], "          th/to/zjstatus.wasm");
        assert_eq!(lines[3], "Id        7");
        assert_eq!(lines.len(), 4, "empty fields are left out");
    }

    #[test]
    fn wrap_breaks_at_spaces_and_newlines() {
        assert_eq!(wrap("one two three", 7), vec!["one two", "three"]);
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(wrap("a\nb", 10), vec!["a", "b"]);
        assert_eq!(wrap("", 10), vec![""]);
    }

    fn cells(texts: &[&str]) -> Vec<(Cell, bool)> {
        texts
            .iter()
            .map(|text| (Cell::plain(*text), false))
            .collect()
    }

    #[test]
    fn the_last_column_gets_exactly_what_is_left() {
        let rows = vec![
            cells(&["now", "devtools-chaos", "a message far too long to fit"]),
            cells(&["12s", "bars", "short"]),
        ];
        let (header, rows) = fit_last_column(40, &["Age", "Plugin", "Message"], rows);
        // "Age" + 1, "devtools-chaos" (14) + 1, then the last column's space.
        let last_width = 40 - 4 - 15 - 1;
        assert_eq!(rows[0][2].0.text.chars().count(), last_width);
        assert!(rows[0][2].0.text.ends_with('…'));
        assert_eq!(rows[1][2].0.text, "short", "short cells stay whole");
        assert_eq!(header[2], "Message");
        assert_eq!(
            rows[0][1].0.text, "devtools-chaos",
            "other columns stay whole"
        );
    }

    #[test]
    fn a_narrow_table_cuts_the_last_header_too() {
        let rows = vec![cells(&["now", "devtools-chaos", "message"])];
        let (header, rows) = fit_last_column(24, &["Age", "Plugin", "Message"], rows);
        assert_eq!(header[2], "Mes…");
        assert_eq!(rows[0][2].0.text, "mes…");
        let (header, rows) = fit_last_column(10, &["Age", "Plugin", "Message"], rows);
        assert_eq!(header[2], "", "no room at all");
        assert_eq!(rows[0][2].0.text, "");
    }

    #[test]
    fn cutting_keeps_the_cell_style() {
        let rows = vec![vec![
            (Cell::plain("x"), false),
            (Cell::dim("a long dim description"), true),
        ]];
        let (_, rows) = fit_last_column(12, &["Q", "Carries"], rows);
        assert_eq!(rows[0][1].0.tone, Tone::Dim);
        assert!(rows[0][1].1, "still selected");
        assert_eq!(rows[0][1].0.text, "a long d…");
    }

    #[test]
    fn truncate_marks_cut_text() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("exactly10!", 10), "exactly10!");
        assert_eq!(truncate("much too long", 8), "much to…");
        assert_eq!(truncate("héllo wörld", 6), "héllo…");
        assert_eq!(truncate("abc", 0), "");
    }
}
