use arrayvec::ArrayString;
use std::borrow::Cow;
use std::convert::From;
use std::fmt::{self, Debug, Display, Formatter};
use std::ops::{Index, IndexMut};
use std::rc::Rc;
use unicode_width::UnicodeWidthChar;

use crate::vt_parser::ParameterGroups;
use unicode_width::UnicodeWidthStr;
use zellij_utils::data::StyleDeclaration;
use zellij_utils::data::{PaletteColor, Style};
use zellij_utils::input::command::RunCommand;

use crate::panes::alacritty_functions::parse_sgr_color;
use crate::panes::cluster_table;

pub const EMPTY_TERMINAL_CHARACTER: TerminalCharacter = TerminalCharacter {
    character: ' ',
    packed: 1,
    styles: RcCharacterStyles::Reset,
};

pub const MAX_CODE_POINTS_PER_CELL: usize = 32;
const EXTRA_TAG: u32 = 1 << 23;
const EXTRA_VALUE_MASK: u32 = EXTRA_TAG - 1;

pub const RESET_STYLES: CharacterStyles = CharacterStyles {
    foreground: Some(AnsiCode::Reset),
    background: Some(AnsiCode::Reset),
    underline_color: Some(AnsiCode::Reset),
    strike: Some(AnsiCode::Reset),
    hidden: Some(AnsiCode::Reset),
    reverse: Some(AnsiCode::Reset),
    slow_blink: Some(AnsiCode::Reset),
    fast_blink: Some(AnsiCode::Reset),
    underline: Some(AnsiCode::Reset),
    bold: Some(AnsiCode::Reset),
    dim: Some(AnsiCode::Reset),
    italic: Some(AnsiCode::Reset),
    link_anchor: Some(LinkAnchor::End),
    styled_underlines_enabled: false,
    text_sizing: None,
};

// Prefer to use RcCharacterStyles::default() where it makes sense
// as it will reduce memory usage
pub const DEFAULT_STYLES: CharacterStyles = CharacterStyles {
    foreground: None,
    background: None,
    underline_color: None,
    strike: None,
    hidden: None,
    reverse: None,
    slow_blink: None,
    fast_blink: None,
    underline: None,
    bold: None,
    dim: None,
    italic: None,
    link_anchor: None,
    styled_underlines_enabled: false,
    text_sizing: None,
};

