use crate::panes::grid::Grid;
use crate::panes::kitty_graphics::KittyImageStore;
use crate::panes::link_handler::LinkHandler;
use crate::panes::sixel::SixelImageStore;
use crate::panes::terminal_character::{AnsiCode, CharacterStyles, LinkAnchor, TerminalCharacter};
use crate::vt_parser;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use zellij_utils::data::{
    MultiplayerColors, Palette, PaletteColor, Style, StyleDeclaration, Styling,
};

const STYLE_KEYS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
const UNSTYLED_KEY: char = '.';

pub fn eight_bit_color(color: PaletteColor) -> PaletteColor {
    match color {
        PaletteColor::Rgb((r, g, b)) => {
            let level = |c: u8| (c as u16 * 6 / 256) as u8;
            PaletteColor::EightBit(16 + 36 * level(r) + 6 * level(g) + level(b))
        },
        eight_bit => eight_bit,
    }
}

fn eight_bit_declaration(declaration: StyleDeclaration) -> StyleDeclaration {
    StyleDeclaration {
        base: eight_bit_color(declaration.base),
        background: eight_bit_color(declaration.background),
        emphasis_0: eight_bit_color(declaration.emphasis_0),
        emphasis_1: eight_bit_color(declaration.emphasis_1),
        emphasis_2: eight_bit_color(declaration.emphasis_2),
        emphasis_3: eight_bit_color(declaration.emphasis_3),
    }
}

pub fn eight_bit_styling(styling: Styling) -> Styling {
    let players = styling.multiplayer_user_colors;
    Styling {
        text_unselected: eight_bit_declaration(styling.text_unselected),
        text_selected: eight_bit_declaration(styling.text_selected),
        ribbon_unselected: eight_bit_declaration(styling.ribbon_unselected),
        ribbon_selected: eight_bit_declaration(styling.ribbon_selected),
        ribbon_hover: styling.ribbon_hover.map(eight_bit_declaration),
        table_title: eight_bit_declaration(styling.table_title),
        table_cell_unselected: eight_bit_declaration(styling.table_cell_unselected),
        table_cell_selected: eight_bit_declaration(styling.table_cell_selected),
        list_unselected: eight_bit_declaration(styling.list_unselected),
        list_selected: eight_bit_declaration(styling.list_selected),
        frame_unselected: styling.frame_unselected.map(eight_bit_declaration),
        frame_selected: eight_bit_declaration(styling.frame_selected),
        frame_highlight: eight_bit_declaration(styling.frame_highlight),
        exit_code_success: eight_bit_declaration(styling.exit_code_success),
        exit_code_error: eight_bit_declaration(styling.exit_code_error),
        multiplayer_user_colors: MultiplayerColors {
            player_1: eight_bit_color(players.player_1),
            player_2: eight_bit_color(players.player_2),
            player_3: eight_bit_color(players.player_3),
            player_4: eight_bit_color(players.player_4),
            player_5: eight_bit_color(players.player_5),
            player_6: eight_bit_color(players.player_6),
            player_7: eight_bit_color(players.player_7),
            player_8: eight_bit_color(players.player_8),
            player_9: eight_bit_color(players.player_9),
            player_10: eight_bit_color(players.player_10),
        },
    }
}

pub fn plugin_grid(
    plugin_output: &str,
    rows: usize,
    columns: usize,
    style: Style,
    simplified_ui: bool,
) -> Grid {
    let mut grid = Grid::new(
        rows,
        columns,
        Rc::new(RefCell::new(Palette::default())),
        Rc::new(RefCell::new(HashMap::new())),
        Rc::new(RefCell::new(LinkHandler::new())),
        Rc::new(RefCell::new(None)),
        Rc::new(RefCell::new(SixelImageStore::default())),
        Rc::new(RefCell::new(KittyImageStore::default())),
        style,
        false,
        !simplified_ui,
        true,
        true,
        false,
    );
    grid.hide_cursor();
    grid.grapheme_mode = true;
    grid.ui_components_enabled = true;
    grid.delete_viewport_and_scroll();
    grid.reset_cursor_position();
    grid.render_full_viewport();
    let bytes = plugin_output.replace("\n", "\n\r");
    let mut parser = vt_parser::Parser::new();
    parser.feed(&mut grid, bytes.as_bytes());
    grid
}

