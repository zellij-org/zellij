mod button;
mod component_coordinates;
mod dialog;
mod dropdown;
mod menu;
mod nested_list;
mod ribbon;
mod scroll_indicator;
mod side_menu;
mod stepper;
mod table;
mod text;
mod text_input;
mod toggle;
mod widget_common;

use crate::panes::grid::Grid;
use crate::vt_parser;
use lazy_static::lazy_static;
use regex::Regex;
use std::collections::BTreeMap;
use zellij_utils::data::Style;
use zellij_utils::errors::prelude::*;

use component_coordinates::{is_too_high, is_too_wide, Coordinates};
use nested_list::{nested_list, parse_nested_list_items};
use ribbon::{mode_separator, ribbon};
use table::table;
use text::{parse_text, parse_text_params, stringify_text, text, Text};
use widget_common::{WidgetRenderer, WidgetState};

fn widget_renderer(component_name: &str) -> Option<WidgetRenderer> {
    match component_name {
        "button" => Some(button::button),
        "dialog" => Some(dialog::dialog),
        "dropdown" => Some(dropdown::dropdown),
        "menu" => Some(menu::menu),
        "scroll_indicator" => Some(scroll_indicator::scroll_indicator),
        "side_menu" => Some(side_menu::side_menu),
        "stepper" => Some(stepper::stepper),
        "text_input" => Some(text_input::text_input),
        "toggle" => Some(toggle::toggle),
        _ => None,
    }
}

macro_rules! parse_next_param {
    ($next_param:expr, $type:ident, $component_name:expr, $item_name:expr) => {{
        $next_param
            .and_then(|stringified_param| stringified_param.parse::<$type>().ok())
            .with_context(|| format!("{} must have {}", $component_name, $item_name))?
    }};
}

macro_rules! parse_vte_bytes {
    ($self:expr, $encoded_component:expr) => {{
        let mut vte_parser = vt_parser::Parser::new();
        vte_parser.feed($self.grid, &$encoded_component);
    }};
}

#[derive(Debug)]
pub struct UiComponentParser<'a> {
    grid: &'a mut Grid,
    style: Style,
    arrow_fonts: bool,
}

impl<'a> UiComponentParser<'a> {
    pub fn new(grid: &'a mut Grid, style: Style, arrow_fonts: bool) -> Self {
        UiComponentParser {
            grid,
            style,
            arrow_fonts,
        }
    }
    pub fn parse(&mut self, bytes: Vec<u8>) -> Result<()> {
        // The stages of parsing:
        // 1. We decode the bytes to utf8 and get something like (as a String): `component_name;111;222;333`
        // 2. We split this string by `;` to get at the parameters themselves
        // 3. We extract the component name, and then behave according to the component
        // 4. Some components interpret their parameters as bytes, and so have another layer of
        //    utf8 decoding, others would take them verbatim, some will act depending on their
        //    placement (eg. the `table` component treats the first two parameters as integers for
        //    the columns/rows of the table, and then treats the rest of the component as utf8
        //    encoded bytes, each one representing one cell in the table)
        // 5. Each component parses its parameters, creating a String of ANSI instructions of its
        //    own representing instructions to create the component
        // 6. Finally, we take this string, encode it back into bytes and pass it back through the ANSI
        //    parser (our `Grid`) in order to create a representation of it on screen
        let mut params: Vec<String> = String::from_utf8_lossy(&bytes)
            .to_string()
            .split(';')
            .map(|c| c.to_owned())
            .collect();
        let mut params_iter = params.iter_mut().peekable();
        let component_name = params_iter
            .next()
            .with_context(|| format!("ui component must have a name"))?;

        // parse coordinates
        let mut component_coordinates = None;
        if let Some(coordinates) = params_iter.peek() {
            component_coordinates = self.parse_coordinates(coordinates)?;
            if component_coordinates.is_some() {
                let _ = params_iter.next(); // we just peeked, let's consume the coords now
            }
        }

        if component_name == &"table" {
            let columns = parse_next_param!(params_iter.next(), usize, "table", "columns");
            let rows = parse_next_param!(params_iter.next(), usize, "table", "rows");
            if columns == 0 {
                return Err(anyhow!("a table must have at least one column"));
            }
            let stringified_params = parse_text_params(params_iter);
            let encoded_table = table(
                columns,
                rows,
                stringified_params,
                &self.style,
                component_coordinates,
            );
            parse_vte_bytes!(self, encoded_table);
            Ok(())
        } else if component_name == &"ribbon" {
            let stringified_params = parse_text_params(params_iter)
                .into_iter()
                .next()
                .with_context(|| format!("a ribbon must have text"))?;
            let encoded_text = ribbon(
                stringified_params,
                &self.style,
                self.arrow_fonts,
                component_coordinates,
            );
            parse_vte_bytes!(self, encoded_text);
            Ok(())
        } else if component_name == &"mode_separator" {
            let label = parse_text_params(params_iter)
                .into_iter()
                .next()
                .unwrap_or_else(|| Text::plain(""));
            let encoded = mode_separator(label, &self.style, self.arrow_fonts);
            parse_vte_bytes!(self, encoded);
            Ok(())
        } else if component_name == &"nested_list" {
            let nested_list_items = parse_nested_list_items(params_iter);
            let encoded_nested_list =
                nested_list(nested_list_items, &self.style, component_coordinates);
            parse_vte_bytes!(self, encoded_nested_list);
            Ok(())
        } else if component_name == &"text" {
            let stringified_params = parse_text_params(params_iter)
                .into_iter()
                .next()
                .with_context(|| format!("text must have, well, text..."))?;
            let encoded_text = text(stringified_params, &self.style, component_coordinates);
            parse_vte_bytes!(self, encoded_text);
            Ok(())
        } else if let Some(render_widget) = widget_renderer(component_name.as_str()) {
            let coordinates = component_coordinates
                .with_context(|| format!("{} must have coordinates", component_name))?;
            let state = params_iter
                .next()
                .map(|raw_state| WidgetState::parse(raw_state))
                .unwrap_or_default();
            let fields: Vec<String> = params_iter.map(|field| field.clone()).collect();
            let encoded_widget = render_widget(&state, &fields, &self.style, &coordinates);
            parse_vte_bytes!(self, encoded_widget);
            Ok(())
        } else {
            Err(anyhow!("Unknown component: {}", component_name))
        }
    }
    fn parse_coordinates(&self, coordinates: &str) -> Result<Option<Coordinates>> {
        lazy_static! {
            static ref RE: Regex = Regex::new(r"(\d*)/(\d*)/(\d*)/(\d*)").unwrap();
        }
        if let Some(captures) = RE.captures_iter(&coordinates).next() {
            let x = captures[1].parse::<usize>().with_context(|| {
                format!(
                    "Failed to parse x coordinates for string: {:?}",
                    coordinates
                )
            })?;
            let y = captures[2].parse::<usize>().with_context(|| {
                format!(
                    "Failed to parse y coordinates for string: {:?}",
                    coordinates
                )
            })?;
            let width = captures[3].parse::<usize>().ok();
            let height = captures[4].parse::<usize>().ok();
            Ok(Some(Coordinates {
                x,
                y,
                width,
                height,
            }))
        } else {
            Ok(None)
        }
    }
}

