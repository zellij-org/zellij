use zellij_utils::data::{BareKey, HostTerminalThemeMode, KeyWithModifier, PaletteColor, Styling};
use zellij_utils::input::terminal::{
    BellMode, CursorStyle, OptionAsAlt, PaddingColor, StartupMode, TerminalConfig, TerminalTheme,
    TitlebarTheme,
};
use zellij_utils::input::theme::Theme;

use crate::config::settings::Settings;
use crate::emulation::color::{Paints, Srgb};
use crate::emulation::screen_buffer::CursorShape;
use crate::platform::Platform;
use crate::render::scene::Transparency;
use crate::text::font::{
    points_to_pixels, CellAdjust, FontFeature, FontOptions, DEFAULT_FONT_POINTS,
    DEFAULT_FONT_WEIGHT, DEFAULT_LIGATURES,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub font: FontOptions,
    pub paste_keys: Vec<KeyWithModifier>,
    pub zoom_in_keys: Vec<KeyWithModifier>,
    pub zoom_out_keys: Vec<KeyWithModifier>,
    pub zoom_reset_keys: Vec<KeyWithModifier>,
    pub middle_click_paste: bool,
    pub open_links: bool,
    pub open_links_with_shift: bool,
    pub shift_drag_selects: bool,
    pub copy_keys: Vec<KeyWithModifier>,
    pub bell: BellMode,
    pub paints: Paints,
    pub cursor_shape: Option<CursorShape>,
    pub cursor_blink: Option<bool>,
    pub startup_mode: StartupMode,
    pub transparency: Transparency,
    pub blur: bool,
    pub decorations: bool,
    pub titlebar_theme: Option<winit::window::Theme>,
    pub padding: Padding,
    pub padding_balance: bool,
    pub padding_color: PaddingColor,
    pub initial_cols: Option<usize>,
    pub initial_rows: Option<usize>,
    pub fullscreen_keys: Vec<KeyWithModifier>,
    pub new_window_keys: Vec<KeyWithModifier>,
    pub hide_pointer_while_typing: bool,
    pub cursor_unfocused_hollow: bool,
    pub minimum_contrast: f32,
    pub smooth_scrolling: bool,
    pub scroll_animation: std::time::Duration,
    pub scroll_momentum: bool,
    pub scroll_momentum_friction: f64,
    pub option_as_alt: OptionAsAlt,
    pub reuse_session_windows: bool,
    pub allow_remote_clipboard_read: bool,
}

