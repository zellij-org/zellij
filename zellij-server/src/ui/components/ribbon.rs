use super::{text::stringify_text, Coordinates, Text};
use crate::panes::terminal_character::{AnsiCode, CharacterStyles, RESET_STYLES};
use zellij_utils::data::{PaletteColor, Style, StyleDeclaration};

static ARROW_SEPARATOR: &str = "";

pub fn ribbon(
    content: Text,
    style: &Style,
    arrow_fonts: bool,
    component_coordinates: Option<Coordinates>,
) -> Vec<u8> {
    let colors = style.colors;
    let background = colors.text_unselected.background;
    if content.disabled {
        let declaration = colors.ribbon_unselected;
        let disabled_content = content.into_disabled();
        let (first_arrow_styles, text_style, last_arrow_styles) = (
            character_style(background, declaration.background),
            RESET_STYLES
                .foreground(Some(declaration.base.into()))
                .background(Some(declaration.background.into()))
                .italic(Some(AnsiCode::On)),
            character_style(declaration.background, background),
        );
        let (arrow, padding) = if arrow_fonts {
            (ARROW_SEPARATOR, Some(4))
        } else {
            ("", None)
        };
        let (text, _text_width) = stringify_text(
            &disabled_content,
            padding,
            &component_coordinates,
            &declaration,
            &colors,
            text_style,
        );
        let mut stringified = component_coordinates
            .map(|c| c.to_string())
            .unwrap_or_else(|| String::new());
        stringified.push_str(&format!(
            "{}{}{}{} {} {}{}{}",
            RESET_STYLES,
            first_arrow_styles,
            arrow,
            text_style,
            text,
            last_arrow_styles,
            arrow,
            RESET_STYLES
        ));
        return stringified.as_bytes().to_vec();
    }
    let flags = content.ribbon_flags;
    let declaration = if flags.overflow {
        StyleDeclaration {
            background: colors.text_selected.emphasis_0,
            ..colors.ribbon_unselected
        }
    } else if flags.alternate {
        StyleDeclaration {
            background: if arrow_fonts {
                colors.ribbon_unselected.background
            } else {
                colors.ribbon_unselected.base
            },
            ..colors.ribbon_unselected
        }
    } else if flags.hovered {
        colors.ribbon_hover_style()
    } else if content.selected {
        colors.ribbon_selected
    } else {
        colors.ribbon_unselected
    };
    let (first_arrow_styles, text_style, last_arrow_styles) = (
        character_style(background, declaration.background),
        character_style(declaration.base, declaration.background),
        character_style(declaration.background, background),
    );

    let (arrow, padding) = match (arrow_fonts, flags.unpadded) {
        (true, false) => (ARROW_SEPARATOR, Some(4)),
        (true, true) => (ARROW_SEPARATOR, Some(2)),
        (false, false) => ("", None),
        (false, true) => ("", None),
    };
    let space = if flags.unpadded { "" } else { " " };
    let first_arrow = if flags.open_start { "" } else { arrow };
    let padding = if flags.open_start && arrow_fonts {
        padding.map(|padding| padding - 1)
    } else {
        padding
    };

    let (text, _text_width) = stringify_text(
        &content,
        padding,
        &component_coordinates,
        &declaration,
        &colors,
        text_style,
    );
    let mut stringified = component_coordinates
        .map(|c| c.to_string())
        .unwrap_or_else(|| String::new());
    stringified.push_str(&format!(
        "{}{}{}{}{}{}{}{}{}{}",
        RESET_STYLES,
        first_arrow_styles,
        first_arrow,
        text_style,
        space,
        text,
        space,
        last_arrow_styles,
        arrow,
        RESET_STYLES
    ));
    stringified.as_bytes().to_vec()
}

pub fn mode_separator(label: Text, style: &Style, arrow_fonts: bool) -> Vec<u8> {
    let colors = style.colors;
    let separator = if arrow_fonts { ARROW_SEPARATOR } else { " " };
    let mut stringified = String::new();
    if label.disabled {
        let dimmed = RESET_STYLES
            .foreground(Some(colors.text_unselected.base.into()))
            .background(Some(colors.text_unselected.background.into()))
            .italic(Some(AnsiCode::On));
        if !label.text.is_empty() {
            stringified.push_str(&format!("{} {} ", dimmed, label.text));
        }
        stringified.push_str(&format!("{}{} {}", dimmed, separator, separator));
    } else {
        let emphasis = colors.text_unselected.emphasis_0;
        let ribbon_text = colors.ribbon_selected.base;
        if !label.text.is_empty() {
            stringified.push_str(&format!(
                "{} {} ",
                character_style(emphasis, ribbon_text),
                label.text
            ));
        }
        stringified.push_str(&format!(
            "{}{}{} {}{}",
            character_style(ribbon_text, emphasis),
            separator,
            character_style(emphasis, emphasis),
            character_style(emphasis, ribbon_text),
            separator
        ));
    }
    stringified.push_str(&RESET_STYLES.to_string());
    stringified.as_bytes().to_vec()
}

fn character_style(foreground: PaletteColor, background: PaletteColor) -> CharacterStyles {
    RESET_STYLES
        .foreground(Some(foreground.into()))
        .background(Some(background.into()))
        .bold(Some(AnsiCode::On))
}