thread_local! {
    static RC_DEFAULT_STYLES: RcCharacterStyles =
        RcCharacterStyles::Rc(Rc::new(DEFAULT_STYLES));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnsiCode {
    On,
    Reset,
    NamedColor(NamedColor),
    RgbCode((u8, u8, u8)),
    ColorIndex(u8),
    Underline(Option<AnsiStyledUnderline>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnsiStyledUnderline {
    Double,
    Undercurl,
    Underdotted,
    Underdashed,
}

impl From<PaletteColor> for AnsiCode {
    fn from(palette_color: PaletteColor) -> Self {
        match palette_color {
            PaletteColor::Rgb((r, g, b)) => AnsiCode::RgbCode((r, g, b)),
            PaletteColor::EightBit(index) => AnsiCode::ColorIndex(index),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub enum NamedColor {
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
    BrightBlack,
    BrightRed,
    BrightGreen,
    BrightYellow,
    BrightBlue,
    BrightMagenta,
    BrightCyan,
    BrightWhite,
}

impl NamedColor {
    fn to_foreground_ansi_code(self) -> String {
        let v = match self {
            NamedColor::Black => 30,
            NamedColor::Red => 31,
            NamedColor::Green => 32,
            NamedColor::Yellow => 33,
            NamedColor::Blue => 34,
            NamedColor::Magenta => 35,
            NamedColor::Cyan => 36,
            NamedColor::White => 37,
            NamedColor::BrightBlack => 90,
            NamedColor::BrightRed => 91,
            NamedColor::BrightGreen => 92,
            NamedColor::BrightYellow => 93,
            NamedColor::BrightBlue => 94,
            NamedColor::BrightMagenta => 95,
            NamedColor::BrightCyan => 96,
            NamedColor::BrightWhite => 97,
        };

        v.to_string()
    }
    fn to_background_ansi_code(self) -> String {
        let v = match self {
            NamedColor::Black => 40,
            NamedColor::Red => 41,
            NamedColor::Green => 42,
            NamedColor::Yellow => 43,
            NamedColor::Blue => 44,
            NamedColor::Magenta => 45,
            NamedColor::Cyan => 46,
            NamedColor::White => 47,
            NamedColor::BrightBlack => 100,
            NamedColor::BrightRed => 101,
            NamedColor::BrightGreen => 102,
            NamedColor::BrightYellow => 103,
            NamedColor::BrightBlue => 104,
            NamedColor::BrightMagenta => 105,
            NamedColor::BrightCyan => 106,
            NamedColor::BrightWhite => 107,
        };

        v.to_string()
    }
}

// This enum carefully only has two variants so
// enum niche optimisations can keep it at the same byte size as pointers
#[derive(Clone, Debug, PartialEq)]
pub enum RcCharacterStyles {
    Reset,
    Rc(Rc<CharacterStyles>),
}

#[cfg(target_arch = "x86_64")]
const _: [(); 8] = [(); std::mem::size_of::<RcCharacterStyles>()];

impl From<CharacterStyles> for RcCharacterStyles {
    fn from(styles: CharacterStyles) -> Self {
        if styles == RESET_STYLES {
            RcCharacterStyles::Reset
        } else {
            RcCharacterStyles::Rc(Rc::new(styles))
        }
    }
}

impl Default for RcCharacterStyles {
    fn default() -> Self {
        RC_DEFAULT_STYLES.with(|s| s.clone())
    }
}

impl std::ops::Deref for RcCharacterStyles {
    type Target = CharacterStyles;

    fn deref(&self) -> &Self::Target {
        match self {
            RcCharacterStyles::Reset => &RESET_STYLES,
            RcCharacterStyles::Rc(styles) => &*styles,
        }
    }
}

impl Display for RcCharacterStyles {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let styles: &CharacterStyles = &*self;
        Display::fmt(&styles, f)
    }
}

impl RcCharacterStyles {
    pub fn reset() -> Self {
        Self::Reset
    }

    pub fn update(&mut self, f: impl FnOnce(&mut CharacterStyles)) {
        let mut styles: CharacterStyles = **self;
        f(&mut styles);
        *self = styles.into();
    }

    pub fn update_shared(
        &mut self,
        style_cache: &mut StyleCache,
        f: impl FnOnce(&mut CharacterStyles),
    ) {
        let mut styles: CharacterStyles = **self;
        f(&mut styles);
        if styles.is_identical_to(self) {
            return;
        }
        *self = style_cache.share(styles);
    }

    pub fn ptr_eq(&self, other: &RcCharacterStyles) -> bool {
        match (self, other) {
            (RcCharacterStyles::Reset, RcCharacterStyles::Reset) => true,
            (RcCharacterStyles::Rc(own), RcCharacterStyles::Rc(other)) => Rc::ptr_eq(own, other),
            _ => false,
        }
    }
}

const SHARED_STYLE_SLOTS: usize = 512;

#[derive(Debug, Default, Clone)]
pub struct StyleCache {
    shared: Vec<Option<(u64, Rc<CharacterStyles>)>>,
    sgr_memo: Vec<Option<SgrMemo>>,
}

const SGR_MEMO_SLOTS: usize = 64;
const SGR_KEY_LEN: usize = 24;
const SGR_BYTES_KEY_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
enum SgrKey {
    Groups { len: u8, values: [u16; SGR_KEY_LEN] },
    Bytes { len: u8, words: [u64; 2] },
}

impl SgrKey {
    fn of(params: &crate::vt_parser::Parameters) -> Option<Self> {
        let mut values = [0; SGR_KEY_LEN];
        let mut at = 0;
        for param in params.iter() {
            if at + 1 + param.len() > SGR_KEY_LEN {
                return None;
            }
            values[at] = param.len() as u16;
            values[at + 1..at + 1 + param.len()].copy_from_slice(param);
            at += 1 + param.len();
        }
        Some(SgrKey::Groups {
            len: at as u8,
            values,
        })
    }

    #[inline]
    fn of_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > SGR_BYTES_KEY_LEN {
            return None;
        }
        let mut padded = [0u8; SGR_BYTES_KEY_LEN];
        padded[..bytes.len()].copy_from_slice(bytes);
        let (low, high) = padded.split_at(8);
        Some(SgrKey::Bytes {
            len: bytes.len() as u8,
            words: [
                u64::from_le_bytes(low.try_into().unwrap_or([0; 8])),
                u64::from_le_bytes(high.try_into().unwrap_or([0; 8])),
            ],
        })
    }
}

#[derive(Debug, Clone)]
struct SgrMemo {
    input: RcCharacterStyles,
    key: SgrKey,
    output: RcCharacterStyles,
}

fn styles_address(styles: &RcCharacterStyles) -> usize {
    match styles {
        RcCharacterStyles::Reset => 0,
        RcCharacterStyles::Rc(rc) => Rc::as_ptr(rc) as usize,
    }
}

fn sgr_slot(styles: &RcCharacterStyles, key: &SgrKey) -> usize {
    let mut hash = (styles_address(styles) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    match key {
        SgrKey::Groups { len, values } => {
            for value in &values[..*len as usize] {
                hash = (hash ^ *value as u64).wrapping_mul(0x100_0000_01B3);
            }
        },
        SgrKey::Bytes { len, words } => {
            hash ^= words[0].wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
                ^ words[1].rotate_left(29)
                ^ *len as u64;
        },
    }
    (hash.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as usize % SGR_MEMO_SLOTS
}

fn code_key(code: Option<AnsiCode>) -> u64 {
    match code {
        None => 0,
        Some(AnsiCode::On) => 1,
        Some(AnsiCode::Reset) => 2,
        Some(AnsiCode::NamedColor(color)) => 3 | (color as u64) << 8,
        Some(AnsiCode::RgbCode((r, g, b))) => {
            4 | (r as u64) << 8 | (g as u64) << 16 | (b as u64) << 24
        },
        Some(AnsiCode::ColorIndex(index)) => 5 | (index as u64) << 8,
        Some(AnsiCode::Underline(None)) => 6,
        Some(AnsiCode::Underline(Some(style))) => 7 | (style as u64) << 8,
    }
}

fn style_fingerprint(styles: &CharacterStyles) -> u64 {
    code_key(styles.foreground)
        ^ code_key(styles.background).rotate_left(32)
        ^ code_key(styles.bold).rotate_left(5)
        ^ code_key(styles.underline).rotate_left(13)
}

impl StyleCache {
    pub fn apply_sgr(
        &mut self,
        styles: &mut RcCharacterStyles,
        params: &crate::vt_parser::Parameters,
    ) {
        let Some(key) = SgrKey::of(params) else {
            styles.update_shared(self, |s| s.add_style_from_ansi_params(&mut params.iter()));
            return;
        };
        self.apply_sgr_memoized(styles, key, || *params);
    }

    pub fn apply_sgr_bytes(&mut self, styles: &mut RcCharacterStyles, parameter_bytes: &[u8]) {
        let Some(key) = SgrKey::of_bytes(parameter_bytes) else {
            let params = crate::vt_parser::Parameters::from_parameter_bytes(parameter_bytes);
            return self.apply_sgr(styles, &params);
        };
        self.apply_sgr_memoized(styles, key, || {
            crate::vt_parser::Parameters::from_parameter_bytes(parameter_bytes)
        });
    }

    #[inline]
    fn apply_sgr_memoized(
        &mut self,
        styles: &mut RcCharacterStyles,
        key: SgrKey,
        params: impl FnOnce() -> crate::vt_parser::Parameters,
    ) {
        let slot = sgr_slot(styles, &key);
        if let Some(Some(memo)) = self.sgr_memo.get(slot) {
            if memo.key == key && memo.input.ptr_eq(styles) {
                *styles = memo.output.clone();
                return;
            }
        }
        let input = styles.clone();
        let params = params();
        styles.update_shared(self, |s| s.add_style_from_ansi_params(&mut params.iter()));
        if self.sgr_memo.is_empty() {
            self.sgr_memo = vec![None; SGR_MEMO_SLOTS];
        }
        self.sgr_memo[slot] = Some(SgrMemo {
            input,
            key,
            output: styles.clone(),
        });
    }

    pub fn share(&mut self, styles: CharacterStyles) -> RcCharacterStyles {
        if styles == RESET_STYLES {
            return RcCharacterStyles::Reset;
        }
        let fingerprint = style_fingerprint(&styles);
        let first = (fingerprint.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as usize
            % SHARED_STYLE_SLOTS
            & !1;
        for slot in [first, first + 1] {
            if let Some(Some((key, existing))) = self.shared.get(slot) {
                if *key == fingerprint && styles.is_identical_to(existing) {
                    return RcCharacterStyles::Rc(existing.clone());
                }
            }
        }
        if self.shared.is_empty() {
            self.shared = vec![None; SHARED_STYLE_SLOTS];
        }
        let in_use = |entry: &Option<(u64, Rc<CharacterStyles>)>| match entry {
            Some((_, existing)) => Rc::strong_count(existing) > 1,
            None => false,
        };
        let slot = if !in_use(&self.shared[first]) {
            first
        } else if !in_use(&self.shared[first + 1]) {
            first + 1
        } else {
            first + (fingerprint >> 63) as usize
        };
        let shared = Rc::new(styles);
        self.shared[slot] = Some((fingerprint, shared.clone()));
        RcCharacterStyles::Rc(shared)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CharacterStyles {
    pub foreground: Option<AnsiCode>,
    pub background: Option<AnsiCode>,
    pub underline_color: Option<AnsiCode>,
    pub strike: Option<AnsiCode>,
    pub hidden: Option<AnsiCode>,
    pub reverse: Option<AnsiCode>,
    pub slow_blink: Option<AnsiCode>,
    pub fast_blink: Option<AnsiCode>,
    pub underline: Option<AnsiCode>,
    pub bold: Option<AnsiCode>,
    pub dim: Option<AnsiCode>,
    pub italic: Option<AnsiCode>,
    pub link_anchor: Option<LinkAnchor>,
    pub styled_underlines_enabled: bool,
    /// Kitty's OSC 66 text sizing metadata for this character.
    ///
    /// This is not an SGR style and is intentionally ignored by `Display`; the
    /// output serializer wraps the character in OSC 66 directly.
    pub text_sizing: Option<TextSizing>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSizing {
    scale: u8,
    width: u8,
    numerator: u8,
    denominator: u8,
    vertical_alignment: u8,
    horizontal_alignment: u8,
}

impl TextSizing {
    pub fn parse(metadata: &str) -> Option<Self> {
        let mut sizing = TextSizing {
            scale: 1,
            width: 0,
            numerator: 0,
            denominator: 0,
            vertical_alignment: 0,
            horizontal_alignment: 0,
        };
        for entry in metadata.split(':').filter(|entry| !entry.is_empty()) {
            let (key, value) = entry.split_once('=')?;
            let value = value.parse::<u8>().ok()?;
            match key {
                "s" if (1..=7).contains(&value) => sizing.scale = value,
                "w" if value <= 7 => sizing.width = value,
                "n" if value <= 15 => sizing.numerator = value,
                "d" if value <= 15 => sizing.denominator = value,
                "v" if value <= 2 => sizing.vertical_alignment = value,
                "h" if value <= 2 => sizing.horizontal_alignment = value,
                _ => return None,
            }
        }
        if sizing.denominator == 0 {
            if sizing.numerator != 0 {
                return None;
            }
        } else if sizing.numerator >= sizing.denominator {
            return None;
        }
        Some(sizing)
    }

    pub fn width_is_explicit(self) -> bool {
        self.width != 0
    }

    pub fn cell_width(self, character: char) -> usize {
        let unscaled_width = if self.width == 0 {
            character.width().unwrap_or(0)
        } else {
            self.width as usize
        };
        unscaled_width * self.scale as usize
    }
}

impl Display for TextSizing {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let mut separator = "";
        macro_rules! write_value {
            ($key:literal, $value:expr) => {
                if $value != 0 {
                    write!(f, "{}{}={}", separator, $key, $value)?;
                    separator = ":";
                }
            };
        }
        if self.scale != 1 {
            write_value!("s", self.scale);
        }
        write_value!("w", self.width);
        write_value!("n", self.numerator);
        write_value!("d", self.denominator);
        write_value!("v", self.vertical_alignment);
        write_value!("h", self.horizontal_alignment);
        let _ = separator;
        Ok(())
    }
}

impl PartialEq for CharacterStyles {
    fn eq(&self, other: &Self) -> bool {
        self.foreground == other.foreground
            && self.background == other.background
            && self.underline_color == other.underline_color
            && self.strike == other.strike
            && self.hidden == other.hidden
            && self.reverse == other.reverse
            && self.slow_blink == other.slow_blink
            && self.fast_blink == other.fast_blink
            && self.underline == other.underline
            && self.bold == other.bold
            && self.dim == other.dim
            && self.italic == other.italic
            && self.link_anchor == other.link_anchor
            && self.text_sizing == other.text_sizing
    }
}

impl CharacterStyles {
    fn is_identical_to(&self, other: &CharacterStyles) -> bool {
        self == other && self.styled_underlines_enabled == other.styled_underlines_enabled
    }
    pub fn foreground(mut self, foreground_code: Option<AnsiCode>) -> Self {
        self.foreground = foreground_code;
        self
    }
    pub fn background(mut self, background_code: Option<AnsiCode>) -> Self {
        self.background = background_code;
        self
    }
    pub fn underline_color(mut self, underline_color_code: Option<AnsiCode>) -> Self {
        self.underline_color = underline_color_code;
        self
    }
    pub fn bold(mut self, bold_code: Option<AnsiCode>) -> Self {
        self.bold = bold_code;
        self
    }
    pub fn dim(mut self, dim_code: Option<AnsiCode>) -> Self {
        self.dim = dim_code;
        self
    }
    pub fn italic(mut self, italic_code: Option<AnsiCode>) -> Self {
        self.italic = italic_code;
        self
    }
    pub fn underline(mut self, underline_code: Option<AnsiCode>) -> Self {
        self.underline = underline_code;
        self
    }
    pub fn blink_slow(mut self, slow_blink_code: Option<AnsiCode>) -> Self {
        self.slow_blink = slow_blink_code;
        self
    }
    pub fn blink_fast(mut self, fast_blink_code: Option<AnsiCode>) -> Self {
        self.fast_blink = fast_blink_code;
        self
    }
    pub fn reverse(mut self, reverse_code: Option<AnsiCode>) -> Self {
        self.reverse = reverse_code;
        self
    }
    pub fn hidden(mut self, hidden_code: Option<AnsiCode>) -> Self {
        self.hidden = hidden_code;
        self
    }
    pub fn strike(mut self, strike_code: Option<AnsiCode>) -> Self {
        self.strike = strike_code;
        self
    }
    pub fn link_anchor(mut self, link_anchor: Option<LinkAnchor>) -> Self {
        self.link_anchor = link_anchor;
        self
    }
    pub fn enable_styled_underlines(mut self, enabled: bool) -> Self {
        self.styled_underlines_enabled = enabled;
        self
    }
    pub fn clear(&mut self) {
        self.foreground = None;
        self.background = None;
        self.underline_color = None;
        self.strike = None;
        self.hidden = None;
        self.reverse = None;
        self.slow_blink = None;
        self.fast_blink = None;
        self.underline = None;
        self.bold = None;
        self.dim = None;
        self.italic = None;
        self.link_anchor = None;
        self.text_sizing = None;
    }
    pub fn update_and_return_diff(
        &mut self,
        new_styles: &CharacterStyles,
        changed_colors: Option<[Option<AnsiCode>; 256]>,
    ) -> Option<CharacterStyles> {
        if self == new_styles && changed_colors.is_none() {
            return None;
        }

        if *new_styles == RESET_STYLES {
            *self = RESET_STYLES.enable_styled_underlines(self.styled_underlines_enabled);
            return Some(RESET_STYLES.enable_styled_underlines(self.styled_underlines_enabled));
        }

        // create diff from all changed styles
        let mut diff = DEFAULT_STYLES.enable_styled_underlines(self.styled_underlines_enabled);

        if self.foreground != new_styles.foreground {
            diff.foreground = new_styles.foreground;
        }
        if self.background != new_styles.background {
            diff.background = new_styles.background;
        }
        if self.underline_color != new_styles.underline_color {
            diff.underline_color = new_styles.underline_color;
        }
        if self.strike != new_styles.strike {
            diff.strike = new_styles.strike;
        }
        if self.hidden != new_styles.hidden {
            diff.hidden = new_styles.hidden;
        }
        if self.reverse != new_styles.reverse {
            diff.reverse = new_styles.reverse;
        }
        if self.slow_blink != new_styles.slow_blink {
            diff.slow_blink = new_styles.slow_blink;
        }
        if self.fast_blink != new_styles.fast_blink {
            diff.fast_blink = new_styles.fast_blink;
        }
        if self.underline != new_styles.underline {
            diff.underline = new_styles.underline;
        }
        if self.bold != new_styles.bold {
            diff.bold = new_styles.bold;
        }
        if self.dim != new_styles.dim {
            diff.dim = new_styles.dim;
        }
        if self.italic != new_styles.italic {
            diff.italic = new_styles.italic;
        }
        if self.link_anchor != new_styles.link_anchor {
            diff.link_anchor = new_styles.link_anchor;
        }

        // apply new styles
        *self = new_styles.enable_styled_underlines(self.styled_underlines_enabled);

        if let Some(changed_colors) = changed_colors {
            if let Some(AnsiCode::ColorIndex(color_index)) = diff.foreground {
                if let Some(changed_color) = changed_colors[color_index as usize] {
                    diff.foreground = Some(changed_color);
                }
            }
            if let Some(AnsiCode::ColorIndex(color_index)) = diff.background {
                if let Some(changed_color) = changed_colors[color_index as usize] {
                    diff.background = Some(changed_color);
                }
            }
        }
        Some(diff)
    }
    fn reset_ansi(&mut self) {
        self.foreground = Some(AnsiCode::Reset);
        self.background = Some(AnsiCode::Reset);
        self.underline_color = Some(AnsiCode::Reset);
        self.bold = Some(AnsiCode::Reset);
        self.dim = Some(AnsiCode::Reset);
        self.italic = Some(AnsiCode::Reset);
        self.underline = Some(AnsiCode::Reset);
        self.slow_blink = Some(AnsiCode::Reset);
        self.fast_blink = Some(AnsiCode::Reset);
        self.reverse = Some(AnsiCode::Reset);
        self.hidden = Some(AnsiCode::Reset);
        self.strike = Some(AnsiCode::Reset);
        // Deliberately don't end link anchor
    }
    pub fn add_style_from_ansi_params(&mut self, params: &mut ParameterGroups) {
        while let Some(param) = params.next() {
            match param {
                [] | [0] => self.reset_ansi(),
                [1] => *self = self.bold(Some(AnsiCode::On)),
                [2] => *self = self.dim(Some(AnsiCode::On)),
                [3] => *self = self.italic(Some(AnsiCode::On)),
                [4, 0] => *self = self.underline(Some(AnsiCode::Reset)),
                [4, 1] => *self = self.underline(Some(AnsiCode::Underline(None))),
                [4, 2] => {
                    *self =
                        self.underline(Some(AnsiCode::Underline(Some(AnsiStyledUnderline::Double))))
                },
                [4, 3] => {
                    *self = self.underline(Some(AnsiCode::Underline(Some(
                        AnsiStyledUnderline::Undercurl,
                    ))))
                },
                [4, 4] => {
                    *self = self.underline(Some(AnsiCode::Underline(Some(
                        AnsiStyledUnderline::Underdotted,
                    ))))
                },
                [4, 5] => {
                    *self = self.underline(Some(AnsiCode::Underline(Some(
                        AnsiStyledUnderline::Underdashed,
                    ))))
                },
                [4] => *self = self.underline(Some(AnsiCode::Underline(None))),
                [5] => *self = self.blink_slow(Some(AnsiCode::On)),
                [6] => *self = self.blink_fast(Some(AnsiCode::On)),
                [7] => *self = self.reverse(Some(AnsiCode::On)),
                [8] => *self = self.hidden(Some(AnsiCode::On)),
                [9] => *self = self.strike(Some(AnsiCode::On)),
                [21] => *self = self.bold(Some(AnsiCode::Reset)),
                [22] => {
                    *self = self.bold(Some(AnsiCode::Reset));
                    *self = self.dim(Some(AnsiCode::Reset));
                },
                [23] => *self = self.italic(Some(AnsiCode::Reset)),
                [24] => *self = self.underline(Some(AnsiCode::Reset)),
                [25] => {
                    *self = self.blink_slow(Some(AnsiCode::Reset));
                    *self = self.blink_fast(Some(AnsiCode::Reset));
                },
                [27] => *self = self.reverse(Some(AnsiCode::Reset)),
                [28] => *self = self.hidden(Some(AnsiCode::Reset)),
                [29] => *self = self.strike(Some(AnsiCode::Reset)),
                [30] => *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::Black))),
                [31] => *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::Red))),
                [32] => *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::Green))),
                [33] => *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::Yellow))),
                [34] => *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::Blue))),
                [35] => *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::Magenta))),
                [36] => *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::Cyan))),
                [37] => *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::White))),
                [38] => {
                    let mut iter = params.map(|param| param[0]);
                    if let Some(ansi_code) = parse_sgr_color(&mut iter) {
                        *self = self.foreground(Some(ansi_code));
                    }
                },
                [38, params @ ..] => {
                    let rgb_start = if params.len() > 4 { 2 } else { 1 };
                    let rgb_iter = params[rgb_start..].iter().copied();
                    let mut iter = std::iter::once(params[0]).chain(rgb_iter);
                    if let Some(ansi_code) = parse_sgr_color(&mut iter) {
                        *self = self.foreground(Some(ansi_code));
                    }
                },
                [39] => *self = self.foreground(Some(AnsiCode::Reset)),
                [40] => *self = self.background(Some(AnsiCode::NamedColor(NamedColor::Black))),
                [41] => *self = self.background(Some(AnsiCode::NamedColor(NamedColor::Red))),
                [42] => *self = self.background(Some(AnsiCode::NamedColor(NamedColor::Green))),
                [43] => *self = self.background(Some(AnsiCode::NamedColor(NamedColor::Yellow))),
                [44] => *self = self.background(Some(AnsiCode::NamedColor(NamedColor::Blue))),
                [45] => *self = self.background(Some(AnsiCode::NamedColor(NamedColor::Magenta))),
                [46] => *self = self.background(Some(AnsiCode::NamedColor(NamedColor::Cyan))),
                [47] => *self = self.background(Some(AnsiCode::NamedColor(NamedColor::White))),
                [48] => {
                    let mut iter = params.map(|param| param[0]);
                    if let Some(ansi_code) = parse_sgr_color(&mut iter) {
                        *self = self.background(Some(ansi_code));
                    }
                },
                [48, params @ ..] => {
                    let rgb_start = if params.len() > 4 { 2 } else { 1 };
                    let rgb_iter = params[rgb_start..].iter().copied();
                    let mut iter = std::iter::once(params[0]).chain(rgb_iter);
                    if let Some(ansi_code) = parse_sgr_color(&mut iter) {
                        *self = self.background(Some(ansi_code));
                    }
                },
                [49] => *self = self.background(Some(AnsiCode::Reset)),
                [58] => {
                    let mut iter = params.map(|param| param[0]);
                    if let Some(ansi_code) = parse_sgr_color(&mut iter) {
                        *self = self.underline_color(Some(ansi_code));
                    }
                },
                [58, params @ ..] => {
                    let rgb_start = if params.len() > 4 { 2 } else { 1 };
                    let rgb_iter = params[rgb_start..].iter().copied();
                    let mut iter = std::iter::once(params[0]).chain(rgb_iter);
                    if let Some(ansi_code) = parse_sgr_color(&mut iter) {
                        *self = self.underline_color(Some(ansi_code));
                    }
                },
                [59] => *self = self.underline_color(Some(AnsiCode::Reset)),
                [90] => {
                    *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::BrightBlack)))
                },
                [91] => *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::BrightRed))),
                [92] => {
                    *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::BrightGreen)))
                },
                [93] => {
                    *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::BrightYellow)))
                },
                [94] => *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::BrightBlue))),
                [95] => {
                    *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::BrightMagenta)))
                },
                [96] => *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::BrightCyan))),
                [97] => {
                    *self = self.foreground(Some(AnsiCode::NamedColor(NamedColor::BrightWhite)))
                },
                [100] => {
                    *self = self.background(Some(AnsiCode::NamedColor(NamedColor::BrightBlack)))
                },
                [101] => *self = self.background(Some(AnsiCode::NamedColor(NamedColor::BrightRed))),
                [102] => {
                    *self = self.background(Some(AnsiCode::NamedColor(NamedColor::BrightGreen)))
                },
                [103] => {
                    *self = self.background(Some(AnsiCode::NamedColor(NamedColor::BrightYellow)))
                },
                [104] => {
                    *self = self.background(Some(AnsiCode::NamedColor(NamedColor::BrightBlue)))
                },
                [105] => {
                    *self = self.background(Some(AnsiCode::NamedColor(NamedColor::BrightMagenta)))
                },
                [106] => {
                    *self = self.background(Some(AnsiCode::NamedColor(NamedColor::BrightCyan)))
                },
                [107] => {
                    *self = self.background(Some(AnsiCode::NamedColor(NamedColor::BrightWhite)))
                },
                _ => {
                    return;
                },
            }
        }
    }
}

