use zellij_tile::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    General,
    Appearance,
    Keyboard,
    Mouse,
    Clipboard,
    PanesAndLayouts,
    Attention,
    Notifications,
    Sessions,
    ZellijTerminal,
    Web,
    Advanced,
    Themes,
    Borders,
    Keys,
    MouseBindings,
    ContextMenu,
    PluginsAndEnvironment,
}

pub const CATEGORIES: [Category; 12] = [
    Category::General,
    Category::Appearance,
    Category::Keyboard,
    Category::Mouse,
    Category::Clipboard,
    Category::PanesAndLayouts,
    Category::Attention,
    Category::Notifications,
    Category::Sessions,
    Category::ZellijTerminal,
    Category::Web,
    Category::Advanced,
];

pub const SUB_PAGES: [Category; 6] = [
    Category::Themes,
    Category::Borders,
    Category::Keys,
    Category::MouseBindings,
    Category::ContextMenu,
    Category::PluginsAndEnvironment,
];

pub const ZELLIJ_TERMINAL_NOTE: &str =
    "These settings only apply when Zellij runs in its own terminal app (zellij terminal).";

impl Category {
    pub fn title(&self) -> &'static str {
        match self {
            Category::General => "General",
            Category::Appearance => "Appearance",
            Category::Keyboard => "Keyboard",
            Category::Mouse => "Mouse",
            Category::Clipboard => "Clipboard and selection",
            Category::PanesAndLayouts => "Panes and layouts",
            Category::Attention => "Attention",
            Category::Notifications => "Notifications",
            Category::Sessions => "Sessions",
            Category::ZellijTerminal => "Zellij terminal",
            Category::Web => "Web",
            Category::Advanced => "Advanced",
            Category::Themes => "Themes",
            Category::Borders => "Pane borders",
            Category::Keys => "Key bindings",
            Category::MouseBindings => "Mouse bindings",
            Category::ContextMenu => "Right-click menu",
            Category::PluginsAndEnvironment => "Plugins and environment",
        }
    }
    pub fn slug(&self) -> String {
        self.title()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect()
    }
    pub fn from_slug(slug: &str) -> Option<Category> {
        CATEGORIES
            .iter()
            .chain(SUB_PAGES.iter())
            .find(|category| category.slug() == slug)
            .copied()
    }
    pub fn link_label(&self) -> &'static str {
        match self {
            Category::Themes => "Edit themes…",
            Category::Borders => "Pane borders…",
            Category::Keys => "Key bindings and preset…",
            Category::MouseBindings => "Mouse bindings…",
            Category::ContextMenu => "Edit right-click menu…",
            Category::PluginsAndEnvironment => "Plugins and environment…",
            other => other.title(),
        }
    }
    pub fn search_words(&self) -> &'static str {
        match self {
            Category::Themes => "themes colors palette edit theme",
            Category::Borders => "borders border style rounded corners tiled floating",
            Category::Keys => {
                "key bindings keybindings keys shortcuts preset primary secondary unlock leader modifier"
            },
            Category::MouseBindings => "mouse bindings clicks wheel scroll",
            Category::ContextMenu => "right-click menu context menu items",
            Category::PluginsAndEnvironment => {
                "plugins aliases load plugins at start environment variables env"
            },
            _ => "",
        }
    }
    pub fn parent(&self) -> Option<Category> {
        match self {
            Category::Themes | Category::Borders => Some(Category::Appearance),
            Category::Keys => Some(Category::Keyboard),
            Category::MouseBindings | Category::ContextMenu => Some(Category::Mouse),
            Category::PluginsAndEnvironment => Some(Category::Advanced),
            _ => None,
        }
    }
    pub fn link_key(&self) -> Option<SettingKey> {
        match self {
            Category::Themes => Some(SettingKey::Themes),
            Category::Borders => Some(SettingKey::FrameBorderStyle),
            Category::Keys => Some(SettingKey::Keybinds),
            Category::MouseBindings => Some(SettingKey::Mousebinds),
            Category::ContextMenu => Some(SettingKey::ContextMenu),
            Category::PluginsAndEnvironment => Some(SettingKey::PluginAliases),
            _ => None,
        }
    }
    pub fn link_section(&self) -> &'static str {
        match self {
            Category::Themes => "Theme",
            Category::Borders => "Pane frames",
            Category::Keys => "Key bindings",
            Category::MouseBindings => "Mouse bindings",
            Category::ContextMenu => "Right-click menu",
            Category::PluginsAndEnvironment => "Plugins",
            _ => "",
        }
    }
    pub fn is_keys_screen(&self) -> bool {
        matches!(self, Category::Keys)
    }
    pub fn is_page(&self) -> bool {
        matches!(
            self,
            Category::Themes
                | Category::ContextMenu
                | Category::MouseBindings
                | Category::PluginsAndEnvironment
        )
    }
    pub fn has_rows(&self) -> bool {
        !self.is_keys_screen() && !self.is_page()
    }
    pub fn links(&self) -> Vec<Category> {
        SUB_PAGES
            .iter()
            .copied()
            .filter(|page| page.parent() == Some(*self))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    OnlyYou,
    Everyone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextCheck {
    AnyText,
    Path,
    IpAddress,
    KeyList,
    Key,
    WordList,
    Colour,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Toggle,
    OptionalToggle,
    Choice(&'static [&'static str]),
    OptionalChoice(&'static [&'static str]),
    Theme {
        can_be_unset: bool,
    },
    Text(TextCheck),
    Number {
        min: i64,
        max: i64,
        step: i64,
    },
    Decimal {
        min: i64,
        max: i64,
        step: i64,
        decimals: u32,
    },
    OptionalNumber {
        min: i64,
        max: i64,
        step: i64,
    },
    /// A font family picked from the installed ones; `unset` labels the
    /// choice that leaves it unset.
    FontFamily {
        unset: &'static str,
    },
    Keybindings,
    Mousebindings,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingInfo {
    pub name: &'static str,
    pub category: Category,
    pub description: &'static str,
    pub kind: SettingKind,
    pub default: &'static str,
    pub scope: Scope,
}

pub const UNSET_CHOICE: &str = "(not set)";
pub const BUNDLED_FONT: &str = "(bundled font)";
pub const SAME_AS_FONT: &str = "(same as Font)";
pub const MISSING_SUFFIX: &str = " (missing)";

pub fn option_value(label: &str) -> &str {
    if let Some(value) = INPUT_MODES
        .iter()
        .copied()
        .find(|value| mode_choice_label(value) == label)
    {
        return value;
    }
    label.strip_suffix(MISSING_SUFFIX).unwrap_or(label)
}

pub fn mode_choice_label(value: &str) -> String {
    crate::page::mode_label(value)
        .map(|label| label.to_owned())
        .unwrap_or_else(|| value.to_owned())
}

const LINE_STYLES: &[&str] = &["single", "double", "heavy", "dashed", "heavy_dashed"];
pub const INPUT_MODES: &[&str] = &[
    "normal", "locked", "pane", "tab", "resize", "move", "scroll", "session", "tmux",
];

fn info(
    name: &'static str,
    description: &'static str,
    kind: SettingKind,
    default: &'static str,
    scope: Scope,
) -> SettingInfo {
    SettingInfo {
        name,
        category: Category::Advanced,
        description,
        kind,
        default,
        scope,
    }
}

pub fn describe(key: SettingKey) -> SettingInfo {
    let mut info = describe_entry(key);
    info.category = placement(key).0;
    info
}

pub fn danger_warning(key: SettingKey) -> Option<&'static str> {
    match key {
        SettingKey::DangerouslyEnablePasteBufferRead => Some(
            "DANGEROUS: any program in a pane can now read everything you copy, including passwords",
        ),
        SettingKey::DangerouslyAllowWebServingWithoutACertificate => Some(
            "DANGEROUS: sessions are served without encryption, so anyone on the network can watch and type into them",
        ),
        _ => None,
    }
}

pub fn is_hidden(key: SettingKey) -> bool {
    matches!(key, SettingKey::ClientAsyncWorkerTasks)
}