fn parse_flag(stringified: &mut String, flag: char) -> bool {
    const FLAG_CHARS: [char; 8] = ['x', 'z', 'd', 'h', 'a', 'o', 'n', 'b'];
    let prefix_len = stringified
        .chars()
        .take_while(|c| FLAG_CHARS.contains(c))
        .count();
    if let Some(position) = stringified[..prefix_len].find(flag) {
        stringified.remove(position);
        true
    } else {
        false
    }
}

fn parse_selected(stringified: &mut String) -> bool {
    parse_flag(stringified, 'x')
}

fn parse_opaque(stringified: &mut String) -> bool {
    parse_flag(stringified, 'z')
}

fn parse_disabled(stringified: &mut String) -> bool {
    parse_flag(stringified, 'd')
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RibbonFlags {
    pub hovered: bool,
    pub alternate: bool,
    pub overflow: bool,
    pub unpadded: bool,
    pub open_start: bool,
}

fn parse_ribbon_flags(stringified: &mut String) -> RibbonFlags {
    RibbonFlags {
        hovered: parse_flag(stringified, 'h'),
        alternate: parse_flag(stringified, 'a'),
        overflow: parse_flag(stringified, 'o'),
        unpadded: parse_flag(stringified, 'n'),
        open_start: parse_flag(stringified, 'b'),
    }
}

fn parse_indices(stringified: &mut String) -> Vec<Vec<usize>> {
    stringified
        .chars()
        .collect::<Vec<_>>()
        .iter()
        .rposition(|c| c == &'$')
        .map(|last_position| stringified.drain(0..=last_position).collect::<String>())
        .map(|indices_string| {
            let mut all_indices = vec![];
            let raw_indices_for_each_variant = indices_string.split('$');
            for index_string in raw_indices_for_each_variant {
                let indices_for_variant = index_string
                    .split(',')
                    .filter_map(|s| s.parse::<usize>().ok())
                    .collect();
                all_indices.push(indices_for_variant)
            }
            all_indices
        })
        .unwrap_or_default()
}

// A link is an index level whose first entry is LINK_MARK followed by the URL
// in hex (see zellij-tile's Text). parse_indices skips that entry, so call
// this first, on the same string.
const LINK_MARK: char = 'l';
const MAX_LINK_LENGTH: usize = 2048;

fn parse_links(stringified: &str) -> BTreeMap<usize, String> {
    let Some(end) = stringified.rfind('$') else {
        return BTreeMap::new();
    };
    stringified[..end]
        .split('$')
        .enumerate()
        .filter_map(|(level, entries)| {
            let hex = entries
                .split(',')
                .find_map(|entry| entry.strip_prefix(LINK_MARK))?;
            decode_link(hex).map(|url| (level, url))
        })
        .collect()
}

const ATTRIBUTE_MARK: char = 's';

fn parse_text_attributes(stringified: &str) -> BTreeMap<usize, zellij_utils::data::TextAttribute> {
    let Some(end) = stringified.rfind('$') else {
        return BTreeMap::new();
    };
    stringified[..end]
        .split('$')
        .enumerate()
        .filter_map(|(level, entries)| {
            let encoded = entries
                .split(',')
                .find_map(|entry| entry.strip_prefix(ATTRIBUTE_MARK))?;
            zellij_utils::data::TextAttribute::decode(encoded).map(|attribute| (level, attribute))
        })
        .collect()
}

fn decode_link(hex: &str) -> Option<String> {
    if hex.len() % 2 != 0 || hex.len() > MAX_LINK_LENGTH * 2 {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    let url = String::from_utf8(bytes).ok()?;
    is_linkable(&url).then_some(url)
}

// The terminal decides what it will open; this only keeps out what would
// break the escape sequence or isn't a URL at all.
fn is_linkable(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    let mut scheme_chars = scheme.chars();
    let scheme_is_valid = scheme_chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && scheme_chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    scheme_is_valid && !rest.is_empty() && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}