impl Display for CharacterStyles {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if self.foreground == Some(AnsiCode::Reset)
            && self.background == Some(AnsiCode::Reset)
            && self.underline_color == Some(AnsiCode::Reset)
            && self.strike == Some(AnsiCode::Reset)
            && self.hidden == Some(AnsiCode::Reset)
            && self.reverse == Some(AnsiCode::Reset)
            && self.fast_blink == Some(AnsiCode::Reset)
            && self.slow_blink == Some(AnsiCode::Reset)
            && self.underline == Some(AnsiCode::Reset)
            && self.bold == Some(AnsiCode::Reset)
            && self.dim == Some(AnsiCode::Reset)
            && self.italic == Some(AnsiCode::Reset)
        {
            write!(f, "\u{1b}[m")?; // reset all
            return Ok(());
        }
        if let Some(ansi_code) = self.foreground {
            match ansi_code {
                AnsiCode::RgbCode((r, g, b)) => {
                    write!(f, "\u{1b}[38;2;{};{};{}m", r, g, b)?;
                },
                AnsiCode::ColorIndex(color_index) => {
                    write!(f, "\u{1b}[38;5;{}m", color_index)?;
                },
                AnsiCode::Reset => {
                    write!(f, "\u{1b}[39m")?;
                },
                AnsiCode::NamedColor(named_color) => {
                    write!(f, "\u{1b}[{}m", named_color.to_foreground_ansi_code())?;
                },
                _ => {},
            }
        };
        if let Some(ansi_code) = self.background {
            match ansi_code {
                AnsiCode::RgbCode((r, g, b)) => {
                    write!(f, "\u{1b}[48;2;{};{};{}m", r, g, b)?;
                },
                AnsiCode::ColorIndex(color_index) => {
                    write!(f, "\u{1b}[48;5;{}m", color_index)?;
                },
                AnsiCode::Reset => {
                    write!(f, "\u{1b}[49m")?;
                },
                AnsiCode::NamedColor(named_color) => {
                    write!(f, "\u{1b}[{}m", named_color.to_background_ansi_code())?;
                },
                _ => {},
            }
        }
        if self.styled_underlines_enabled {
            if let Some(ansi_code) = self.underline_color {
                match ansi_code {
                    AnsiCode::RgbCode((r, g, b)) => {
                        write!(f, "\u{1b}[58:2::{}:{}:{}m", r, g, b)?;
                    },
                    AnsiCode::ColorIndex(color_index) => {
                        write!(f, "\u{1b}[58:5:{}m", color_index)?;
                    },
                    AnsiCode::Reset => {
                        write!(f, "\u{1b}[59m")?;
                    },
                    _ => {},
                }
            };
        }
        if let Some(ansi_code) = self.strike {
            match ansi_code {
                AnsiCode::On => {
                    write!(f, "\u{1b}[9m")?;
                },
                AnsiCode::Reset => {
                    write!(f, "\u{1b}[29m")?;
                },
                _ => {},
            }
        }
        if let Some(ansi_code) = self.hidden {
            match ansi_code {
                AnsiCode::On => {
                    write!(f, "\u{1b}[8m")?;
                },
                AnsiCode::Reset => {
                    write!(f, "\u{1b}[28m")?;
                },
                _ => {},
            }
        }
        if let Some(ansi_code) = self.reverse {
            match ansi_code {
                AnsiCode::On => {
                    write!(f, "\u{1b}[7m")?;
                },
                AnsiCode::Reset => {
                    write!(f, "\u{1b}[27m")?;
                },
                _ => {},
            }
        }
        if self.fast_blink == Some(AnsiCode::Reset) || self.slow_blink == Some(AnsiCode::Reset) {
            write!(f, "\u{1b}[25m")?;
        }
        if self.fast_blink == Some(AnsiCode::On) {
            write!(f, "\u{1b}[6m")?;
        }
        if self.slow_blink == Some(AnsiCode::On) {
            write!(f, "\u{1b}[5m")?;
        }
        if let Some(ansi_code) = self.bold {
            match ansi_code {
                AnsiCode::On => {
                    write!(f, "\u{1b}[1m")?;
                },
                AnsiCode::Reset => {
                    write!(f, "\u{1b}[22m")?;
                },
                _ => {},
            }
        }
        if let Some(ansi_code) = self.underline {
            match ansi_code {
                AnsiCode::Underline(None) => {
                    write!(f, "\u{1b}[4m")?;
                },
                AnsiCode::Underline(Some(styled)) => {
                    if self.styled_underlines_enabled {
                        match styled {
                            AnsiStyledUnderline::Double => {
                                write!(f, "\u{1b}[4:2m")?;
                            },
                            AnsiStyledUnderline::Undercurl => {
                                write!(f, "\u{1b}[4:3m")?;
                            },
                            AnsiStyledUnderline::Underdotted => {
                                write!(f, "\u{1b}[4:4m")?;
                            },
                            AnsiStyledUnderline::Underdashed => {
                                write!(f, "\u{1b}[4:5m")?;
                            },
                        }
                    }
                },
                AnsiCode::Reset => {
                    write!(f, "\u{1b}[24m")?;
                },
                _ => {},
            }
        }

