use std::fmt;
use std::marker::PhantomData;
use std::ops::Range;
use zellij_tile::graphemes::display_width;
use zellij_tile::prelude::*;

const OTHER_COMPONENT: char = '\u{fffc}';
const RIBBON_FLAGS: [char; 8] = ['x', 'z', 'd', 'h', 'a', 'o', 'n', 'b'];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Base,
    Emphasis(usize),
    Default,
    Separator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaintStyle {
    ink: Ink,
    bold: bool,
    italic: bool,
    dim: bool,
    dim_keep_color: bool,
}

impl Default for PaintStyle {
    fn default() -> Self {
        PaintStyle {
            ink: Ink::Default,
            bold: false,
            italic: false,
            dim: false,
            dim_keep_color: false,
        }
    }
}

impl PaintStyle {
    pub fn new() -> Self {
        PaintStyle::default()
    }
    pub fn fg(mut self, ink: Ink) -> Self {
        self.ink = ink;
        self
    }
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }
    pub fn dimmed(mut self) -> Self {
        self.dim = true;
        self
    }
    pub fn dimmed_keep_color(mut self) -> Self {
        self.dim_keep_color = true;
        self
    }
    pub fn paint<'a, S: Into<String>>(self, text: S) -> Painted<'a> {
        Painted {
            text: text.into(),
            style: self,
            lifetime: PhantomData,
        }
    }
    pub fn apply(&self, mut text: Text, range: Range<usize>) -> Text {
        if range.is_empty() {
            return text;
        }
        text = match self.ink {
            Ink::Base => text,
            Ink::Emphasis(level) => text.color_range(level, range.clone()),
            Ink::Default => text.default_color_range(range.clone()),
            Ink::Separator => text.separator_color_range(range.clone()),
        };
        if !self.bold {
            text = text.unbold_range(range.clone());
        }
        if self.italic {
            text = text.italic_range(range.clone());
        }
        if self.dim {
            text = text.dim_range(range.clone());
        }
        if self.dim_keep_color {
            text = text.dim_keep_color_range(range);
        }
        text
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Painted<'a> {
    text: String,
    style: PaintStyle,
    lifetime: PhantomData<&'a ()>,
}

impl<'a> fmt::Display for Painted<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", PaintedLine(std::slice::from_ref(self)))
    }
}

pub struct PaintedLine<'a, 'b>(pub &'a [Painted<'b>]);

impl<'a, 'b> PaintedLine<'a, 'b> {
    pub fn text(&self) -> Text {
        let mut content = String::new();
        let mut spans = vec![];
        for painted in self.0 {
            let start = content.chars().count();
            content.push_str(&painted.text);
            spans.push((start..content.chars().count(), painted.style));
        }
        let mut text = Text::from(content);
        for (range, style) in spans {
            text = style.apply(text, range);
        }
        text
    }
    pub fn opaque(&self) -> String {
        if self.0.iter().all(|painted| painted.text.is_empty()) {
            return String::new();
        }
        serialize_text(&self.text().opaque())
    }
}

impl<'a, 'b> fmt::Display for PaintedLine<'a, 'b> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.iter().all(|painted| painted.text.is_empty()) {
            return Ok(());
        }
        write!(f, "{}", serialize_text(&self.text()))
    }
}

pub fn plain_text(line: &PaintedLine) -> String {
    line.0.iter().map(|painted| painted.text.as_str()).collect()
}

pub fn plain_width(line: &PaintedLine) -> usize {
    display_width(&plain_text(line))
}

pub fn fill_line() -> String {
    format!("{}\u{1b}[0K", serialize_text(&Text::from("").opaque()))
}

pub fn opaque_spacer(width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    serialize_text(
        &Text::from(" ".repeat(width))
            .opaque()
            .separator_color_all()
            .unbold_all(),
    )
}