pub const DEFAULT_SCROLL_ANIMATION_MS: u16 = 100;
pub const DEFAULT_SCROLL_MOMENTUM_FRICTION: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Padding {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Padding {
    pub fn of(section: &TerminalConfig) -> Self {
        let all = section.padding.unwrap_or(0.0);
        Self {
            top: section.padding_top.unwrap_or(all),
            right: section.padding_right.unwrap_or(all),
            bottom: section.padding_bottom.unwrap_or(all),
            left: section.padding_left.unwrap_or(all),
        }
    }

    pub fn horizontal(&self) -> f32 {
        self.left + self.right
    }

    pub fn vertical(&self) -> f32 {
        self.top + self.bottom
    }
}

impl Default for Options {
    fn default() -> Self {
        resolve(&Settings::default(), None)
    }
}

/// A configured family name, or none for a blank one.
fn named_family(family: &Option<String>) -> Option<String> {
    family.clone().filter(|family| !family.trim().is_empty())
}

pub fn resolve(settings: &Settings, mode: Option<HostTerminalThemeMode>) -> Options {
    let section = &settings.section;
    Options {
        font: FontOptions {
            family: named_family(&section.font),
            bold_family: named_family(&section.font_bold),
            italic_family: named_family(&section.font_italic),
            bold_italic_family: named_family(&section.font_bold_italic),
            size: points_to_pixels(section.font_size.unwrap_or(DEFAULT_FONT_POINTS)),
            system_fonts: section.system_fonts.unwrap_or(true),
            ligatures: section.ligatures.unwrap_or(DEFAULT_LIGATURES),
            weight: section.font_weight.unwrap_or(DEFAULT_FONT_WEIGHT),
            features: section
                .font_features
                .iter()
                .flatten()
                .filter_map(|feature| FontFeature::parse(feature))
                .collect(),
            cell: CellAdjust {
                line_height: section.line_height.unwrap_or(1.0),
                cell_width: section.cell_width.unwrap_or(1.0),
                baseline_offset: section.baseline_offset.unwrap_or(0) as f32,
                underline_offset: section.underline_offset.unwrap_or(0) as f32,
                underline_thickness: section.underline_thickness.unwrap_or(0) as f32,
            },
        },
        paste_keys: section
            .paste_keys
            .clone()
            .unwrap_or_else(default_paste_keys),
        zoom_in_keys: section
            .zoom_in_keys
            .clone()
            .unwrap_or_else(default_zoom_in_keys),
        zoom_out_keys: section
            .zoom_out_keys
            .clone()
            .unwrap_or_else(default_zoom_out_keys),
        zoom_reset_keys: section
            .zoom_reset_keys
            .clone()
            .unwrap_or_else(default_zoom_reset_keys),
        middle_click_paste: section.middle_click_paste.unwrap_or(true),
        open_links: section.open_links.unwrap_or(true),
        open_links_with_shift: section.open_links_with_shift.unwrap_or(true),
        shift_drag_selects: section.shift_drag_selects.unwrap_or(true),
        copy_keys: section.copy_keys.clone().unwrap_or_else(default_copy_keys),
        bell: section.bell.unwrap_or(BellMode::Visual),
        paints: paints(section.theme.as_ref(), settings.theme(mode).as_ref()),
        cursor_shape: section.cursor_style.map(cursor_shape),
        cursor_blink: section.cursor_blink,
        startup_mode: section.startup_mode.unwrap_or_default(),
        transparency: Transparency {
            opacity: section.opacity.unwrap_or(Transparency::OPAQUE.opacity),
            mode: section.opacity_mode.unwrap_or_default(),
        },
        blur: section.blur.unwrap_or(false),
        decorations: section.window_decorations.unwrap_or(true),
        titlebar_theme: titlebar_theme(section.titlebar_theme.unwrap_or_default()),
        padding: Padding::of(section),
        padding_balance: section.padding_balance.unwrap_or(false),
        padding_color: section.padding_color.unwrap_or_default(),
        initial_cols: section.initial_columns.map(usize::from),
        initial_rows: section.initial_rows.map(usize::from),
        fullscreen_keys: section
            .fullscreen_keys
            .clone()
            .unwrap_or_else(default_fullscreen_keys),
        new_window_keys: section
            .new_window_keys
            .clone()
            .unwrap_or_else(default_new_window_keys),
        hide_pointer_while_typing: section.hide_pointer_while_typing.unwrap_or(false),
        cursor_unfocused_hollow: section.cursor_unfocused_hollow.unwrap_or(true),
        minimum_contrast: section.minimum_contrast.unwrap_or(1.0),
        smooth_scrolling: section.smooth_scrolling.unwrap_or(true),
        scroll_animation: std::time::Duration::from_millis(u64::from(
            section
                .scroll_animation_duration
                .unwrap_or(DEFAULT_SCROLL_ANIMATION_MS),
        )),
        scroll_momentum: section.scroll_momentum.unwrap_or(true),
        scroll_momentum_friction: f64::from(
            section
                .scroll_momentum_friction
                .unwrap_or(DEFAULT_SCROLL_MOMENTUM_FRICTION),
        ),
        option_as_alt: section.macos_option_as_alt.unwrap_or_default(),
        reuse_session_windows: section.reuse_session_windows.unwrap_or(true),
        allow_remote_clipboard_read: section.allow_remote_clipboard_read.unwrap_or(false),
    }
}

fn titlebar_theme(theme: TitlebarTheme) -> Option<winit::window::Theme> {
    match theme {
        TitlebarTheme::System => None,
        TitlebarTheme::Light => Some(winit::window::Theme::Light),
        TitlebarTheme::Dark => Some(winit::window::Theme::Dark),
    }
}

fn cursor_shape(style: CursorStyle) -> CursorShape {
    match style {
        CursorStyle::Block => CursorShape::Block,
        CursorStyle::Bar => CursorShape::Beam,
        CursorStyle::Underline => CursorShape::Underline,
    }
}

pub fn default_paste_keys() -> Vec<KeyWithModifier> {
    paste_keys_for(Platform::current())
}

pub fn default_copy_keys() -> Vec<KeyWithModifier> {
    copy_keys_for(Platform::current())
}

pub fn default_zoom_in_keys() -> Vec<KeyWithModifier> {
    zoom_in_keys_for(Platform::current())
}

pub fn default_zoom_out_keys() -> Vec<KeyWithModifier> {
    zoom_out_keys_for(Platform::current())
}

pub fn default_zoom_reset_keys() -> Vec<KeyWithModifier> {
    zoom_reset_keys_for(Platform::current())
}

fn command(platform: Platform, keys: &[BareKey]) -> Vec<KeyWithModifier> {
    if platform != Platform::MacOs {
        return Vec::new();
    }
    keys.iter()
        .map(|key| KeyWithModifier::new(key.clone()).with_super_modifier())
        .collect()
}

fn paste_keys_for(platform: Platform) -> Vec<KeyWithModifier> {
    let mut keys = vec![
        KeyWithModifier::new(BareKey::Char('v'))
            .with_ctrl_modifier()
            .with_shift_modifier(),
        KeyWithModifier::new(BareKey::Insert).with_shift_modifier(),
    ];
    keys.extend(command(platform, &[BareKey::Char('v')]));
    keys
}

fn copy_keys_for(platform: Platform) -> Vec<KeyWithModifier> {
    let mut keys = vec![KeyWithModifier::new(BareKey::Char('c'))
        .with_ctrl_modifier()
        .with_shift_modifier()];
    keys.extend(command(platform, &[BareKey::Char('c')]));
    keys
}

fn zoom_in_keys_for(platform: Platform) -> Vec<KeyWithModifier> {
    let mut keys = vec![
        KeyWithModifier::new(BareKey::Char('=')).with_ctrl_modifier(),
        KeyWithModifier::new(BareKey::Char('+')).with_ctrl_modifier(),
        KeyWithModifier::new(BareKey::Char('+'))
            .with_ctrl_modifier()
            .with_shift_modifier(),
    ];
    keys.extend(command(platform, &[BareKey::Char('='), BareKey::Char('+')]));
    keys.extend(
        command(platform, &[BareKey::Char('+')])
            .into_iter()
            .map(KeyWithModifier::with_shift_modifier),
    );
    keys
}

fn zoom_out_keys_for(platform: Platform) -> Vec<KeyWithModifier> {
    let mut keys = vec![
        KeyWithModifier::new(BareKey::Char('-')).with_ctrl_modifier(),
        KeyWithModifier::new(BareKey::Char('_'))
            .with_ctrl_modifier()
            .with_shift_modifier(),
    ];
    keys.extend(command(platform, &[BareKey::Char('-')]));
    keys
}

pub fn default_fullscreen_keys() -> Vec<KeyWithModifier> {
    vec![KeyWithModifier::new(BareKey::F(11))]
}

pub fn default_new_window_keys() -> Vec<KeyWithModifier> {
    new_window_keys_for(Platform::current())
}

fn new_window_keys_for(platform: Platform) -> Vec<KeyWithModifier> {
    match platform {
        Platform::MacOs => vec![KeyWithModifier::new(BareKey::Char('n')).with_super_modifier()],
        _ => vec![KeyWithModifier::new(BareKey::Char('n'))
            .with_ctrl_modifier()
            .with_shift_modifier()],
    }
}

fn zoom_reset_keys_for(platform: Platform) -> Vec<KeyWithModifier> {
    let mut keys = vec![KeyWithModifier::new(BareKey::Char('0')).with_ctrl_modifier()];
    keys.extend(command(platform, &[BareKey::Char('0')]));
    keys
}

fn paints(section: Option<&TerminalTheme>, theme: Option<&Theme>) -> Paints {
    let mut paints = Paints::default();

    if let Some(table) = theme.and_then(|theme| theme.terminal_colors) {
        for (slot, color) in table.iter().enumerate() {
            if let Some(color) = color {
                paints.ansi[slot] = srgb(color, &paints);
            }
        }
    }
    if let Some(section) = section {
        for (slot, color) in section.ansi.iter().enumerate() {
            if let Some(color) = color {
                paints.ansi[slot] = srgb(*color, &paints);
            }
        }
    }

    let table = paints;
    let configured = |pick: fn(&TerminalTheme) -> Option<PaletteColor>| {
        section.and_then(pick).map(|color| srgb(color, &table))
    };
    let derived =
        |pick: fn(&Styling) -> PaletteColor| theme.map(|t| srgb(pick(&t.palette), &table));

    paints.foreground = configured(|section| section.foreground)
        .or_else(|| derived(|theme| theme.text_unselected.base))
        .unwrap_or(table.foreground);
    paints.background = configured(|section| section.background)
        .or_else(|| derived(|theme| theme.text_unselected.background))
        .unwrap_or(table.background);
    paints.cursor = configured(|section| section.cursor);

    paints
}

fn srgb(color: PaletteColor, paints: &Paints) -> Srgb {
    match color {
        PaletteColor::Rgb((r, g, b)) => [r, g, b],
        PaletteColor::EightBit(index) => paints.indexed(index),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Change {
    pub fonts: bool,
    pub paints: bool,
    pub cursor_shape: bool,
    pub cursor_blink: bool,
    pub paste_keys: bool,
    pub zoom_keys: bool,
    pub middle_click_paste: bool,
    pub open_links: bool,
    pub selection: bool,
    pub copy_keys: bool,
    pub bell: bool,
    pub transparency: bool,
    pub blur: bool,
    pub titlebar_theme: bool,
    pub layout: bool,
    pub padding_color: bool,
    pub fullscreen_keys: bool,
    pub new_window_keys: bool,
    pub hide_pointer_while_typing: bool,
    pub cursor_unfocused_hollow: bool,
    pub minimum_contrast: bool,
    pub scroll_animation: bool,
    pub scroll_momentum: bool,
    pub option_as_alt: bool,
    pub reuse_session_windows: bool,
}

impl Change {
    pub fn between(current: &Options, next: &Options) -> Self {
        Self {
            fonts: current.font != next.font,
            paints: current.paints != next.paints,
            cursor_shape: current.cursor_shape != next.cursor_shape,
            cursor_blink: current.cursor_blink != next.cursor_blink,
            paste_keys: current.paste_keys != next.paste_keys,
            zoom_keys: current.zoom_in_keys != next.zoom_in_keys
                || current.zoom_out_keys != next.zoom_out_keys
                || current.zoom_reset_keys != next.zoom_reset_keys,
            middle_click_paste: current.middle_click_paste != next.middle_click_paste,
            open_links: current.open_links != next.open_links
                || current.open_links_with_shift != next.open_links_with_shift,
            selection: current.shift_drag_selects != next.shift_drag_selects,
            copy_keys: current.copy_keys != next.copy_keys,
            bell: current.bell != next.bell,
            transparency: current.transparency != next.transparency,
            blur: current.blur != next.blur,
            titlebar_theme: current.titlebar_theme != next.titlebar_theme,
            layout: current.padding != next.padding
                || current.padding_balance != next.padding_balance,
            padding_color: current.padding_color != next.padding_color,
            fullscreen_keys: current.fullscreen_keys != next.fullscreen_keys,
            new_window_keys: current.new_window_keys != next.new_window_keys,
            hide_pointer_while_typing: current.hide_pointer_while_typing
                != next.hide_pointer_while_typing,
            cursor_unfocused_hollow: current.cursor_unfocused_hollow
                != next.cursor_unfocused_hollow,
            minimum_contrast: current.minimum_contrast != next.minimum_contrast,
            scroll_animation: current.smooth_scrolling != next.smooth_scrolling
                || current.scroll_animation != next.scroll_animation,
            scroll_momentum: current.scroll_momentum != next.scroll_momentum
                || current.scroll_momentum_friction != next.scroll_momentum_friction,
            option_as_alt: current.option_as_alt != next.option_as_alt,
            reuse_session_windows: current.reuse_session_windows != next.reuse_session_windows,
        }
    }

    pub fn is_anything(&self) -> bool {
        self.fonts
            || self.paints
            || self.cursor_shape
            || self.cursor_blink
            || self.paste_keys
            || self.zoom_keys
            || self.middle_click_paste
            || self.open_links
            || self.selection
            || self.copy_keys
            || self.bell
            || self.transparency
            || self.blur
            || self.titlebar_theme
            || self.layout
            || self.padding_color
            || self.fullscreen_keys
            || self.new_window_keys
            || self.hide_pointer_while_typing
            || self.cursor_unfocused_hollow
            || self.minimum_contrast
            || self.scroll_animation
            || self.scroll_momentum
            || self.option_as_alt
            || self.reuse_session_windows
    }

    pub fn needs_redraw(&self) -> bool {
        self.paints
            || self.cursor_shape
            || self.cursor_blink
            || self.transparency
            || self.padding_color
            || self.cursor_unfocused_hollow
            || self.minimum_contrast
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;
    use zellij_utils::data::{KeyModifier, StyleDeclaration, DEFAULT_STYLES};
    use zellij_utils::input::terminal::{OpacityMode, OptionAsAlt, TerminalConfig};
    use zellij_utils::input::theme::TerminalColors;

    use crate::emulation::color::{ANSI_16, DEFAULT_BACKGROUND, DEFAULT_FOREGROUND};

    fn cmd(key: char) -> KeyWithModifier {
        KeyWithModifier::new(BareKey::Char(key)).with_super_modifier()
    }

    #[test]
    fn linux_and_windows_defaults_have_no_command_key_bindings() {
        for platform in [Platform::Linux, Platform::Windows] {
            for keys in [
                paste_keys_for(platform),
                zoom_in_keys_for(platform),
                zoom_out_keys_for(platform),
                zoom_reset_keys_for(platform),
            ] {
                assert!(
                    keys.iter()
                        .all(|key| !key.key_modifiers.contains(&KeyModifier::Super)),
                    "{:?}: {:?}",
                    platform,
                    keys
                );
            }
        }
        assert_eq!(paste_keys_for(Platform::Linux).len(), 2);
        assert_eq!(zoom_in_keys_for(Platform::Linux).len(), 3);
        assert_eq!(zoom_out_keys_for(Platform::Linux).len(), 2);
        assert_eq!(zoom_reset_keys_for(Platform::Linux).len(), 1);
    }

    #[test]
    fn macos_adds_the_command_key_shortcuts_after_the_control_ones() {
        let mac = Platform::MacOs;
        let linux = Platform::Linux;
        assert_eq!(paste_keys_for(mac)[..2], paste_keys_for(linux)[..]);
        assert_eq!(paste_keys_for(mac)[2..], [cmd('v')]);
        assert_eq!(
            zoom_in_keys_for(mac)[3..],
            [cmd('='), cmd('+'), cmd('+').with_shift_modifier()]
        );
        assert_eq!(zoom_out_keys_for(mac)[2..], [cmd('-')]);
        assert_eq!(zoom_reset_keys_for(mac)[1..], [cmd('0')]);
    }

    #[test]
    fn the_defaults_are_those_of_the_platform_being_built_for() {
        assert_eq!(default_paste_keys(), paste_keys_for(Platform::current()));
        assert_eq!(
            default_zoom_in_keys(),
            zoom_in_keys_for(Platform::current())
        );
    }

    fn settings(section: TerminalConfig) -> Settings {
        Settings {
            section,
            ..Settings::default()
        }
    }

    fn styling(base: PaletteColor, background: PaletteColor) -> Styling {
        Styling {
            text_unselected: StyleDeclaration {
                base,
                background,
                ..DEFAULT_STYLES.text_unselected
            },
            ..DEFAULT_STYLES
        }
    }

    fn theme(palette: Styling) -> Theme {
        Theme {
            sourced_from_external_file: false,
            palette,
            terminal_colors: None,
        }
    }

    fn themed(base: PaletteColor, background: PaletteColor) -> Settings {
        Settings {
            theme: Some(theme(styling(base, background))),
            ..Settings::default()
        }
    }

    fn tabled(base: PaletteColor, background: PaletteColor, table: TerminalColors) -> Settings {
        Settings {
            theme: Some(Theme {
                terminal_colors: Some(table),
                ..theme(styling(base, background))
            }),
            ..Settings::default()
        }
    }

    fn table(entries: &[(usize, PaletteColor)]) -> TerminalColors {
        let mut table = TerminalColors::default();
        for (slot, color) in entries {
            table.set(*slot, *color);
        }
        table
    }

    #[test]
    fn no_configuration_and_no_flags_reproduce_the_shipped_behaviour() {
        let options = resolve(&Settings::default(), None);
        assert_eq!(
            options.font,
            FontOptions {
                size: points_to_pixels(DEFAULT_FONT_POINTS),
                ..FontOptions::default()
            }
        );
        assert!(options.font.system_fonts);
        assert_eq!(options.font.family, None);
        assert_eq!(options.paste_keys, default_paste_keys());
        assert_eq!(options.zoom_in_keys, default_zoom_in_keys());
        assert_eq!(options.zoom_out_keys, default_zoom_out_keys());
        assert_eq!(options.zoom_reset_keys, default_zoom_reset_keys());
        assert!(
            options.middle_click_paste,
            "a middle click must reach the primary selection unless it is turned off"
        );
        assert_eq!(
            options.bell,
            BellMode::Visual,
            "the shipped bell must stay the window attention the window always requested"
        );
        assert_eq!(options.paints, Paints::default());
        assert_eq!(
            options.cursor_shape, None,
            "with nothing configured the shape the session asks for is the shape that is drawn"
        );
        assert_eq!(
            options.cursor_blink, None,
            "with nothing configured the session decides whether the cursor blinks"
        );
        assert_eq!(options.startup_mode, StartupMode::Remember);
        assert!(options.open_links_with_shift);
        assert!(options.shift_drag_selects);
        assert_eq!(options.copy_keys, default_copy_keys());
        assert!(options.reuse_session_windows);
        assert!(options.decorations);
        assert_eq!(
            options.titlebar_theme, None,
            "with nothing configured the titlebar follows the system"
        );
    }

    #[test]
    fn the_window_frame_settings_are_read_and_a_theme_change_is_noticed() {
        let next = resolve(
            &settings(TerminalConfig {
                window_decorations: Some(false),
                titlebar_theme: Some(TitlebarTheme::Dark),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert!(!next.decorations);
        assert_eq!(next.titlebar_theme, Some(winit::window::Theme::Dark));
        let change = Change::between(&Options::default(), &next);
        assert!(change.titlebar_theme && change.is_anything() && !change.needs_redraw());
    }

    #[test]
    fn turning_off_window_reuse_is_read_and_noticed_as_a_change() {
        let current = resolve(&Settings::default(), None);
        let next = resolve(
            &settings(TerminalConfig {
                reuse_session_windows: Some(false),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert!(!next.reuse_session_windows);
        let change = Change::between(&current, &next);
        assert!(change.reuse_session_windows);
        assert!(change.is_anything());
        assert!(!change.needs_redraw());
    }

    #[test]
    fn the_copy_keys_follow_the_paste_keys_on_every_platform() {
        let ctrl_shift_c = KeyWithModifier::new(BareKey::Char('c'))
            .with_ctrl_modifier()
            .with_shift_modifier();
        assert_eq!(copy_keys_for(Platform::Linux), [ctrl_shift_c.clone()]);
        assert_eq!(copy_keys_for(Platform::Windows), [ctrl_shift_c.clone()]);
        assert_eq!(copy_keys_for(Platform::MacOs), [ctrl_shift_c, cmd('c')]);
    }

    #[test]
    fn the_selection_and_link_options_are_read_and_their_changes_noticed() {
        let current = resolve(&Settings::default(), None);
        let next = resolve(
            &settings(TerminalConfig {
                open_links_with_shift: Some(false),
                shift_drag_selects: Some(false),
                copy_keys: Some(vec![KeyWithModifier::new(BareKey::F(5))]),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert!(!next.open_links_with_shift);
        assert!(!next.shift_drag_selects);
        assert_eq!(next.copy_keys, vec![KeyWithModifier::new(BareKey::F(5))]);
        let change = Change::between(&current, &next);
        assert!(change.open_links && change.selection && change.copy_keys);
        assert!(change.is_anything());
    }

    #[test]
    fn the_configured_font_size_is_in_points_as_other_terminals_read_it() {
        let options = resolve(
            &settings(TerminalConfig {
                font_size: Some(12.0),
                ..TerminalConfig::default()
            }),
            None,
        );
        let expected = if cfg!(target_os = "macos") {
            12.0
        } else {
            16.0
        };
        assert_eq!(options.font.size, expected);
    }

    #[test]
    fn the_configuration_supersedes_the_defaults() {
        let options = resolve(
            &settings(TerminalConfig {
                font: Some("Configured".to_owned()),
                font_size: Some(20.0),
                system_fonts: Some(false),
                paste_keys: Some(vec![KeyWithModifier::new(BareKey::F(5))]),
                startup_mode: Some(StartupMode::Fullscreen),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert_eq!(options.startup_mode, StartupMode::Fullscreen);
        assert_eq!(options.font.family.as_deref(), Some("Configured"));
        assert_eq!(options.font.size, points_to_pixels(20.0));
        assert!(!options.font.system_fonts);
        assert_eq!(
            options.paste_keys,
            vec![KeyWithModifier::new(BareKey::F(5))]
        );
    }

    #[test]
    fn an_empty_family_is_no_family_at_all() {
        let options = resolve(
            &settings(TerminalConfig {
                font: Some("   ".to_owned()),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert_eq!(options.font.family, None);
    }

    #[test]
    fn per_style_families_reach_the_font_options_and_blank_ones_are_dropped() {
        let options = resolve(
            &settings(TerminalConfig {
                font_bold: Some(" ".to_owned()),
                font_italic: Some("Italic Mono".to_owned()),
                font_bold_italic: Some("Bold Italic Mono".to_owned()),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert_eq!(options.font.bold_family, None);
        assert_eq!(options.font.italic_family.as_deref(), Some("Italic Mono"));
        assert_eq!(
            options.font.bold_italic_family.as_deref(),
            Some("Bold Italic Mono")
        );
    }

    #[test]
    fn the_session_theme_supplies_the_default_foreground_and_background() {
        let options = resolve(
            &themed(PaletteColor::Rgb((1, 2, 3)), PaletteColor::Rgb((4, 5, 6))),
            None,
        );
        assert_eq!(options.paints.foreground, [1, 2, 3]);
        assert_eq!(options.paints.background, [4, 5, 6]);
        assert_eq!(
            options.paints.cursor, None,
            "an unnamed cursor stays whatever the cell under it is"
        );
        assert_eq!(
            options.paints.ansi, ANSI_16,
            "a zellij theme carries no ansi table and must not disturb it"
        );
    }

    #[test]
    fn a_theme_index_resolves_through_the_table_the_window_paints_with() {
        let mut settings = themed(PaletteColor::EightBit(1), PaletteColor::EightBit(0));
        settings.section.theme = Some(TerminalTheme {
            ansi: {
                let mut ansi = [None; 16];
                ansi[1] = Some(PaletteColor::Rgb((9, 9, 9)));
                ansi
            },
            ..TerminalTheme::default()
        });
        let options = resolve(&settings, None);
        assert_eq!(options.paints.ansi[1], [9, 9, 9]);
        assert_eq!(
            options.paints.foreground,
            [9, 9, 9],
            "the configured table must be in place before a theme index is read through it"
        );
        assert_eq!(options.paints.background, ANSI_16[0]);
    }

    #[test]
    fn the_window_section_supersedes_the_session_theme() {
        let mut settings = themed(PaletteColor::Rgb((1, 2, 3)), PaletteColor::Rgb((4, 5, 6)));
        settings.section.theme = Some(TerminalTheme {
            foreground: Some(PaletteColor::Rgb((7, 7, 7))),
            cursor: Some(PaletteColor::Rgb((8, 8, 8))),
            ..TerminalTheme::default()
        });
        let options = resolve(&settings, None);
        assert_eq!(options.paints.foreground, [7, 7, 7]);
        assert_eq!(
            options.paints.background,
            [4, 5, 6],
            "a slot the section does not name still comes from the theme"
        );
        assert_eq!(options.paints.cursor, Some([8, 8, 8]));
    }

    #[test]
    fn a_themes_terminal_colors_become_the_table_the_window_paints_with() {
        let options = resolve(
            &tabled(
                PaletteColor::Rgb((1, 2, 3)),
                PaletteColor::Rgb((4, 5, 6)),
                table(&[
                    (1, PaletteColor::Rgb((9, 9, 9))),
                    (12, PaletteColor::Rgb((8, 8, 8))),
                ]),
            ),
            None,
        );
        assert_eq!(options.paints.ansi[1], [9, 9, 9]);
        assert_eq!(options.paints.ansi[12], [8, 8, 8]);
        for slot in [0, 2, 15] {
            assert_eq!(
                options.paints.ansi[slot], ANSI_16[slot],
                "a slot the theme leaves undeclared must keep the xterm entry"
            );
        }
    }

    #[test]
    fn the_window_section_supersedes_the_themes_terminal_colors_entry_by_entry() {
        let mut settings = tabled(
            PaletteColor::Rgb((1, 2, 3)),
            PaletteColor::Rgb((4, 5, 6)),
            table(&[
                (1, PaletteColor::Rgb((9, 9, 9))),
                (2, PaletteColor::Rgb((7, 7, 7))),
            ]),
        );
        settings.section.theme = Some(TerminalTheme {
            ansi: {
                let mut ansi = [None; 16];
                ansi[1] = Some(PaletteColor::Rgb((1, 1, 1)));
                ansi
            },
            ..TerminalTheme::default()
        });
        let options = resolve(&settings, None);
        assert_eq!(options.paints.ansi[1], [1, 1, 1], "the override must win");
        assert_eq!(
            options.paints.ansi[2],
            [7, 7, 7],
            "an entry the section does not name still comes from the theme"
        );
        assert_eq!(options.paints.ansi[0], ANSI_16[0]);
    }

    #[test]
    fn a_theme_index_resolves_through_the_themes_own_table() {
        let settings = tabled(
            PaletteColor::EightBit(1),
            PaletteColor::EightBit(0),
            table(&[(1, PaletteColor::Rgb((9, 9, 9)))]),
        );
        let options = resolve(&settings, None);
        assert_eq!(
            options.paints.foreground,
            [9, 9, 9],
            "the theme's table must be in place before its own index is read through it"
        );
        assert_eq!(options.paints.background, ANSI_16[0]);
    }

    #[test]
    fn a_light_dark_switch_carries_the_terminal_colors_of_each_theme() {
        let dark = tabled(
            PaletteColor::Rgb((1, 1, 1)),
            PaletteColor::Rgb((1, 1, 1)),
            table(&[(1, PaletteColor::Rgb((11, 11, 11)))]),
        );
        let light = tabled(
            PaletteColor::Rgb((2, 2, 2)),
            PaletteColor::Rgb((2, 2, 2)),
            table(&[(1, PaletteColor::Rgb((22, 22, 22)))]),
        );
        let settings = Settings {
            theme_dark: dark.theme,
            theme_light: light.theme,
            ..Settings::default()
        };
        let painted = |mode| resolve(&settings, Some(mode)).paints;
        assert_eq!(painted(HostTerminalThemeMode::Dark).ansi[1], [11, 11, 11]);
        assert_eq!(painted(HostTerminalThemeMode::Light).ansi[1], [22, 22, 22]);
    }

    #[test]
    fn a_theme_with_no_terminal_colors_leaves_the_xterm_entries_alone() {
        let options = resolve(
            &themed(PaletteColor::Rgb((1, 2, 3)), PaletteColor::Rgb((4, 5, 6))),
            None,
        );
        assert_eq!(options.paints.ansi, ANSI_16);
    }

    #[test]
    fn a_configuration_with_no_theme_anywhere_paints_what_it_always_did() {
        let options = resolve(
            &settings(TerminalConfig {
                font_size: Some(20.0),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert_eq!(options.paints.foreground, DEFAULT_FOREGROUND);
        assert_eq!(options.paints.background, DEFAULT_BACKGROUND);
        assert_eq!(options.paints.ansi, ANSI_16);
    }

    #[test]
    fn a_configured_cursor_style_becomes_the_shape_the_window_draws() {
        for (style, expected) in [
            (CursorStyle::Block, CursorShape::Block),
            (CursorStyle::Bar, CursorShape::Beam),
            (CursorStyle::Underline, CursorShape::Underline),
        ] {
            let options = resolve(
                &settings(TerminalConfig {
                    cursor_style: Some(style),
                    ..TerminalConfig::default()
                }),
                None,
            );
            assert_eq!(options.cursor_shape, Some(expected), "{:?}", style);
        }
    }

    #[test]
    fn a_configured_blink_preference_is_carried_as_given() {
        for blink in [None, Some(true), Some(false)] {
            let options = resolve(
                &settings(TerminalConfig {
                    cursor_blink: blink,
                    ..TerminalConfig::default()
                }),
                None,
            );
            assert_eq!(options.cursor_blink, blink, "{:?}", blink);
        }
    }

    #[test]
    fn the_zoom_chords_are_bound_by_default_and_cover_the_shifted_plus() {
        let options = Options::default();
        let bound = |chord: &str| {
            let key = KeyWithModifier::from_str(chord).expect("the chord must parse");
            options.zoom_in_keys.contains(&key)
                || options.zoom_out_keys.contains(&key)
                || options.zoom_reset_keys.contains(&key)
        };
        for chord in ["Ctrl =", "Ctrl +", "Ctrl Shift +", "Ctrl -", "Ctrl 0"] {
            assert!(bound(chord), "{} is not bound by default", chord);
        }
        assert!(!bound("Ctrl 9"));
        assert!(!bound("Ctrl Shift v"));
    }

    #[test]
    fn listing_no_zoom_chords_unbinds_them() {
        let options = resolve(
            &settings(TerminalConfig {
                zoom_in_keys: Some(Vec::new()),
                zoom_out_keys: Some(Vec::new()),
                zoom_reset_keys: Some(Vec::new()),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert!(options.zoom_in_keys.is_empty());
        assert!(options.zoom_out_keys.is_empty());
        assert!(options.zoom_reset_keys.is_empty());
    }

    #[test]
    fn the_bell_and_the_middle_click_follow_the_configuration() {
        let options = resolve(
            &settings(TerminalConfig {
                bell: Some(BellMode::None),
                middle_click_paste: Some(false),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert_eq!(options.bell, BellMode::None);
        assert!(!options.middle_click_paste);
    }

    #[test]
    fn a_cursor_change_asks_for_a_redraw_and_nothing_else() {
        let current = Options::default();

        let mut next = current.clone();
        next.cursor_shape = Some(CursorShape::Beam);
        let change = Change::between(&current, &next);
        assert!(change.needs_redraw() && change.is_anything());
        assert!(!change.fonts && !change.paints && !change.paste_keys);

        let mut next = current.clone();
        next.cursor_blink = Some(true);
        let change = Change::between(&current, &next);
        assert!(change.needs_redraw() && change.is_anything());
        assert!(!change.fonts && !change.paints && !change.paste_keys);

        let mut next = current.clone();
        next.paste_keys.clear();
        assert!(
            !Change::between(&current, &next).needs_redraw(),
            "a chord the window does not draw asked for a redraw"
        );
    }

    #[test]
    fn an_unconfigured_window_is_solid_and_unblurred() {
        let options = Options::default();
        assert_eq!(options.transparency, Transparency::OPAQUE);
        assert_eq!(options.transparency.opacity, 1.0);
        assert_eq!(options.transparency.mode, OpacityMode::Background);
        assert!(!options.blur);
    }

    #[test]
    fn the_see_through_settings_follow_the_configuration() {
        let options = resolve(
            &settings(TerminalConfig {
                opacity: Some(0.8),
                opacity_mode: Some(OpacityMode::Everything),
                blur: Some(true),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert_eq!(
            options.transparency,
            Transparency {
                opacity: 0.8,
                mode: OpacityMode::Everything,
            }
        );
        assert!(options.blur);
    }

    #[test]
    fn a_see_through_change_redraws_and_a_blur_change_does_not() {
        let current = Options::default();

        let mut next = current.clone();
        next.transparency.opacity = 0.5;
        let change = Change::between(&current, &next);
        assert!(change.transparency && change.needs_redraw() && change.is_anything());
        assert!(!change.fonts && !change.paints);

        let mut next = current.clone();
        next.transparency.mode = OpacityMode::Everything;
        assert!(Change::between(&current, &next).transparency);

        let mut next = current.clone();
        next.blur = true;
        let change = Change::between(&current, &next);
        assert!(change.blur && change.is_anything());
        assert!(!change.needs_redraw());
    }

    #[test]
    fn the_left_option_key_is_alt_unless_configured_otherwise() {
        assert_eq!(Options::default().option_as_alt, OptionAsAlt::Left);
        for side in [
            OptionAsAlt::None,
            OptionAsAlt::Left,
            OptionAsAlt::Right,
            OptionAsAlt::Both,
        ] {
            let options = resolve(
                &settings(TerminalConfig {
                    macos_option_as_alt: Some(side),
                    ..TerminalConfig::default()
                }),
                None,
            );
            assert_eq!(options.option_as_alt, side);
        }
    }

    #[test]
    fn an_option_as_alt_change_is_reported_without_a_redraw() {
        let current = Options::default();
        let mut next = current.clone();
        next.option_as_alt = OptionAsAlt::None;
        let change = Change::between(&current, &next);
        assert_eq!(
            change,
            Change {
                option_as_alt: true,
                ..Change::default()
            }
        );
        assert!(change.is_anything());
        assert!(!change.needs_redraw());
    }

    #[test]
    fn a_reload_reports_only_what_moved() {
        let current = Options::default();
        assert_eq!(Change::between(&current, &current), Change::default());
        assert!(!Change::between(&current, &current).is_anything());

        let mut next = current.clone();
        next.font.size += 1.0;
        assert_eq!(
            Change::between(&current, &next),
            Change {
                fonts: true,
                ..Change::default()
            }
        );

        let mut next = current.clone();
        next.paints.background = [1, 1, 1];
        assert!(Change::between(&current, &next).paints);
        assert!(!Change::between(&current, &next).fonts);

        let mut next = current.clone();
        next.paste_keys.clear();
        assert!(Change::between(&current, &next).paste_keys);
    }

    #[test]
    fn padding_sides_override_the_padding_for_every_side() {
        let options = resolve(
            &settings(TerminalConfig {
                padding: Some(4.0),
                padding_left: Some(10.0),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert_eq!(
            options.padding,
            Padding {
                top: 4.0,
                right: 4.0,
                bottom: 4.0,
                left: 10.0,
            }
        );
        assert_eq!(Options::default().padding, Padding::default());
    }

    #[test]
    fn layout_settings_reach_the_font_and_mark_the_right_changes() {
        let options = resolve(
            &settings(TerminalConfig {
                line_height: Some(1.2),
                font_weight: Some(500),
                font_features: Some(vec!["-calt".to_owned()]),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert_eq!(options.font.cell.line_height, 1.2);
        assert_eq!(options.font.weight, 500);
        assert_eq!(options.font.features.len(), 1);

        let current = Options::default();
        let mut next = current.clone();
        next.padding.top = 3.0;
        let change = Change::between(&current, &next);
        assert!(change.layout && change.is_anything() && !change.fonts);

        let mut next = current.clone();
        next.font.cell.cell_width = 1.1;
        assert!(Change::between(&current, &next).fonts);

        let mut next = current.clone();
        next.padding_color = PaddingColor::Extend;
        assert!(Change::between(&current, &next).needs_redraw());
    }

    #[test]
    fn ui_settings_have_their_documented_defaults_and_redraw_when_they_change() {
        let options = Options::default();
        assert_eq!(
            options.fullscreen_keys,
            vec![KeyWithModifier::new(BareKey::F(11))]
        );
        assert!(!options.hide_pointer_while_typing);
        assert!(options.cursor_unfocused_hollow);
        assert_eq!(options.minimum_contrast, 1.0);

        let mut next = options.clone();
        next.minimum_contrast = 4.5;
        assert!(Change::between(&options, &next).needs_redraw());
        let mut next = options.clone();
        next.cursor_unfocused_hollow = false;
        assert!(Change::between(&options, &next).needs_redraw());
        let mut next = options.clone();
        next.fullscreen_keys.clear();
        let change = Change::between(&options, &next);
        assert!(change.fullscreen_keys && change.is_anything() && !change.needs_redraw());
    }

    #[test]
    fn new_window_keys_keep_platform_defaults_and_honor_overrides() {
        assert_eq!(
            new_window_keys_for(Platform::Linux),
            vec![KeyWithModifier::new(BareKey::Char('n'))
                .with_ctrl_modifier()
                .with_shift_modifier()]
        );
        assert_eq!(
            new_window_keys_for(Platform::MacOs),
            vec![KeyWithModifier::new(BareKey::Char('n')).with_super_modifier()]
        );

        let defaults = Options::default();
        assert_eq!(defaults.new_window_keys, default_new_window_keys());

        let empty = resolve(
            &settings(TerminalConfig {
                new_window_keys: Some(Vec::new()),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert!(empty.new_window_keys.is_empty());
        let change = Change::between(&defaults, &empty);
        assert!(change.new_window_keys && change.is_anything() && !change.needs_redraw());

        let custom_chords = vec![
            KeyWithModifier::new(BareKey::Char('n')).with_alt_modifier(),
            KeyWithModifier::new(BareKey::F(2)),
        ];
        let custom = resolve(
            &settings(TerminalConfig {
                new_window_keys: Some(custom_chords.clone()),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert_eq!(custom.new_window_keys, custom_chords);
    }

    #[test]
    fn smooth_scrolling_is_on_by_default_for_a_tenth_of_a_second() {
        let options = Options::default();
        assert!(options.smooth_scrolling);
        assert_eq!(
            options.scroll_animation,
            std::time::Duration::from_millis(100)
        );
    }

    #[test]
    fn the_scroll_animation_settings_are_resolved_and_count_as_a_change() {
        let options = resolve(
            &settings(TerminalConfig {
                smooth_scrolling: Some(false),
                scroll_animation_duration: Some(250),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert!(!options.smooth_scrolling);
        assert_eq!(
            options.scroll_animation,
            std::time::Duration::from_millis(250)
        );
        let change = Change::between(&Options::default(), &options);
        assert!(change.scroll_animation && change.is_anything() && !change.needs_redraw());
    }

    #[test]
    fn scroll_momentum_is_on_by_default_with_the_default_friction() {
        let options = Options::default();
        assert!(options.scroll_momentum);
        assert_eq!(
            options.scroll_momentum_friction,
            f64::from(DEFAULT_SCROLL_MOMENTUM_FRICTION)
        );
    }

    #[test]
    fn the_scroll_momentum_settings_are_resolved_and_count_as_a_change() {
        let options = resolve(
            &settings(TerminalConfig {
                scroll_momentum: Some(false),
                scroll_momentum_friction: Some(4.5),
                ..TerminalConfig::default()
            }),
            None,
        );
        assert!(!options.scroll_momentum);
        assert_eq!(options.scroll_momentum_friction, 4.5);
        let change = Change::between(&Options::default(), &options);
        assert!(change.scroll_momentum && change.is_anything() && !change.needs_redraw());

        let mut next = Options::default();
        next.scroll_momentum_friction = 3.0;
        assert!(Change::between(&Options::default(), &next).scroll_momentum);
    }
}