pub fn render_plugin_output(
    plugin_output: &str,
    rows: usize,
    columns: usize,
    style: Style,
    simplified_ui: bool,
) -> String {
    styled_snapshot(&plugin_grid(
        plugin_output,
        rows,
        columns,
        style,
        simplified_ui,
    ))
}

pub fn styled_snapshot(grid: &Grid) -> String {
    let lines = grid.as_character_lines();
    styled_snapshot_of_lines(&lines)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledCell {
    pub text: String,
    pub style: Option<String>,
    pub width: usize,
}

pub fn styled_cells(lines: &[Vec<TerminalCharacter>]) -> Vec<Vec<StyledCell>> {
    lines
        .iter()
        .map(|line| {
            line.iter()
                .map(|cell| {
                    let mut text = String::new();
                    cell.push_text_to(&mut text);
                    StyledCell {
                        text,
                        style: describe_style(&cell.styles),
                        width: cell.width().max(1),
                    }
                })
                .collect()
        })
        .collect()
}

pub fn styled_snapshot_of_lines(lines: &[Vec<TerminalCharacter>]) -> String {
    format_styled_cells(&styled_cells(lines))
}

pub fn format_styled_cells(rows: &[Vec<StyledCell>]) -> String {
    let mut legend: Vec<String> = vec![];
    let mut output = String::new();
    for (row_index, row) in rows.iter().enumerate() {
        let mut text = String::new();
        let mut keys = String::new();
        for cell in row {
            text.push_str(&cell.text);
            let key = match &cell.style {
                None => UNSTYLED_KEY,
                Some(description) => {
                    let position = match legend.iter().position(|d| d == description) {
                        Some(position) => position,
                        None => {
                            legend.push(description.clone());
                            legend.len() - 1
                        },
                    };
                    STYLE_KEYS.chars().nth(position).unwrap_or('?')
                },
            };
            for _ in 0..cell.width {
                keys.push(key);
            }
        }
        output.push_str(&format!("{:>2} │{}│\n", row_index, text));
        output.push_str(&format!("   │{}│\n", keys));
    }
    if !legend.is_empty() {
        output.push('\n');
    }
    for (position, description) in legend.iter().enumerate() {
        let key = STYLE_KEYS.chars().nth(position).unwrap_or('?');
        output.push_str(&format!("{}: {}\n", key, description));
    }
    output
}

fn color_name(code: &AnsiCode) -> Option<String> {
    match code {
        AnsiCode::RgbCode((r, g, b)) => Some(format!("rgb({},{},{})", r, g, b)),
        AnsiCode::ColorIndex(index) => Some(format!("idx({})", index)),
        AnsiCode::NamedColor(named) => Some(format!("{:?}", named)),
        AnsiCode::Reset => None,
        other => Some(format!("{:?}", other)),
    }
}

fn flag_is_on(code: &Option<AnsiCode>) -> bool {
    match code {
        None | Some(AnsiCode::Reset) => false,
        Some(_) => true,
    }
}

fn describe_style(styles: &CharacterStyles) -> Option<String> {
    let mut parts: Vec<String> = vec![];
    if let Some(foreground) = styles.foreground.as_ref().and_then(color_name) {
        parts.push(format!("fg={}", foreground));
    }
    if let Some(background) = styles.background.as_ref().and_then(color_name) {
        parts.push(format!("bg={}", background));
    }
    let flags = [
        ("bold", &styles.bold),
        ("dim", &styles.dim),
        ("italic", &styles.italic),
        ("reverse", &styles.reverse),
        ("strike", &styles.strike),
        ("hidden", &styles.hidden),
        ("slow_blink", &styles.slow_blink),
        ("fast_blink", &styles.fast_blink),
    ];
    for (name, code) in flags {
        if flag_is_on(code) {
            parts.push(name.to_owned());
        }
    }
    match &styles.underline {
        None | Some(AnsiCode::Reset) => {},
        Some(AnsiCode::Underline(Some(kind))) => parts.push(format!("underline({:?})", kind)),
        Some(_) => parts.push("underline".to_owned()),
    }
    if let Some(underline_color) = styles.underline_color.as_ref().and_then(color_name) {
        parts.push(format!("underline_color={}", underline_color));
    }
    if matches!(styles.link_anchor, Some(LinkAnchor::Start(_))) {
        parts.push("link".to_owned());
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}
