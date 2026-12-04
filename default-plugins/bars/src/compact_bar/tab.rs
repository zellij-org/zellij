use crate::compact_bar::{line::tab_separator, LinePart};
use zellij_tile::graphemes;
use zellij_tile::prelude::*;

pub fn render_tab(
    text: String,
    tab: &TabInfo,
    is_alternate_tab: bool,
    is_hovered: bool,
    is_dragged: bool,
    separator: &str,
    dimmed: bool,
    max_width: usize,
    marker: Option<crate::tab_marker::TabMarker>,
) -> LinePart {
    let (part, len) = crate::tab_ribbon::tab_ribbon(
        text,
        tab,
        crate::tab_ribbon::TabLook {
            is_alternate_tab,
            is_hovered,
            is_dragged,
            dimmed,
            separator_width: graphemes::display_width(separator),
            max_width,
        },
        marker,
    );
    LinePart {
        part,
        len,
        tab_index: Some(tab.position),
    }
}

pub fn tab_style(
    mut tabname: String,
    tab: &TabInfo,
    mut is_alternate_tab: bool,
    is_hovered: bool,
    is_dragged: bool,
    capabilities: PluginCapabilities,
    dimmed: bool,
    max_width: usize,
) -> LinePart {
    let separator = tab_separator(capabilities);

    if tab.is_fullscreen_active {
        tabname.push_str(" (FULLSCREEN)");
    } else if tab.is_sync_panes_active {
        tabname.push_str(" (SYNC)");
    }
    let marker = crate::tab_marker::TabMarker::for_tab(tab, capabilities.arrow_fonts);
    if !capabilities.arrow_fonts {
        is_alternate_tab = false;
    }

    render_tab(
        tabname,
        tab,
        is_alternate_tab,
        is_hovered,
        is_dragged,
        separator,
        dimmed,
        max_width,
        marker,
    )
}

pub(crate) fn get_clicked_line_part(
    tab_line: &[LinePart],
    mouse_click_col: usize,
) -> Option<&LinePart> {
    let mut len = 0;
    for tab_line_part in tab_line {
        if mouse_click_col >= len && mouse_click_col < len + tab_line_part.len {
            return Some(tab_line_part);
        }
        len += tab_line_part.len;
    }
    None
}
