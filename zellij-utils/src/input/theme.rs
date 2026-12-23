use serde::{
    de::{Error, Visitor},
    Deserialize, Deserializer, Serialize, Serializer,
};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
};

use crate::data::{BorderStyle, BorderStyleOverride, PaletteColor, Styling};

#[derive(Debug, Default, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct UiConfig {
    pub pane_frames: FrameConfig,
}

impl UiConfig {
    pub fn merge(&self, other: UiConfig) -> Self {
        let mut merged = self.clone();
        merged.pane_frames = merged.pane_frames.merge(other.pane_frames);
        merged
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct FrameConfig {
    pub rounded_corners: bool,
    pub hide_session_name: bool,
    #[serde(default)]
    pub border_style: BorderStyleOverride,
    #[serde(default)]
    pub floating_border_style: BorderStyleOverride,
}

impl FrameConfig {
    pub fn merge(&self, other: FrameConfig) -> Self {
        let mut merged = self.clone();
        merged.rounded_corners = other.rounded_corners;
        merged.hide_session_name = other.hide_session_name;
        merged.border_style = merged.border_style.merge(&other.border_style);
        merged.floating_border_style = merged
            .floating_border_style
            .merge(&other.floating_border_style);
        merged
    }
    pub fn resolved_border_style(&self) -> BorderStyle {
        self.border_style
            .apply_to(BorderStyle::with_rounded_corners(self.rounded_corners))
    }
    pub fn resolved_floating_border_style(&self) -> BorderStyle {
        self.floating_border_style
            .apply_to(self.resolved_border_style())
    }
}

#[derive(Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Themes(HashMap<String, Theme>);

impl fmt::Debug for Themes {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut stable_sorted = BTreeMap::new();
        for (theme_name, theme) in self.0.iter() {
            stable_sorted.insert(theme_name, theme);
        }
        write!(f, "{:#?}", stable_sorted)
    }
}

impl Themes {
    pub fn from_data(theme_data: HashMap<String, Theme>) -> Self {
        Themes(theme_data)
    }
    pub fn insert(&mut self, theme_name: String, theme: Theme) {
        self.0.insert(theme_name, theme);
    }
    pub fn merge(&self, mut other: Themes) -> Self {
        let mut merged = self.clone();
        for (name, theme) in other.0.drain() {
            merged.0.insert(name, theme);
        }
        merged
    }
    pub fn get_theme(&self, theme_name: &str) -> Option<&Theme> {
        self.0.get(theme_name)
    }
    pub fn inner(&self) -> &HashMap<String, Theme> {
        &self.0
    }
    pub fn remove(&mut self, theme_name: &str) -> Option<Theme> {
        self.0.remove(theme_name)
    }
    pub fn retain(&mut self, keep: impl FnMut(&String, &mut Theme) -> bool) {
        self.0.retain(keep);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct Theme {
    pub sourced_from_external_file: bool,
    #[serde(flatten)]
    pub palette: Styling,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_colors: Option<TerminalColors>,
}

pub const TERMINAL_COLOR_NAMES: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright_black",
    "bright_red",
    "bright_green",
    "bright_yellow",
    "bright_blue",
    "bright_magenta",
    "bright_cyan",
    "bright_white",
];

#[derive(Debug, Default, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct TerminalColors([Option<PaletteColor>; 16]);

impl TerminalColors {
    pub fn get(&self, slot: usize) -> Option<PaletteColor> {
        self.0.get(slot).copied().flatten()
    }
    pub fn set(&mut self, slot: usize, color: PaletteColor) {
        self.0[slot] = Some(color);
    }
    pub fn unset(&mut self, slot: usize) {
        self.0[slot] = None;
    }
    pub fn iter(&self) -> impl Iterator<Item = Option<PaletteColor>> + '_ {
        self.0.iter().copied()
    }
    pub fn declared(&self) -> usize {
        self.0.iter().filter(|color| color.is_some()).count()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HexColor(u8, u8, u8);

impl From<HexColor> for (u8, u8, u8) {
    fn from(e: HexColor) -> (u8, u8, u8) {
        let HexColor(r, g, b) = e;
        (r, g, b)
    }
}

pub struct HexColorVisitor();

impl<'de> Visitor<'de> for HexColorVisitor {
    type Value = HexColor;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        write!(formatter, "a hex color in the format #RGB or #RRGGBB")
    }

    fn visit_str<E>(self, s: &str) -> Result<Self::Value, E>
    where
        E: Error,
    {
        if let Some(stripped) = s.strip_prefix('#') {
            return self.visit_str(stripped);
        }

        // The parsing below slices by byte indices, so anything that is not
        // pure ASCII (or has the wrong length) is rejected up front rather
        // than panicking on a multibyte character's byte boundary.
        if !s.is_ascii() || (s.len() != 3 && s.len() != 6) {
            return Err(Error::custom(
                "Hex color must be of form \"#RGB\" or \"#RRGGBB\"",
            ));
        }

        if s.len() == 3 {
            Ok(HexColor(
                u8::from_str_radix(&s[0..1], 16).map_err(E::custom)? * 0x11,
                u8::from_str_radix(&s[1..2], 16).map_err(E::custom)? * 0x11,
                u8::from_str_radix(&s[2..3], 16).map_err(E::custom)? * 0x11,
            ))
        } else {
            Ok(HexColor(
                u8::from_str_radix(&s[0..2], 16).map_err(E::custom)?,
                u8::from_str_radix(&s[2..4], 16).map_err(E::custom)?,
                u8::from_str_radix(&s[4..6], 16).map_err(E::custom)?,
            ))
        }
    }
}

impl<'de> Deserialize<'de> for HexColor {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_str(HexColorVisitor())
    }
}
impl Serialize for HexColor {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(format!("{:02X}{:02X}{:02X}", self.0, self.1, self.2).as_str())
    }
}

#[cfg(test)]
#[path = "./unit/theme_test.rs"]
mod theme_test;
