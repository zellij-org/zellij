use std::str::FromStr;
use std::sync::OnceLock;
use zellij_tile::prelude::*;
use zellij_utils::input::config::Config;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Default,
    UnlockFirst,
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Rgb,
    EightBit,
    RgbWithHover,
}

fn default_config() -> &'static Config {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    CONFIG.get_or_init(|| Config::from_default_assets().unwrap())
}

fn sorted(mut keybinds: KeybindsVec) -> KeybindsVec {
    keybinds.sort_by(|(a, _), (b, _)| a.cmp(b));
    for (_, keys) in keybinds.iter_mut() {
        keys.sort_by(|(a, _), (b, _)| a.cmp(b));
    }
    keybinds
}

fn preset_keybinds(preset: Preset) -> KeybindsVec {
    static DEFAULT: OnceLock<KeybindsVec> = OnceLock::new();
    static UNLOCK_FIRST: OnceLock<KeybindsVec> = OnceLock::new();
    match preset {
        Preset::Default => DEFAULT
            .get_or_init(|| sorted(default_config().keybinds.to_keybinds_vec()))
            .clone(),
        Preset::UnlockFirst => UNLOCK_FIRST
            .get_or_init(|| {
                let keybinds = Config::from_kdl(
                    "keybinds preset=\"unlock-first\"",
                    Some(default_config().clone()),
                )
                .unwrap()
                .keybinds
                .to_keybinds_vec();
                sorted(keybinds)
            })
            .clone(),
        Preset::Empty => vec![],
    }
}

const GROUPS: [&str; 15] = [
    "text_unselected",
    "text_selected",
    "ribbon_unselected",
    "ribbon_selected",
    "ribbon_hover",
    "table_title",
    "table_cell_unselected",
    "table_cell_selected",
    "list_unselected",
    "list_selected",
    "frame_unselected",
    "frame_selected",
    "frame_highlight",
    "exit_code_success",
    "exit_code_error",
];
const SLOTS: [&str; 6] = ["base", "bg", "e0", "e1", "e2", "e3"];

fn distinct_color(index: usize, eight_bit: bool) -> PaletteColor {
    if eight_bit {
        PaletteColor::EightBit(16 + index as u8)
    } else {
        PaletteColor::Rgb((index as u8, 100, 200))
    }
}

fn distinct_declaration(group: usize, eight_bit: bool) -> StyleDeclaration {
    let color = |slot: usize| distinct_color(group * SLOTS.len() + slot, eight_bit);
    StyleDeclaration {
        base: color(0),
        background: color(1),
        emphasis_0: color(2),
        emphasis_1: color(3),
        emphasis_2: color(4),
        emphasis_3: color(5),
    }
}

fn distinct_styling(eight_bit: bool, with_hover: bool) -> Styling {
    let group = |name: &str| {
        distinct_declaration(GROUPS.iter().position(|g| *g == name).unwrap(), eight_bit)
    };
    let player = |n: usize| distinct_color(GROUPS.len() * SLOTS.len() + n, eight_bit);
    Styling {
        text_unselected: group("text_unselected"),
        text_selected: group("text_selected"),
        ribbon_unselected: group("ribbon_unselected"),
        ribbon_selected: group("ribbon_selected"),
        ribbon_hover: if with_hover {
            Some(group("ribbon_hover"))
        } else {
            None
        },
        table_title: group("table_title"),
        table_cell_unselected: group("table_cell_unselected"),
        table_cell_selected: group("table_cell_selected"),
        list_unselected: group("list_unselected"),
        list_selected: group("list_selected"),
        frame_unselected: Some(group("frame_unselected")),
        frame_selected: group("frame_selected"),
        frame_highlight: group("frame_highlight"),
        exit_code_success: group("exit_code_success"),
        exit_code_error: group("exit_code_error"),
        multiplayer_user_colors: MultiplayerColors {
            player_1: player(0),
            player_2: player(1),
            player_3: player(2),
            player_4: player(3),
            player_5: player(4),
            player_6: player(5),
            player_7: player(6),
            player_8: player(7),
            player_9: player(8),
            player_10: player(9),
        },
    }
}