        if let Some(ansi_code) = self.dim {
            match ansi_code {
                AnsiCode::On => {
                    write!(f, "\u{1b}[2m")?;
                },
                AnsiCode::Reset => {
                    write!(f, "\u{1b}[22m")?;
                    // ⬑ this SGR also clears bold, so reapply it
                    if let Some(AnsiCode::On) = self.bold {
                        write!(f, "\u{1b}[1m")?;
                    }
                },
                _ => {},
            }
        }
        if let Some(ansi_code) = self.italic {
            match ansi_code {
                AnsiCode::On => {
                    write!(f, "\u{1b}[3m")?;
                },
                AnsiCode::Reset => {
                    write!(f, "\u{1b}[23m")?;
                },
                _ => {},
            }
        };
        Ok(())
    }
}

impl From<StyleDeclaration> for CharacterStyles {
    fn from(declaration: StyleDeclaration) -> Self {
        RESET_STYLES.foreground(Some(declaration.base.into()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LinkAnchor {
    Start(u16),
    End,
}

#[derive(Clone, Copy, Debug)]
pub enum CharsetIndex {
    G0,
    G1,
    G2,
    G3,
}

impl Default for CharsetIndex {
    fn default() -> Self {
        CharsetIndex::G0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StandardCharset {
    Ascii,
    UK,
    SpecialCharacterAndLineDrawing,
}

impl Default for StandardCharset {
    fn default() -> Self {
        StandardCharset::Ascii
    }
}

impl StandardCharset {
    /// Switch/Map character to the active charset. Ascii is the common case and
    /// for that we want to do as little as possible.
    #[inline]
    pub fn map(self, c: char) -> char {
        match self {
            StandardCharset::Ascii => c,
            StandardCharset::UK => match c {
                '#' => '£',
                _ => c,
            },
            StandardCharset::SpecialCharacterAndLineDrawing => match c {
                '`' => '◆',
                'a' => '▒',
                'b' => '␉',
                'c' => '␌',
                'd' => '␍',
                'e' => '␊',
                'f' => '°',
                'g' => '±',
                'h' => '␤',
                'i' => '␋',
                'j' => '┘',
                'k' => '┐',
                'l' => '┌',
                'm' => '└',
                'n' => '┼',
                'o' => '⎺',
                'p' => '⎻',
                'q' => '─',
                'r' => '⎼',
                's' => '⎽',
                't' => '├',
                'u' => '┤',
                'v' => '┴',
                'w' => '┬',
                'x' => '│',
                'y' => '≤',
                'z' => '≥',
                '{' => 'π',
                '|' => '≠',
                '}' => '£',
                '~' => '·',
                _ => c,
            },
        }
    }
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Charsets([StandardCharset; 4]);

impl Index<CharsetIndex> for Charsets {
    type Output = StandardCharset;

    fn index(&self, index: CharsetIndex) -> &StandardCharset {
        &self.0[index as usize]
    }
}

impl IndexMut<CharsetIndex> for Charsets {
    fn index_mut(&mut self, index: CharsetIndex) -> &mut StandardCharset {
        &mut self.0[index as usize]
    }
}

#[derive(Clone, Copy, Debug)]
pub enum CursorShape {
    Initial,
    Block,
    BlinkingBlock,
    Underline,
    BlinkingUnderline,
    Beam,
    BlinkingBeam,
}

impl CursorShape {
    pub fn get_csi_str(&self) -> &str {
        match self {
            CursorShape::Initial => "\u{1b}[0 q",
            CursorShape::Block => "\u{1b}[2 q",
            CursorShape::BlinkingBlock => "\u{1b}[1 q",
            CursorShape::Underline => "\u{1b}[4 q",
            CursorShape::BlinkingUnderline => "\u{1b}[3 q",
            CursorShape::Beam => "\u{1b}[6 q",
            CursorShape::BlinkingBeam => "\u{1b}[5 q",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Cursor {
    pub x: usize,
    pub y: usize,
    pub pending_styles: RcCharacterStyles,
    pub charsets: Charsets,
    shape: CursorShape,
}

impl Cursor {
    pub fn new(x: usize, y: usize, styled_underlines: bool) -> Self {
        Cursor {
            x,
            y,
            pending_styles: RESET_STYLES
                .enable_styled_underlines(styled_underlines)
                .into(),
            charsets: Default::default(),
            shape: CursorShape::Initial,
        }
    }
    pub fn change_shape(&mut self, shape: CursorShape) {
        self.shape = shape;
    }
    pub fn get_shape(&self) -> CursorShape {
        self.shape
    }
}

pub struct TerminalCharacter {
    pub character: char,
    pub styles: RcCharacterStyles,
    // Width and any code points attached after `character`, packed into one u32 so the cell
    // stays 16 bytes:
    //
    //   bits 0..8   width in columns (0-255), see `width()`
    //   bits 8..32  the "extra" value, see `extra_value()` and `attached()`:
    //     0                        nothing attached; the cell is just `character`
    //     bit 31 (EXTRA_TAG) clear one attached code point, stored as its scalar value
    //                              (fits, since code points need at most 21 bits)
    //     bit 31 (EXTRA_TAG) set   two or more attached code points; bits 8..31 are an id
    //                              into `cluster_table`, which holds their text and a
    //                              reference count (bumped on clone, released on drop)
    //
    // So `packed > 0xff` means "has attached code points", and the cell's full text is
    // `character` followed by the inline code point or the table entry.
    packed: u32,
}

#[cfg(target_arch = "x86_64")]
const _: [(); 16] = [(); std::mem::size_of::<TerminalCharacter>()];

enum Attached {
    None,
    Inline(char),
    Table(u32),
}

impl Clone for TerminalCharacter {
    #[inline]
    fn clone(&self) -> Self {
        if self.is_tagged() {
            cluster_table::retain(self.extra_value() & EXTRA_VALUE_MASK);
        }
        TerminalCharacter {
            character: self.character,
            styles: self.styles.clone(),
            packed: self.packed,
        }
    }
}

impl Drop for TerminalCharacter {
    #[inline]
    fn drop(&mut self) {
        if self.is_tagged() {
            cluster_table::release(self.extra_value() & EXTRA_VALUE_MASK);
        }
    }
}

impl PartialEq for TerminalCharacter {
    fn eq(&self, other: &Self) -> bool {
        self.character == other.character
            && self.packed == other.packed
            && self.styles == other.styles
    }
}

impl TerminalCharacter {
    pub fn shares_styles_with(&self, other: &TerminalCharacter) -> bool {
        self.styles.ptr_eq(&other.styles)
    }
    pub fn copy_glyph_from(&mut self, other: &TerminalCharacter) {
        if other.is_tagged() {
            cluster_table::retain(other.extra_value() & EXTRA_VALUE_MASK);
        }
        if self.is_tagged() {
            cluster_table::release(self.extra_value() & EXTRA_VALUE_MASK);
        }
        self.character = other.character;
        self.packed = other.packed;
    }

    #[inline]
    pub fn copy_plain_glyph(&mut self, character: char, width: u8) {
        if self.is_tagged() {
            cluster_table::release(self.extra_value() & EXTRA_VALUE_MASK);
        }
        self.character = character;
        self.packed = width as u32;
    }

    #[inline]
    pub fn new(character: char) -> Self {
        Self::new_styled(character, Default::default())
    }

    #[inline]
    pub fn new_styled(character: char, styles: RcCharacterStyles) -> Self {
        TerminalCharacter {
            character,
            styles,
            packed: character.width().unwrap_or(0) as u32 & 0xff,
        }
    }

    #[inline]
    pub fn append_plain_ascii(
        columns: &mut Vec<TerminalCharacter>,
        run: &[u8],
        styles: &RcCharacterStyles,
    ) {
        let count = run.len();
        if columns.capacity() - columns.len() < count {
            columns.reserve(count);
        }
        let start = columns.len();
        unsafe {
            let destination = columns.as_mut_ptr().add(start);
            let mut index = 0;
            while index < count {
                destination.add(index).write(TerminalCharacter {
                    character: *run.get_unchecked(index) as char,
                    styles: std::ptr::read(styles),
                    packed: 1,
                });
                index += 1;
            }
            if let RcCharacterStyles::Rc(shared) = styles {
                let pointer = Rc::as_ptr(shared);
                for _ in 0..count {
                    Rc::increment_strong_count(pointer);
                }
            }
            columns.set_len(start + count);
        }
    }

    #[inline]
    pub fn new_with_width(character: char, width: u8, styles: RcCharacterStyles) -> Self {
        TerminalCharacter {
            character,
            styles,
            packed: width as u32,
        }
    }

    pub fn from_cluster(cluster: &str, width: usize, styles: RcCharacterStyles) -> Option<Self> {
        let mut chars = cluster.chars();
        let first = chars.next()?;
        let mut cell = TerminalCharacter {
            character: first,
            styles,
            packed: width.min(u8::MAX as usize) as u32,
        };
        for c in chars {
            if !cell.attach(c) {
                break;
            }
        }
        Some(cell)
    }

    #[inline]
    pub fn new_singlewidth(character: char) -> Self {
        Self::new_singlewidth_styled(character, Default::default())
    }

    #[inline]
    pub fn new_singlewidth_styled(character: char, styles: RcCharacterStyles) -> Self {
        TerminalCharacter {
            character,
            styles,
            packed: 1,
        }
    }

    #[inline]
    pub fn width(&self) -> usize {
        (self.packed & 0xff) as usize
    }

    pub(crate) fn set_width(&mut self, width: u8) {
        self.packed = (self.packed & !0xff) | width as u32;
    }

    #[inline]
    fn is_tagged(&self) -> bool {
        self.packed & 0x8000_0000 != 0
    }

    #[inline]
    fn extra_value(&self) -> u32 {
        self.packed >> 8
    }

    #[inline]
    fn set_extra_value(&mut self, value: u32) {
        self.packed = (self.packed & 0xff) | (value << 8);
    }

    #[inline]
    fn attached(&self) -> Attached {
        let value = self.extra_value();
        if value == 0 {
            Attached::None
        } else if value & EXTRA_TAG != 0 {
            Attached::Table(value & EXTRA_VALUE_MASK)
        } else {
            match char::from_u32(value) {
                Some(c) => Attached::Inline(c),
                None => Attached::None,
            }
        }
    }

    #[inline]
    pub fn has_attached(&self) -> bool {
        self.packed > 0xff
    }

    pub fn is_plain_blank(&self) -> bool {
        self.character == ' ' && !self.has_attached()
    }

    pub fn attach(&mut self, c: char) -> bool {
        if c == '\0' {
            return false;
        }
        match self.attached() {
            Attached::None => {
                self.set_extra_value(c as u32);
                true
            },
            Attached::Inline(previous) => {
                let mut text = ArrayString::<8>::new();
                text.push(previous);
                text.push(c);
                match cluster_table::intern(&text) {
                    Some(id) => {
                        self.set_extra_value(EXTRA_TAG | id);
                        true
                    },
                    None => false,
                }
            },
            Attached::Table(id) => {
                let Some(existing) = cluster_table::text(id) else {
                    return false;
                };
                if existing.chars().count() + 1 >= MAX_CODE_POINTS_PER_CELL {
                    return false;
                }
                let mut text = ArrayString::<{ MAX_CODE_POINTS_PER_CELL * 4 }>::new();
                if text.try_push_str(&existing).is_err() || text.try_push(c).is_err() {
                    return false;
                }
                match cluster_table::intern(&text) {
                    Some(new_id) => {
                        cluster_table::release(id);
                        self.set_extra_value(EXTRA_TAG | new_id);
                        true
                    },
                    None => false,
                }
            },
        }
    }

    pub fn clear_attached(&mut self) {
        if let Attached::Table(id) = self.attached() {
            cluster_table::release(id);
        }
        self.packed &= 0xff;
    }

    pub fn last_char(&self) -> char {
        match self.attached() {
            Attached::None => self.character,
            Attached::Inline(c) => c,
            Attached::Table(id) => cluster_table::text(id)
                .and_then(|text| text.chars().last())
                .unwrap_or(self.character),
        }
    }

    pub fn code_point_count(&self) -> usize {
        match self.attached() {
            Attached::None => 1,
            Attached::Inline(_) => 2,
            Attached::Table(id) => {
                1 + cluster_table::text(id)
                    .map(|text| text.chars().count())
                    .unwrap_or(0)
            },
        }
    }

    #[inline]
    pub fn push_text_to(&self, out: &mut String) {
        out.push(self.character);
        match self.attached() {
            Attached::None => {},
            Attached::Inline(c) => out.push(c),
            Attached::Table(id) => {
                if let Some(text) = cluster_table::text(id) {
                    out.push_str(&text);
                }
            },
        }
    }

    pub fn for_each_char(&self, mut f: impl FnMut(char)) {
        f(self.character);
        match self.attached() {
            Attached::None => {},
            Attached::Inline(c) => f(c),
            Attached::Table(id) => {
                if let Some(text) = cluster_table::text(id) {
                    text.chars().for_each(f);
                }
            },
        }
    }

    pub fn text(&self) -> Cow<'_, str> {
        if !self.has_attached() {
            let mut buf = String::with_capacity(4);
            buf.push(self.character);
            return Cow::Owned(buf);
        }
        let mut out = String::new();
        self.push_text_to(&mut out);
        Cow::Owned(out)
    }

    pub fn utf8_len(&self) -> usize {
        if !self.has_attached() {
            return self.character.len_utf8();
        }
        let mut len = 0;
        self.for_each_char(|c| len += c.len_utf8());
        len
    }

    pub fn natural_width(&self) -> usize {
        if !self.has_attached() {
            return self.character.width().unwrap_or(0);
        }
        UnicodeWidthStr::width(self.text().as_ref())
    }

    pub fn summed_code_point_width(&self) -> usize {
        let mut sum = 0;
        self.for_each_char(|c| sum += c.width().unwrap_or(0));
        sum
    }
}

impl ::std::fmt::Debug for TerminalCharacter {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if self.has_attached() {
            write!(f, "{}", self.text())
        } else {
            write!(f, "{}", self.character)
        }
    }
}

pub fn render_first_run_banner(
    columns: usize,
    rows: usize,
    style: &Style,
    run_command: Option<&RunCommand>,
) -> String {
    let middle_row = rows / 2;
    let middle_column = columns / 2;
    match run_command {
        Some(run_command) => {
            let bold_text = RESET_STYLES.bold(Some(AnsiCode::On));
            let command_color_text = RESET_STYLES
                .foreground(Some(AnsiCode::from(
                    style.colors.text_unselected.emphasis_2,
                )))
                .bold(Some(AnsiCode::On));
            let waiting_to_run_text = "Waiting to run: ";
            let command_text = run_command.to_string();
            let waiting_to_run_text_width =
                zellij_utils::graphemes::display_width(waiting_to_run_text)
                    + zellij_utils::graphemes::display_width(&command_text);
            let column_start_postion = middle_column.saturating_sub(waiting_to_run_text_width / 2);
            let waiting_to_run_line = format!(
                "\u{1b}[{};{}H{}{}{}{}{}",
                middle_row,
                column_start_postion,
                bold_text,
                waiting_to_run_text,
                command_color_text,
                command_text,
                RESET_STYLES
            );

            let controls_bare_text_first_part = "<";
            let enter_bare_text = "ENTER";
            let controls_bare_text_second_part = "> run, <";
            let esc_bare_text = "ESC";
            let controls_bare_text_third_part = "> drop to shell, <";
            let ctrl_c_bare_text = "Ctrl-c";
            let controls_bare_text_fourth_part = "> exit";
            let controls_color = RESET_STYLES
                .foreground(Some(AnsiCode::from(
                    style.colors.text_unselected.emphasis_0,
                )))
                .bold(Some(AnsiCode::On));
            let controls_line_length = controls_bare_text_first_part.len()
                + enter_bare_text.len()
                + controls_bare_text_second_part.len()
                + esc_bare_text.len()
                + controls_bare_text_third_part.len()
                + ctrl_c_bare_text.len()
                + controls_bare_text_fourth_part.len();
            let controls_column_start_position =
                middle_column.saturating_sub(controls_line_length / 2);
            let controls_line = format!(
                "\u{1b}[{};{}H{}<{}{}{}{}> run, <{}{}{}{}> drop to shell, <{}{}{}{}> exit",
                middle_row + 2,
                controls_column_start_position,
                bold_text,
                controls_color,
                enter_bare_text,
                RESET_STYLES,
                bold_text,
                controls_color,
                esc_bare_text,
                RESET_STYLES,
                bold_text,
                controls_color,
                ctrl_c_bare_text,
                RESET_STYLES,
                bold_text
            );
            format!(
                "\u{1b}[?25l{}{}{}{}",
                RESET_STYLES, waiting_to_run_line, controls_line, RESET_STYLES
            )
        },
        None => {
            let bare_text = format!("Waiting to start...");
            let bare_text_width = zellij_utils::graphemes::display_width(&bare_text);
            let column_start_postion = middle_column.saturating_sub(bare_text_width / 2);
            let bold_text = RESET_STYLES.bold(Some(AnsiCode::On));
            let waiting_to_run_line = format!(
                "\u{1b}[?25l\u{1b}[{};{}H{}{}{}",
                middle_row, column_start_postion, bold_text, bare_text, RESET_STYLES
            );

            let controls_bare_text_first_part = "<";
            let enter_bare_text = "ENTER";
            let controls_bare_text_second_part = "> run, <";
            let esc_bare_text = "ESC";
            let controls_bare_text_third_part = "> drop to shell, <";
            let ctrl_c_bare_text = "Ctrl-c";
            let controls_bare_text_fourth_part = "> exit";
            let controls_color = RESET_STYLES
                .foreground(Some(AnsiCode::from(
                    style.colors.text_unselected.emphasis_0,
                )))
                .bold(Some(AnsiCode::On));
            let controls_line_length = controls_bare_text_first_part.len()
                + enter_bare_text.len()
                + controls_bare_text_second_part.len()
                + esc_bare_text.len()
                + controls_bare_text_third_part.len()
                + ctrl_c_bare_text.len()
                + controls_bare_text_fourth_part.len();
            let controls_column_start_position =
                middle_column.saturating_sub(controls_line_length / 2);
            let controls_line = format!(
                "\u{1b}[{};{}H{}<{}{}{}{}> run, <{}{}{}{}> drop to shell, <{}{}{}{}> exit",
                middle_row + 2,
                controls_column_start_position,
                bold_text,
                controls_color,
                enter_bare_text,
                RESET_STYLES,
                bold_text,
                controls_color,
                esc_bare_text,
                RESET_STYLES,
                bold_text,
                controls_color,
                ctrl_c_bare_text,
                RESET_STYLES,
                bold_text
            );
            format!(
                "\u{1b}[?25l{}{}{}{}",
                RESET_STYLES, waiting_to_run_line, controls_line, RESET_STYLES
            )
        },
    }
}

#[cfg(test)]
#[path = "./unit/cluster_table_tests.rs"]
mod cluster_table_tests;
