use std::collections::BTreeMap;

use zellij_tile::prelude::*;

use crate::blocks_screen::BlockPage;
use crate::help::{setting_help, wrap};
use crate::keybindings_screen::KeybindingsScreen;
use crate::keys_screen::KeysScreen;
use crate::mousebindings_screen::MousebindingsScreen;
use crate::page::{
    changed_by, note_group, note_overlay, outside_overlays, run_effects, Page, PageResponse,
};
use crate::settings::{
    check_text, choice_label, danger_warning, describe, inherits_from, kdl_for, needs_attention,
    option_value, page_matches, parse_hex_colour, placement, search_settings, section, settings_in,
    value_for_label, Category, Scope, SettingInfo, SettingKind, TextCheck, CATEGORIES,
    MISSING_SUFFIX, SUB_PAGES, UNSET_CHOICE, ZELLIJ_TERMINAL_NOTE,
};
use crate::theme_preview::{PreviewAction, ThemePreview, PREVIEWED_THEME_SETTINGS};
use crate::themes_screen::ThemesScreen;
use crate::ui_components::{
    print_link, secondary_shortcut_hint, secondary_shortcut_label, take_close_request,
};

pub const MIN_COLS: usize = 50;
pub const MIN_ROWS: usize = 12;
const HEADER_ROWS: usize = 4;
const MAX_LABEL_WIDTH: usize = 26;
const MAX_VALUE_WIDTH: usize = 28;
const MIN_DROPDOWN_WIDTH: usize = 10;
const TEXT_FIELD_WIDTH: usize = 24;
const MENU_PADDING: usize = 4;
const SECTION_PADDING: usize = 1;
const FOOTER_ROWS: usize = 4;
const CONTENT_WIDTH: usize = 80;
const FULL_SCREEN_WIDTH: usize = 140;
const KEYS_SCREEN_ROWS: usize = 18;
const CLOSE_NOTICE_SECONDS: f64 = 1.5;
const DEFAULT_THEME: &str = "default";
const FILE_PREFIX: &str = "File: ";
const WINDOW_TITLE: &str = "Settings";
const KEYBINDINGS_MIN_ROWS: usize = 8;
const COLOUR_SWATCH_WIDTH: usize = 4;
const PAGE_CATEGORIES: [Category; 4] = [
    Category::Themes,
    Category::ContextMenu,
    Category::MouseBindings,
    Category::PluginsAndEnvironment,
];
const HOVER_HELP_SECONDS: f64 = 1.0;
const HELP_MAX_WIDTH: usize = 72;
const DANGER_MARKER: &str = "⚠ dangerous";
const THEME_NOTE: &str = "  A dark or light terminal theme is set and is used instead of this one";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Menu,
    Content,
    Search,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DialogPurpose {
    ChangedOutside,
    RevertAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveState {
    Idle,
    AwaitingSave,
    AwaitingOverwrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileChangeReaction {
    AskWhatToDo,
    Ignore,
    ShowReloaded,
}

fn reaction_to_file_change(state: SaveState) -> FileChangeReaction {
    match state {
        SaveState::AwaitingSave => FileChangeReaction::AskWhatToDo,
        SaveState::AwaitingOverwrite => FileChangeReaction::Ignore,
        SaveState::Idle => FileChangeReaction::ShowReloaded,
    }
}

const OVERWRITE_CHOICE: &str = "overwrite";
const RELOAD_CHOICE: &str = "reload";
const CANCEL_CHOICE: &str = "cancel";

const RELOADED_FROM_OUTSIDE: &str =
    "The config file was changed outside the settings and has been reloaded.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HelpView {
    key: SettingKey,
    from_hover: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HelpLine {
    Text(String),
    Fact(String, String),
    Warning(String),
    Blank,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Row {
    Setting(SettingKey),
    Link(Category),
    Heading(String),
    LabelledHeading(String, String),
    Line(String),
}

pub struct SettingsScreen {
    snapshot: ConfigSnapshot,
    menu: SideMenu,
    focus: Focus,
    rows: Vec<Row>,
    elements: FocusGroup<SettingKey>,
    row_offsets: BTreeMap<SettingKey, (usize, usize)>,
    scroll: ScrollView,
    search: TextInput,
    search_active: bool,
    pending_prompts: Vec<(u64, DialogPurpose)>,
    awaiting_save: Option<Vec<SettingKey>>,
    awaiting_reload: bool,
    save_state: SaveState,
    notice: Option<String>,
    closing: bool,
    theme_preview: ThemePreview,
    theme_note_shown: bool,
    keys_screen: KeysScreen,
    keybindings_screen: KeybindingsScreen,
    bindings_focused: bool,
    bindings_area_y: Option<usize>,
    keys_summary_y: Option<usize>,
    bindings_hint_y: Option<usize>,
    blocks_screen: BlockPage,
    menu_screen: BlockPage,
    mousebindings_screen: MousebindingsScreen,
    themes_screen: ThemesScreen,
    latest_mode_info: Option<ModeInfo>,
    follow_focus: bool,
    last_size: (usize, usize),
    editing: Option<SettingKey>,
    file_link_area: Option<Rect>,
    window_title: String,
    file_link_hovered: bool,
    last_mouse: Option<(isize, usize)>,
    setup_requested: bool,
    sub_page: Option<Category>,
    label_width: usize,
    value_width: Option<usize>,
    sorted_theme_names: Vec<String>,
    page_haystacks: Vec<(Category, String)>,
    help: Option<HelpView>,
    help_area: Option<Rect>,
    hover_candidate: Option<(SettingKey, std::time::Instant)>,
    rows_area: Option<(usize, usize, usize, usize)>,
}

impl Default for SettingsScreen {
    fn default() -> Self {
        let titles: Vec<&str> = CATEGORIES.iter().map(|c| c.title()).collect();
        SettingsScreen {
            snapshot: ConfigSnapshot::default(),
            menu: SideMenu::new(titles).focused(),
            focus: Focus::Menu,
            rows: vec![],
            elements: FocusGroup::new().wrap(false),
            row_offsets: BTreeMap::new(),
            scroll: ScrollView::new(0),
            search: TextInput::empty()
                .placeholder("search all settings")
                .search_mode(),
            search_active: false,
            pending_prompts: vec![],
            awaiting_save: None,
            awaiting_reload: false,
            save_state: SaveState::Idle,
            notice: None,
            closing: false,
            theme_preview: ThemePreview::default(),
            theme_note_shown: false,
            keys_screen: KeysScreen::new(false),
            keybindings_screen: KeybindingsScreen::default(),
            bindings_focused: false,
            bindings_area_y: None,
            keys_summary_y: None,
            bindings_hint_y: None,
            blocks_screen: BlockPage::plugins_and_environment(),
            menu_screen: BlockPage::right_click_menu(),
            mousebindings_screen: MousebindingsScreen::default(),
            themes_screen: ThemesScreen::default(),
            latest_mode_info: None,
            follow_focus: false,
            last_size: (0, 0),
            editing: None,
            file_link_area: None,
            window_title: WINDOW_TITLE.to_owned(),
            file_link_hovered: false,
            last_mouse: None,
            setup_requested: false,
            sub_page: None,
            label_width: 2,
            value_width: None,
            sorted_theme_names: vec![],
            page_haystacks: vec![],
            help: None,
            help_area: None,
            hover_candidate: None,
            rows_area: None,
        }
    }
}

fn colour_swatch(value: Option<&str>, x: usize, y: usize) -> Option<String> {
    let (r, g, b) = parse_hex_colour(value?.trim())?;
    Some(format!(
        "\u{1b}[{};{}H\u{1b}[0m\u{1b}[38;2;{};{};{}m██\u{1b}[0m",
        y + 1,
        x + 1,
        r,
        g,
        b
    ))
}

fn stepper_text(kind: SettingKind, number: i64) -> Option<String> {
    match kind {
        SettingKind::Decimal { decimals, .. } => Some(format_scaled(number, decimals)),
        SettingKind::OptionalNumber { .. } if number <= 0 => None,
        SettingKind::OptionalNumber { min, .. } => Some(number.max(min).to_string()),
        _ => Some(number.to_string()),
    }
}

fn run_preview_action(action: PreviewAction) {
    match action {
        PreviewAction::Set(key, value) => reconfigure(kdl_for(key, &value), false),
        PreviewAction::Unset(key) => unset_config_setting(key),
        PreviewAction::Revert(key) => revert_config(Some(key)),
    }
}

fn is_plain_key(key: &KeyWithModifier, bare_key: BareKey) -> bool {
    key.bare_key == bare_key && key.has_no_modifiers()
}

/// Whether picking `label` for `key` clears the setting rather than saving it.
fn unsets(key: SettingKey, label: &str) -> bool {
    label == UNSET_CHOICE
        || matches!(describe(key).kind, SettingKind::FontFamily { unset } if unset == label)
}

fn is_shift_tab(key: &KeyWithModifier) -> bool {
    key.bare_key == BareKey::Tab && key.has_modifiers(&[KeyModifier::Shift])
}

fn truncate(text: &str, width: usize) -> String {
    crate::page::truncate(text, width)
}

fn key_hints(prefix: &str, hints: &[(&str, &str)], cols: usize) -> Text {
    let mut line = prefix.to_owned();
    let mut key_ranges = vec![];
    for (index, (key, action)) in hints.iter().enumerate() {
        let separator = if index == 0 { "" } else { ", " };
        let entry = format!("{}{} - {}", separator, key, action);
        if zellij_tile::graphemes::display_width(&line)
            + zellij_tile::graphemes::display_width(&entry)
            > cols
        {
            break;
        }
        let key_start = line.chars().count() + separator.chars().count();
        key_ranges.push(key_start..key_start + key.chars().count());
        line.push_str(&entry);
    }
    let mut text = Text::from(truncate(&line, cols));
    for range in key_ranges {
        text = text.color_range(3, range);
    }
    text
}

impl SettingsScreen {
    pub fn new() -> Self {
        let mut screen = SettingsScreen::default();
        screen.refresh();
        screen.rebuild_rows();
        screen
    }
    fn menu_category(&self) -> Category {
        CATEGORIES
            .get(self.menu.selected_index())
            .copied()
            .unwrap_or(Category::General)
    }
    fn category(&self) -> Category {
        self.sub_page.unwrap_or_else(|| self.menu_category())
    }
    fn link_at(&self, key: SettingKey) -> Option<Category> {
        self.rows.iter().find_map(|row| match row {
            Row::Link(page) if page.link_key() == Some(key) => Some(*page),
            _ => None,
        })
    }
    fn open_sub_page(&mut self, page: Category) {
        self.restore_theme_preview();
        self.leave_pages();
        if let Some(parent) = page.parent() {
            if let Some(index) = CATEGORIES.iter().position(|c| *c == parent) {
                self.menu.set_selected(index);
            }
        }
        if self.search_active {
            self.search_active = false;
            self.search.clear();
        }
        self.sub_page = Some(page);
        self.bindings_focused = false;
        self.scroll.set_offset(0);
        self.elements.blur();
        self.rebuild_rows();
        self.set_focus(Focus::Content);
        if page.is_keys_screen() {
            self.keys_screen.focus_preset();
        }
    }
    pub fn open_at(&mut self, page: Category) {
        if page.parent().is_some() {
            self.open_sub_page(page);
        } else if let Some(index) = CATEGORIES.iter().position(|c| *c == page) {
            self.menu.set_selected(index);
            self.select_category();
            self.set_focus(Focus::Content);
        }
    }
    fn close_sub_page(&mut self) -> bool {
        let Some(page) = self.sub_page.take() else {
            return false;
        };
        self.restore_theme_preview();
        self.leave_pages();
        self.bindings_focused = false;
        self.scroll.set_offset(0);
        self.elements.blur();
        self.rebuild_rows();
        self.set_focus(Focus::Content);
        if let Some(key) = page.link_key() {
            self.elements.focus(&key);
        }
        self.follow_focus = true;
        true
    }
    fn go_back(&mut self) {
        if !self.close_sub_page() {
            self.set_focus(Focus::Menu);
        }
    }
    fn close_or_go_back(&mut self) {
        if !self.close_sub_page() {
            self.begin_close();
        }
    }
    fn showing_keys_screen(&self) -> bool {
        !self.search_active && self.category().is_keys_screen()
    }
    fn showing_page(&self) -> bool {
        !self.search_active && self.category().is_page()
    }
    fn page_for(&mut self, category: Category) -> Option<&mut dyn Page> {
        match category {
            Category::Themes => Some(&mut self.themes_screen),
            Category::ContextMenu => Some(&mut self.menu_screen),
            Category::MouseBindings => Some(&mut self.mousebindings_screen),
            Category::PluginsAndEnvironment => Some(&mut self.blocks_screen),
            _ => None,
        }
    }
    fn page_ref(&self, category: Category) -> Option<&dyn Page> {
        match category {
            Category::Themes => Some(&self.themes_screen),
            Category::ContextMenu => Some(&self.menu_screen),
            Category::MouseBindings => Some(&self.mousebindings_screen),
            Category::PluginsAndEnvironment => Some(&self.blocks_screen),
            _ => None,
        }
    }
    fn page(&mut self) -> Option<&mut dyn Page> {
        if self.search_active {
            return None;
        }
        let category = self.category();
        self.page_for(category)
    }
    fn page_captures_keys(&self) -> bool {
        if !self.showing_page() || self.focus != Focus::Content {
            return false;
        }
        self.page_ref(self.category())
            .map(|page| page.captures_keys())
            .unwrap_or(false)
    }
    fn showing_bindings(&self) -> bool {
        self.showing_keys_screen() && self.bindings_focused && self.focus == Focus::Content
    }
    fn page_hints(&self) -> Vec<(&'static str, &'static str)> {
        if self.showing_bindings() {
            return self.keybindings_screen.hints();
        }
        self.page_ref(self.category())
            .map(|page| page.hints())
            .unwrap_or_default()
    }
    fn collect_page_results(&mut self) -> bool {
        let Some(page) = self.page() else {
            return false;
        };
        let effects = page.take_effects();
        let notice = page.take_notice();
        let changed = notice.is_some() || !effects.is_empty();
        if notice.is_some() {
            self.notice = notice;
        }
        if run_effects(effects) {
            self.refresh();
        }
        changed
    }
    fn collect_keybindings_results(&mut self) -> bool {
        let effects = self.keybindings_screen.take_effects();
        let mut changed = !effects.is_empty();
        if let Some(notice) = self.keybindings_screen.take_notice() {
            self.notice = Some(notice);
            changed = true;
        }
        if run_effects(effects) {
            self.refresh();
        }
        changed
    }
    fn enter_bindings(&mut self) {
        self.bindings_focused = true;
        self.keybindings_screen.focus_top();
        self.set_focus(Focus::Content);
    }
    fn enter_preset(&mut self, from_below: bool) {
        self.bindings_focused = false;
        if from_below {
            self.keys_screen.focus_last();
        }
        self.set_focus(Focus::Content);
    }
    fn leave_pages(&mut self) {
        let mut effects = vec![];
        self.keybindings_screen.leave();
        effects.extend(self.keybindings_screen.take_effects());
        for category in PAGE_CATEGORIES {
            if let Some(page) = self.page_for(category) {
                page.leave();
                effects.extend(page.take_effects());
            }
        }
        if run_effects(effects) {
            self.refresh();
        }
    }
    fn setting(&self, key: SettingKey) -> Option<&ConfigSettingState> {
        self.snapshot.setting(key)
    }
    fn current_value(&self, key: SettingKey) -> Option<String> {
        self.setting(key).and_then(|s| s.current_value.clone())
    }
    pub fn refresh(&mut self) {
        self.snapshot = read_config();
        self.update_snapshot_caches();
        self.keys_screen.set_snapshot(&self.snapshot);
        self.keybindings_screen.set_snapshot(&self.snapshot);
        self.blocks_screen.set_snapshot(&self.snapshot);
        self.menu_screen.set_snapshot(&self.snapshot);
        self.mousebindings_screen.set_snapshot(&self.snapshot);
        self.themes_screen.set_snapshot(&self.snapshot);
        if self.theme_note_needed() != self.theme_note_shown
            && !self.elements.has_open_overlay()
            && self.editing.is_none()
        {
            self.rebuild_rows();
        }
        self.sync_elements();
        self.update_menu_labels();
    }
    fn update_snapshot_caches(&mut self) {
        let mut names: Vec<String> = self.snapshot.theme_names.clone();
        names.retain(|name| name != DEFAULT_THEME);
        names.sort();
        names.dedup();
        self.sorted_theme_names = names;
        self.value_width = None;
        let lower = |items: Vec<String>| items.join("\n").to_lowercase();
        let keybindings = self
            .snapshot
            .keybindings
            .iter()
            .map(|entry| format!("{} {}", entry.key, entry.actions.join(" ")))
            .collect();
        let mousebindings = self
            .snapshot
            .mousebindings
            .iter()
            .map(|entry| entry.actions.join(" "))
            .collect();
        let plugins = self
            .snapshot
            .plugin_aliases
            .iter()
            .chain(self.snapshot.load_plugins.iter())
            .chain(self.snapshot.env_vars.iter())
            .cloned()
            .collect();
        self.page_haystacks = vec![
            (Category::Themes, lower(self.snapshot.theme_names.clone())),
            (Category::Keys, lower(keybindings)),
            (Category::MouseBindings, lower(mousebindings)),
            (
                Category::ContextMenu,
                lower(self.snapshot.context_menu_items.clone()),
            ),
            (Category::PluginsAndEnvironment, lower(plugins)),
        ];
    }
    fn page_found_by_search(&self, page: Category, query: &str) -> bool {
        if page == Category::Borders {
            return false;
        }
        if page_matches(page, query) {
            return true;
        }
        let query = query.trim().to_lowercase();
        if query.chars().count() < 3 {
            return false;
        }
        self.page_haystacks
            .iter()
            .any(|(candidate, haystack)| *candidate == page && haystack.contains(&query))
    }
    fn theme_note_needed(&self) -> bool {
        self.current_value(SettingKey::ThemeDark).is_some()
            || self.current_value(SettingKey::ThemeLight).is_some()
    }
    fn update_menu_labels(&mut self) {
        let labels: Vec<String> = CATEGORIES
            .iter()
            .map(|category| {
                let has_unsaved = self.snapshot.settings.iter().any(|setting| {
                    setting.is_unsaved() && {
                        let owner = placement(setting.key).0;
                        owner == *category || owner.parent() == Some(*category)
                    }
                });
                if has_unsaved {
                    format!("{} ●", category.title())
                } else {
                    category.title().to_owned()
                }
            })
            .collect();
        if labels.as_slice() != self.menu.items() {
            let selected = self.menu.selected_index();
            self.menu.set_items(labels);
            self.menu.set_selected(selected);
        }
    }
    fn displayed_settings(&self) -> Vec<SettingKey> {
        if self.search_active {
            search_settings(self.search.get_text())
        } else {
            settings_in(self.category())
        }
    }
    fn displayed_links(&self) -> Vec<Category> {
        if self.search_active {
            let query = self.search.get_text().to_owned();
            SUB_PAGES
                .iter()
                .copied()
                .filter(|page| self.page_found_by_search(*page, &query))
                .collect()
        } else if self.sub_page.is_some() {
            vec![]
        } else {
            self.category().links()
        }
    }
    fn rebuild_rows(&mut self) {
        self.editing = None;
        self.help = None;
        self.hover_candidate = None;
        self.value_width = None;
        self.theme_note_shown = self.theme_note_needed();
        let focused = self.elements.focused_key().copied();
        self.elements = FocusGroup::new().wrap(false);
        self.rows.clear();
        let keys = if self.showing_page() || self.showing_keys_screen() {
            vec![]
        } else {
            self.displayed_settings()
        };
        self.label_width = keys
            .iter()
            .map(|key| describe(*key).name.chars().count())
            .max()
            .unwrap_or(0)
            .min(MAX_LABEL_WIDTH)
            + 2;
        if !self.search_active {
            if let Some(page) = self.sub_page.filter(|page| page.has_rows()) {
                let parent = page.parent().unwrap_or(Category::General).title();
                self.rows.push(Row::Line(format!(
                    "{} › {}  (Esc goes back)",
                    parent,
                    page.title()
                )));
            }
            match self.category() {
                Category::ZellijTerminal => {
                    self.rows.push(Row::Line(ZELLIJ_TERMINAL_NOTE.to_owned()))
                },
                Category::Advanced => {
                    let folder = self
                        .snapshot
                        .config_file_path
                        .as_ref()
                        .and_then(|path| std::path::Path::new(path).parent())
                        .map(|folder| folder.display().to_string())
                        .unwrap_or_else(|| "none".to_owned());
                    self.rows
                        .push(Row::LabelledHeading("Config folder".to_owned(), folder));
                },
                _ => {},
            }
        }
        if !self.showing_page() && !self.showing_keys_screen() {
            let links = self.displayed_links();
            let mut items: Vec<(String, Row)> = vec![];
            for key in keys {
                let heading = if self.search_active {
                    describe(key).category.title().to_owned()
                } else {
                    section(key).to_owned()
                };
                items.push((heading, Row::Setting(key)));
            }
            for link in links {
                let heading = if self.search_active {
                    "Pages".to_owned()
                } else {
                    link.link_section().to_owned()
                };
                let position = items
                    .iter()
                    .rposition(|(existing, _)| *existing == heading)
                    .map(|index| index + 1)
                    .unwrap_or_else(|| {
                        let wanted = crate::settings::section_index(&heading);
                        items
                            .iter()
                            .position(|(existing, _)| {
                                !self.search_active
                                    && crate::settings::section_index(existing) > wanted
                            })
                            .unwrap_or(items.len())
                    });
                items.insert(position, (heading, Row::Link(link)));
            }
            let mut current_heading: Option<String> = None;
            for (heading, row) in items {
                let element: Option<(SettingKey, Element)> = match &row {
                    Row::Setting(key) => self.build_element(*key).map(|element| (*key, element)),
                    Row::Link(page) => page.link_key().map(|key| {
                        let label = if self.search_active {
                            format!("{} ({})", page.link_label(), page.title())
                        } else {
                            page.link_label().to_owned()
                        };
                        (key, Button::new(label).left_aligned().into())
                    }),
                    _ => None,
                };
                let Some((key, element)) = element else {
                    continue;
                };
                if current_heading.as_ref() != Some(&heading) {
                    if !heading.is_empty() {
                        self.rows.push(Row::Heading(heading.clone()));
                    }
                    current_heading = Some(heading);
                }
                self.elements.add(key, element);
                self.rows.push(row);
                if key == SettingKey::Theme
                    && self.theme_note_shown
                    && matches!(self.rows.last(), Some(Row::Setting(_)))
                {
                    self.rows.push(Row::Line(THEME_NOTE.to_owned()));
                }
            }
        }
        self.apply_attention_lock();
        if let Some(focused) = focused {
            if self.focus == Focus::Content {
                if !self.elements.focus(&focused) {
                    self.elements.focus_first();
                }
            }
        } else if self.focus == Focus::Content {
            self.elements.focus_first();
        }
    }
    fn label_width(&self) -> usize {
        self.label_width
    }
    fn value_width(&mut self) -> usize {
        if let Some(width) = self.value_width {
            return width;
        }
        let width = self.compute_value_width();
        self.value_width = Some(width);
        width
    }
    fn compute_value_width(&self) -> usize {
        let widest = self
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Setting(key) => Some(*key),
                _ => None,
            })
            .map(|key| {
                let info = describe(key);
                match info.kind {
                    SettingKind::Number { min, max, .. }
                    | SettingKind::OptionalNumber { min, max, .. } => {
                        min.to_string().len().max(max.to_string().len())
                    },
                    SettingKind::Decimal {
                        min, max, decimals, ..
                    } => format_scaled(min, decimals)
                        .len()
                        .max(format_scaled(max, decimals).len())
                        .max(format_scaled(max - 1, decimals).len()),
                    _ => self
                        .choice_options(key, &info)
                        .iter()
                        .map(|option| option.chars().count())
                        .max()
                        .unwrap_or(0),
                }
            })
            .max()
            .unwrap_or(0);
        let has_text = self.rows.iter().any(|row| match row {
            Row::Setting(key) => matches!(describe(*key).kind, SettingKind::Text(_)),
            _ => false,
        });
        let base = (widest + 4).clamp(MIN_DROPDOWN_WIDTH, MAX_VALUE_WIDTH);
        if has_text {
            base.max(TEXT_FIELD_WIDTH)
        } else {
            base
        }
    }
    fn theme_options(&self, can_be_unset: bool, current: &Option<String>) -> Vec<String> {
        let mut options: Vec<String> = vec![];
        if can_be_unset {
            options.push(UNSET_CHOICE.to_owned());
        }
        options.push(DEFAULT_THEME.to_owned());
        let missing = current.as_ref().filter(|current| {
            current.as_str() != DEFAULT_THEME && !self.sorted_theme_names.contains(current)
        });
        match missing {
            Some(current) => {
                let mut names = self.sorted_theme_names.clone();
                names.push(format!("{}{}", current, MISSING_SUFFIX));
                names.sort();
                options.extend(names);
            },
            None => options.extend(self.sorted_theme_names.iter().cloned()),
        }
        options
    }
    fn choice_options(&self, key: SettingKey, info: &SettingInfo) -> Vec<String> {
        let current = self.current_value(key);
        match info.kind {
            SettingKind::Choice(choices) => {
                let mut options: Vec<String> =
                    choices.iter().map(|c| choice_label(key, c)).collect();
                if let Some(current) = current.filter(|current| {
                    !choices
                        .iter()
                        .any(|choice| choice.eq_ignore_ascii_case(current))
                }) {
                    options.push(current);
                }
                options
            },
            SettingKind::OptionalChoice(choices) => std::iter::once(UNSET_CHOICE.to_owned())
                .chain(choices.iter().map(|c| choice_label(key, c)))
                .collect(),
            SettingKind::OptionalToggle => vec![
                UNSET_CHOICE.to_owned(),
                "true".to_owned(),
                "false".to_owned(),
            ],
            SettingKind::Theme { can_be_unset } => self.theme_options(can_be_unset, &current),
            SettingKind::FontFamily { unset } => self.font_options(unset, &current),
            _ => vec![],
        }
    }
    fn font_options(&self, unset: &str, current: &Option<String>) -> Vec<String> {
        let mut options = vec![unset.to_owned()];
        options.extend(self.snapshot.font_families.iter().cloned());
        if let Some(current) = current {
            let listed = self
                .snapshot
                .font_families
                .iter()
                .any(|family| family.eq_ignore_ascii_case(current));
            if !listed {
                options.insert(1, format!("{}{}", current, MISSING_SUFFIX));
            }
        }
        options
    }
    fn font_is_listed(&self) -> bool {
        !self.snapshot.font_families.is_empty()
    }
    fn selected_choice_index(&self, key: SettingKey, options: &[String]) -> usize {
        let info = describe(key);
        let value = self.current_value(key).or_else(|| match info.kind {
            SettingKind::Choice(_)
            | SettingKind::Theme {
                can_be_unset: false,
            } => Some(info.default.to_owned()),
            SettingKind::FontFamily { unset } => Some(unset.to_owned()),
            _ => Some(UNSET_CHOICE.to_owned()),
        });
        value
            .and_then(|value| {
                options
                    .iter()
                    .position(|option| value_for_label(key, option) == value)
                    .or_else(|| {
                        options.iter().position(|option| {
                            value_for_label(key, option).eq_ignore_ascii_case(&value)
                        })
                    })
            })
            .unwrap_or(0)
    }
    fn toggle_value(&self, key: SettingKey) -> bool {
        self.current_value(key)
            .unwrap_or_else(|| describe(key).default.to_owned())
            == "true"
    }
    fn number_value(&self, key: SettingKey, min: i64) -> i64 {
        self.current_value(key)
            .and_then(|v| v.parse().ok())
            .or_else(|| describe(key).default.parse().ok())
            .unwrap_or(min)
    }
    fn decimal_value(&self, key: SettingKey, min: i64, decimals: u32) -> i64 {
        self.current_value(key)
            .or_else(|| inherits_from(key).and_then(|from| self.current_value(from)))
            .and_then(|v| parse_scaled(&v, decimals))
            .or_else(|| parse_scaled(describe(key).default, decimals))
            .unwrap_or(min)
    }
    fn optional_number_value(&self, key: SettingKey) -> i64 {
        self.current_value(key)
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }
    fn set_number(&mut self, key: SettingKey, number: i64) {
        match stepper_text(describe(key).kind, number) {
            Some(text) => self.set_value(key, &text),
            None => self.unset_value(key),
        }
    }
    fn build_element(&self, key: SettingKey) -> Option<Element> {
        let info = describe(key);
        let label_width = self.label_width();
        let element: Element = match info.kind {
            SettingKind::Toggle => Toggle::new(info.name, self.toggle_value(key))
                .label_width(label_width)
                .into(),
            SettingKind::FontFamily { unset } if !self.font_is_listed() => {
                TextInput::new(self.current_value(key).unwrap_or_default())
                    .label(info.name)
                    .label_width(label_width)
                    .placeholder(unset)
                    .into()
            },
            SettingKind::FontFamily { .. }
            | SettingKind::OptionalToggle
            | SettingKind::Choice(_)
            | SettingKind::OptionalChoice(_)
            | SettingKind::Theme { .. } => {
                let options = self.choice_options(key, &info);
                let selected = self.selected_choice_index(key, &options);
                Dropdown::new(info.name, options)
                    .selected(selected)
                    .label_width(label_width)
                    .into()
            },
            SettingKind::Text(_) => TextInput::new(self.current_value(key).unwrap_or_default())
                .label(info.name)
                .label_width(label_width)
                .placeholder(info.default.to_owned())
                .into(),
            SettingKind::Number { min, max, step } => {
                NumberStepper::new(info.name, self.number_value(key, min))
                    .min(min)
                    .max(max)
                    .step(step)
                    .label_width(label_width)
                    .into()
            },
            SettingKind::Decimal {
                min,
                max,
                step,
                decimals,
            } => NumberStepper::new(info.name, self.decimal_value(key, min, decimals))
                .decimals(decimals)
                .min(min)
                .max(max)
                .step(step)
                .label_width(label_width)
                .into(),
            SettingKind::OptionalNumber { max, step, .. } => {
                NumberStepper::new(info.name, self.optional_number_value(key))
                    .min(0)
                    .max(max)
                    .step(step)
                    .label_width(label_width)
                    .into()
            },
            SettingKind::Keybindings | SettingKind::Mousebindings | SettingKind::Block => {
                return None
            },
        };
        Some(element)
    }
    fn sync_elements(&mut self) {
        let keys = self.elements.keys();
        for key in keys {
            let info = describe(key);
            match info.kind {
                SettingKind::Toggle => {
                    let on = self.toggle_value(key);
                    if let Some(toggle) = self.elements.toggle_mut(&key) {
                        toggle.set_on(on);
                    }
                },
                SettingKind::FontFamily { .. }
                | SettingKind::OptionalToggle
                | SettingKind::Choice(_)
                | SettingKind::OptionalChoice(_)
                | SettingKind::Theme { .. }
                    if self.elements.dropdown(&key).is_some() =>
                {
                    let options = self.choice_options(key, &info);
                    let selected = self.selected_choice_index(key, &options);
                    let previewing = self.theme_preview.is_previewing(key);
                    if let Some(dropdown) = self.elements.dropdown_mut(&key) {
                        if !dropdown.is_open() && !previewing {
                            if dropdown.options() != options.as_slice() {
                                dropdown.set_options(options);
                            }
                            dropdown.set_selected(selected);
                        } else if dropdown.options() != options.as_slice() {
                            let highlighted = dropdown
                                .highlighted_index()
                                .and_then(|index| dropdown.options().get(index))
                                .map(|label| value_for_label(key, label));
                            dropdown.set_options(options.clone());
                            dropdown.set_selected(selected);
                            if let Some(index) = highlighted.and_then(|highlighted| {
                                options
                                    .iter()
                                    .position(|option| value_for_label(key, option) == highlighted)
                            }) {
                                dropdown.set_highlighted_index(index);
                            }
                        }
                    }
                },
                SettingKind::Text(_) | SettingKind::FontFamily { .. } => {
                    let current = self.current_value(key).unwrap_or_default();
                    let editing = self.editing == Some(key);
                    if let Some(input) = self.elements.text_input_mut(&key) {
                        if !editing && input.get_text() != current {
                            input.set_text(current);
                        }
                    }
                },
                SettingKind::Number { .. }
                | SettingKind::Decimal { .. }
                | SettingKind::OptionalNumber { .. } => {
                    let value = self.stepper_value(key);
                    if let Some(stepper) = self.elements.number_stepper_mut(&key) {
                        if !stepper.is_editing() {
                            stepper.set_value(value);
                        }
                    }
                },
                _ => {},
            }
        }
        self.apply_attention_lock();
    }
    fn attention_is_off(&self) -> bool {
        !self.toggle_value(SettingKey::AttentionEnabled)
    }
    fn is_locked(&self, key: SettingKey) -> bool {
        needs_attention(key) && self.attention_is_off()
    }
    fn heading_is_locked(&self, heading: &str) -> bool {
        self.attention_is_off()
            && self.rows.iter().any(|row| match row {
                Row::Setting(key) => {
                    needs_attention(*key)
                        && (section(*key) == heading
                            || (self.search_active && describe(*key).category.title() == heading))
                },
                _ => false,
            })
            && !(section(SettingKey::AttentionEnabled) == heading && !self.search_active)
    }
    fn apply_attention_lock(&mut self) {
        let attention_is_off = self.attention_is_off();
        for key in self.elements.keys() {
            let locked = attention_is_off && needs_attention(key);
            match self.elements.get_mut(&key) {
                Some(Element::Toggle(toggle)) => toggle.set_disabled(locked),
                Some(Element::Dropdown(dropdown)) => dropdown.set_disabled(locked),
                Some(Element::TextInput(input)) => input.set_disabled(locked),
                Some(Element::NumberStepper(stepper)) => stepper.set_disabled(locked),
                _ => {},
            }
        }
        if let Some(focused) = self.elements.focused_key().copied() {
            if self.is_locked(focused)
                && !self.elements.focus(&SettingKey::AttentionEnabled)
                && !self.elements.focus_first()
            {
                self.elements.blur();
            }
        }
    }
    fn stepper_value(&self, key: SettingKey) -> i64 {
        match describe(key).kind {
            SettingKind::Decimal { min, decimals, .. } => self.decimal_value(key, min, decimals),
            SettingKind::OptionalNumber { .. } => self.optional_number_value(key),
            SettingKind::Number { min, .. } => self.number_value(key, min),
            _ => 0,
        }
    }
    fn set_value(&mut self, key: SettingKey, value: &str) {
        let matches_saved = match self.setting(key).and_then(|s| s.saved_value.as_deref()) {
            Some(saved) => saved == value,
            None => describe(key).default == value,
        };
        if matches_saved {
            revert_config(Some(key));
        } else {
            reconfigure(kdl_for(key, value), false);
        }
        self.refresh();
    }
    fn unset_value(&mut self, key: SettingKey) {
        unset_config_setting(key);
        self.refresh();
    }
    fn revert_focused(&mut self) {
        if let Some(key) = self
            .elements
            .focused_key()
            .copied()
            .filter(|key| self.link_at(*key).is_none())
        {
            let is_unsaved = self.setting(key).map(|s| s.is_unsaved()).unwrap_or(false);
            if is_unsaved {
                revert_config(Some(key));
                self.refresh();
                self.force_sync_element(key);
                self.notice = Some(format!("Reverted {}", describe(key).name));
            }
        }
    }
    fn force_sync_element(&mut self, key: SettingKey) {
        let current = self.current_value(key).unwrap_or_default();
        if let Some(input) = self.elements.text_input_mut(&key) {
            input.set_text(current);
        }
    }
    fn save(&mut self) {
        self.awaiting_save = Some(self.snapshot.pending_restart_settings.clone());
        self.awaiting_reload = false;
        self.save_state = SaveState::AwaitingSave;
        save_config();
    }
    pub fn config_file_changed_since_read(&mut self) {
        match reaction_to_file_change(self.save_state) {
            FileChangeReaction::AskWhatToDo => self.open_changed_outside_dialog(),
            FileChangeReaction::Ignore => {},
            FileChangeReaction::ShowReloaded => {
                self.refresh();
                self.update_theme_preview();
                self.notice = Some(RELOADED_FROM_OUTSIDE.to_owned());
            },
        }
    }
    fn open_changed_outside_dialog(&mut self) {
        self.awaiting_save = None;
        let file = self
            .snapshot
            .config_file_path
            .clone()
            .unwrap_or_else(|| "The config file".to_owned());
        let request = PromptRequest::menu(vec![
            ChoiceItem::labeled(
                OVERWRITE_CHOICE,
                "Overwrite: apply your unsaved changes to the file as it is now",
            ),
            ChoiceItem::labeled(
                RELOAD_CHOICE,
                "Reload: read the file again and keep your changes unsaved",
            ),
            ChoiceItem::labeled(CANCEL_CHOICE, "Cancel"),
        ])
        .title(format!("{} changed outside Zellij", file));
        self.clear_all_hover();
        self.ask(request, DialogPurpose::ChangedOutside);
    }
    fn ask(&mut self, request: PromptRequest, purpose: DialogPurpose) {
        let request_id = prompt(request);
        self.pending_prompts.push((request_id, purpose));
    }
    fn open_revert_all_dialog(&mut self) {
        let count = self.snapshot.unsaved_count();
        let message = format!(
            "Revert {} unsaved change{} to the values in the config file?",
            count,
            if count == 1 { "" } else { "s" }
        );
        let request = PromptRequest::confirm(message)
            .title("Revert all?")
            .yes("Revert all")
            .no("Cancel");
        self.clear_all_hover();
        self.ask(request, DialogPurpose::RevertAll);
    }
    fn request_save(&mut self) {
        self.save();
    }
    fn request_revert_all(&mut self) {
        if self.snapshot.unsaved_count() > 0 {
            self.open_revert_all_dialog();
        } else {
            self.notice = Some("Nothing to revert".to_owned());
        }
    }
    fn answer(&mut self, purpose: DialogPurpose, result: &PromptResult) {
        let choice = match result {
            PromptResult::Answered(PromptValue::Choice(choice)) => Some(choice.as_str()),
            _ => None,
        };
        match purpose {
            DialogPurpose::ChangedOutside => match choice {
                Some(OVERWRITE_CHOICE) => {
                    self.awaiting_save = Some(self.snapshot.pending_restart_settings.clone());
                    self.awaiting_reload = false;
                    self.save_state = SaveState::AwaitingOverwrite;
                    overwrite_config_file();
                },
                Some(RELOAD_CHOICE) => {
                    self.awaiting_save = None;
                    self.awaiting_reload = true;
                    self.save_state = SaveState::Idle;
                    reload_config_file();
                },
                _ => {
                    self.save_state = SaveState::Idle;
                    self.notice = Some("Not saved".to_owned());
                },
            },
            DialogPurpose::RevertAll => {
                if *result == PromptResult::Confirmed(true) {
                    revert_config(None);
                    self.refresh();
                    let keys = self.elements.keys();
                    for key in keys {
                        self.force_sync_element(key);
                    }
                    self.notice = Some("All unsaved changes reverted".to_owned());
                }
            },
        }
    }
    pub fn prompt_result(&mut self, request_id: u64, result: PromptResult) -> bool {
        if let Some(index) = self
            .pending_prompts
            .iter()
            .position(|(pending_id, _)| *pending_id == request_id)
        {
            let (_, purpose) = self.pending_prompts.remove(index);
            self.answer(purpose, &result);
            return true;
        }
        if self.keybindings_screen.prompt_result(request_id, &result) {
            self.collect_keybindings_results();
            return true;
        }
        for category in PAGE_CATEGORIES {
            let Some(page) = self.page_for(category) else {
                continue;
            };
            if page.prompt_result(request_id, &result) {
                let effects = page.take_effects();
                let notice = page.take_notice();
                if notice.is_some() {
                    self.notice = notice;
                }
                if run_effects(effects) {
                    self.refresh();
                }
                return true;
            }
        }
        false
    }
    pub fn begin_close(&mut self) {
        self.restore_theme_preview();
        self.leave_pages();
        let unsaved = self.snapshot.unsaved_count();
        if unsaved == 0 {
            close_self();
        } else {
            let save_key = secondary_shortcut_label(&self.snapshot.keybinds, 'a');
            self.notice = Some(format!(
                "{} unsaved change{} stay applied to this session. {} in settings saves them.",
                unsaved,
                if unsaved == 1 { "" } else { "s" },
                save_key
            ));
            self.closing = true;
            self.clear_all_hover();
            set_timeout(CLOSE_NOTICE_SECONDS);
        }
    }
    pub fn config_written(&mut self) {
        self.save_state = SaveState::Idle;
        if std::mem::replace(&mut self.awaiting_reload, false) {
            let unsaved = self.snapshot.unsaved_count();
            self.notice = Some(format!(
                "Reloaded the config file; {} unsaved change{} kept",
                unsaved,
                if unsaved == 1 { "" } else { "s" }
            ));
        }
        if let Some(restart_settings) = self.awaiting_save.take() {
            let path = self
                .snapshot
                .config_file_path
                .clone()
                .unwrap_or_else(|| "config file".to_owned());
            self.notice = Some(if restart_settings.is_empty() {
                format!("Saved to {}", path)
            } else {
                let names: Vec<&str> = restart_settings
                    .iter()
                    .map(|key| describe(*key).name)
                    .collect();
                format!("Saved. Restart Zellij to apply: {}", names.join(", "))
            });
        }
        self.refresh();
        self.update_theme_preview();
    }
    pub fn config_write_failed(&mut self, path: Option<String>) {
        self.save_state = SaveState::Idle;
        self.awaiting_save = None;
        self.awaiting_reload = false;
        self.notice = Some(match path {
            Some(path) => format!("Failed to write the config file: {}", path),
            None => "Failed to write the config file".to_owned(),
        });
    }
    pub fn changes_dropped(&mut self, dropped: Vec<SettingKey>) {
        let names: Vec<&str> = dropped.iter().map(|key| describe(*key).name).collect();
        self.notice = Some(format!(
            "The config file changed; your unsaved change{} to {} {} replaced by the file",
            if names.len() == 1 { "" } else { "s" },
            names.join(", "),
            if names.len() == 1 { "was" } else { "were" }
        ));
        self.theme_preview.file_replaced(&dropped);
        self.refresh();
        self.update_theme_preview();
    }
    pub fn before_close(&mut self) {
        if let Some(action) = self.theme_preview.restore() {
            run_preview_action(action);
        }
        self.leave_pages();
    }
    pub fn hidden(&mut self) {
        self.restore_theme_preview();
        self.leave_pages();
        if self.elements.has_open_overlay() {
            self.elements.blur();
            if self.focus == Focus::Content {
                let focused = self.elements.focused_key().copied();
                if let Some(focused) = focused {
                    self.elements.focus(&focused);
                }
            }
        }
    }
    pub fn update_plugin_settings_entries(&mut self, entries: Vec<PluginSettingsEntry>) {
        self.blocks_screen.set_plugin_settings_entries(entries);
    }
    pub fn update_keybind_presets(
        &mut self,
        presets: Vec<KeybindPresetInfo>,
        preset_errors: Vec<KeybindPresetWithError>,
    ) {
        self.keys_screen.set_presets(presets, preset_errors);
    }
    pub fn update_mode_info(&mut self, mode_info: ModeInfo) {
        self.keys_screen
            .set_link_color(Some(mode_info.style.colors.text_unselected.emphasis_2));
        self.keybindings_screen.set_mode_info(&mode_info);
        self.themes_screen.set_mode_info(&mode_info);
        self.latest_mode_info = Some(mode_info);
        if self.theme_preview.active_key().is_none() {
            self.refresh();
        }
    }
    pub fn handle_timer(&mut self) -> bool {
        if self.closing {
            close_self();
        }
        let keys_screen_changed =
            self.keys_screen.handle_timer() | self.keybindings_screen.handle_timer();
        let mut pages_changed = false;
        for category in PAGE_CATEGORIES {
            if let Some(page) = self.page_for(category) {
                pages_changed |= page.handle_timer();
            }
        }
        let help_changed = self.show_hover_help_when_due();
        self.elements.handle_timer() || keys_screen_changed || pages_changed || help_changed
    }
    fn hover_help_enabled(&self) -> bool {
        self.toggle_value(SettingKey::MouseHoverTips)
    }
    fn showing_rows(&self) -> bool {
        !self.showing_page() && !self.showing_keys_screen() && !self.closing
    }
    fn show_hover_help_when_due(&mut self) -> bool {
        let Some((key, since)) = self.hover_candidate else {
            return false;
        };
        if self.help.is_some()
            || since.elapsed().as_secs_f64() + 0.05 < HOVER_HELP_SECONDS
            || !self.showing_rows()
            || self.elements.has_open_overlay()
            || self.editing.is_some()
        {
            return false;
        }
        self.hover_candidate = None;
        self.help = Some(HelpView {
            key,
            from_hover: true,
        });
        true
    }
    fn label_key_at(&self, line: isize, column: usize) -> Option<SettingKey> {
        let (x, _, _, _) = self.rows_area?;
        if !self.showing_rows()
            || column < x
            || column >= x + self.label_width
            || crate::page::under_overlay(line, column)
        {
            return None;
        }
        self.row_offsets
            .iter()
            .find_map(|(key, (start, _))| match self.scroll.screen_row(*start) {
                Some(screen_y) if screen_y as isize == line => Some(*key),
                _ => None,
            })
    }
    fn track_hover_help(&mut self, line: isize, column: usize) -> bool {
        let hovered = self.label_key_at(line, column);
        let over_help = self
            .help_area
            .map(|area| area.contains(line, column))
            .unwrap_or(false);
        let mut changed = false;
        if let Some(help) = self.help {
            if help.from_hover && hovered != Some(help.key) && !over_help {
                self.help = None;
                changed = true;
            }
        }
        if !self.hover_help_enabled() {
            self.hover_candidate = None;
            return changed;
        }
        match hovered {
            Some(key) if self.help.map(|help| help.key) != Some(key) => {
                if self.hover_candidate.map(|(candidate, _)| candidate) != Some(key) {
                    self.hover_candidate = Some((key, std::time::Instant::now()));
                    set_timeout(HOVER_HELP_SECONDS);
                }
            },
            Some(_) => {},
            None if !over_help => self.hover_candidate = None,
            None => {},
        }
        changed
    }
    fn open_help_for_focused(&mut self) -> bool {
        let Some(key) = self.elements.focused_key().copied() else {
            return false;
        };
        self.hover_candidate = None;
        self.help = Some(HelpView {
            key,
            from_hover: false,
        });
        self.follow_focus = true;
        true
    }
    fn help_content(&self, key: SettingKey) -> (String, Vec<HelpLine>) {
        if let Some(page) = self.link_at(key) {
            return (
                page.title().to_owned(),
                vec![HelpLine::Text(format!(
                    "Opens the {} page. Press Enter or click it to open, and Esc to come back here.",
                    page.title().to_lowercase()
                ))],
            );
        }
        let info = describe(key);
        let text = setting_help(key)
            .filter(|help| !help.trim().is_empty())
            .unwrap_or(info.description);
        let mut lines = vec![HelpLine::Text(text.to_owned())];
        if let Some(warning) = self.active_danger(key) {
            lines.push(HelpLine::Blank);
            lines.push(HelpLine::Warning(warning.to_owned()));
        }
        lines.push(HelpLine::Blank);
        lines.push(HelpLine::Fact(
            "Default".to_owned(),
            info.default.to_owned(),
        ));
        lines.push(HelpLine::Fact(
            "Applies to".to_owned(),
            match info.scope {
                Scope::OnlyYou => "only you".to_owned(),
                Scope::Everyone => "everyone in this session".to_owned(),
            },
        ));
        lines.push(HelpLine::Fact(
            "Takes effect".to_owned(),
            if key.requires_restart() {
                "after a restart".to_owned()
            } else {
                "right away".to_owned()
            },
        ));
        lines.push(HelpLine::Fact("Config file".to_owned(), key.id()));
        (info.name.to_owned(), lines)
    }
    fn render_help(&mut self, rows: usize, cols: usize) {
        self.help_area = None;
        let Some(help) = self.help else {
            return;
        };
        let Some((area_x, area_y, area_width, area_height)) = self.rows_area else {
            return;
        };
        if !self.showing_rows() {
            return;
        }
        let (title, content) = self.help_content(help.key);
        let width = area_width.saturating_sub(2).min(HELP_MAX_WIDTH).min(cols);
        if width < 20 {
            return;
        }
        let inner = width.saturating_sub(4);
        let fact_label = content
            .iter()
            .filter_map(|line| match line {
                HelpLine::Fact(label, _) => Some(label.chars().count()),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 2;
        let mut lines: Vec<Text> = vec![];
        for line in content {
            match line {
                HelpLine::Blank => lines.push(Text::from("")),
                HelpLine::Text(text) => {
                    for wrapped in wrap(&text, inner) {
                        lines.push(Text::from(truncate(&wrapped, inner)));
                    }
                },
                HelpLine::Warning(text) => {
                    for wrapped in wrap(&text, inner) {
                        lines.push(Text::from(truncate(&wrapped, inner)).error_color_all());
                    }
                },
                HelpLine::Fact(label, value) => {
                    let label_length = label.chars().count();
                    let text = format!("{:<width$}{}", label, value, width = fact_label);
                    lines.push(Text::from(truncate(&text, inner)).color_range(0, ..label_length));
                },
            }
        }
        let max_height = rows.min(area_height + 2).max(5);
        let mut height = lines.len() + 4;
        if height > max_height {
            height = max_height;
            let keep = height.saturating_sub(5);
            lines.truncate(keep);
            lines.push(Text::from("…").dim_all());
        }
        let row_y = self
            .row_offsets
            .get(&help.key)
            .and_then(|(start, _)| self.scroll.screen_row(*start));
        let bottom = area_y + area_height;
        let y = match row_y {
            Some(row_y) if row_y + 1 + height <= bottom => row_y + 1,
            Some(row_y) if row_y >= area_y + height => row_y - height,
            _ => area_y + area_height.saturating_sub(height) / 2,
        };
        let x = (area_x + 2).min(cols.saturating_sub(width));
        crate::page::render_frame(&title, x, y, width, height);
        for (index, line) in lines.into_iter().enumerate() {
            print_text_with_coordinates(line, x + 2, y + 2 + index, None, None);
        }
        let area = Rect::new(x, y, width, height);
        note_overlay(area);
        self.help_area = Some(area);
    }
    fn set_focus(&mut self, focus: Focus) {
        self.focus = focus;
        self.menu.set_focused(focus == Focus::Menu);
        self.search.set_focused(focus == Focus::Search);
        if focus == Focus::Menu {
            self.bindings_focused = false;
        }
        let keys_content = focus == Focus::Content && self.showing_keys_screen();
        self.keys_screen
            .set_focused(keys_content && !self.bindings_focused);
        self.keybindings_screen
            .set_focused(keys_content && self.bindings_focused);
        let page_focused = focus == Focus::Content && self.showing_page();
        for category in PAGE_CATEGORIES {
            let focused = page_focused && self.category() == category;
            if let Some(page) = self.page_for(category) {
                page.set_focused(focused);
            }
        }
        match focus {
            Focus::Content => {
                if self.elements.focused_key().is_none() {
                    self.elements.focus_first();
                }
                self.follow_focus = true;
            },
            _ => self.elements.blur(),
        }
    }
    fn open_search(&mut self) {
        self.restore_theme_preview();
        self.leave_pages();
        self.sub_page = None;
        self.search_active = true;
        self.search.clear();
        self.scroll.set_offset(0);
        self.set_focus(Focus::Search);
        self.rebuild_rows();
    }
    fn close_search(&mut self) {
        self.search_active = false;
        self.search.clear();
        self.scroll.set_offset(0);
        self.set_focus(Focus::Menu);
        self.rebuild_rows();
    }
    fn select_category(&mut self) {
        self.restore_theme_preview();
        self.leave_pages();
        self.sub_page = None;
        self.bindings_focused = false;
        self.scroll.set_offset(0);
        self.elements.blur();
        self.rebuild_rows();
    }
    fn focused_text_input(&self) -> Option<SettingKey> {
        let key = self.elements.focused_key().copied()?;
        self.elements.text_input(&key).map(|_| key)
    }
    fn start_editing(&mut self, key: SettingKey) {
        self.editing = Some(key);
        self.clear_row_hover();
        if let Some(input) = self.elements.text_input_mut(&key) {
            input.move_to_end();
        }
    }
    fn stop_editing(&mut self, keep_text: bool) {
        if let Some(key) = self.editing.take() {
            if !keep_text {
                self.force_sync_element(key);
            }
        }
    }
    fn stop_editing_if_focus_moved(&mut self) {
        if self.editing.is_some()
            && (self.focus != Focus::Content
                || self.elements.focused_key().copied() != self.editing)
        {
            self.stop_editing(false);
        }
    }
    pub fn take_setup_request(&mut self) -> bool {
        std::mem::replace(&mut self.setup_requested, false)
    }
    pub fn handle_key(&mut self, key: KeyWithModifier) -> bool {
        let should_render = self.handle_key_inner(key);
        self.stop_editing_if_focus_moved();
        should_render
    }
    fn handle_key_inner(&mut self, key: KeyWithModifier) -> bool {
        if self.closing {
            close_self();
            return true;
        }
        self.hover_candidate = None;
        if let Some(help) = self.help.take() {
            if !help.from_hover {
                return true;
            }
        }
        let embedded_keys_screen = self.showing_keys_screen() && self.focus == Focus::Content;
        let keys_capture = (embedded_keys_screen
            && if self.bindings_focused {
                self.keybindings_screen.captures_keys()
            } else {
                self.keys_screen.is_capturing_keys() || self.keys_screen.dialog_is_open()
            })
            || self.page_captures_keys();
        if !keys_capture && self.editing.is_none() {
            self.notice = None;
            if key.has_secondary_leader(&self.snapshot.keybinds) {
                if key.bare_key.eq_char_ignore_case('a') {
                    self.restore_theme_preview();
                    self.request_save();
                    return true;
                } else if key.bare_key.eq_char_ignore_case('r') {
                    self.restore_theme_preview();
                    self.request_revert_all();
                    return true;
                } else if key.bare_key.eq_char_ignore_case('w') {
                    self.restore_theme_preview();
                    self.setup_requested = true;
                    return true;
                }
            }
        }
        if self.showing_keys_screen()
            && !keys_capture
            && self.editing.is_none()
            && self.focus != Focus::Search
            && is_plain_key(&key, BareKey::Char('/'))
        {
            self.bindings_focused = true;
            self.keybindings_screen.focus_top();
            self.set_focus(Focus::Content);
            return true;
        }
        match self.focus {
            Focus::Menu => self.handle_menu_key(key),
            Focus::Search => self.handle_search_key(key),
            Focus::Content => {
                if self.showing_keys_screen() && self.bindings_focused {
                    self.handle_bindings_key(key)
                } else if self.showing_keys_screen() {
                    self.handle_keys_screen_key(key, keys_capture)
                } else if self.showing_page() {
                    self.handle_page_key(key)
                } else {
                    self.handle_content_key(key)
                }
            },
        }
    }
    fn handle_menu_key(&mut self, key: KeyWithModifier) -> bool {
        if self.sub_page.is_some() {
            self.sub_page = None;
            self.rebuild_rows();
        }
        if is_plain_key(&key, BareKey::Tab)
            || is_plain_key(&key, BareKey::Right)
            || is_plain_key(&key, BareKey::Enter)
        {
            if self.showing_keys_screen() || self.showing_page() || !self.rows.is_empty() {
                self.set_focus(Focus::Content);
            }
            return true;
        }
        if is_plain_key(&key, BareKey::Char('/')) {
            self.open_search();
            return true;
        }
        if is_plain_key(&key, BareKey::Esc) {
            if self.search_active {
                self.close_search();
            } else {
                self.begin_close();
            }
            return true;
        }
        if self.search_active {
            return false;
        }
        match self.menu.handle_key(&key) {
            UiResponse::Changed(_) => {
                self.select_category();
                true
            },
            UiResponse::NotHandled => false,
            _ => true,
        }
    }
    fn handle_search_key(&mut self, key: KeyWithModifier) -> bool {
        if is_plain_key(&key, BareKey::Down)
            || is_plain_key(&key, BareKey::Tab)
            || is_plain_key(&key, BareKey::Enter)
        {
            if !self.elements.is_empty() {
                self.elements.blur();
                self.set_focus(Focus::Content);
            }
            return true;
        }
        match self.search.handle_key(&key) {
            UiResponse::Changed(_) => {
                self.scroll.set_offset(0);
                self.rebuild_rows();
                true
            },
            UiResponse::Cancelled => {
                self.close_search();
                true
            },
            UiResponse::NotHandled => false,
            _ => true,
        }
    }
    fn handle_keys_screen_key(&mut self, key: KeyWithModifier, keys_capture: bool) -> bool {
        let moves_down = is_plain_key(&key, BareKey::Tab) || is_plain_key(&key, BareKey::Down);
        let moves_back = is_shift_tab(&key);
        let should_render = self.keys_screen.handle_key(key);
        if !keys_capture && !should_render {
            if moves_down {
                self.enter_bindings();
                return true;
            }
            if moves_back {
                self.go_back();
                return true;
            }
        }
        if take_close_request() {
            self.close_or_go_back();
        } else if self.keys_screen.take_needs_refresh() {
            self.refresh();
        }
        should_render
    }
    fn handle_bindings_key(&mut self, key: KeyWithModifier) -> bool {
        let response = self.keybindings_screen.handle_key(&key);
        self.collect_keybindings_results();
        match response {
            PageResponse::Handled => true,
            PageResponse::LeaveToMenu => {
                self.go_back();
                true
            },
            PageResponse::LeaveUp => {
                self.enter_preset(true);
                true
            },
            PageResponse::Close => {
                self.close_or_go_back();
                true
            },
            PageResponse::NotHandled => false,
        }
    }
    fn handle_page_key(&mut self, key: KeyWithModifier) -> bool {
        let response = match self.page() {
            Some(page) => page.handle_key(&key),
            None => return false,
        };
        self.collect_page_results();
        match response {
            PageResponse::Handled => true,
            PageResponse::LeaveToMenu | PageResponse::LeaveUp => {
                self.go_back();
                true
            },
            PageResponse::Close => {
                self.close_or_go_back();
                true
            },
            PageResponse::NotHandled => {
                if is_plain_key(&key, BareKey::Char('/')) {
                    self.open_search();
                    return true;
                }
                false
            },
        }
    }
    fn focused_dropdown_open(&self) -> bool {
        self.elements
            .focused_key()
            .and_then(|k| self.elements.dropdown(k))
            .map(|d| d.is_open())
            .unwrap_or(false)
    }
    fn handle_read_only_key(&mut self, key: KeyWithModifier) -> bool {
        if is_plain_key(&key, BareKey::Down) {
            self.scroll.scroll_by(1);
        } else if is_plain_key(&key, BareKey::Up) {
            self.scroll.scroll_by(-1);
        } else if is_plain_key(&key, BareKey::Left)
            || is_plain_key(&key, BareKey::Tab)
            || is_shift_tab(&key)
        {
            self.go_back();
        } else if is_plain_key(&key, BareKey::Char('/')) {
            self.open_search();
        } else if is_plain_key(&key, BareKey::Esc) {
            self.close_or_go_back();
        } else {
            return self.scroll_key(&key).unwrap_or(false);
        }
        true
    }
    fn handle_content_key(&mut self, key: KeyWithModifier) -> bool {
        if self.elements.is_empty() && !self.search_active {
            return self.handle_read_only_key(key);
        }
        if is_plain_key(&key, BareKey::Char('?'))
            && self.editing.is_none()
            && !self.focused_dropdown_open()
        {
            return self.open_help_for_focused();
        }
        let moves_focus = is_plain_key(&key, BareKey::Tab) || is_shift_tab(&key);
        let mut pass_to_elements = true;
        if let Some(text_key) = self.focused_text_input() {
            if self.editing == Some(text_key) {
                if moves_focus {
                    self.stop_editing(false);
                } else {
                    let event = self.elements.handle_key(&key);
                    self.handle_focus_event(event, false);
                    return true;
                }
            } else if is_plain_key(&key, BareKey::Enter) {
                self.start_editing(text_key);
                return true;
            } else if !moves_focus {
                pass_to_elements = false;
            }
        }
        if pass_to_elements {
            let dropdown_was_open = self.focused_dropdown_open();
            let event = self.elements.handle_key(&key);
            let handled = event.is_handled();
            self.handle_focus_event(event, dropdown_was_open);
            if handled {
                self.follow_focus = true;
                return true;
            }
        }
        if is_plain_key(&key, BareKey::Down) {
            self.elements.focus_next();
            self.follow_focus = true;
        } else if is_plain_key(&key, BareKey::Up) {
            if !self.elements.focus_prev() {
                if self.search_active {
                    self.set_focus(Focus::Search);
                }
            }
            self.follow_focus = true;
        } else if is_plain_key(&key, BareKey::Left) || is_shift_tab(&key) {
            self.restore_theme_preview();
            if self.search_active {
                self.set_focus(Focus::Search);
            } else {
                self.go_back();
            }
        } else if is_plain_key(&key, BareKey::Char('/')) {
            self.open_search();
        } else if is_plain_key(&key, BareKey::Char('r')) {
            self.revert_focused();
        } else if is_plain_key(&key, BareKey::Esc) {
            if self.search_active {
                self.close_search();
            } else {
                self.close_or_go_back();
            }
        } else if let Some(handled) = self.scroll_key(&key) {
            return handled;
        } else {
            return false;
        }
        true
    }
    fn scroll_key(&mut self, key: &KeyWithModifier) -> Option<bool> {
        match self.scroll.handle_key(key) {
            UiResponse::NotHandled => None,
            _ => Some(true),
        }
    }
    fn handle_focus_event(
        &mut self,
        event: FocusEvent<SettingKey>,
        dropdown_was_open: bool,
    ) -> bool {
        match event {
            FocusEvent::Element { key, response } => {
                self.handle_element_response(key, response, dropdown_was_open)
            },
            FocusEvent::FocusChanged(_) => {
                self.restore_theme_preview();
                self.follow_focus = true;
            },
            FocusEvent::NotHandled => {},
        }
        self.update_theme_preview()
    }
    fn handle_element_response(
        &mut self,
        key: SettingKey,
        response: UiResponse,
        dropdown_was_open: bool,
    ) {
        if let Some(page) = self.link_at(key) {
            match response {
                UiResponse::Activated => self.open_sub_page(page),
                UiResponse::Cancelled if self.search_active => self.close_search(),
                UiResponse::Cancelled => self.close_or_go_back(),
                _ => {},
            }
            return;
        }
        match response {
            UiResponse::Changed(UiValue::Bool(on)) => self.set_value(key, &on.to_string()),
            UiResponse::Changed(UiValue::Choice { label, .. }) => {
                self.theme_preview.commit(key);
                if unsets(key, &label) {
                    self.unset_value(key);
                } else {
                    let value = value_for_label(key, &label);
                    self.set_value(key, &value);
                }
            },
            UiResponse::Changed(UiValue::Number(number)) => self.set_number(key, number),
            UiResponse::Submitted(UiValue::Text(text)) => {
                if let SettingKind::Text(check) = describe(key).kind {
                    if let Err(error) = check_text(check, &text) {
                        if !text.is_empty() {
                            self.notice = Some(format!("{}: {}", describe(key).name, error));
                            return;
                        }
                    }
                }
                self.editing = None;
                if text.is_empty() {
                    self.unset_value(key);
                } else {
                    self.set_value(key, &text);
                }
                self.notice = Some(format!("{} applied", describe(key).name));
            },
            UiResponse::Cancelled => {
                if dropdown_was_open {
                    self.restore_theme_preview();
                } else if self.elements.text_input(&key).is_some() {
                    self.stop_editing(false);
                } else if self.search_active {
                    self.close_search();
                } else {
                    self.close_or_go_back();
                }
            },
            _ => {},
        }
    }
    fn open_theme_highlight(&self) -> Option<(SettingKey, String, String)> {
        PREVIEWED_THEME_SETTINGS.iter().find_map(|key| {
            let dropdown = self.elements.dropdown(key).filter(|d| d.is_open())?;
            let highlighted = dropdown
                .highlighted_index()
                .and_then(|index| dropdown.options().get(index))?;
            let shown = dropdown.selected_value().unwrap_or(UNSET_CHOICE);
            Some((
                *key,
                option_value(highlighted).to_owned(),
                option_value(shown).to_owned(),
            ))
        })
    }
    fn update_theme_preview(&mut self) -> bool {
        match self.open_theme_highlight() {
            Some((key, highlighted, shown_originally)) => {
                let state = self.setting(key).cloned();
                let actions = self.theme_preview.highlight(
                    key,
                    &highlighted,
                    &shown_originally,
                    state.as_ref(),
                    UNSET_CHOICE,
                );
                let applied_any = !actions.is_empty();
                for action in actions {
                    run_preview_action(action);
                }
                if applied_any {
                    self.refresh();
                }
                applied_any
            },
            None => self.restore_theme_preview(),
        }
    }
    fn restore_theme_preview(&mut self) -> bool {
        if self.theme_preview.active_key().is_none() {
            return false;
        }
        if let Some(action) = self.theme_preview.restore() {
            run_preview_action(action);
        }
        self.refresh();
        true
    }
    pub fn handle_mouse(&mut self, mouse: Mouse) -> bool {
        let should_render = self.handle_mouse_inner(mouse);
        self.stop_editing_if_focus_moved();
        should_render
    }
    fn rows_accept_input(&self) -> bool {
        !self.closing && self.editing.is_none()
    }
    fn clear_row_hover(&mut self) -> bool {
        self.elements.handle_mouse(Mouse::Hover(-1, 0)).is_handled()
    }
    fn hover_menu(&mut self, mouse: Mouse) -> bool {
        changed_by(&mut self.menu, |menu| menu.handle_mouse(mouse)).1
    }
    fn open_dropdown_state(&self) -> Option<String> {
        self.elements.keys().into_iter().find_map(|key| {
            self.elements
                .dropdown(&key)
                .filter(|dropdown| dropdown.is_open())
                .map(|dropdown| format!("{:?}", dropdown))
        })
    }
    fn hover_rows(&mut self, mouse: Mouse) -> bool {
        if !self.rows_accept_input() {
            return self.clear_row_hover();
        }
        let dropdown_was_open = self.focused_dropdown_open();
        let dropdown_before = self.open_dropdown_state();
        let event = self.elements.handle_mouse(mouse);
        let rows_changed = match dropdown_before {
            Some(before) => self.open_dropdown_state() != Some(before),
            None => event.is_handled(),
        };
        let preview_changed = self.handle_focus_event(event, dropdown_was_open);
        rows_changed || preview_changed
    }
    fn clear_all_hover(&mut self) {
        self.clear_row_hover();
        self.file_link_hovered = false;
        self.menu.handle_mouse(Mouse::Hover(-1, 0));
        self.search.handle_mouse(Mouse::Hover(-1, 0));
        self.scroll.handle_mouse(Mouse::Hover(-1, 0));
    }
    fn handle_mouse_inner(&mut self, mouse: Mouse) -> bool {
        if self.closing {
            return false;
        }
        let mut help_changed = false;
        match mouse {
            Mouse::Hover(line, column) => {
                help_changed = self.track_hover_help(line, column);
            },
            Mouse::LeftClick(line, column) | Mouse::RightClick(line, column) => {
                self.hover_candidate = None;
                if let Some(help) = self.help.take() {
                    let inside = self
                        .help_area
                        .map(|area| area.contains(line, column))
                        .unwrap_or(false);
                    self.help_area = None;
                    if inside || !help.from_hover {
                        return true;
                    }
                    help_changed = true;
                }
            },
            Mouse::ScrollUp(_) | Mouse::ScrollDown(_) => {
                self.hover_candidate = None;
                if self.help.take().is_some() {
                    help_changed = true;
                }
            },
            _ => {},
        }
        match mouse {
            Mouse::Hover(line, column) | Mouse::LeftClick(line, column) => {
                self.last_mouse = Some((line, column));
            },
            _ => {},
        }
        let mouse = match mouse {
            Mouse::ScrollUp(_) | Mouse::ScrollDown(_) => {
                if let Some((line, column)) = self.last_mouse {
                    self.menu.handle_mouse(Mouse::Hover(line, column));
                }
                mouse
            },
            _ => mouse,
        };
        let link_changed = match mouse {
            Mouse::Hover(line, column) => {
                let hovered =
                    self.file_link_at(line, column) && !crate::page::under_overlay(line, column);
                let changed = hovered != self.file_link_hovered;
                self.file_link_hovered = hovered;
                changed
            },
            Mouse::LeftClick(line, column) if self.file_link_at(line, column) => {
                self.stop_editing(false);
                self.open_config_file();
                return true;
            },
            _ => false,
        };
        let changed = self.route_mouse(mouse);
        changed || link_changed || help_changed
    }
    fn route_mouse(&mut self, mouse: Mouse) -> bool {
        if self.showing_page() {
            let page_busy = self.page_captures_keys();
            match mouse {
                Mouse::LeftClick(line, column)
                    if !page_busy && self.menu.hit_test(line, column) => {},
                Mouse::Hover(..) => {
                    let menu_changed = self.hover_menu(mouse);
                    let page_changed = match self.page() {
                        Some(page) => page.handle_mouse(mouse) == PageResponse::Handled,
                        None => false,
                    };
                    let results_changed = self.collect_page_results();
                    return menu_changed || page_changed || results_changed;
                },
                Mouse::ScrollUp(_) | Mouse::ScrollDown(_)
                    if !page_busy && self.menu.handle_mouse(mouse).is_handled() =>
                {
                    return true;
                },
                _ => {
                    let response = match self.page() {
                        Some(page) => page.handle_mouse(mouse),
                        None => PageResponse::NotHandled,
                    };
                    self.collect_page_results();
                    if response == PageResponse::NotHandled {
                        return false;
                    }
                    if matches!(mouse, Mouse::LeftClick(..)) && self.focus != Focus::Content {
                        self.set_focus(Focus::Content);
                    }
                    return true;
                },
            }
        }
        if self.showing_keys_screen() {
            if let Some(handled) = self.handle_keys_category_mouse(mouse) {
                return handled;
            }
        }
        if self.showing_keys_screen() {
            let on_menu = match mouse {
                Mouse::LeftClick(line, column) => self.menu.hit_test(line, column),
                _ => false,
            };
            if !on_menu || self.keys_screen.dialog_is_open() {
                let handled = self.keys_screen.handle_mouse(mouse);
                if handled {
                    if let Mouse::Hover(..) = mouse {
                        self.hover_menu(mouse);
                    }
                    if let Mouse::LeftClick(..) = mouse {
                        if self.focus != Focus::Content || self.bindings_focused {
                            self.bindings_focused = false;
                            self.set_focus(Focus::Content);
                        }
                    }
                    if self.keys_screen.take_needs_refresh() {
                        self.refresh();
                    }
                    return true;
                }
            }
        }
        match mouse {
            Mouse::Hover(..) => {
                let menu_changed = self.hover_menu(mouse);
                let scroll_changed =
                    changed_by(&mut self.scroll, |scroll| scroll.handle_mouse(mouse)).1;
                let search_changed = self.search.handle_mouse(mouse).is_handled();
                let rows_changed = self.hover_rows(mouse);
                return menu_changed || scroll_changed || search_changed || rows_changed;
            },
            Mouse::ScrollUp(_) | Mouse::ScrollDown(_) => {
                if self.elements.has_open_overlay() {
                    self.elements.handle_mouse(mouse);
                    self.update_theme_preview();
                    return true;
                }
                if self.menu.handle_mouse(mouse).is_handled() {
                    return true;
                }
                let delta = match mouse {
                    Mouse::ScrollUp(lines) => -(lines.max(1) as isize),
                    Mouse::ScrollDown(lines) => lines.max(1) as isize,
                    _ => 0,
                };
                return self.scroll.scroll_by(delta);
            },
            Mouse::LeftClick(line, column) => {
                if !self.elements.has_open_overlay() {
                    if self.menu.hit_test(line, column) {
                        let menu_was_focused = self.focus == Focus::Menu && !self.search_active;
                        let category_before = self.category();
                        self.menu.handle_mouse(mouse);
                        if menu_was_focused && self.category() == category_before {
                            if self.showing_keys_screen()
                                || self.showing_page()
                                || !self.rows.is_empty()
                            {
                                self.set_focus(Focus::Content);
                            }
                            return true;
                        }
                        self.restore_theme_preview();
                        if self.search_active {
                            self.search_active = false;
                            self.search.clear();
                        }
                        self.set_focus(Focus::Menu);
                        self.select_category();
                        return true;
                    }
                    if self.search.hit_test(line, column) {
                        self.open_search();
                        self.search.handle_mouse(mouse);
                        return true;
                    }
                }
                let dropdown_was_open = self.focused_dropdown_open();
                let text_input_before = if self.focus == Focus::Content {
                    self.focused_text_input()
                } else {
                    None
                };
                let event = self.elements.handle_mouse(mouse);
                if event.is_handled() {
                    let clicked_focused_text_input = match (&event, text_input_before) {
                        (FocusEvent::Element { key, .. }, Some(before)) => *key == before,
                        _ => false,
                    };
                    if self.focus != Focus::Content {
                        self.focus = Focus::Content;
                        self.menu.set_focused(false);
                        self.search.set_focused(false);
                    }
                    self.handle_focus_event(event, dropdown_was_open);
                    if clicked_focused_text_input && self.editing.is_none() {
                        if let Some(key) = self.focused_text_input() {
                            self.editing = Some(key);
                            self.clear_row_hover();
                        }
                    }
                    return true;
                }
                return self.scroll.handle_mouse(mouse).is_handled();
            },
            _ => {},
        }
        let dropdown_was_open = self.focused_dropdown_open();
        let event = self.elements.handle_mouse(mouse);
        let handled = event.is_handled();
        self.handle_focus_event(event, dropdown_was_open);
        handled || self.scroll.handle_mouse(mouse).is_handled()
    }
    fn active_danger(&self, key: SettingKey) -> Option<&'static str> {
        danger_warning(key).filter(|_| self.toggle_value(key))
    }
    fn marker_for(&self, key: SettingKey) -> (String, bool, bool) {
        let setting = self.setting(key);
        let unsaved = setting.map(|s| s.is_unsaved()).unwrap_or(false);
        let set_in_file = setting.map(|s| s.set_in_file).unwrap_or(false);
        let mut marker = String::new();
        if unsaved {
            marker.push_str("● unsaved");
        } else if !set_in_file {
            marker.push_str("○ default");
        }
        if key.requires_restart() {
            if !marker.is_empty() {
                marker.push(' ');
            }
            marker.push_str("⟳ restart");
        }
        if self.active_danger(key).is_some() {
            if !marker.is_empty() {
                marker.push(' ');
            }
            marker.push_str(DANGER_MARKER);
        }
        (marker, unsaved, !unsaved && !set_in_file)
    }
    fn layout_rows(&mut self) -> Vec<usize> {
        self.row_offsets.clear();
        let mut starts = vec![];
        let mut total = 0;
        for (index, row) in self.rows.iter().enumerate() {
            match row {
                Row::Setting(key) => {
                    starts.push(total);
                    self.row_offsets.insert(*key, (total, 1));
                    total += 1;
                },
                Row::Link(page) => {
                    starts.push(total);
                    if let Some(key) = page.link_key() {
                        self.row_offsets.insert(key, (total, 1));
                    }
                    total += 1;
                },
                Row::Heading(_) | Row::LabelledHeading(..) => {
                    if index > 0 {
                        total += SECTION_PADDING;
                    }
                    starts.push(total);
                    total += 1;
                },
                Row::Line(_) => {
                    starts.push(total);
                    total += 1;
                },
            }
        }
        starts.push(total);
        starts
    }
    pub fn render(&mut self, rows: usize, cols: usize) {
        if (rows, cols) != self.last_size {
            self.last_size = (rows, cols);
            self.follow_focus = true;
        }
        if rows < MIN_ROWS || cols < MIN_COLS {
            let message = format!(
                "Pane too small for settings ({}x{} needed)",
                MIN_COLS, MIN_ROWS
            );
            print_text_with_coordinates(
                Text::from(truncate(&message, cols)).color_all(3),
                0,
                rows / 2,
                None,
                None,
            );
            return;
        }
        let menu_width = (self
            .menu
            .items()
            .iter()
            .map(|item| item.chars().count())
            .max()
            .unwrap_or(0)
            + MENU_PADDING)
            .min(cols / 3)
            .max(16);
        let full_screen = self.showing_page()
            && self
                .page_ref(self.category())
                .map(|page| page.full_screen())
                .unwrap_or(false);
        let ui_width = if full_screen {
            cols.saturating_sub(2).min(FULL_SCREEN_WIDTH)
        } else {
            (menu_width + 2 + CONTENT_WIDTH).min(cols)
        };
        let ui_height = if full_screen {
            rows.saturating_sub(2)
        } else {
            (HEADER_ROWS + self.natural_body_height() + FOOTER_ROWS).min(rows)
        };
        let x0 = cols.saturating_sub(ui_width) / 2;
        let y0 = rows.saturating_sub(ui_height) / 2;
        self.update_window_title();
        self.render_header(x0, y0, ui_width);
        let body_y = y0 + HEADER_ROWS;
        let footer_rows = if self.showing_keys_screen() || self.showing_page() {
            1
        } else {
            FOOTER_ROWS
        };
        let body_height = ui_height.saturating_sub(HEADER_ROWS + footer_rows);
        if full_screen {
            self.menu.clear_area();
            self.search.clear_area();
        } else if self.search_active {
            self.menu.clear_area();
            self.search.set_match_count(None);
            self.search.render(x0, body_y, menu_width);
            let match_count = self.elements.len();
            let matches = match match_count {
                1 => "1 match".to_owned(),
                count => format!("{} matches", count),
            };
            print_text_with_coordinates(
                Text::from(truncate(&matches, menu_width)).dim_all(),
                x0 + 1,
                body_y + 1 + SECTION_PADDING,
                None,
                None,
            );
        } else {
            self.search.clear_area();
            self.menu.render(x0, body_y, menu_width, body_height);
            self.render_menu_unsaved_markers(x0, body_y, menu_width, body_height);
        }
        let (content_x, content_width) = if full_screen {
            (x0, ui_width)
        } else {
            (x0 + menu_width + 2, ui_width.saturating_sub(menu_width + 2))
        };
        self.elements.clear_areas();
        let showing_keys_screen = self.showing_keys_screen();
        let showing_page = self.showing_page();
        if showing_keys_screen || showing_page {
            self.rows_area = None;
        }
        if showing_keys_screen {
            self.scroll.clear_area();
            let keys_rows = body_height.saturating_sub(1);
            self.render_keys_category(content_x, body_y, content_width, keys_rows);
        } else if showing_page {
            self.scroll.clear_area();
            let page_rows = body_height.saturating_sub(1);
            if let Some(page) = self.page() {
                page.render(content_x, body_y, content_width, page_rows);
            }
        } else {
            self.rows_area = Some((content_x, body_y, content_width, body_height));
            self.render_content(content_x, body_y, content_width, body_height);
        }
        self.render_footer(x0, y0 + ui_height, ui_width);
        self.elements.render_overlays(rows, cols);
        note_group(&self.elements);
        self.render_help(rows, cols);
        if showing_keys_screen {
            self.keys_screen.render_overlays(rows, cols);
            self.keybindings_screen.render_overlays(rows, cols);
        }
        if showing_page {
            if let Some(page) = self.page() {
                page.render_overlays(rows, cols);
            }
        }
    }
    fn render_keys_category(&mut self, x: usize, y: usize, width: usize, height: usize) {
        self.bindings_area_y = None;
        self.keys_summary_y = None;
        self.bindings_hint_y = None;
        let natural = self.keys_screen.content_height(width);
        if natural + 2 + KEYBINDINGS_MIN_ROWS <= height {
            self.keys_screen.render(x, y, width, natural);
            let bindings_y = y + natural + 1;
            self.keybindings_screen
                .render(x, bindings_y, width, height - natural - 1);
            self.bindings_area_y = Some(bindings_y);
        } else if !self.bindings_focused {
            self.keybindings_screen.clear_areas();
            self.keys_screen.render(x, y, width, height);
            if natural + 2 <= height {
                let hint_y = y + natural + 1;
                print_text_with_coordinates(
                    Text::from(truncate(
                        "Keybindings ↓ (Tab past the last field, or click here)",
                        width,
                    ))
                    .color_range(2, ..11),
                    x,
                    hint_y,
                    None,
                    None,
                );
                self.bindings_hint_y = Some(hint_y);
            }
        } else {
            self.keys_screen.render_preset_row(x, y, width);
            let summary = format!(
                "{} · ↑ at the top or click above to change",
                self.keys_screen.summary()
            );
            print_text_with_coordinates(
                Text::from(truncate(&summary, width)).dim_all(),
                x,
                y + 1,
                None,
                None,
            );
            self.keys_summary_y = Some(y);
            self.keybindings_screen
                .render(x, y + 3, width, height.saturating_sub(3));
            self.bindings_area_y = Some(y + 3);
        }
    }
    fn handle_keys_category_mouse(&mut self, mouse: Mouse) -> Option<bool> {
        if self.keys_screen.dialog_is_open()
            || (self.keys_screen.has_open_overlay() && !matches!(mouse, Mouse::Hover(..)))
        {
            return None;
        }
        let on_menu = match mouse {
            Mouse::LeftClick(line, column) => self.menu.hit_test(line, column),
            _ => false,
        };
        let bindings_busy = self.bindings_focused && self.keybindings_screen.is_busy();
        if on_menu && !bindings_busy {
            return None;
        }
        if let Mouse::Hover(..) = mouse {
            let menu_changed = self.hover_menu(outside_overlays(mouse));
            let keys_changed = self.keys_screen.handle_mouse(mouse);
            let bindings_changed =
                self.keybindings_screen.handle_mouse(mouse) == PageResponse::Handled;
            let results_changed = self.collect_keybindings_results();
            return Some(menu_changed || keys_changed || bindings_changed || results_changed);
        }
        let line = match mouse {
            _ if self.keybindings_screen.is_dragging() => None,
            Mouse::LeftClick(line, _)
            | Mouse::RightClick(line, _)
            | Mouse::Hold(line, _)
            | Mouse::Release(line, _) => Some(line),
            Mouse::ScrollUp(_) | Mouse::ScrollDown(_) => self.last_mouse.map(|(line, _)| line),
            _ => None,
        };
        let at = |row: Option<usize>| match (row, line) {
            (Some(row), Some(line)) => line == row as isize,
            _ => false,
        };
        if !bindings_busy && matches!(mouse, Mouse::LeftClick(..)) {
            if at(self.keys_summary_y) || at(self.keys_summary_y.map(|row| row + 1)) {
                self.enter_preset(false);
                self.keys_screen.focus_preset();
                return Some(true);
            }
            if at(self.bindings_hint_y) {
                self.enter_bindings();
                return Some(true);
            }
        }
        let in_bindings = bindings_busy
            || self.keybindings_screen.is_dragging()
            || match (line, self.bindings_area_y) {
                (Some(line), Some(top)) => line >= top as isize,
                (None, _) => self.bindings_focused,
                _ => false,
            };
        if !in_bindings {
            return None;
        }
        let response = self.keybindings_screen.handle_mouse(mouse);
        self.collect_keybindings_results();
        if response == PageResponse::NotHandled {
            return Some(false);
        }
        if matches!(mouse, Mouse::LeftClick(..)) && !self.bindings_focused {
            self.bindings_focused = true;
            self.set_focus(Focus::Content);
        } else if matches!(mouse, Mouse::LeftClick(..)) && self.focus != Focus::Content {
            self.set_focus(Focus::Content);
        }
        Some(true)
    }
    fn render_menu_unsaved_markers(&self, x: usize, y: usize, width: usize, height: usize) {
        let items = self.menu.items();
        let has_indicators = items.len() > height;
        let first_line = y + if has_indicators { 1 } else { 0 };
        let visible_rows = if has_indicators {
            height.saturating_sub(2)
        } else {
            height
        };
        let offset = self.menu.scroll_offset();
        for (index, item) in items.iter().enumerate().skip(offset).take(visible_rows) {
            let Some(title) = item.strip_suffix(" ●") else {
                continue;
            };
            let column = x + 1 + zellij_tile::graphemes::display_width(title) + 1;
            if column + 1 >= x + width {
                continue;
            }
            let mut marker = Text::from("●").color_all(1);
            if index == self.menu.selected_index() || self.menu.hovered_index() == Some(index) {
                marker = marker.selected();
            }
            print_text_with_coordinates(marker, column, first_line + index - offset, None, None);
        }
    }
    fn natural_body_height(&self) -> usize {
        static TALLEST: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        let tallest_category = *TALLEST.get_or_init(|| {
            CATEGORIES
                .iter()
                .chain(SUB_PAGES.iter())
                .filter(|category| category.has_rows())
                .map(|category| {
                    let keys = settings_in(*category);
                    let links = category.links();
                    let mut sections: Vec<&str> = keys
                        .iter()
                        .map(|key| section(*key))
                        .chain(links.iter().map(|link| link.link_section()))
                        .collect();
                    sections.sort();
                    sections.dedup();
                    let headings = sections.iter().filter(|name| !name.is_empty()).count();
                    keys.len() + links.len() + 2 + headings * (1 + SECTION_PADDING)
                })
                .max()
                .unwrap_or(0)
        });
        tallest_category
            .max(self.menu.items().len())
            .max(KEYS_SCREEN_ROWS)
    }
    fn render_header(&mut self, x: usize, y: usize, cols: usize) {
        let unsaved = self.snapshot.unsaved_count();
        let count = format!(
            "{} unsaved change{}",
            unsaved,
            if unsaved == 1 { "" } else { "s" }
        );
        let page_hints = if self.showing_page() {
            self.page_ref(self.category())
                .and_then(|page| page.header_hints())
        } else {
            None
        };
        let save_hint = secondary_shortcut_hint(&self.snapshot.keybinds, 'a');
        let revert_hint = secondary_shortcut_hint(&self.snapshot.keybinds, 'r');
        let wizard_hint = secondary_shortcut_hint(&self.snapshot.keybinds, 'w');
        let hints = page_hints.unwrap_or_else(|| {
            vec![
                (save_hint.as_str(), "save"),
                (revert_hint.as_str(), "revert all"),
                (wizard_hint.as_str(), "setup wizard"),
            ]
        });
        let mut header = key_hints(&format!("{} · ", count), &hints, cols);
        if unsaved > 0 {
            header = header.color_range(1, ..count.chars().count().min(cols));
        }
        print_text_with_coordinates(header, x, y + 2, None, None);
        match self.header_file() {
            Some(path) => {
                print_text_with_coordinates(Text::from(FILE_PREFIX), x, y, None, None);
                let prefix_width = zellij_tile::graphemes::display_width(FILE_PREFIX);
                let link_x = x + prefix_width;
                let link = truncate(&path, cols.saturating_sub(prefix_width));
                self.file_link_area = Some(Rect::new(
                    link_x,
                    y,
                    zellij_tile::graphemes::display_width(&link),
                    1,
                ));
                self.render_file_link(&link, link_x, y);
            },
            None => {
                self.file_link_area = None;
                print_text_with_coordinates(
                    Text::from(truncate("File: none (settings cannot be saved)", cols)),
                    x,
                    y,
                    None,
                    None,
                );
            },
        }
    }
    fn render_file_link(&self, link: &str, x: usize, y: usize) {
        let color = self
            .latest_mode_info
            .as_ref()
            .map(|mode_info| mode_info.style.colors.text_unselected.emphasis_2);
        print_link(link, x, y, color, self.file_link_hovered);
    }
    fn header_file(&self) -> Option<String> {
        let page_file = if self.showing_page() {
            self.page_ref(self.category())
                .and_then(|page| page.header_file())
        } else {
            None
        };
        page_file.or_else(|| self.snapshot.config_file_path.clone())
    }
    fn update_window_title(&mut self) {
        let title = if self.showing_page() {
            self.page_ref(self.category())
                .and_then(|page| page.window_title())
        } else {
            None
        }
        .or_else(|| {
            self.sub_page
                .map(|page| format!("{} › {}", WINDOW_TITLE, page.title()))
        })
        .unwrap_or_else(|| WINDOW_TITLE.to_owned());
        if title != self.window_title {
            rename_plugin_pane(get_plugin_ids().plugin_id, &title);
            self.window_title = title;
        }
    }
    fn open_config_file(&mut self) {
        if let Some(path) = self.header_file() {
            self.restore_theme_preview();
            open_file_floating(FileToOpen::new(path), None, BTreeMap::new());
        }
    }
    fn file_link_at(&self, line: isize, column: usize) -> bool {
        self.file_link_area
            .map(|area| area.contains(line, column))
            .unwrap_or(false)
    }
    fn focused_description(&self) -> Option<String> {
        if self.focus != Focus::Content || self.showing_keys_screen() || self.showing_page() {
            return None;
        }
        let key = self.elements.focused_key()?;
        if let Some(page) = self.link_at(*key) {
            return Some(format!("Opens the {} page", page.title().to_lowercase()));
        }
        let info = describe(*key);
        let scope = match info.scope {
            Scope::OnlyYou => "applies only to you",
            Scope::Everyone => "applies to everyone in this session",
        };
        let restart = if key.requires_restart() {
            ", takes effect after a restart"
        } else {
            ""
        };
        Some(format!(
            "{} (default: {}; {}{})",
            info.description, info.default, scope, restart
        ))
    }
    fn render_footer(&self, x: usize, bottom: usize, cols: usize) {
        let y = bottom.saturating_sub(1);
        let description_y = bottom.saturating_sub(3);
        if self.showing_page() || self.showing_bindings() {
            if let Some(notice) = self.notice.as_ref() {
                print_text_with_coordinates(
                    Text::from(truncate(notice, cols)).color_all(3),
                    x,
                    y,
                    None,
                    None,
                );
            } else if self.focus == Focus::Content {
                let in_sub_page = self.sub_page.is_some();
                let hints: Vec<(&str, &str)> = self
                    .page_hints()
                    .into_iter()
                    .map(|(key, action)| match (key, action) {
                        ("<Esc>", "close") if in_sub_page => (key, "back"),
                        other => other,
                    })
                    .collect();
                print_text_with_coordinates(key_hints("Help: ", &hints, cols), x, y, None, None);
            } else {
                let hints = [
                    ("<↓↑>", "category"),
                    ("<Tab>", "open"),
                    ("</>", "search"),
                    ("<Esc>", "close"),
                ];
                print_text_with_coordinates(key_hints("Help: ", &hints, cols), x, y, None, None);
            }
            return;
        }
        if self.showing_keys_screen() {
            if let Some(notice) = self.notice.as_ref().or(self.keys_screen.notice()) {
                print_text_with_coordinates(
                    Text::from(truncate(notice, cols)).color_all(3),
                    x,
                    y,
                    None,
                    None,
                );
                return;
            }
        } else if let Some(notice) = &self.notice {
            print_text_with_coordinates(
                Text::from(truncate(notice, cols)).color_all(3),
                x,
                description_y,
                None,
                None,
            );
        } else if let Some(warning) = self
            .elements
            .focused_key()
            .filter(|_| self.focus == Focus::Content)
            .and_then(|key| self.active_danger(*key))
        {
            print_text_with_coordinates(
                Text::from(truncate(warning, cols)).error_color_all(),
                x,
                description_y,
                None,
                None,
            );
        } else if let Some(description) = self.focused_description() {
            print_text_with_coordinates(
                Text::from(truncate(&description, cols)).color_all(0),
                x,
                description_y,
                None,
                None,
            );
        }
        let hints: &[(&str, &str)] = match self.focus {
            Focus::Menu => &[
                ("<↓↑>", "category"),
                ("<Tab>", "settings"),
                ("</>", "search"),
                ("<Esc>", "close"),
            ],
            Focus::Search => &[("<↓>", "results"), ("<Esc>", "end search")],
            Focus::Content if self.showing_keys_screen() => &[
                ("<Tab/↓↑>", "move"),
                ("<Space>", "change"),
                ("<Esc>", "close"),
            ],
            Focus::Content if self.editing.is_some() => {
                &[("<Enter>", "apply"), ("<Esc>", "cancel")]
            },
            Focus::Content if self.help.map(|help| !help.from_hover).unwrap_or(false) => {
                &[("<any key>", "close help")]
            },
            Focus::Content if self.focused_text_input().is_some() => &[
                ("<↓↑>", "move"),
                ("<Enter>", "edit"),
                ("<?>", "help"),
                ("<r>", "revert"),
                ("<←>", "categories"),
                ("</>", "search"),
                ("<Esc>", "close"),
            ],
            Focus::Content => &[
                ("<↓↑>", "move"),
                ("<Space>", "change"),
                ("<?>", "help"),
                ("<r>", "revert"),
                ("<←>", "categories"),
                ("</>", "search"),
                ("<Esc>", "close"),
            ],
        };
        let in_sub_page = self.sub_page.is_some() && !self.search_active;
        let hints: Vec<(&str, &str)> = hints
            .iter()
            .map(|(key, action)| match (*key, *action) {
                ("<←>", "categories") | ("<Esc>", "close") if in_sub_page => (*key, "back"),
                other => other,
            })
            .collect();
        print_text_with_coordinates(key_hints("Help: ", &hints, cols), x, y, None, None);
    }
    fn render_content(&mut self, x: usize, y: usize, width: usize, height: usize) {
        let starts = self.layout_rows();
        let total = starts.last().copied().unwrap_or(0);
        self.scroll.set_total_rows(total);
        self.scroll.layout(x, y, width, height);
        if self.follow_focus {
            if let Some((start, row_height)) = self
                .elements
                .focused_key()
                .and_then(|key| self.row_offsets.get(key))
                .copied()
            {
                let heading_above = start > 0
                    && self.rows.iter().zip(starts.iter()).any(|(row, row_start)| {
                        matches!(row, Row::Heading(_)) && *row_start + 1 == start
                    });
                if heading_above {
                    self.scroll.ensure_range_visible(start - 1, row_height + 1);
                } else {
                    self.scroll.ensure_range_visible(start, row_height);
                }
            }
            self.follow_focus = false;
        }
        let content_width = self.scroll.content_width().saturating_sub(1);
        let value_width = self.value_width();
        let widest_marker = self.widest_marker();
        let rows = std::mem::take(&mut self.rows);
        for (row, start) in rows.iter().zip(starts.into_iter()) {
            match row {
                Row::Setting(key) => self.render_setting_row(
                    *key,
                    start,
                    x,
                    content_width,
                    value_width,
                    widest_marker,
                ),
                Row::Link(page) => {
                    if let (Some(screen_y), Some(key)) =
                        (self.scroll.screen_row(start), page.link_key())
                    {
                        if let Some(Element::Button(button)) = self.elements.get_mut(&key) {
                            button.render(x, screen_y);
                        }
                    }
                },
                Row::Heading(title) => {
                    if let Some(screen_y) = self.scroll.screen_row(start) {
                        let heading = Text::from(truncate(title, content_width));
                        let heading = if self.heading_is_locked(title) {
                            heading.dim_all()
                        } else {
                            heading.color_all(2)
                        };
                        print_text_with_coordinates(heading, x, screen_y, None, None);
                    }
                },
                Row::LabelledHeading(title, value) => {
                    if let Some(screen_y) = self.scroll.screen_row(start) {
                        let line = format!("{}  {}", title, value);
                        let title_length = title.chars().count().min(content_width);
                        print_text_with_coordinates(
                            Text::from(truncate(&line, content_width))
                                .color_range(2, ..title_length),
                            x,
                            screen_y,
                            None,
                            None,
                        );
                    }
                },
                Row::Line(line) => {
                    if let Some(screen_y) = self.scroll.screen_row(start) {
                        print_text_with_coordinates(
                            Text::from(truncate(line, content_width)).dim_all(),
                            x,
                            screen_y,
                            None,
                            None,
                        );
                    }
                },
            }
        }
        self.rows = rows;
        if self.rows.is_empty() {
            print_text_with_coordinates(
                Text::from("No settings match").dim_all(),
                x,
                y,
                None,
                None,
            );
        }
        self.scroll.render_indicators();
    }
    fn widest_marker(&self) -> usize {
        self.rows
            .iter()
            .filter_map(|row| match row {
                Row::Setting(key) => {
                    let swatch = if describe(*key).kind == SettingKind::Text(TextCheck::Colour) {
                        COLOUR_SWATCH_WIDTH
                    } else {
                        0
                    };
                    Some(self.marker_for(*key).0.chars().count() + swatch)
                },
                _ => None,
            })
            .max()
            .unwrap_or(0)
    }
    fn render_setting_row(
        &mut self,
        key: SettingKey,
        start: usize,
        x: usize,
        width: usize,
        value_width: usize,
        widest_marker: usize,
    ) {
        let Some(screen_y) = self.scroll.screen_row(start) else {
            return;
        };
        let (marker, unsaved, is_default) = self.marker_for(key);
        let label_width = self.label_width();
        let marker_width = marker.chars().count();
        let full_width_text = self.elements.text_input(&key).is_some()
            && !self.search_active
            && self.category() == Category::Advanced;
        let value_width = if full_width_text {
            width.saturating_sub(label_width + marker_width + 2)
        } else {
            value_width.min(width.saturating_sub(label_width + widest_marker + 2))
        }
        .max(MIN_DROPDOWN_WIDTH);
        let element_width = label_width + value_width;
        if let Some(element) = self.elements.get_mut(&key) {
            match element {
                Element::Toggle(toggle) => {
                    toggle.set_field_width(value_width);
                    toggle.render(x, screen_y)
                },
                Element::Dropdown(dropdown) => dropdown.render(x, screen_y, element_width),
                Element::TextInput(input) => {
                    input.set_show_cursor(self.editing == Some(key));
                    input.render(x, screen_y, element_width)
                },
                Element::NumberStepper(stepper) => {
                    stepper.set_field_width(value_width);
                    stepper.render(x, screen_y)
                },
                _ => {},
            }
        }
        let locked = self.is_locked(key);
        let swatch_width = if describe(key).kind == SettingKind::Text(TextCheck::Colour) {
            if let Some(swatch) = colour_swatch(
                self.current_value(key).as_deref(),
                x + element_width + 2,
                screen_y,
            )
            .filter(|_| !locked)
            {
                print!("{}", swatch);
            }
            COLOUR_SWATCH_WIDTH
        } else {
            0
        };
        if !marker.is_empty() {
            let marker_column = x + element_width + 2 + swatch_width;
            let marker_x = if marker_column + marker_width <= x + width {
                marker_column
            } else {
                x + width.saturating_sub(marker_width)
            };
            let mut marker_text = Text::from(&marker);
            if unsaved {
                let unsaved_len = "● unsaved".chars().count();
                marker_text = marker_text.color_range(1, ..unsaved_len);
            } else if is_default {
                let default_len = "○ default".chars().count();
                marker_text = marker_text.dim_range(..default_len);
            }
            if self.active_danger(key).is_some() {
                marker_text = marker_text.error_color_substring(DANGER_MARKER);
            }
            if locked {
                marker_text = Text::from(&marker).dim_all();
            }
            print_text_with_coordinates(marker_text, marker_x, screen_y, None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{BUNDLED_FONT, SAME_AS_FONT};

    const ROWS: usize = 200;
    const COLS: usize = 160;

    fn rendered_screen() -> SettingsScreen {
        let mut screen = SettingsScreen::default();
        screen.rebuild_rows();
        screen.render(ROWS, COLS);
        screen
    }

    fn menu_item_position(screen: &SettingsScreen) -> (isize, usize) {
        for line in 0..ROWS as isize {
            for column in 0..COLS {
                if screen.menu.item_at(line, column).is_some() {
                    return (line, column);
                }
            }
        }
        panic!("the menu was not laid out");
    }

    fn screen_with(values: &[(SettingKey, &str)], font_families: &[&str]) -> SettingsScreen {
        let mut screen = SettingsScreen::default();
        screen.snapshot.settings = values
            .iter()
            .map(|(key, value)| ConfigSettingState {
                key: *key,
                saved_value: Some(value.to_string()),
                current_value: Some(value.to_string()),
                set_in_file: true,
            })
            .collect();
        screen.snapshot.font_families = font_families.iter().map(|f| f.to_string()).collect();
        screen
    }

    fn choice_of(screen: &SettingsScreen, key: SettingKey) -> (Vec<String>, String) {
        let info = describe(key);
        let options = screen.choice_options(key, &info);
        let selected = screen.selected_choice_index(key, &options);
        let shown = options[selected].clone();
        (options, shown)
    }

    fn is_disabled(screen: &SettingsScreen, key: SettingKey) -> bool {
        screen.elements.get(&key).unwrap().widget().is_disabled()
    }

    #[test]
    fn turning_attention_off_grays_out_the_other_attention_and_notification_settings() {
        let mut screen = screen_with(&[(SettingKey::AttentionEnabled, "false")], &[]);
        screen.open_at(Category::Attention);
        assert!(!is_disabled(&screen, SettingKey::AttentionEnabled));
        assert!(is_disabled(&screen, SettingKey::AttentionFrameMarkers));
        assert!(is_disabled(&screen, SettingKey::AttentionIdleRule));
        assert_eq!(
            screen.elements.focused_key(),
            Some(&SettingKey::AttentionEnabled)
        );
        assert!(screen.heading_is_locked("Inside Zellij"));
        assert!(!screen.heading_is_locked("Attention"));
        screen.open_at(Category::Notifications);
        assert!(is_disabled(&screen, SettingKey::AttentionTrayIcon));
        assert!(is_disabled(&screen, SettingKey::AttentionPopupDone));
    }

    #[test]
    fn with_attention_on_nothing_is_grayed_out() {
        let mut screen = screen_with(&[(SettingKey::AttentionEnabled, "true")], &[]);
        screen.open_at(Category::Attention);
        assert!(!is_disabled(&screen, SettingKey::AttentionFrameMarkers));
        assert!(!screen.heading_is_locked("Inside Zellij"));
    }

    const STYLE_FONTS: [SettingKey; 3] = [
        SettingKey::TerminalFontBold,
        SettingKey::TerminalFontItalic,
        SettingKey::TerminalFontBoldItalic,
    ];

    #[test]
    fn a_style_font_dropdown_starts_with_the_main_font_then_the_installed_ones() {
        let screen = screen_with(&[], &["Iosevka Term"]);
        for key in STYLE_FONTS {
            let (options, shown) = choice_of(&screen, key);
            assert_eq!(
                options,
                vec![SAME_AS_FONT.to_owned(), "Iosevka Term".to_owned()],
                "{:?}",
                key
            );
            assert_eq!(shown, SAME_AS_FONT, "{:?}", key);
            assert!(unsets(key, SAME_AS_FONT), "{:?}", key);
            assert!(!unsets(key, BUNDLED_FONT), "{:?}", key);
        }
        assert!(unsets(SettingKey::TerminalFont, BUNDLED_FONT));
    }

    #[test]
    fn a_style_font_set_in_the_file_is_selected() {
        let screen = screen_with(
            &[(SettingKey::TerminalFontItalic, "Iosevka Term")],
            &["Iosevka Term"],
        );
        assert_eq!(
            choice_of(&screen, SettingKey::TerminalFontItalic).1,
            "Iosevka Term"
        );
        assert_eq!(
            choice_of(&screen, SettingKey::TerminalFontBold).1,
            SAME_AS_FONT
        );
    }

    #[test]
    fn the_font_dropdown_starts_with_the_bundled_font_then_the_installed_ones() {
        let screen = screen_with(&[], &["Iosevka Term", "JetBrains Mono"]);
        let (options, shown) = choice_of(&screen, SettingKey::TerminalFont);
        assert_eq!(
            options,
            vec![
                BUNDLED_FONT.to_owned(),
                "Iosevka Term".to_owned(),
                "JetBrains Mono".to_owned()
            ]
        );
        assert_eq!(shown, BUNDLED_FONT);
    }

    #[test]
    fn a_font_set_in_any_case_selects_the_installed_entry() {
        let screen = screen_with(
            &[(SettingKey::TerminalFont, "iosevka term")],
            &["Iosevka Term", "JetBrains Mono"],
        );
        let (options, shown) = choice_of(&screen, SettingKey::TerminalFont);
        assert_eq!(options.len(), 3, "{:?}", options);
        assert_eq!(shown, "Iosevka Term");
    }

    #[test]
    fn a_font_that_is_not_installed_is_shown_as_missing() {
        let screen = screen_with(
            &[(SettingKey::TerminalFont, "Gone Mono")],
            &["Iosevka Term"],
        );
        let (options, shown) = choice_of(&screen, SettingKey::TerminalFont);
        assert_eq!(
            options,
            vec![
                BUNDLED_FONT.to_owned(),
                format!("Gone Mono{}", MISSING_SUFFIX),
                "Iosevka Term".to_owned()
            ]
        );
        assert_eq!(shown, format!("Gone Mono{}", MISSING_SUFFIX));
        assert_eq!(option_value(&shown), "Gone Mono");
    }

    #[test]
    fn the_font_is_a_dropdown_only_when_installed_fonts_are_known() {
        let listed = screen_with(&[], &["Iosevka Term"]);
        assert!(matches!(
            listed.build_element(SettingKey::TerminalFont),
            Some(Element::Dropdown(_))
        ));
        let unlisted = screen_with(&[(SettingKey::TerminalFont, "Iosevka Term")], &[]);
        match unlisted.build_element(SettingKey::TerminalFont) {
            Some(Element::TextInput(input)) => assert_eq!(input.get_text(), "Iosevka Term"),
            other => panic!("the font was shown as {:?}", other),
        }
    }

    #[test]
    fn a_zero_initial_size_unsets_it_and_a_tiny_one_is_raised_to_the_minimum() {
        let kind = describe(SettingKey::TerminalInitialColumns).kind;
        assert_eq!(stepper_text(kind, 0), None);
        assert_eq!(stepper_text(kind, 1), Some("2".to_owned()));
        assert_eq!(stepper_text(kind, 120), Some("120".to_owned()));
        let screen = screen_with(&[], &[]);
        assert_eq!(screen.stepper_value(SettingKey::TerminalInitialRows), 0);
        let screen = screen_with(&[(SettingKey::TerminalInitialRows, "40")], &[]);
        assert_eq!(screen.stepper_value(SettingKey::TerminalInitialRows), 40);
    }

    #[test]
    fn decimal_steppers_write_plain_numbers() {
        let opacity = describe(SettingKey::TerminalOpacity).kind;
        assert_eq!(stepper_text(opacity, 90), Some("0.9".to_owned()));
        assert_eq!(stepper_text(opacity, 100), Some("1".to_owned()));
        let font_size = describe(SettingKey::TerminalFontSize).kind;
        assert_eq!(stepper_text(font_size, 135), Some("13.5".to_owned()));
        let screen = screen_with(&[(SettingKey::TerminalFontSize, "13.5")], &[]);
        assert_eq!(screen.stepper_value(SettingKey::TerminalFontSize), 135);
    }

    #[test]
    fn an_unset_padding_side_shows_the_general_padding() {
        let screen = screen_with(&[(SettingKey::TerminalPadding, "4")], &[]);
        assert_eq!(screen.stepper_value(SettingKey::TerminalPaddingTop), 40);
        let screen = screen_with(
            &[
                (SettingKey::TerminalPadding, "4"),
                (SettingKey::TerminalPaddingTop, "7.5"),
            ],
            &[],
        );
        assert_eq!(screen.stepper_value(SettingKey::TerminalPaddingTop), 75);
        assert_eq!(screen.stepper_value(SettingKey::TerminalPaddingLeft), 40);
        let screen = screen_with(&[], &[]);
        assert_eq!(screen.stepper_value(SettingKey::TerminalPaddingTop), 0);
    }

    #[test]
    fn a_colour_setting_draws_a_sample_beside_its_value() {
        assert_eq!(
            colour_swatch(Some("#ff8000"), 10, 4).as_deref(),
            Some("\u{1b}[5;11H\u{1b}[0m\u{1b}[38;2;255;128;0m██\u{1b}[0m")
        );
        assert_eq!(colour_swatch(Some("not a colour"), 10, 4), None);
        assert_eq!(colour_swatch(None, 10, 4), None);
    }

    #[test]
    fn hovering_an_inert_area_does_not_redraw() {
        let mut screen = rendered_screen();
        assert!(!screen.handle_mouse(Mouse::Hover(0, 0)));
        assert!(!screen.handle_mouse(Mouse::Hover(1, 0)));
    }

    #[test]
    fn hovering_a_new_menu_item_redraws_once() {
        let mut screen = rendered_screen();
        let (line, column) = menu_item_position(&screen);
        assert!(screen.handle_mouse(Mouse::Hover(line, column)));
        assert!(screen.menu.hovered_index().is_some());
        assert!(!screen.handle_mouse(Mouse::Hover(line, column)));
        assert!(screen.handle_mouse(Mouse::Hover(0, 0)));
        assert!(screen.menu.hovered_index().is_none());
    }

    #[test]
    fn question_mark_opens_help_for_the_focused_setting_and_any_key_closes_it() {
        let mut screen = rendered_screen();
        screen.set_focus(Focus::Content);
        let focused = *screen.elements.focused_key().unwrap();
        assert!(screen.handle_key(KeyWithModifier::new(BareKey::Char('?'))));
        assert_eq!(
            screen.help,
            Some(HelpView {
                key: focused,
                from_hover: false
            })
        );
        screen.render(ROWS, COLS);
        assert!(screen.help_area.is_some());
        assert!(screen.handle_key(KeyWithModifier::new(BareKey::Down)));
        assert_eq!(screen.help, None);
        assert_eq!(screen.elements.focused_key(), Some(&focused));
    }

    #[test]
    fn help_shows_the_config_file_text_and_the_facts_of_a_setting() {
        let screen = rendered_screen();
        let (title, lines) = screen.help_content(SettingKey::OnForceClose);
        assert_eq!(title, describe(SettingKey::OnForceClose).name);
        assert!(lines
            .iter()
            .any(|line| matches!(line, HelpLine::Text(text) if text.contains("SIGTERM"))));
        assert!(lines.contains(&HelpLine::Fact(
            "Takes effect".to_owned(),
            "after a restart".to_owned()
        )));
        assert!(lines.contains(&HelpLine::Fact(
            "Config file".to_owned(),
            "on_force_close".to_owned()
        )));
    }

    #[test]
    fn resting_the_pointer_on_a_setting_name_shows_its_help_until_it_moves_away() {
        let mut screen = rendered_screen();
        let (key, line, column) = screen
            .row_offsets
            .iter()
            .find_map(|(key, (start, _))| {
                let (x, _, _, _) = screen.rows_area?;
                screen
                    .scroll
                    .screen_row(*start)
                    .map(|y| (*key, y as isize, x + 1))
            })
            .unwrap();
        screen.handle_mouse(Mouse::Hover(line, column));
        assert_eq!(screen.hover_candidate.map(|(k, _)| k), Some(key));
        screen.handle_timer();
        assert_eq!(screen.help, None);
        if let Some((_, since)) = screen.hover_candidate.as_mut() {
            *since -= std::time::Duration::from_secs(2);
        }
        assert!(screen.handle_timer());
        assert_eq!(
            screen.help,
            Some(HelpView {
                key,
                from_hover: true
            })
        );
        screen.render(ROWS, COLS);
        assert!(screen.handle_mouse(Mouse::Hover(0, 0)));
        assert_eq!(screen.help, None);
    }

    #[test]
    fn a_file_change_asks_only_while_an_own_save_is_pending() {
        assert_eq!(
            reaction_to_file_change(SaveState::Idle),
            FileChangeReaction::ShowReloaded
        );
        assert_eq!(
            reaction_to_file_change(SaveState::AwaitingSave),
            FileChangeReaction::AskWhatToDo
        );
        assert_eq!(
            reaction_to_file_change(SaveState::AwaitingOverwrite),
            FileChangeReaction::Ignore
        );
    }

    fn last_prompt(screen: &SettingsScreen) -> (u64, DialogPurpose) {
        *screen.pending_prompts.last().expect("a prompt was asked")
    }

    fn chosen(choice: &str) -> PromptResult {
        PromptResult::Answered(PromptValue::Choice(choice.to_owned()))
    }

    #[test]
    fn the_save_state_follows_saves_and_prompt_answers() {
        let mut screen = SettingsScreen::default();
        assert_eq!(screen.save_state, SaveState::Idle);
        screen.save();
        assert_eq!(screen.save_state, SaveState::AwaitingSave);
        screen.config_file_changed_since_read();
        let (request_id, purpose) = last_prompt(&screen);
        assert_eq!(purpose, DialogPurpose::ChangedOutside);
        assert!(screen.prompt_result(request_id, chosen(OVERWRITE_CHOICE)));
        assert_eq!(screen.save_state, SaveState::AwaitingOverwrite);
        assert!(screen.pending_prompts.is_empty());
        screen.config_file_changed_since_read();
        assert!(screen.pending_prompts.is_empty());
        assert_eq!(screen.save_state, SaveState::AwaitingOverwrite);
        screen.config_write_failed(None);
        assert_eq!(screen.save_state, SaveState::Idle);

        screen.save();
        screen.config_file_changed_since_read();
        let (request_id, _) = last_prompt(&screen);
        assert!(screen.prompt_result(request_id, PromptResult::Cancelled));
        assert_eq!(screen.save_state, SaveState::Idle);
        assert_eq!(screen.notice.as_deref(), Some("Not saved"));

        screen.save();
        screen.config_file_changed_since_read();
        let (request_id, _) = last_prompt(&screen);
        assert!(screen.prompt_result(request_id, chosen(RELOAD_CHOICE)));
        assert_eq!(screen.save_state, SaveState::Idle);
        assert!(screen.awaiting_reload);
        assert!(!screen.prompt_result(request_id, chosen(RELOAD_CHOICE)));
    }
}