pub fn styling(theme: Theme) -> Styling {
    match theme {
        Theme::Rgb => distinct_styling(false, false),
        Theme::EightBit => distinct_styling(true, false),
        Theme::RgbWithHover => distinct_styling(false, true),
    }
}

fn describe(color: PaletteColor) -> String {
    match color {
        PaletteColor::Rgb((r, g, b)) => format!("rgb({},{},{})", r, g, b),
        PaletteColor::EightBit(index) => format!("idx({})", index),
    }
}

pub fn name_theme_colors(snapshot: &str) -> String {
    let mut names: Vec<(String, String)> = vec![];
    for eight_bit in [false, true] {
        for (group, group_name) in GROUPS.iter().enumerate() {
            for (slot, slot_name) in SLOTS.iter().enumerate() {
                names.push((
                    describe(distinct_color(group * SLOTS.len() + slot, eight_bit)),
                    format!("{}.{}", group_name, slot_name),
                ));
            }
        }
        for player in 0..10 {
            names.push((
                describe(distinct_color(
                    GROUPS.len() * SLOTS.len() + player,
                    eight_bit,
                )),
                format!("player_{}", player + 1),
            ));
        }
    }
    snapshot
        .lines()
        .map(|line| {
            if line.len() > 2 && line.as_bytes()[1] == b':' && line.as_bytes()[2] == b' ' {
                line.split(' ')
                    .map(|token| match token.split_once('=') {
                        Some((key, value)) => {
                            match names.iter().find(|(color, _)| color == value) {
                                Some((_, name)) => format!("{}={}", key, name),
                                None => token.to_owned(),
                            }
                        },
                        None => token.to_owned(),
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

#[derive(Debug, Clone)]
pub struct Scene {
    pub mode: InputMode,
    pub base_mode: Option<InputMode>,
    pub preset: Preset,
    pub theme: Theme,
    pub simplified_ui: bool,
    pub session_name: Option<String>,
    pub hide_session_name: bool,
    pub session_dimmed: bool,
    pub session_ascended: bool,
    pub session_ancestry: Vec<String>,
    pub host_fullscreen: bool,
    pub nested_ascend_keys: Vec<KeyWithModifier>,
    pub nested_descend_keys: Vec<KeyWithModifier>,
    pub pane_frame_style: Option<PaneFrameStyle>,
    pub tabs: Vec<TabInfo>,
}

impl Default for Scene {
    fn default() -> Self {
        Scene {
            mode: InputMode::Normal,
            base_mode: Some(InputMode::Normal),
            preset: Preset::Default,
            theme: Theme::Rgb,
            simplified_ui: false,
            session_name: Some("my-session".to_owned()),
            hide_session_name: false,
            session_dimmed: false,
            session_ascended: false,
            session_ancestry: vec![],
            host_fullscreen: false,
            nested_ascend_keys: vec![],
            nested_descend_keys: vec![],
            pane_frame_style: None,
            tabs: tabs(&["Tab #1", "Tab #2", "Tab #3"], 0),
        }
    }
}

impl Scene {
    pub fn style(&self) -> Style {
        Style {
            colors: styling(self.theme),
            hide_session_name: self.hide_session_name,
            ..Style::default()
        }
    }

    pub fn mode_info(&self) -> ModeInfo {
        ModeInfo {
            mode: self.mode,
            base_mode: self.base_mode,
            keybinds: preset_keybinds(self.preset),
            style: self.style(),
            capabilities: PluginCapabilities {
                arrow_fonts: self.simplified_ui,
            },
            session_name: self.session_name.clone(),
            pane_frame_style: self.pane_frame_style,
            session_dimmed: Some(self.session_dimmed),
            session_ascended: Some(self.session_ascended),
            session_ancestry: self.session_ancestry.clone(),
            host_fullscreen: Some(self.host_fullscreen),
            nested_ascend_keys: self.nested_ascend_keys.clone(),
            nested_descend_keys: self.nested_descend_keys.clone(),
            ..Default::default()
        }
    }

    pub fn with(mut self, change: impl FnOnce(&mut Scene)) -> Self {
        change(&mut self);
        self
    }

    pub fn active_tab_mut(&mut self) -> &mut TabInfo {
        self.tabs.iter_mut().find(|tab| tab.active).unwrap()
    }
}

pub fn tab(position: usize, name: &str, active: bool) -> TabInfo {
    TabInfo {
        position,
        tab_id: position,
        name: name.to_owned(),
        active,
        selectable_tiled_panes_count: 2,
        display_area_rows: 40,
        display_area_columns: 160,
        viewport_rows: 38,
        viewport_columns: 160,
        ..Default::default()
    }
}

pub fn tabs(names: &[&str], active: usize) -> Vec<TabInfo> {
    names
        .iter()
        .enumerate()
        .map(|(position, name)| tab(position, name, position == active))
        .collect()
}

pub fn numbered_tabs(count: usize, active: usize) -> Vec<TabInfo> {
    (0..count)
        .map(|position| {
            tab(
                position,
                &format!("Tab #{}", position + 1),
                position == active,
            )
        })
        .collect()
}

fn with_status(mut tab: TabInfo, status: AttentionStatus) -> TabInfo {
    tab.attention.status = status;
    tab
}

pub fn tabs_in_every_state(active: usize) -> Vec<TabInfo> {
    let mut all = vec![
        tab(0, "plain", false),
        {
            let mut t = tab(0, "full", false);
            t.is_fullscreen_active = true;
            t
        },
        {
            let mut t = tab(0, "sync", false);
            t.is_sync_panes_active = true;
            t
        },
        {
            let mut t = tab(0, "flash", false);
            t.is_flashing_bell = true;
            t
        },
        {
            let mut t = tab(0, "rung", false);
            t.has_bell_notification = true;
            t
        },
        with_status(tab(0, "work", false), AttentionStatus::Working),
        with_status(tab(0, "done", false), AttentionStatus::Done),
        with_status(tab(0, "fail", false), AttentionStatus::Failed),
        with_status(tab(0, "need", false), AttentionStatus::NeedsYou),
        {
            let mut t = with_status(tab(0, "mute", false), AttentionStatus::NeedsYou);
            t.attention.muted = true;
            t
        },
        {
            let mut t = tab(0, "users", false);
            t.other_focused_client_slots = vec![1, 2, 3];
            t
        },
        {
            let mut t = tab(0, "日本語", false);
            t.attention.status = AttentionStatus::Done;
            t
        },
    ];
    for (position, t) in all.iter_mut().enumerate() {
        t.position = position;
        t.tab_id = position;
        t.active = position == active;
    }
    all
}

pub fn busy_active_tab_states() -> Vec<Vec<TabInfo>> {
    let base = || tabs(&["one", "two", "three"], 1);
    vec![
        base(),
        {
            let mut t = base();
            t[1].is_flashing_bell = true;
            t
        },
        {
            let mut t = base();
            t[1].is_fullscreen_active = true;
            t[1].other_focused_client_slots = vec![4, 9];
            t[1].attention.status = AttentionStatus::Failed;
            t
        },
        {
            let mut t = base();
            t[1].is_sync_panes_active = true;
            t[1].attention.status = AttentionStatus::NeedsYou;
            t[1].attention.muted = true;
            t
        },
        {
            let mut t = base();
            t[1].attention.status = AttentionStatus::Working;
            t[1].other_focused_client_slots = vec![1];
            t
        },
    ]
}

pub fn key(text: &str) -> KeyWithModifier {
    KeyWithModifier::from_str(text).unwrap()
}

pub const ALL_MODES: [InputMode; 15] = [
    InputMode::Normal,
    InputMode::Locked,
    InputMode::Resize,
    InputMode::Pane,
    InputMode::Tab,
    InputMode::Scroll,
    InputMode::EnterSearch,
    InputMode::Search,
    InputMode::RenameTab,
    InputMode::RenamePane,
    InputMode::Session,
    InputMode::Move,
    InputMode::Prompt,
    InputMode::Tmux,
    InputMode::RenameSession,
];