fn describe_entry(key: SettingKey) -> SettingInfo {
    use Scope::*;
    use SettingKind::*;
    match key {
        SettingKey::Theme => info(
            "Theme",
            "Color theme, previewed live while browsing",
            Theme {
                can_be_unset: false,
            },
            "default",
            Everyone,
        ),
        SettingKey::ThemeDark => info(
            "Theme (dark terminal)",
            "Theme used when the terminal reports a dark palette",
            Theme { can_be_unset: true },
            "not set",
            Everyone,
        ),
        SettingKey::ThemeLight => info(
            "Theme (light terminal)",
            "Theme used when the terminal reports a light palette",
            Theme { can_be_unset: true },
            "not set",
            Everyone,
        ),
        SettingKey::ExplicitThemeHue => info(
            "Theme hue",
            "Pin dark or light instead of following the terminal",
            OptionalChoice(&["dark", "light"]),
            "not set",
            Everyone,
        ),
        SettingKey::SimplifiedUi => info(
            "Simplified UI",
            "Avoid arrow glyphs for fonts that lack them",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::PaneFrames => info(
            "Pane frames",
            "Draw frames around panes",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::PaneFrameStyle => info(
            "Pane frame style",
            "How much of each pane frame to draw",
            Choice(&["full", "titles", "none"]),
            "titles",
            Everyone,
        ),
        SettingKey::VisualBell => info(
            "Visual bell",
            "Flash pane and tab frames on a terminal bell",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::AttentionFrameMarkers => info(
            "Status on pane frames",
            "Show what a pane needs (approval, failure, done) in its frame title",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::AttentionTabMarkers => info(
            "Status on tabs",
            "Show what a tab's panes need (approval, failure, done) as a symbol in the tab bar",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::AttentionHostStatus => info(
            "Status to outer terminal",
            "Tell the terminal Zellij runs in what the session needs (when it supports it)",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::AttentionIdleRule => info(
            "Quiet detection",
            "Notice when busy output goes quiet in all panes or only in watched panes",
            Choice(&["all", "watched"]),
            "all",
            Everyone,
        ),
        SettingKey::AttentionDoneThresholdSecs => info(
            "Report finished commands after (seconds)",
            "Seconds a successful command must run before it is reported as done",
            Number {
                min: 0,
                max: 86400,
                step: 1,
            },
            "10",
            Everyone,
        ),
        SettingKey::AttentionTrackCommands => info(
            "Show long-running commands",
            "List commands as working once they run longer than the done threshold (interactive programs are skipped)",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::AttentionIdleActivitySecs => info(
            "Busy output for (seconds)",
            "Seconds of steady output before quiet detection applies",
            Number {
                min: 1,
                max: 3600,
                step: 1,
            },
            "10",
            Everyone,
        ),
        SettingKey::AttentionIdleSilenceSecs => info(
            "Quiet after (seconds)",
            "Seconds without output after which busy output counts as quiet",
            Number {
                min: 1,
                max: 3600,
                step: 1,
            },
            "3",
            Everyone,
        ),
        SettingKey::StyledUnderlines => info(
            "Styled underlines",
            "Pass curly and colored underlines to the terminal",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::GraphemeClusters => info(
            "Grapheme clusters",
            "Count emoji and accented letters as one character",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::Osc8Hyperlinks => info(
            "OSC 8 hyperlinks",
            "Pass clickable hyperlinks to the terminal",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::ThemeDir => info(
            "Theme folder",
            "Folder searched for extra theme files",
            Text(TextCheck::Path),
            "themes in the config folder",
            Everyone,
        ),
        SettingKey::FrameRoundedCorners => info(
            "Frame rounded corners",
            "Round the corners of pane frames",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::FrameHideSessionName => info(
            "Hide session name",
            "Hide the session name in pane frames",
            Toggle,
            "false",
            OnlyYou,
        ),
        SettingKey::FrameBorderStyle => info(
            "Border style",
            "Line style for every side of tiled pane borders",
            OptionalChoice(LINE_STYLES),
            "single",
            Everyone,
        ),
        SettingKey::FrameBorderTop => info(
            "Border top",
            "Line style for the top border of tiled panes",
            OptionalChoice(LINE_STYLES),
            "border style",
            Everyone,
        ),
        SettingKey::FrameBorderRight => info(
            "Border right",
            "Line style for the right border of tiled panes",
            OptionalChoice(LINE_STYLES),
            "border style",
            Everyone,
        ),
        SettingKey::FrameBorderBottom => info(
            "Border bottom",
            "Line style for the bottom border of tiled panes",
            OptionalChoice(LINE_STYLES),
            "border style",
            Everyone,
        ),
        SettingKey::FrameBorderLeft => info(
            "Border left",
            "Line style for the left border of tiled panes",
            OptionalChoice(LINE_STYLES),
            "border style",
            Everyone,
        ),
        SettingKey::FrameBorderRoundedCorners => info(
            "Tiled rounded corners",
            "Rounded corners for tiled panes only",
            OptionalToggle,
            "rounded corners",
            Everyone,
        ),
        SettingKey::FrameFloatingBorderStyle => info(
            "Floating border style",
            "Line style for every side of floating pane borders",
            OptionalChoice(LINE_STYLES),
            "border style",
            Everyone,
        ),
        SettingKey::FrameFloatingBorderTop => info(
            "Floating border top",
            "Line style for the top border of floating panes",
            OptionalChoice(LINE_STYLES),
            "floating border style",
            Everyone,
        ),
        SettingKey::FrameFloatingBorderRight => info(
            "Floating border right",
            "Line style for the right border of floating panes",
            OptionalChoice(LINE_STYLES),
            "floating border style",
            Everyone,
        ),
        SettingKey::FrameFloatingBorderBottom => info(
            "Floating border bottom",
            "Line style for the bottom border of floating panes",
            OptionalChoice(LINE_STYLES),
            "floating border style",
            Everyone,
        ),
        SettingKey::FrameFloatingBorderLeft => info(
            "Floating border left",
            "Line style for the left border of floating panes",
            OptionalChoice(LINE_STYLES),
            "floating border style",
            Everyone,
        ),
        SettingKey::FrameFloatingBorderRoundedCorners => info(
            "Floating rounded corners",
            "Rounded corners for floating panes only",
            OptionalToggle,
            "border rounded corners",
            Everyone,
        ),
        SettingKey::Keybinds => info(
            "Key bindings",
            "Keybinding preset, leader keys and your own keybindings",
            SettingKind::Keybindings,
            "default preset",
            OnlyYou,
        ),
        SettingKey::Mousebinds => info(
            "Mouse bindings",
            "What clicks, the wheel and drags do in each mode",
            SettingKind::Mousebindings,
            "the preset's mouse bindings",
            OnlyYou,
        ),
        SettingKey::PluginAliases => info(
            "Plugin aliases",
            "Names for plugins, used by layouts, keybindings and other plugins",
            Block,
            "built-in aliases",
            Everyone,
        ),
        SettingKey::LoadPlugins => info(
            "Plugins loaded at start",
            "Plugins loaded in the background when a session starts",
            Block,
            "built-in list",
            Everyone,
        ),
        SettingKey::Env => info(
            "Environment variables",
            "Variables for new panes, shared by everyone in this session",
            Block,
            "none",
            Everyone,
        ),
        SettingKey::ContextMenu => info(
            "Right-click menu items",
            "Items of the right-click menus",
            Block,
            "built-in items",
            OnlyYou,
        ),
        SettingKey::Themes => info(
            "Themes",
            "Themes defined in the config file",
            Block,
            "none",
            OnlyYou,
        ),
        SettingKey::DoubleTapDelay => info(
            "Double-tap delay",
            "Maximum interval between double-tap keys, in milliseconds",
            Number {
                min: 0,
                max: 10000,
                step: 50,
            },
            "600",
            OnlyYou,
        ),
        SettingKey::MouseMode => info(
            "Mouse mode",
            "Handle mouse events (Shift bypasses it)",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::AdvancedMouseActions => info(
            "Advanced mouse actions",
            "Hover effects and pane grouping with the mouse",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::MouseScrollResize => info(
            "Ctrl+wheel resizes",
            "Ctrl and the mouse wheel resize panes",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::ScrollModeSync => info(
            "Scrolling enters scroll mode",
            "Scrolling a pane enters and leaves scroll mode",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::MouseHoverEffects => info(
            "Hover effects",
            "Highlight frames and show help text on hover",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::MouseHoverTips => info(
            "Hover tips",
            "Show tips on hover, such as resize and grouping hints and the help of a setting here",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::FocusFollowsMouse => info(
            "Focus follows mouse",
            "Focus the pane under the mouse",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::MouseClickThrough => info(
            "Click through",
            "A focusing click is also sent to the pane",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::ContextMenuEnabled => info(
            "Right-click menu",
            "A right click opens the menu; when off it goes to the focused pane",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::Osc133CommandSelection => info(
            "Select command output",
            "Triple-click selects a marked command and its output",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::WordSeparators => info(
            "Word separators",
            "Characters that end a word on double-click",
            Text(TextCheck::AnyText),
            "[]{}<>()",
            Everyone,
        ),
        SettingKey::CopyCommand => info(
            "Copy command",
            "Command that receives copied text instead of OSC 52",
            Text(TextCheck::AnyText),
            "not set",
            Everyone,
        ),
        SettingKey::CopyClipboard => info(
            "Copy clipboard",
            "Clipboard that copied text goes to",
            Choice(&["system", "primary"]),
            "system",
            Everyone,
        ),
        SettingKey::CopyOnSelect => info(
            "Copy on select",
            "Copy text as soon as it is selected",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::DangerouslyEnablePasteBufferRead => info(
            "Allow programs to read the clipboard",
            "Let programs running in panes read the clipboard",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::AttentionTrayIcon => info(
            "Tray icon",
            "Show the desktop app's icon in the tray or menu bar (sessions and notifications continue when hidden)",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::AttentionEnabled => info(
            "Attention Features",
            "Track what panes need (approval, failures, finished commands) and show it: markers, the inbox, the session card, the session indicator, the tray badge and desktop notifications. When off, every other Attention and Notifications setting has no effect",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::AttentionPopupNeedsYou => info(
            "Needs you pop-ups",
            "Show a desktop notification when something needs you",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::AttentionPopupFailed => info(
            "Failed pop-ups",
            "Show a desktop notification when a command fails",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::AttentionPopupDone => info(
            "Done pop-ups",
            "Show a desktop notification when a long command finishes",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeNeedsYou => info(
            "Needs you badge",
            "Count items that need you on the tray icon",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeFailed => info(
            "Failed badge",
            "Count failed commands on the tray icon",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeDone => info(
            "Done badge",
            "Count finished commands on the tray icon",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeWorking => info(
            "Working badge",
            "Count working programs on the tray icon",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeQuiet => info(
            "Gone quiet badge",
            "Count panes that went quiet on the tray icon",
            Toggle,
            "false",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeNewOutput => info(
            "New output badge",
            "Count panes with unseen output on the tray icon",
            Toggle,
            "false",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeColorNeedsYou => info(
            "Needs you colour",
            "Tray badge colour for items that need you; not set uses orange",
            Text(TextCheck::Colour),
            "#ff8c00",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeColorFailed => info(
            "Failed colour",
            "Tray badge colour for failed commands; not set uses red",
            Text(TextCheck::Colour),
            "#e5484d",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeColorDone => info(
            "Done colour",
            "Tray badge colour for finished commands; not set uses green",
            Text(TextCheck::Colour),
            "#30a46c",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeColorWorking => info(
            "Working colour",
            "Tray badge colour for working programs; not set uses blue",
            Text(TextCheck::Colour),
            "#3e82f7",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeColorQuiet => info(
            "Gone quiet colour",
            "Tray badge colour for panes that went quiet; not set uses gray",
            Text(TextCheck::Colour),
            "#8b8d98",
            OnlyYou,
        ),
        SettingKey::AttentionBadgeColorNewOutput => info(
            "New output colour",
            "Tray badge colour for panes with unseen output; not set uses teal",
            Text(TextCheck::Colour),
            "#12a594",
            OnlyYou,
        ),
        SettingKey::AttentionNotificationDetails => info(
            "Notification details",
            "Show program and command text in desktop notifications",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::AttentionStartupCard => info(
            "Inbox card at startup",
            "When to show the inbox card as a session starts or you reattach: when something needs you, always when other sessions run, or never",
            Choice(&["attention", "always", "never"]),
            "attention",
            Everyone,
        ),
        SettingKey::SessionIndicator => info(
            "Session indicator",
            "Show other sessions in the tab bar",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::SwapLayoutNotification => info(
            "Layout notification",
            "Briefly show the layout name when it changes",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::BarsHiddenOnStart => info(
            "Bars hidden on start",
            "Bars a new session starts with hidden",
            Choice(&[
                "none",
                "all",
                "tab-bar",
                "status-bar",
                "compact-bar",
                "tab-bar,status-bar",
            ]),
            "none",
            Everyone,
        ),
        SettingKey::HiddenBarsNotification => info(
            "Hidden bars notification",
            "Briefly show what was hidden and how to show it again",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::ModeHintsWhenBarsHidden => info(
            "Mode hints when bars hidden",
            "Show the current mode's keys in a corner while the bar that shows them is hidden",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::DefaultMode => info(
            "Default mode",
            "Input mode to return to after each action",
            Choice(INPUT_MODES),
            "normal",
            OnlyYou,
        ),
        SettingKey::DefaultShell => info(
            "Default shell",
            "Program started in new terminal panes",
            Text(TextCheck::Path),
            "$SHELL",
            Everyone,
        ),
        SettingKey::DefaultCwd => info(
            "Default folder",
            "Starting folder for new panes",
            Text(TextCheck::Path),
            "current folder",
            Everyone,
        ),
        SettingKey::DefaultLayout => info(
            "Default layout",
            "Layout name or path used for new sessions",
            Text(TextCheck::Path),
            "default",
            Everyone,
        ),
        SettingKey::KeybindsDir => info(
            "Keybinding preset folder",
            "Folder searched for keybinding presets",
            Text(TextCheck::Path),
            "a \"keybinds\" folder in the config directory",
            Everyone,
        ),
        SettingKey::LayoutDir => info(
            "Layout folder",
            "Folder searched for layouts",
            Text(TextCheck::Path),
            "layouts in the config folder",
            Everyone,
        ),
        SettingKey::AutoLayout => info(
            "Auto layout",
            "Arrange panes with swap layouts when possible",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::StackedResize => info(
            "Stacked resize",
            "Stack panes when resizing beyond their size",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::StackedPaneList => info(
            "Stacked pane list",
            "Show stacked panes as a list of titles",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::StackedPaneListOrientation => info(
            "Stacked pane list orientation",
            "Show the titles of new stacks in a column or in a row",
            Choice(&["vertical", "horizontal"]),
            "vertical",
            Everyone,
        ),
        SettingKey::MirrorResizesSourcePane => info(
            "Mirrors resize their source pane",
            "Let a focused mirror resize the mirrored pane's program to fit it",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::LiveViewReleaseKey => info(
            "Live view release key",
            "An extra key that stops typing into a live pane view (Alt Enter always works)",
            Text(TextCheck::Key),
            "not set",
            Everyone,
        ),
        SettingKey::NestedSessionHandling => info(
            "Nested sessions",
            "What to do with a Zellij session inside a pane",
            Choice(&["ask", "fullscreen", "descend", "never"]),
            "ask",
            Everyone,
        ),
        SettingKey::NestedSessionHostCheck => info(
            "Check the host before announcing",
            "Only announce this session to a terminal that identifies itself as Zellij",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::ScrollBufferSize => info(
            "Scrollback lines",
            "Lines kept in each pane's scrollback",
            Number {
                min: 0,
                max: 1_000_000,
                step: 1000,
            },
            "10000",
            Everyone,
        ),
        SettingKey::ScrollbackEditor => info(
            "Scrollback editor",
            "Editor that opens a pane's scrollback",
            Text(TextCheck::Path),
            "$EDITOR or $VISUAL",
            Everyone,
        ),
        SettingKey::SessionName => info(
            "Session name",
            "Name of the session created when Zellij starts",
            Text(TextCheck::AnyText),
            "a random name",
            Everyone,
        ),
        SettingKey::AttachToSession => info(
            "Attach to named session",
            "Attach to the named session if it already exists",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::SessionSerialization => info(
            "Save sessions",
            "Save sessions so they can be resurrected",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::SerializePaneViewport => info(
            "Save pane contents",
            "Save visible pane contents with the session",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::ScrollbackLinesToSerialize => info(
            "Saved scrollback lines",
            "Scrollback lines saved with pane contents (0 = all)",
            Number {
                min: 0,
                max: 1_000_000,
                step: 100,
            },
            "0",
            Everyone,
        ),
        SettingKey::SerializationInterval => info(
            "Save interval (seconds)",
            "How often sessions are saved",
            Number {
                min: 1,
                max: 86_400,
                step: 10,
            },
            "60",
            Everyone,
        ),
        SettingKey::MirrorSession => info(
            "Mirror session",
            "All users see and control the same view",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::OnQuit => info(
            "On quit",
            "Ask (with quit or detach preselected), or quit or detach without asking",
            Choice(&["ask_quit", "ask_detach", "quit", "detach"]),
            "ask_quit",
            Everyone,
        ),
        SettingKey::OnForceClose => info(
            "On force close",
            "Detach or quit when the terminal closes",
            Choice(&["detach", "quit"]),
            "detach",
            Everyone,
        ),
        SettingKey::DisableSessionMetadata => info(
            "Disable session metadata",
            "Do not write session details to disk",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::PostCommandDiscoveryHook => info(
            "Command discovery hook",
            "Command that edits discovered commands before saving",
            Text(TextCheck::AnyText),
            "not set",
            Everyone,
        ),
        SettingKey::ShowStartupTips => info(
            "Startup tips",
            "Show a tip when a session starts",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::RedactDiagnostics => info(
            "Redact diagnostics",
            "Leave text from outside Zellij out of diagnostics (DevTools, dump-diagnostics): plugins' arguments, paths, URLs and error details, which stay in Zellij's log, and pane titles. Plugins' own names remain. Off, every diagnostics reader sees full details. For the whole session: on while any client turns it on",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::ShowReleaseNotes => info(
            "Release notes",
            "Show release notes after an upgrade",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::ShowSetupScreen => info(
            "Setup screen",
            "Offer desktop integration when a session starts",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::SupportKittyKeyboardProtocol => info(
            "Kitty keyboard protocol",
            "Use the kitty keyboard protocol when available",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::SupportKittyGraphicsProtocol => info(
            "Kitty graphics protocol",
            "Pass images through when the terminal supports it",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::HostNotificationProtocol => info(
            "Notification protocol",
            "How notifications reach the outer terminal",
            Choice(&["auto", "osc9", "osc99", "bell", "off"]),
            "auto",
            Everyone,
        ),
        SettingKey::WebServer => info(
            "Web server",
            "Start the web server with new sessions",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::WebSharing => info(
            "Web sharing",
            "Whether read-only web logins can watch new sessions (full logins reach every session unless disabled)",
            Choice(&["on", "off", "disabled"]),
            "off",
            Everyone,
        ),
        SettingKey::WebServerIp => info(
            "Address",
            "IP address the web server listens on",
            Text(TextCheck::IpAddress),
            "127.0.0.1",
            Everyone,
        ),
        SettingKey::WebServerPort => info(
            "Port",
            "Port the web server listens on",
            Number {
                min: 1,
                max: 65_535,
                step: 1,
            },
            "8082",
            Everyone,
        ),
        SettingKey::WebServerCert => info(
            "Certificate",
            "TLS certificate file for the web server",
            Text(TextCheck::Path),
            "not set",
            Everyone,
        ),
        SettingKey::WebServerKey => info(
            "Private key",
            "TLS key file for the web server",
            Text(TextCheck::Path),
            "not set",
            Everyone,
        ),
        SettingKey::EnforceHttpsForLocalhost => info(
            "HTTPS on localhost",
            "Require HTTPS even on localhost",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::DangerouslyAllowWebServingWithoutACertificate => info(
            "Allow HTTP without certificate",
            "Serve the web client over plain HTTP on addresses other than localhost",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::ClientAsyncWorkerTasks => info(
            "Web worker tasks",
            "Background threads of a zellij attach to a remote session URL; 0 uses one per CPU core",
            Number {
                min: 0,
                max: 256,
                step: 1,
            },
            "4",
            Everyone,
        ),
        SettingKey::WebClientFont => info(
            "Font",
            "Font used by the browser terminal",
            Text(TextCheck::AnyText),
            "monospace",
            Everyone,
        ),
        SettingKey::WebClientFontSize => info(
            "Font size",
            "Font size used by the browser terminal",
            Number {
                min: 1,
                max: 200,
                step: 1,
            },
            "browser default",
            Everyone,
        ),
        SettingKey::WebClientCursorBlink => info(
            "Cursor blink",
            "Blink the cursor in the browser terminal",
            Toggle,
            "false",
            Everyone,
        ),
        SettingKey::WebClientCursorStyle => info(
            "Cursor style",
            "Cursor shape in the browser terminal",
            OptionalChoice(&["block", "bar", "underline"]),
            "block",
            Everyone,
        ),
        SettingKey::WebClientCursorInactiveStyle => info(
            "Inactive cursor",
            "Cursor shape when the browser tab is not focused",
            OptionalChoice(&["outline", "block", "bar", "underline", "no_style"]),
            "outline",
            Everyone,
        ),
        SettingKey::WebClientMacOptionIsMeta => info(
            "Option is Meta (macOS)",
            "Treat the macOS Option key as Meta",
            Toggle,
            "true",
            Everyone,
        ),
        SettingKey::WebClientBaseUrl => info(
            "Base URL",
            "Path prefix the web client is served under",
            Text(TextCheck::AnyText),
            "/",
            Everyone,
        ),
        SettingKey::TerminalFont => info(
            "Font",
            "Font family, chosen from the monospaced fonts installed on this computer",
            FontFamily {
                unset: BUNDLED_FONT,
            },
            "bundled font",
            OnlyYou,
        ),
        SettingKey::TerminalFontBold => info(
            "Bold font",
            "Font family for bold text in place of the Font's own bold",
            FontFamily {
                unset: SAME_AS_FONT,
            },
            "same as Font",
            OnlyYou,
        ),
        SettingKey::TerminalFontItalic => info(
            "Italic font",
            "Font family for italic text in place of the Font's own italic",
            FontFamily {
                unset: SAME_AS_FONT,
            },
            "same as Font",
            OnlyYou,
        ),
        SettingKey::TerminalFontBoldItalic => info(
            "Bold italic font",
            "Font family for bold italic text in place of the Font's own bold italic",
            FontFamily {
                unset: SAME_AS_FONT,
            },
            "same as Font",
            OnlyYou,
        ),
        SettingKey::TerminalFontSize => info(
            "Font size",
            "Font size in points",
            Decimal {
                min: 10,
                max: 2000,
                step: 10,
                decimals: 1,
            },
            "12",
            OnlyYou,
        ),
        SettingKey::TerminalFontWeight => info(
            "Font weight",
            "Weight of regular text, from 100 (thin) to 900 (black); the bundled font has only regular and bold, so it turns bold above 500",
            Number {
                min: 100,
                max: 900,
                step: 100,
            },
            "400",
            OnlyYou,
        ),
        SettingKey::TerminalSystemFonts => info(
            "System fonts",
            "Use fonts installed on this computer for characters the chosen font lacks",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::TerminalLigatures => info(
            "Ligatures",
            "Join character sequences into ligatures when the font has them",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::TerminalBidi => info(
            "Bidirectional text",
            "Reorder and shape right-to-left text; ltr keeps rows left-to-right, auto detects direction per row, off disables it",
            Choice(&["ltr", "auto", "off"]),
            "ltr",
            OnlyYou,
        ),
        SettingKey::TerminalFontFeatures => info(
            "Font features",
            "OpenType features separated by commas, eg. ss01, -calt",
            Text(TextCheck::WordList),
            "none",
            OnlyYou,
        ),
        SettingKey::TerminalCursorStyle => info(
            "Cursor style",
            "Cursor shape; not set lets programs choose",
            OptionalChoice(&["block", "bar", "underline"]),
            "not set",
            OnlyYou,
        ),
        SettingKey::TerminalCursorBlink => info(
            "Cursor blink",
            "Blink the cursor; not set lets programs choose",
            OptionalToggle,
            "not set",
            OnlyYou,
        ),
        SettingKey::TerminalCursorUnfocusedHollow => info(
            "Hollow cursor when unfocused",
            "Draw the cursor as an outline while the window is not focused",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::TerminalTerminalRequests => info(
            "Commands from other apps",
            "Where a command opens when another app uses Zellij as its terminal (zellij terminal -e)",
            Choice(&["new_session", "existing_session"]),
            "new_session",
            OnlyYou,
        ),
        SettingKey::TerminalStartupMode => info(
            "Startup mode",
            "How the window opens",
            Choice(&["remember", "windowed", "maximized", "fullscreen"]),
            "remember",
            OnlyYou,
        ),
        SettingKey::TerminalInitialColumns => info(
            "Initial columns",
            "Width of a new window in characters; 0 fits the screen",
            OptionalNumber {
                min: 2,
                max: 1000,
                step: 10,
            },
            "0 (fit the screen)",
            OnlyYou,
        ),
        SettingKey::TerminalInitialRows => info(
            "Initial rows",
            "Height of a new window in lines; 0 fits the screen",
            OptionalNumber {
                min: 2,
                max: 1000,
                step: 5,
            },
            "0 (fit the screen)",
            OnlyYou,
        ),
        SettingKey::TerminalOpacity => info(
            "Opacity",
            "Window opacity from 0 (clear) to 1 (solid)",
            Decimal {
                min: 0,
                max: 100,
                step: 10,
                decimals: 2,
            },
            "1",
            OnlyYou,
        ),
        SettingKey::TerminalOpacityMode => info(
            "Opacity applies to",
            "Make only the background see-through, or everything",
            Choice(&["background", "everything"]),
            "background",
            OnlyYou,
        ),
        SettingKey::TerminalBlur => info(
            "Blur behind",
            "Blur what shows through a see-through window",
            Toggle,
            "false",
            OnlyYou,
        ),
        SettingKey::TerminalTitlebarTheme => info(
            "Titlebar theme",
            "Light or dark titlebar, or follow the system",
            Choice(&["system", "light", "dark"]),
            "system",
            OnlyYou,
        ),
        SettingKey::TerminalWindowDecorations => info(
            "Window titlebar",
            "Show the titlebar and borders of the window (takes effect in new windows)",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::TerminalPadding => info(
            "Padding",
            "Space around the text on all sides, in pixels",
            Decimal {
                min: 0,
                max: 10_000,
                step: 10,
                decimals: 1,
            },
            "0",
            OnlyYou,
        ),
        SettingKey::TerminalPaddingTop => info(
            "Padding top",
            "Space above the text, in pixels",
            Decimal {
                min: 0,
                max: 10_000,
                step: 10,
                decimals: 1,
            },
            "same as padding",
            OnlyYou,
        ),
        SettingKey::TerminalPaddingRight => info(
            "Padding right",
            "Space right of the text, in pixels",
            Decimal {
                min: 0,
                max: 10_000,
                step: 10,
                decimals: 1,
            },
            "same as padding",
            OnlyYou,
        ),
        SettingKey::TerminalPaddingBottom => info(
            "Padding bottom",
            "Space below the text, in pixels",
            Decimal {
                min: 0,
                max: 10_000,
                step: 10,
                decimals: 1,
            },
            "same as padding",
            OnlyYou,
        ),
        SettingKey::TerminalPaddingLeft => info(
            "Padding left",
            "Space left of the text, in pixels",
            Decimal {
                min: 0,
                max: 10_000,
                step: 10,
                decimals: 1,
            },
            "same as padding",
            OnlyYou,
        ),
        SettingKey::TerminalPaddingBalance => info(
            "Balance padding",
            "Share leftover space evenly around the text",
            Toggle,
            "false",
            OnlyYou,
        ),
        SettingKey::TerminalPaddingColor => info(
            "Padding color",
            "Fill padding with the background, or extend the edge cells",
            Choice(&["background", "extend"]),
            "background",
            OnlyYou,
        ),
        SettingKey::TerminalLineHeight => info(
            "Line height",
            "Line height as a multiple of the font's",
            Decimal {
                min: 50,
                max: 300,
                step: 5,
                decimals: 2,
            },
            "1",
            OnlyYou,
        ),
        SettingKey::TerminalCellWidth => info(
            "Cell width",
            "Character width as a multiple of the font's",
            Decimal {
                min: 50,
                max: 300,
                step: 5,
                decimals: 2,
            },
            "1",
            OnlyYou,
        ),
        SettingKey::TerminalBaselineOffset => info(
            "Baseline offset",
            "Move text up or down, in pixels",
            Number {
                min: -64,
                max: 64,
                step: 1,
            },
            "0",
            OnlyYou,
        ),
        SettingKey::TerminalUnderlineOffset => info(
            "Underline offset",
            "Move underlines up or down, in pixels",
            Number {
                min: -64,
                max: 64,
                step: 1,
            },
            "0",
            OnlyYou,
        ),
        SettingKey::TerminalUnderlineThickness => info(
            "Underline thickness",
            "Make underlines thicker or thinner, in pixels",
            Number {
                min: -64,
                max: 64,
                step: 1,
            },
            "0",
            OnlyYou,
        ),
        SettingKey::TerminalMinimumContrast => info(
            "Minimum contrast",
            "Lighten or darken text to reach this contrast, from 1 (off) to 21",
            Decimal {
                min: 10,
                max: 210,
                step: 5,
                decimals: 1,
            },
            "1",
            OnlyYou,
        ),
        SettingKey::TerminalSmoothScrolling => info(
            "Smooth scrolling",
            "Animate scrolling",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::TerminalScrollAnimationDuration => info(
            "Scroll animation (ms)",
            "Length of the scroll animation in milliseconds",
            Number {
                min: 1,
                max: 1000,
                step: 10,
            },
            "100",
            OnlyYou,
        ),
        SettingKey::TerminalScrollMomentum => info(
            "Scroll momentum",
            "Keep scrolling briefly after a touchpad flick",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::TerminalScrollMomentumFriction => info(
            "Momentum friction",
            "How quickly momentum scrolling slows down, from 0.5 to 10",
            Decimal {
                min: 5,
                max: 100,
                step: 5,
                decimals: 1,
            },
            "2",
            OnlyYou,
        ),
        SettingKey::TerminalBell => info(
            "Bell",
            "What the window does when a program rings the bell",
            Choice(&["visual", "audible", "both", "none"]),
            "visual",
            OnlyYou,
        ),
        SettingKey::TerminalOpenLinks => info(
            "Open links",
            "Open links with a click (hold Shift when the pane's program uses the mouse)",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::TerminalOpenLinksWithShift => info(
            "Open links with Shift+click",
            "Shift+click opens links in every pane",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::TerminalShiftDragSelects => info(
            "Shift+drag selects",
            "Shift+drag marks any text in the window, including bars and frames, for the copy keys",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::TerminalReuseSessionWindows => info(
            "One window per session",
            "Switching to a session that already has a window brings that window forward and closes this one",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::TerminalMiddleClickPaste => info(
            "Middle-click paste",
            "Paste with the middle mouse button",
            Toggle,
            "true",
            OnlyYou,
        ),
        SettingKey::TerminalAllowRemoteClipboardRead => info(
            "Remote sessions can read the clipboard",
            "Let programs in a session on another machine read this computer's clipboard",
            Toggle,
            "false",
            OnlyYou,
        ),
        SettingKey::TerminalHidePointerWhileTyping => info(
            "Hide pointer while typing",
            "Hide the mouse pointer until it moves again",
            Toggle,
            "false",
            OnlyYou,
        ),
        SettingKey::TerminalMacosOptionAsAlt => info(
            "Option as Alt (macOS)",
            "Which Option keys act as Alt",
            Choice(&["left", "right", "both", "none"]),
            "left",
            OnlyYou,
        ),
        SettingKey::TerminalPasteKeys => info(
            "Paste keys",
            "Keys that paste, separated by commas, eg. Ctrl Shift v, Shift Insert",
            Text(TextCheck::KeyList),
            "Ctrl Shift v, Shift Insert",
            OnlyYou,
        ),
        SettingKey::TerminalCopyKeys => info(
            "Copy keys",
            "Keys that copy the Shift+drag selection, separated by commas",
            Text(TextCheck::KeyList),
            "Ctrl Shift c",
            OnlyYou,
        ),
        SettingKey::TerminalZoomInKeys => info(
            "Zoom in keys",
            "Keys that make text larger, separated by commas",
            Text(TextCheck::KeyList),
            "Ctrl =, Ctrl +",
            OnlyYou,
        ),
        SettingKey::TerminalZoomOutKeys => info(
            "Zoom out keys",
            "Keys that make text smaller, separated by commas",
            Text(TextCheck::KeyList),
            "Ctrl -",
            OnlyYou,
        ),
        SettingKey::TerminalZoomResetKeys => info(
            "Zoom reset keys",
            "Keys that reset the text size, separated by commas",
            Text(TextCheck::KeyList),
            "Ctrl 0",
            OnlyYou,
        ),
        SettingKey::TerminalFullscreenKeys => info(
            "Fullscreen keys",
            "Keys that toggle fullscreen, separated by commas",
            Text(TextCheck::KeyList),
            "F11",
            OnlyYou,
        ),
        SettingKey::TerminalColorForeground => info(
            "Foreground",
            "Text color; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorBackground => info(
            "Background",
            "Background color; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorCursor => info(
            "Cursor",
            "Cursor color; not set uses the text color",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorBlack => info(
            "Black",
            "Terminal color black; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorRed => info(
            "Red",
            "Terminal color red; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorGreen => info(
            "Green",
            "Terminal color green; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorYellow => info(
            "Yellow",
            "Terminal color yellow; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorBlue => info(
            "Blue",
            "Terminal color blue; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorMagenta => info(
            "Magenta",
            "Terminal color magenta; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorCyan => info(
            "Cyan",
            "Terminal color cyan; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorWhite => info(
            "White",
            "Terminal color white; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorBrightBlack => info(
            "Bright black",
            "Terminal color bright black; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorBrightRed => info(
            "Bright red",
            "Terminal color bright red; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorBrightGreen => info(
            "Bright green",
            "Terminal color bright green; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorBrightYellow => info(
            "Bright yellow",
            "Terminal color bright yellow; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorBrightBlue => info(
            "Bright blue",
            "Terminal color bright blue; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorBrightMagenta => info(
            "Bright magenta",
            "Terminal color bright magenta; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorBrightCyan => info(
            "Bright cyan",
            "Terminal color bright cyan; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
        SettingKey::TerminalColorBrightWhite => info(
            "Bright white",
            "Terminal color bright white; not set uses the theme",
            Text(TextCheck::Colour),
            "from theme",
            OnlyYou,
        ),
    }
}

pub const SECTION_ORDER: [&str; 44] = [
    "Startup",
    "Quitting",
    "Starting points",
    "Nested sessions",
    "Theme",
    "Interface",
    "Pane frames",
    "Bars",
    "Text",
    "Tiled pane borders",
    "Floating pane borders",
    "Key bindings",
    "Input",
    "Mouse",
    "Right-click menu",
    "Mouse bindings",
    "Clipboard",
    "Selection",
    "Layouts",
    "Scrollback",
    "Mirrors",
    "Attention",
    "Inside Zellij",
    "Outside Zellij",
    "Timing",
    "Delivery",
    "Desktop pop-ups",
    "Tray badge",
    "Tray badge colours",
    "Session name",
    "Resurrection",
    "Behaviour",
    "Font",
    "Cursor",
    "Window",
    "Padding",
    "Spacing",
    "Scrolling",
    "Window behaviour",
    "Shortcuts",
    "Text and cursor",
    "Terminal colors",
    "Server",
    "Browser client",
];

const ADVANCED_SECTIONS: [&str; 4] = ["Plugins", "Folders", "Terminal support", "Security"];

pub fn placement(key: SettingKey) -> (Category, &'static str) {
    use Category as C;
    use SettingKey::*;
    match key {
        ShowStartupTips | ShowReleaseNotes | ShowSetupScreen => (C::General, "Startup"),
        OnQuit | OnForceClose => (C::General, "Quitting"),
        DefaultShell | DefaultCwd | DefaultLayout => (C::General, "Starting points"),
        NestedSessionHandling | NestedSessionHostCheck => (C::General, "Nested sessions"),
        Theme | ThemeDark | ThemeLight | ExplicitThemeHue => (C::Appearance, "Theme"),
        SimplifiedUi | VisualBell => (C::Appearance, "Interface"),
        PaneFrames | PaneFrameStyle | FrameRoundedCorners | FrameHideSessionName => {
            (C::Appearance, "Pane frames")
        },
        BarsHiddenOnStart | HiddenBarsNotification | ModeHintsWhenBarsHidden | SessionIndicator => {
            (C::Appearance, "Bars")
        },
        StyledUnderlines | Osc8Hyperlinks | GraphemeClusters => (C::Appearance, "Text"),
        FrameBorderStyle
        | FrameBorderTop
        | FrameBorderRight
        | FrameBorderBottom
        | FrameBorderLeft
        | FrameBorderRoundedCorners => (C::Borders, "Tiled pane borders"),
        FrameFloatingBorderStyle
        | FrameFloatingBorderTop
        | FrameFloatingBorderRight
        | FrameFloatingBorderBottom
        | FrameFloatingBorderLeft
        | FrameFloatingBorderRoundedCorners => (C::Borders, "Floating pane borders"),
        Keybinds => (C::Keys, ""),
        DefaultMode | SupportKittyKeyboardProtocol | DoubleTapDelay => (C::Keyboard, "Input"),
        MouseMode | AdvancedMouseActions | MouseScrollResize | ScrollModeSync
        | MouseHoverEffects | MouseHoverTips | FocusFollowsMouse | MouseClickThrough => {
            (C::Mouse, "Mouse")
        },
        ContextMenuEnabled => (C::Mouse, "Right-click menu"),
        ContextMenu => (C::ContextMenu, ""),
        Mousebinds => (C::MouseBindings, ""),
        CopyCommand | CopyClipboard | CopyOnSelect => (C::Clipboard, "Clipboard"),
        Osc133CommandSelection | WordSeparators => (C::Clipboard, "Selection"),
        AutoLayout
        | StackedResize
        | StackedPaneList
        | StackedPaneListOrientation
        | SwapLayoutNotification => (C::PanesAndLayouts, "Layouts"),
        ScrollBufferSize | ScrollbackEditor => (C::PanesAndLayouts, "Scrollback"),
        MirrorResizesSourcePane | LiveViewReleaseKey => (C::PanesAndLayouts, "Mirrors"),
        AttentionEnabled => (C::Attention, "Attention"),
        AttentionFrameMarkers | AttentionTabMarkers | AttentionStartupCard => {
            (C::Attention, "Inside Zellij")
        },
        AttentionHostStatus => (C::Attention, "Outside Zellij"),
        HostNotificationProtocol | AttentionTrayIcon | AttentionNotificationDetails => {
            (C::Notifications, "Delivery")
        },
        AttentionPopupNeedsYou | AttentionPopupFailed | AttentionPopupDone => {
            (C::Notifications, "Desktop pop-ups")
        },
        AttentionBadgeNeedsYou
        | AttentionBadgeFailed
        | AttentionBadgeDone
        | AttentionBadgeWorking
        | AttentionBadgeQuiet
        | AttentionBadgeNewOutput => (C::Notifications, "Tray badge"),
        AttentionBadgeColorNeedsYou
        | AttentionBadgeColorFailed
        | AttentionBadgeColorDone
        | AttentionBadgeColorWorking
        | AttentionBadgeColorQuiet
        | AttentionBadgeColorNewOutput => (C::Notifications, "Tray badge colours"),
        AttentionIdleRule
        | AttentionDoneThresholdSecs
        | AttentionTrackCommands
        | AttentionIdleActivitySecs
        | AttentionIdleSilenceSecs => (C::Attention, "Timing"),
        SessionName | AttachToSession => (C::Sessions, "Session name"),
        SessionSerialization
        | SerializePaneViewport
        | ScrollbackLinesToSerialize
        | SerializationInterval
        | PostCommandDiscoveryHook => (C::Sessions, "Resurrection"),
        MirrorSession | DisableSessionMetadata => (C::Sessions, "Behaviour"),
        TerminalFont
        | TerminalFontBold
        | TerminalFontItalic
        | TerminalFontBoldItalic
        | TerminalFontSize
        | TerminalFontWeight
        | TerminalSystemFonts
        | TerminalLigatures
        | TerminalBidi
        | TerminalFontFeatures => (C::ZellijTerminal, "Font"),
        TerminalCursorStyle | TerminalCursorBlink | TerminalCursorUnfocusedHollow => {
            (C::ZellijTerminal, "Cursor")
        },
        TerminalStartupMode
        | TerminalTerminalRequests
        | TerminalInitialColumns
        | TerminalInitialRows
        | TerminalOpacity
        | TerminalOpacityMode
        | TerminalBlur
        | TerminalWindowDecorations
        | TerminalTitlebarTheme => (C::ZellijTerminal, "Window"),
        TerminalPadding
        | TerminalPaddingTop
        | TerminalPaddingRight
        | TerminalPaddingBottom
        | TerminalPaddingLeft
        | TerminalPaddingBalance
        | TerminalPaddingColor => (C::ZellijTerminal, "Padding"),
        TerminalLineHeight
        | TerminalCellWidth
        | TerminalBaselineOffset
        | TerminalUnderlineOffset
        | TerminalUnderlineThickness
        | TerminalMinimumContrast => (C::ZellijTerminal, "Spacing"),
        TerminalSmoothScrolling
        | TerminalScrollAnimationDuration
        | TerminalScrollMomentum
        | TerminalScrollMomentumFriction => (C::ZellijTerminal, "Scrolling"),
        TerminalBell
        | TerminalOpenLinks
        | TerminalOpenLinksWithShift
        | TerminalShiftDragSelects
        | TerminalReuseSessionWindows
        | TerminalMiddleClickPaste
        | TerminalAllowRemoteClipboardRead
        | TerminalHidePointerWhileTyping
        | TerminalMacosOptionAsAlt => (C::ZellijTerminal, "Window behaviour"),
        TerminalPasteKeys
        | TerminalCopyKeys
        | TerminalZoomInKeys
        | TerminalZoomOutKeys
        | TerminalZoomResetKeys
        | TerminalFullscreenKeys => (C::ZellijTerminal, "Shortcuts"),
        TerminalColorForeground | TerminalColorBackground | TerminalColorCursor => {
            (C::ZellijTerminal, "Text and cursor")
        },
        TerminalColorBlack
        | TerminalColorRed
        | TerminalColorGreen
        | TerminalColorYellow
        | TerminalColorBlue
        | TerminalColorMagenta
        | TerminalColorCyan
        | TerminalColorWhite
        | TerminalColorBrightBlack
        | TerminalColorBrightRed
        | TerminalColorBrightGreen
        | TerminalColorBrightYellow
        | TerminalColorBrightBlue
        | TerminalColorBrightMagenta
        | TerminalColorBrightCyan
        | TerminalColorBrightWhite => (C::ZellijTerminal, "Terminal colors"),
        WebServer
        | WebSharing
        | WebServerIp
        | WebServerPort
        | WebServerCert
        | WebServerKey
        | EnforceHttpsForLocalhost
        | ClientAsyncWorkerTasks => (C::Web, "Server"),
        WebClientFont
        | WebClientFontSize
        | WebClientCursorBlink
        | WebClientCursorStyle
        | WebClientCursorInactiveStyle
        | WebClientMacOptionIsMeta
        | WebClientBaseUrl => (C::Web, "Browser client"),
        PluginAliases | LoadPlugins | Env => (C::PluginsAndEnvironment, ""),
        Themes => (C::Themes, ""),
        LayoutDir | ThemeDir | KeybindsDir => (C::Advanced, "Folders"),
        SupportKittyGraphicsProtocol => (C::Advanced, "Terminal support"),
        DangerouslyEnablePasteBufferRead
        | DangerouslyAllowWebServingWithoutACertificate
        | RedactDiagnostics => (C::Advanced, "Security"),
    }
}

pub fn section(key: SettingKey) -> &'static str {
    placement(key).1
}

pub fn section_index(name: &str) -> usize {
    SECTION_ORDER
        .iter()
        .chain(ADVANCED_SECTIONS.iter())
        .position(|section| *section == name)
        .unwrap_or(SECTION_ORDER.len() + ADVANCED_SECTIONS.len())
}

pub fn category_index(category: Category) -> usize {
    CATEGORIES
        .iter()
        .chain(SUB_PAGES.iter())
        .position(|c| *c == category)
        .unwrap_or(CATEGORIES.len() + SUB_PAGES.len())
}

pub fn display_category(category: Category) -> Category {
    match category {
        Category::Borders => Category::Appearance,
        other => other,
    }
}

pub fn sort_for_display(keys: &mut Vec<SettingKey>) {
    keys.sort_by_key(|key| {
        let (category, section) = placement(*key);
        (
            category_index(display_category(category)),
            category_index(category),
            section_index(section),
        )
    });
}

pub fn is_row_kind(kind: SettingKind) -> bool {
    !matches!(
        kind,
        SettingKind::Keybindings | SettingKind::Mousebindings | SettingKind::Block
    )
}

pub fn is_row_setting(key: SettingKey) -> bool {
    !is_hidden(key) && is_row_kind(describe(key).kind)
}

pub fn settings_in(category: Category) -> Vec<SettingKey> {
    if !category.has_rows() {
        return vec![];
    }
    all_row_settings()
        .iter()
        .copied()
        .filter(|key| placement(*key).0 == category)
        .collect()
}

pub fn all_row_settings() -> &'static [SettingKey] {
    static KEYS: std::sync::OnceLock<Vec<SettingKey>> = std::sync::OnceLock::new();
    KEYS.get_or_init(|| {
        let mut keys: Vec<SettingKey> = SettingKey::all()
            .into_iter()
            .filter(|key| is_row_setting(*key))
            .collect();
        sort_for_display(&mut keys);
        keys
    })
}

pub struct SearchEntry {
    pub key: SettingKey,
    pub name: String,
    pub description: String,
    pub id: String,
}

pub fn search_index() -> &'static [SearchEntry] {
    static INDEX: std::sync::OnceLock<Vec<SearchEntry>> = std::sync::OnceLock::new();
    INDEX.get_or_init(|| {
        all_row_settings()
            .iter()
            .map(|key| {
                let info = describe(*key);
                SearchEntry {
                    key: *key,
                    name: info.name.to_lowercase(),
                    description: info.description.to_lowercase(),
                    id: key.id(),
                }
            })
            .collect()
    })
}

pub fn search_settings(query: &str) -> Vec<SettingKey> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return all_row_settings().to_vec();
    }
    let single_character = query.chars().count() == 1;
    search_index()
        .iter()
        .filter(|entry| {
            if single_character {
                return entry.name.contains(&query);
            }
            fuzzy_match_indices(&query, &entry.name).is_some()
                || entry.id.contains(&query)
                || entry
                    .description
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|word| word.starts_with(&query))
                || entry.description.contains(&query)
        })
        .map(|entry| entry.key)
        .collect()
}

pub fn page_matches(page: Category, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.chars().count() < 2 {
        return false;
    }
    let words = format!("{} {}", page.title(), page.search_words()).to_lowercase();
    words.contains(&query) || fuzzy_match_indices(&query, &page.title().to_lowercase()).is_some()
}

fn readable(value: &str) -> String {
    let spaced = value.replace('_', " ");
    let mut characters = spaced.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

pub fn choice_label(key: SettingKey, value: &str) -> String {
    let special = match (key, value) {
        (SettingKey::OnQuit, "ask_quit") => Some("Ask, suggest quitting"),
        (SettingKey::OnQuit, "ask_detach") => Some("Ask, suggest detaching"),
        (SettingKey::TerminalTerminalRequests, "new_session") => Some("Open a new session"),
        (SettingKey::TerminalTerminalRequests, "existing_session") => {
            Some("Use the current session")
        },
        (SettingKey::HostNotificationProtocol, "osc9") => Some("OSC 9"),
        (SettingKey::HostNotificationProtocol, "osc99") => Some("OSC 99"),
        (SettingKey::AttentionIdleRule, "all") => Some("All panes"),
        (SettingKey::AttentionIdleRule, "watched") => Some("Watched panes only"),
        (SettingKey::BarsHiddenOnStart, "none") => Some("No bars"),
        (SettingKey::BarsHiddenOnStart, "all") => Some("All bars"),
        (SettingKey::BarsHiddenOnStart, "tab-bar") => Some("Tab bar"),
        (SettingKey::BarsHiddenOnStart, "status-bar") => Some("Status bar"),
        (SettingKey::BarsHiddenOnStart, "compact-bar") => Some("Compact bar"),
        (SettingKey::BarsHiddenOnStart, "tab-bar,status-bar") => Some("Tab bar and status bar"),
        _ => None,
    };
    if let Some(label) = special {
        return label.to_owned();
    }
    if describe_entry(key).kind == SettingKind::Choice(INPUT_MODES) {
        return mode_choice_label(value);
    }
    readable(value)
}

pub fn value_for_label(key: SettingKey, label: &str) -> String {
    let choices: &[&str] = match describe(key).kind {
        SettingKind::Choice(choices) | SettingKind::OptionalChoice(choices) => choices,
        _ => &[],
    };
    choices
        .iter()
        .find(|value| choice_label(key, value) == label)
        .map(|value| value.to_string())
        .unwrap_or_else(|| option_value(label).to_owned())
}

pub fn needs_attention(key: SettingKey) -> bool {
    key != SettingKey::AttentionEnabled
        && matches!(
            placement(key).0,
            Category::Attention | Category::Notifications
        )
}

pub fn inherits_from(key: SettingKey) -> Option<SettingKey> {
    match key {
        SettingKey::TerminalPaddingTop
        | SettingKey::TerminalPaddingRight
        | SettingKey::TerminalPaddingBottom
        | SettingKey::TerminalPaddingLeft => Some(SettingKey::TerminalPadding),
        _ => None,
    }
}

pub fn check_text(check: TextCheck, text: &str) -> Result<(), String> {
    match check {
        TextCheck::AnyText => Ok(()),
        TextCheck::Path => {
            if text.chars().any(|c| c.is_control()) {
                Err("A path cannot contain control characters".to_owned())
            } else {
                Ok(())
            }
        },
        TextCheck::IpAddress => text
            .parse::<std::net::IpAddr>()
            .map(|_| ())
            .map_err(|_| "Not an IP address".to_owned()),
        TextCheck::KeyList => {
            let keys = split_setting_list(text);
            if keys.is_empty() {
                return Err("List at least one key".to_owned());
            }
            match keys
                .iter()
                .find(|key| key.parse::<KeyWithModifier>().is_err())
            {
                Some(bad) => Err(format!("{} is not a key, eg. Ctrl Shift v", bad)),
                None => Ok(()),
            }
        },
        TextCheck::Key => match LiveViewReleaseGesture::parse(text) {
            Some(_) => Ok(()),
            None => Err(format!(
                "{} is not a key, eg. Esc Esc or Ctrl Alt Home",
                text.trim()
            )),
        },
        TextCheck::WordList => {
            if split_setting_list(text)
                .iter()
                .any(|word| word.chars().any(|c| c.is_whitespace() || c.is_control()))
            {
                Err("Separate the entries with a comma and a space".to_owned())
            } else {
                Ok(())
            }
        },
        TextCheck::Colour => match parse_hex_colour(text.trim()) {
            Some(_) => Ok(()),
            None => Err("Use a hex color, eg. #1e1e2e".to_owned()),
        },
    }
}

pub fn parse_hex_colour(text: &str) -> Option<(u8, u8, u8)> {
    let digits = text.strip_prefix('#')?;
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |part: &str| u8::from_str_radix(part, 16).ok();
    match digits.len() {
        3 => {
            let mut parts = digits.chars().map(|c| channel(&format!("{}{}", c, c)));
            Some((parts.next()??, parts.next()??, parts.next()??))
        },
        6 => Some((
            channel(&digits[0..2])?,
            channel(&digits[2..4])?,
            channel(&digits[4..6])?,
        )),
        _ => None,
    }
}

pub fn kdl_string(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + 2);
    escaped.push('"');
    for character in text.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\t' => escaped.push_str("\\t"),
            '\r' => escaped.push_str("\\r"),
            c => escaped.push(c),
        }
    }
    escaped.push('"');
    escaped
}

pub fn kdl_for(key: SettingKey, value: &str) -> String {
    key.kdl_snippet(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_linked_from_the_release_notes_can_be_found_by_name() {
        assert_eq!(
            Category::from_slug("notifications"),
            Some(Category::Notifications)
        );
        assert_eq!(
            Category::from_slug("zellij_terminal"),
            Some(Category::ZellijTerminal)
        );
        assert_eq!(
            Category::from_slug("right_click_menu"),
            Some(Category::ContextMenu)
        );
        assert_eq!(
            Category::from_slug("mouse_bindings"),
            Some(Category::MouseBindings)
        );
        assert_eq!(Category::from_slug("attention"), Some(Category::Attention));
        assert_eq!(Category::from_slug("nonsense"), None);
    }

    #[test]
    fn attention_features_comes_first_and_everything_else_on_both_pages_depends_on_it() {
        let attention = settings_in(Category::Attention);
        assert_eq!(attention.first(), Some(&SettingKey::AttentionEnabled));
        assert!(!needs_attention(SettingKey::AttentionEnabled));
        for key in attention.iter().skip(1) {
            assert!(needs_attention(*key), "{}", key);
        }
        let notifications = settings_in(Category::Notifications);
        assert!(!notifications.is_empty());
        for key in notifications {
            assert!(needs_attention(key), "{}", key);
        }
        assert!(!needs_attention(SettingKey::MouseMode));
    }

    #[test]
    fn every_setting_has_a_category_and_a_fitting_element() {
        for key in SettingKey::all() {
            let info = describe(key);
            assert!(!info.name.is_empty(), "{} has no name", key);
            assert!(!info.description.is_empty(), "{} has no description", key);
            assert!(
                CATEGORIES.contains(&info.category) || SUB_PAGES.contains(&info.category),
                "{} has no category",
                key
            );
            match info.kind {
                SettingKind::Number { min, max, step }
                | SettingKind::Decimal { min, max, step, .. }
                | SettingKind::OptionalNumber { min, max, step } => {
                    assert!(min < max && step > 0, "{} has bad limits", key)
                },
                SettingKind::Choice(choices) | SettingKind::OptionalChoice(choices) => {
                    assert!(!choices.is_empty(), "{} has no choices", key)
                },
                SettingKind::Keybindings => assert_eq!(key, SettingKey::Keybinds),
                SettingKind::Mousebindings => assert_eq!(key, SettingKey::Mousebinds),
                SettingKind::Block => assert!(key.is_block(), "{} is not a block", key),
                _ => {},
            }
            assert!(
                !info.category.is_keys_screen() || info.kind == SettingKind::Keybindings,
                "{} is in a keys screen but is not shown there",
                key
            );
            let shape_fits = match info.kind {
                SettingKind::Toggle | SettingKind::OptionalToggle => {
                    key.value_shape() == SettingValueShape::Flag
                },
                SettingKind::Number { .. } | SettingKind::OptionalNumber { .. } => {
                    key.value_shape() == SettingValueShape::Number
                },
                SettingKind::Decimal { .. } => key.value_shape() == SettingValueShape::Decimal,
                SettingKind::Text(TextCheck::KeyList) | SettingKind::Text(TextCheck::WordList) => {
                    key.value_shape() == SettingValueShape::List
                },
                SettingKind::Text(TextCheck::Colour) => {
                    key.value_shape() == SettingValueShape::Colour
                },
                _ => key.value_shape() == SettingValueShape::Text,
            };
            assert!(
                shape_fits,
                "{} is written to the file in the wrong shape",
                key
            );
        }
    }

    #[test]
    fn every_category_with_rows_has_settings() {
        for category in CATEGORIES.into_iter().chain(SUB_PAGES) {
            let has_rows = !settings_in(category).is_empty();
            assert_eq!(has_rows, category.has_rows(), "{}", category.title());
        }
    }

    #[test]
    fn the_grapheme_cluster_toggle_is_listed_with_the_text_settings() {
        assert!(settings_in(Category::Appearance).contains(&SettingKey::GraphemeClusters));
        assert_eq!(section(SettingKey::GraphemeClusters), "Text");
        assert_eq!(
            describe(SettingKey::GraphemeClusters).kind,
            SettingKind::Toggle
        );
    }

    #[test]
    fn the_mirror_resize_toggle_is_listed_with_the_pane_settings() {
        assert!(
            settings_in(Category::PanesAndLayouts).contains(&SettingKey::MirrorResizesSourcePane)
        );
        assert_eq!(section(SettingKey::MirrorResizesSourcePane), "Mirrors");
        assert_eq!(
            describe(SettingKey::MirrorResizesSourcePane).kind,
            SettingKind::Toggle
        );
        assert!(settings_in(Category::PanesAndLayouts).contains(&SettingKey::LiveViewReleaseKey));
        assert_eq!(section(SettingKey::LiveViewReleaseKey), "Mirrors");
        assert!(check_text(TextCheck::Key, "Ctrl Alt Home").is_ok());
        assert!(check_text(TextCheck::Key, "Ctrl-Alt-Home").is_err());
    }

    #[test]
    fn every_named_section_is_in_the_display_order() {
        for key in SettingKey::all() {
            let name = section(key);
            assert!(
                name.is_empty() || section_index(name) < SECTION_ORDER.len() + 4,
                "{}",
                key
            );
        }
        for page in SUB_PAGES {
            assert!(section_index(page.link_section()) < SECTION_ORDER.len() + 4);
            assert!(page.parent().is_some());
            assert!(page.link_key().is_some());
        }
    }

    #[test]
    fn every_sub_page_is_linked_from_a_top_level_category() {
        for page in SUB_PAGES {
            let parent = page.parent().unwrap();
            assert!(CATEGORIES.contains(&parent), "{}", page.title());
            assert!(parent.links().contains(&page), "{}", page.title());
        }
    }

    #[test]
    fn choices_are_shown_in_plain_words_and_saved_as_config_values() {
        assert_eq!(
            choice_label(SettingKey::OnQuit, "ask_quit"),
            "Ask, suggest quitting"
        );
        assert_eq!(
            value_for_label(SettingKey::OnQuit, "Ask, suggest quitting"),
            "ask_quit"
        );
        assert_eq!(
            choice_label(SettingKey::FrameBorderStyle, "heavy_dashed"),
            "Heavy dashed"
        );
        assert_eq!(
            value_for_label(SettingKey::FrameBorderStyle, "Heavy dashed"),
            "heavy_dashed"
        );
        assert_eq!(
            value_for_label(SettingKey::BarsHiddenOnStart, "Tab bar and status bar"),
            "tab-bar,status-bar"
        );
        assert_eq!(value_for_label(SettingKey::DefaultMode, "Normal"), "normal");
        assert_eq!(value_for_label(SettingKey::Theme, "nord"), "nord");
    }

    #[test]
    fn a_single_character_search_matches_names_only() {
        let found = search_settings("z");
        for key in &found {
            assert!(describe(*key).name.to_lowercase().contains('z'), "{}", key);
        }
        assert!(search_settings("mouse").contains(&SettingKey::MouseMode));
        assert!(search_settings("clipboard").contains(&SettingKey::CopyClipboard));
        assert!(!search_settings("").contains(&SettingKey::ClientAsyncWorkerTasks));
    }

    #[test]
    fn pages_are_found_by_their_name_and_content_words() {
        assert!(page_matches(Category::Keys, "preset"));
        assert!(page_matches(Category::Themes, "theme"));
        assert!(page_matches(Category::ContextMenu, "right-click"));
        assert!(!page_matches(Category::Keys, "k"));
    }

    #[test]
    fn a_missing_theme_label_maps_back_to_its_name() {
        assert_eq!(option_value("nord (missing)"), "nord");
        assert_eq!(option_value("nord"), "nord");
        assert_eq!(option_value(UNSET_CHOICE), UNSET_CHOICE);
    }

    #[test]
    fn values_are_written_as_kdl_of_the_right_type() {
        assert_eq!(kdl_for(SettingKey::MouseMode, "false"), "mouse_mode false");
        assert_eq!(kdl_for(SettingKey::Theme, "nord"), "theme \"nord\"");
        assert_eq!(
            kdl_for(SettingKey::CopyCommand, "a \"b\" \\c"),
            "copy_command \"a \\\"b\\\" \\\\c\""
        );
        assert_eq!(
            kdl_for(SettingKey::FrameBorderRoundedCorners, "true"),
            "ui {\n    pane_frames {\n        border_rounded_corners true\n    }\n}"
        );
        assert_eq!(
            kdl_for(SettingKey::WebClientFontSize, "14"),
            "web_client {\n    font_size 14\n}"
        );
    }

    #[test]
    fn window_values_are_checked_before_they_are_applied() {
        assert!(check_text(TextCheck::KeyList, "Ctrl Shift v, Shift Insert").is_ok());
        assert!(check_text(TextCheck::KeyList, "Ctrl Shift v, Nope Nope").is_err());
        assert!(check_text(TextCheck::KeyList, "").is_err());
        assert!(check_text(TextCheck::Colour, "#1e1e2e").is_ok());
        assert!(check_text(TextCheck::Colour, "#abc").is_ok());
        assert!(check_text(TextCheck::Colour, "1e1e2e").is_err());
        assert_eq!(parse_hex_colour("#abc"), Some((0xaa, 0xbb, 0xcc)));
    }

    #[test]
    fn line_height_and_cell_width_step_by_five_hundredths() {
        for key in [
            SettingKey::TerminalLineHeight,
            SettingKey::TerminalCellWidth,
        ] {
            match describe(key).kind {
                SettingKind::Decimal {
                    min,
                    max,
                    step,
                    decimals,
                } => {
                    assert_eq!(format_scaled(min, decimals), "0.5");
                    assert_eq!(format_scaled(max, decimals), "3");
                    assert_eq!(format_scaled(step, decimals), "0.05");
                },
                other => panic!("{} is edited with {:?}", key, other),
            }
        }
        assert_eq!(
            describe(SettingKey::TerminalFont).kind,
            SettingKind::FontFamily {
                unset: BUNDLED_FONT
            }
        );
    }

    #[test]
    fn whole_window_numbers_and_opacity_use_a_stepper() {
        assert!(matches!(
            describe(SettingKey::TerminalFontSize).kind,
            SettingKind::Decimal { .. }
        ));
        assert!(matches!(
            describe(SettingKey::TerminalInitialColumns).kind,
            SettingKind::OptionalNumber { .. }
        ));
        match describe(SettingKey::TerminalOpacity).kind {
            SettingKind::Decimal { step, decimals, .. } => {
                assert_eq!(format_scaled(step, decimals), "0.1")
            },
            other => panic!("opacity is edited with {:?}", other),
        }
    }

    #[test]
    fn terminal_values_are_written_inside_the_terminal_block() {
        assert_eq!(
            kdl_for(SettingKey::TerminalOpacity, "0.85"),
            "terminal {\n    opacity 0.85\n}"
        );
        assert_eq!(
            kdl_for(SettingKey::TerminalPasteKeys, "Ctrl Shift v, Shift Insert"),
            "terminal {\n    paste_keys \"Ctrl Shift v\" \"Shift Insert\"\n}"
        );
        assert_eq!(
            kdl_for(SettingKey::TerminalColorRed, "#ff0000"),
            "terminal {\n    theme {\n        red \"#ff0000\"\n    }\n}"
        );
    }

    #[test]
    fn mode_choices_are_shown_capitalized_and_saved_lowercase() {
        assert_eq!(mode_choice_label("normal"), "Normal");
        assert_eq!(option_value("Normal"), "normal");
        assert_eq!(option_value("Tmux"), "tmux");
        assert_eq!(option_value("nord"), "nord");
    }
}