fn component_text(component: &str) -> String {
    let mut params = component.split(';');
    let name = params.next().unwrap_or_default();
    if name != "text" && name != "ribbon" {
        return OTHER_COMPONENT.to_string();
    }
    let Some(payload) = params.last() else {
        return String::new();
    };
    let flags: String = payload
        .chars()
        .take_while(|c| RIBBON_FLAGS.contains(c))
        .collect();
    let payload = &payload[flags.len()..];
    let body = match payload.rfind('$') {
        Some(position) => &payload[position + 1..],
        None => payload,
    };
    let bytes: Vec<u8> = body
        .split(',')
        .filter_map(|byte| byte.parse::<u8>().ok())
        .collect();
    let content = String::from_utf8_lossy(&bytes).into_owned();
    if name == "ribbon" && !flags.contains('n') {
        format!(" {} ", content)
    } else {
        content
    }
}

pub fn visible_text(output: &str) -> String {
    let mut visible = String::new();
    let mut rest = output;
    while let Some(escape) = rest.find('\u{1b}') {
        visible.push_str(&rest[..escape]);
        let after = &rest[escape + 1..];
        if let Some(csi) = after.strip_prefix('[') {
            let end = csi
                .find(|c: char| ('\u{40}'..='\u{7e}').contains(&c))
                .map(|position| position + 1)
                .unwrap_or(csi.len());
            rest = &csi[end..];
        } else if let Some(dcs) = after.strip_prefix("Pz") {
            let end = dcs.find("\u{1b}\\").unwrap_or(dcs.len());
            visible.push_str(&component_text(&dcs[..end]));
            rest = dcs.get(end + 2..).unwrap_or("");
        } else if let Some(osc) = after.strip_prefix(']') {
            let end = osc
                .find("\u{1b}\\")
                .map(|position| position + 2)
                .or_else(|| osc.find('\u{7}').map(|position| position + 1))
                .unwrap_or(osc.len());
            rest = &osc[end..];
        } else {
            rest = after;
        }
    }
    visible.push_str(rest);
    visible
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_of_a_line_become_one_text_component() {
        let parts = [
            PaintStyle::new().fg(Ink::Emphasis(0)).bold().paint("Ctrl"),
            PaintStyle::new().fg(Ink::Base).paint(" + <"),
            PaintStyle::new().paint("x"),
        ];
        let expected = Text::from("Ctrl + <x")
            .color_range(0, 0..4)
            .unbold_range(4..8)
            .default_color_range(8..9)
            .unbold_range(8..9);
        assert_eq!(PaintedLine(&parts).to_string(), serialize_text(&expected));
        assert_eq!(
            PaintedLine(&parts).opaque(),
            serialize_text(&expected.opaque())
        );
        assert_eq!(PaintedLine(&[]).to_string(), "");
    }

    #[test]
    fn the_visible_text_skips_escapes_and_reads_components() {
        let line = format!(
            "\u{1b}[1mA\u{1b}[0m{}{}{}\u{1b}]8;;https://zellij.dev\u{1b}\\C\u{1b}]8;;\u{1b}\\\u{1b}[0K",
            serialize_text(&Text::from("日本").color_range(0, ..).opaque()),
            serialize_ribbon(&Text::from("B").selected().hovered()),
            serialize_ribbon(&Text::from("D").unpadded()),
        );
        assert_eq!(visible_text(&line), "A日本 B DC");
        let dropdown = Dropdown::new("", vec!["x".to_owned()]).serialize(0, 0, 8);
        assert_eq!(visible_text(&dropdown), OTHER_COMPONENT.to_string());
    }

    #[test]
    fn the_plain_width_counts_display_columns() {
        let parts = [
            PaintStyle::new().bold().paint("日本"),
            PaintStyle::new().paint(" a"),
        ];
        assert_eq!(plain_text(&PaintedLine(&parts)), "日本 a");
        assert_eq!(plain_width(&PaintedLine(&parts)), 6);
    }
}
