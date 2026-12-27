use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use kdl::{KdlDocument, KdlEntry, KdlNode, KdlValue};
use strum::IntoEnumIterator;

use super::actions::Action;
use super::config::Config;
use super::config_blocks::{
    config_blocks, config_value, copy_style, env_node, load_plugin_entry, load_plugin_node,
    menu_entries, menu_item_node, plugin_alias_node, set_slot_colour, slot_colour, styling_colours,
    terminal_colour_slots, terminal_colour_texts, theme_node, theme_slots, TERMINAL_COLOURS,
};
use super::config_settings::{
    copy_setting, default_config, differing_settings, setting_is_default, setting_kdl_values,
    setting_node_path, setting_value,
};
use super::context_menu::{
    merge_menu_statements, ContextMenuConfig, MenuPlacement, MenuStatement, CONTEXT_MENU_SECTIONS,
};
use super::keybind_presets::{KeybindChanges, KeybindsSelection, LEADER_PLACEHOLDERS};
use super::keybinds::Keybinds;
use super::layout::{PluginUserConfiguration, RunPluginLocation};
use super::options::Options;
use super::theme::Theme;
use crate::data::{
    ConfigBlocks, InputMode, KeyWithModifier, MenuItemEntry, PluginAliasEntry, PluginEntry,
    SettingKey, ThemeEntry,
};
use crate::kdl::parse_plugin_user_configuration;

const KEYBINDS: &str = "keybinds";
const MOUSEBINDS: &str = "mousebinds";
const CONTEXT_MENU: &str = "context_menu";
const PLUGINS: &str = "plugins";
const LOAD_PLUGINS: &str = "load_plugins";
const ENV: &str = "env";
const THEMES: &str = "themes";
const PALETTE_COLOURS: [&str; 11] = [
    "fg", "bg", "red", "green", "blue", "yellow", "magenta", "orange", "cyan", "black", "white",
];
const CLEAR_DEFAULTS: &str = "clear-defaults";
const SHARED_BLOCKS: [&str; 3] = ["shared", "shared_except", "shared_among"];

#[derive(Debug, Clone, PartialEq)]
pub enum KeyState {
    Bound(Vec<Action>),
    Unbound,
    Untouched,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConfigEdit {
    SetSetting {
        key: SettingKey,
        values: Vec<KdlValue>,
    },
    RemoveSetting(SettingKey),
    KeybindsAttribute {
        name: &'static str,
        value: Option<String>,
    },
    KeybindsClearDefaults(bool),
    ModeClearDefaults(InputMode),
    Key {
        mode: InputMode,
        key: KeyWithModifier,
        state: KeyState,
    },
    PluginAlias {
        name: String,
        alias: Option<PluginAliasEntry>,
    },
    LoadPlugins {
        base: Vec<PluginEntry>,
        edits: Vec<ListEdit<PluginEntry>>,
    },
    EnvVar {
        name: String,
        value: Option<String>,
    },
    ContextMenuItems {
        section: &'static str,
        base: Vec<MenuItemEntry>,
        edits: Vec<ListEdit<MenuItemEntry>>,
    },
    ContextMenuDefaults {
        section: &'static str,
        entries: Vec<MenuItemEntry>,
    },
    Theme {
        name: String,
        theme: Option<ThemeEntry>,
    },
    ThemeColours {
        name: String,
        theme: ThemeEntry,
        slots: Vec<(&'static str, &'static str)>,
    },
    MousebindsBlock(Option<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ListEdit<T> {
    Insert { index: usize, item: T },
    Replace { index: usize, item: T },
    Remove { index: usize },
    Move { from: usize, to: usize },
}

pub fn apply_list_edits<T: Clone>(list: &mut Vec<T>, edits: &[ListEdit<T>]) {
    for edit in edits {
        match edit {
            ListEdit::Insert { index, item } => list.insert((*index).min(list.len()), item.clone()),
            ListEdit::Replace { index, item } => {
                if let Some(target) = list.get_mut(*index) {
                    *target = item.clone();
                }
            },
            ListEdit::Remove { index } => {
                if *index < list.len() {
                    list.remove(*index);
                }
            },
            ListEdit::Move { from, to } => {
                if *from < list.len() {
                    let item = list.remove(*from);
                    list.insert((*to).min(list.len()), item);
                }
            },
        }
    }
}

pub fn list_edits<T: Clone + PartialEq>(old: &[T], new: &[T]) -> Vec<ListEdit<T>> {
    if old == new {
        return vec![];
    }
    if old.len() == new.len() {
        for from in 0..old.len() {
            for to in 0..old.len() {
                if from == to {
                    continue;
                }
                let mut moved = old.to_vec();
                let item = moved.remove(from);
                moved.insert(to, item);
                if moved == new {
                    return vec![ListEdit::Move { from, to }];
                }
            }
        }
    }
    let (n, m) = (old.len(), new.len());
    let mut common = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            common[i][j] = if old[i] == new[j] {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let mut edits = vec![];
    let (mut i, mut j, mut index) = (0, 0, 0);
    while i < n || j < m {
        if i < n && j < m && old[i] == new[j] {
            i += 1;
            j += 1;
            index += 1;
        } else if i < n && j < m && common[i + 1][j + 1] == common[i][j] {
            edits.push(ListEdit::Replace {
                index,
                item: new[j].clone(),
            });
            i += 1;
            j += 1;
            index += 1;
        } else if j < m && (i == n || common[i][j + 1] >= common[i + 1][j]) {
            edits.push(ListEdit::Insert {
                index,
                item: new[j].clone(),
            });
            j += 1;
            index += 1;
        } else {
            edits.push(ListEdit::Remove { index });
            i += 1;
        }
    }
    edits
}

fn locate_in_slots<T, K: PartialEq>(
    list: &[T],
    index: usize,
    slots: &[Option<T>],
    key_of: &impl Fn(&T) -> K,
) -> Option<usize> {
    let key = key_of(list.get(index)?);
    let occurrence = list[..index]
        .iter()
        .filter(|item| key_of(item) == key)
        .count();
    slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| {
            slot.as_ref()
                .map(|item| key_of(item) == key)
                .unwrap_or(false)
        })
        .nth(occurrence)
        .map(|(position, _)| position)
}

fn insertion_point<T, K: PartialEq>(
    list: &[T],
    index: usize,
    slots: &[Option<T>],
    key_of: &impl Fn(&T) -> K,
) -> usize {
    if index > 0 {
        if let Some(position) = locate_in_slots(list, index - 1, slots, key_of) {
            return position + 1;
        }
    }
    if let Some(position) = locate_in_slots(list, index, slots, key_of) {
        return position;
    }
    if index == 0 {
        0
    } else {
        slots.len()
    }
}

pub fn rebased_list_edits<T: Clone, K: PartialEq>(
    base: &[T],
    edits: &[ListEdit<T>],
    mut slots: Vec<Option<T>>,
    key_of: impl Fn(&T) -> K,
) -> Vec<ListEdit<T>> {
    let mut working = base.to_vec();
    let mut rebased = vec![];
    for edit in edits {
        match edit {
            ListEdit::Insert { index, item } => {
                let index = (*index).min(working.len());
                let at = insertion_point(&working, index, &slots, &key_of);
                slots.insert(at, Some(item.clone()));
                rebased.push(ListEdit::Insert {
                    index: at,
                    item: item.clone(),
                });
            },
            ListEdit::Replace { index, item } => {
                if let Some(at) = locate_in_slots(&working, *index, &slots, &key_of) {
                    slots[at] = Some(item.clone());
                    rebased.push(ListEdit::Replace {
                        index: at,
                        item: item.clone(),
                    });
                }
            },
            ListEdit::Remove { index } => {
                if let Some(at) = locate_in_slots(&working, *index, &slots, &key_of) {
                    slots.remove(at);
                    rebased.push(ListEdit::Remove { index: at });
                }
            },
            ListEdit::Move { from, to } => {
                if let Some(at) = locate_in_slots(&working, *from, &slots, &key_of) {
                    let mut after_removal = working.clone();
                    after_removal.remove(*from);
                    let moved = slots.remove(at);
                    let to = (*to).min(after_removal.len());
                    let target = insertion_point(&after_removal, to, &slots, &key_of);
                    slots.insert(target, moved);
                    rebased.push(ListEdit::Move {
                        from: at,
                        to: target,
                    });
                }
            },
        }
        apply_list_edits(&mut working, std::slice::from_ref(edit));
    }
    rebased
}

pub fn rebased_list<T: Clone, K: PartialEq>(
    base: &[T],
    edits: &[ListEdit<T>],
    current: &[T],
    key_of: impl Fn(&T) -> K,
) -> Vec<T> {
    let slots: Vec<Option<T>> = current.iter().cloned().map(Some).collect();
    let rebased = rebased_list_edits(base, edits, slots, key_of);
    let mut list = current.to_vec();
    apply_list_edits(&mut list, &rebased);
    list
}

#[derive(Debug, Clone, PartialEq)]
pub enum SaveOutcome {
    Written {
        file_contents: Option<String>,
        saved_config: Config,
        changed_outside: bool,
    },
    ChangedOutside,
    Failed(Option<PathBuf>),
}

pub fn key_state(changes: &KeybindChanges, mode: InputMode, key: &KeyWithModifier) -> KeyState {
    match changes.modes.get(&mode) {
        Some(mode_changes) => match mode_changes.bind.get(key) {
            Some(actions) => KeyState::Bound(actions.clone()),
            None if mode_changes.unbind.contains(key) => KeyState::Unbound,
            None => KeyState::Untouched,
        },
        None => KeyState::Untouched,
    }
}

fn keybind_edits(saved: &KeybindsSelection, runtime: &KeybindsSelection) -> Vec<ConfigEdit> {
    let mut edits = vec![];
    if runtime.changes.clear_defaults != saved.changes.clear_defaults {
        edits.push(ConfigEdit::KeybindsClearDefaults(
            runtime.changes.clear_defaults,
        ));
    }
    if runtime.preset != saved.preset {
        edits.push(ConfigEdit::KeybindsAttribute {
            name: "preset",
            value: runtime.preset.clone(),
        });
    }
    for placeholder in LEADER_PLACEHOLDERS {
        if runtime.leader(placeholder) != saved.leader(placeholder) {
            edits.push(ConfigEdit::KeybindsAttribute {
                name: placeholder,
                value: runtime.leader(placeholder).cloned(),
            });
        }
    }
    let dropped_all_keys = saved.changes.clear_defaults && !runtime.changes.clear_defaults;
    let modes: BTreeSet<InputMode> = saved
        .changes
        .modes
        .keys()
        .chain(runtime.changes.modes.keys())
        .copied()
        .collect();
    for mode in modes {
        let saved_mode = saved.changes.modes.get(&mode).cloned().unwrap_or_default();
        let runtime_mode = runtime
            .changes
            .modes
            .get(&mode)
            .cloned()
            .unwrap_or_default();
        if runtime_mode.clear_defaults && (!saved_mode.clear_defaults || dropped_all_keys) {
            edits.push(ConfigEdit::ModeClearDefaults(mode));
        }
        let keys: BTreeSet<KeyWithModifier> = saved_mode
            .bind
            .keys()
            .chain(saved_mode.unbind.iter())
            .chain(runtime_mode.bind.keys())
            .chain(runtime_mode.unbind.iter())
            .cloned()
            .collect();
        for key in keys {
            let saved_state = if dropped_all_keys {
                KeyState::Untouched
            } else {
                key_state(&saved.changes, mode, &key)
            };
            let runtime_state = key_state(&runtime.changes, mode, &key);
            if saved_state != runtime_state {
                edits.push(ConfigEdit::Key {
                    mode,
                    key,
                    state: runtime_state,
                });
            }
        }
    }
    edits
}

fn menu_section(menu: &ContextMenuConfig, section: &str) -> Vec<MenuItemEntry> {
    menu.section(section)
        .map(|entries| menu_entries(entries, None))
        .unwrap_or_default()
}

fn context_menu_edits(saved: &ContextMenuConfig, runtime: &ContextMenuConfig) -> Vec<ConfigEdit> {
    let defaults = &default_config().context_menu;
    CONTEXT_MENU_SECTIONS
        .iter()
        .filter_map(|section| {
            let saved_entries = menu_section(saved, section);
            let runtime_entries = menu_section(runtime, section);
            if saved_entries == runtime_entries {
                return None;
            }
            let default_entries = menu_section(defaults, section);
            if runtime_entries == default_entries {
                Some(ConfigEdit::ContextMenuDefaults {
                    section,
                    entries: default_entries,
                })
            } else {
                Some(ConfigEdit::ContextMenuItems {
                    section,
                    edits: list_edits(&saved_entries, &runtime_entries),
                    base: saved_entries,
                })
            }
        })
        .collect()
}

fn named<T: Clone>(entries: &[T], name_of: impl Fn(&T) -> &str) -> BTreeMap<String, T> {
    entries
        .iter()
        .map(|entry| (name_of(entry).to_owned(), entry.clone()))
        .collect()
}

fn plugin_alias_edits(saved: &ConfigBlocks, runtime: &ConfigBlocks) -> Vec<ConfigEdit> {
    let defaults = named(
        &config_blocks(default_config(), false, None).plugin_aliases,
        |alias: &PluginAliasEntry| &alias.name,
    );
    let saved = named(&saved.plugin_aliases, |alias| &alias.name);
    let runtime = named(&runtime.plugin_aliases, |alias| &alias.name);
    let names: BTreeSet<&String> = saved.keys().chain(runtime.keys()).collect();
    names
        .into_iter()
        .filter(|name| saved.get(*name) != runtime.get(*name))
        .map(|name| {
            let alias = runtime.get(name).cloned();
            let alias = if alias.is_some() && alias.as_ref() == defaults.get(name) {
                None
            } else {
                alias
            };
            ConfigEdit::PluginAlias {
                name: name.clone(),
                alias,
            }
        })
        .collect()
}

fn env_edits(saved: &ConfigBlocks, runtime: &ConfigBlocks) -> Vec<ConfigEdit> {
    let saved = named(&saved.env, |entry| &entry.name);
    let runtime = named(&runtime.env, |entry| &entry.name);
    let names: BTreeSet<&String> = saved.keys().chain(runtime.keys()).collect();
    names
        .into_iter()
        .filter(|name| saved.get(*name) != runtime.get(*name))
        .map(|name| ConfigEdit::EnvVar {
            name: name.clone(),
            value: runtime.get(name).map(|entry| entry.value.clone()),
        })
        .collect()
}

fn changed_slots(
    slots: Vec<(&'static str, &'static str)>,
    saved: &[String],
    runtime: &[String],
) -> Vec<(&'static str, &'static str)> {
    let colour = |colours: &[String], index: usize| colours.get(index).cloned().unwrap_or_default();
    slots
        .into_iter()
        .enumerate()
        .filter(|(index, _)| colour(saved, *index) != colour(runtime, *index))
        .map(|(_, slot)| slot)
        .collect()
}

fn theme_edits(saved: &ConfigBlocks, runtime: &ConfigBlocks) -> Vec<ConfigEdit> {
    let saved = named(&saved.themes, |theme| &theme.name);
    let runtime = named(&runtime.themes, |theme| &theme.name);
    let names: BTreeSet<&String> = saved.keys().chain(runtime.keys()).collect();
    let mut edits = vec![];
    for name in names {
        match (saved.get(name), runtime.get(name)) {
            (Some(saved_theme), Some(runtime_theme)) if saved_theme != runtime_theme => {
                let mut changed =
                    changed_slots(theme_slots(), &saved_theme.colours, &runtime_theme.colours);
                changed.extend(changed_slots(
                    terminal_colour_slots(),
                    &saved_theme.terminal_colors,
                    &runtime_theme.terminal_colors,
                ));
                edits.push(ConfigEdit::ThemeColours {
                    name: name.clone(),
                    theme: runtime_theme.clone(),
                    slots: changed,
                });
            },
            (None, Some(runtime_theme)) => edits.push(ConfigEdit::Theme {
                name: name.clone(),
                theme: Some(runtime_theme.clone()),
            }),
            (Some(_), None) => edits.push(ConfigEdit::Theme {
                name: name.clone(),
                theme: None,
            }),
            _ => {},
        }
    }
    edits
}

fn block_edits(key: SettingKey, saved: &Config, runtime: &Config) -> Vec<ConfigEdit> {
    match key {
        SettingKey::Keybinds => {
            keybind_edits(&saved.keybinds_layers.user, &runtime.keybinds_layers.user)
        },
        SettingKey::ContextMenu => context_menu_edits(&saved.context_menu, &runtime.context_menu),
        SettingKey::Mousebinds => {
            if saved.keybinds_layers.user_mouse == runtime.keybinds_layers.user_mouse {
                vec![]
            } else {
                vec![ConfigEdit::MousebindsBlock(
                    runtime
                        .keybinds_layers
                        .user_mouse
                        .to_kdl()
                        .map(|node| node.to_string()),
                )]
            }
        },
        _ => {
            let saved_blocks = config_blocks(saved, false, None);
            let runtime_blocks = config_blocks(runtime, false, None);
            match key {
                SettingKey::PluginAliases => plugin_alias_edits(&saved_blocks, &runtime_blocks),
                SettingKey::Env => env_edits(&saved_blocks, &runtime_blocks),
                SettingKey::Themes => theme_edits(&saved_blocks, &runtime_blocks),
                SettingKey::LoadPlugins => {
                    if saved_blocks.load_plugins == runtime_blocks.load_plugins {
                        vec![]
                    } else {
                        vec![ConfigEdit::LoadPlugins {
                            edits: list_edits(
                                &saved_blocks.load_plugins,
                                &runtime_blocks.load_plugins,
                            ),
                            base: saved_blocks.load_plugins,
                        }]
                    }
                },
                _ => vec![],
            }
        },
    }
}

pub fn edits_between(saved: &Config, runtime: &Config) -> Vec<ConfigEdit> {
    let mut edits = vec![];
    for key in differing_settings(saved, runtime) {
        if key.is_block() {
            edits.extend(block_edits(key, saved, runtime));
            continue;
        }
        if setting_is_default(runtime, key) {
            edits.push(ConfigEdit::RemoveSetting(key));
        } else {
            match setting_kdl_values(runtime, key) {
                Some(values) => edits.push(ConfigEdit::SetSetting { key, values }),
                None => edits.push(ConfigEdit::RemoveSetting(key)),
            }
        }
    }
    edits
}

pub fn edited_settings(edits: &[ConfigEdit]) -> BTreeSet<SettingKey> {
    edits
        .iter()
        .map(|edit| match edit {
            ConfigEdit::SetSetting { key, .. } | ConfigEdit::RemoveSetting(key) => *key,
            ConfigEdit::KeybindsAttribute { .. }
            | ConfigEdit::KeybindsClearDefaults(_)
            | ConfigEdit::ModeClearDefaults(_)
            | ConfigEdit::Key { .. } => SettingKey::Keybinds,
            ConfigEdit::PluginAlias { .. } => SettingKey::PluginAliases,
            ConfigEdit::LoadPlugins { .. } => SettingKey::LoadPlugins,
            ConfigEdit::EnvVar { .. } => SettingKey::Env,
            ConfigEdit::ContextMenuItems { .. } | ConfigEdit::ContextMenuDefaults { .. } => {
                SettingKey::ContextMenu
            },
            ConfigEdit::Theme { .. } | ConfigEdit::ThemeColours { .. } => SettingKey::Themes,
            ConfigEdit::MousebindsBlock(_) => SettingKey::Mousebinds,
        })
        .collect()
}

fn node_name(node: &KdlNode) -> &str {
    node.name().value()
}

fn indent_of_leading(leading: Option<&str>) -> Option<String> {
    let leading = leading?;
    let after_last_line = leading.rsplit('\n').next().unwrap_or(leading);
    if after_last_line.chars().all(|c| c == ' ' || c == '\t') {
        Some(after_last_line.to_owned())
    } else {
        None
    }
}

fn child_indent(document: &KdlDocument, owner_indent: Option<&str>) -> String {
    document
        .nodes()
        .iter()
        .find_map(|node| indent_of_leading(node.leading()))
        .unwrap_or_else(|| match owner_indent {
            None => String::new(),
            Some(owner_indent) => format!("{}    ", owner_indent),
        })
}

fn whitespace_kept_before_first_node(text: &str, inside_block: bool) -> String {
    let (head, tail) = match text.rfind('\n') {
        Some(position) => (&text[..=position], &text[position + 1..]),
        None => ("", text),
    };
    if !tail.trim().is_empty() {
        format!("{}\n", text.trim_end_matches([' ', '\t']))
    } else if !head.is_empty() {
        head.to_owned()
    } else if inside_block {
        "\n".to_owned()
    } else {
        String::new()
    }
}

fn push_node(
    document: &mut KdlDocument,
    mut node: KdlNode,
    indent: &str,
    owner_indent: Option<&str>,
) {
    node.set_trailing("\n");
    if let Some(last) = document.nodes_mut().last_mut() {
        if let Some(trailing) = last.trailing() {
            if !trailing.contains('\n') {
                let trailing = format!("{}\n", trailing);
                last.set_trailing(trailing);
            }
        }
        let document_trailing = document.trailing().unwrap_or("").to_owned();
        let (kept, rest) = match document_trailing.rfind('\n') {
            Some(newline) => (
                document_trailing[..=newline].to_owned(),
                document_trailing[newline + 1..].to_owned(),
            ),
            None => (String::new(), document_trailing),
        };
        node.set_leading(format!("{}{}", kept, indent));
        document.set_trailing(rest);
    } else {
        let surrounding = format!(
            "{}{}",
            document.leading().unwrap_or(""),
            document.trailing().unwrap_or("")
        );
        let kept = whitespace_kept_before_first_node(&surrounding, owner_indent.is_some());
        node.set_leading(format!("{}{}", kept, indent));
        document.set_leading("");
        document.set_trailing(owner_indent.unwrap_or("").to_owned());
    }
    document.nodes_mut().push(node);
}

fn remove_node_at(document: &mut KdlDocument, position: usize) {
    let removed = document.nodes_mut().remove(position);
    let leading = removed.leading().unwrap_or("");
    let kept = match leading.rfind('\n') {
        Some(newline) => leading[..=newline].to_owned(),
        None => String::new(),
    };
    if kept.is_empty() {
        return;
    }
    match document.nodes_mut().get_mut(position) {
        Some(next) => {
            let next_leading = format!("{}{}", kept, next.leading().unwrap_or(""));
            next.set_leading(next_leading);
        },
        None => {
            let trailing = format!("{}{}", kept, document.trailing().unwrap_or(""));
            document.set_trailing(trailing);
        },
    }
}

fn remove_nodes_named(document: &mut KdlDocument, name: &str) {
    while let Some(position) = document
        .nodes()
        .iter()
        .position(|node| node_name(node) == name)
    {
        remove_node_at(document, position);
    }
}

fn node_indent(document: &KdlDocument, position: usize, owner_indent: Option<&str>) -> String {
    indent_of_leading(document.nodes()[position].leading())
        .unwrap_or_else(|| child_indent(document, owner_indent))
}

fn open_block<'a>(
    document: &'a mut KdlDocument,
    owner_indent: Option<&str>,
    name: &str,
    create: bool,
) -> Option<(&'a mut KdlDocument, String)> {
    let position = match document
        .nodes()
        .iter()
        .position(|node| node_name(node) == name)
    {
        Some(position) => position,
        None => {
            if !create {
                return None;
            }
            let indent = child_indent(document, owner_indent);
            push_node(document, KdlNode::new(name), &indent, owner_indent);
            document.nodes().len() - 1
        },
    };
    let indent = node_indent(document, position, owner_indent);
    let node = &mut document.nodes_mut()[position];
    if node.children().is_none() {
        node.set_children(KdlDocument::new());
    }
    node.children_mut()
        .as_mut()
        .map(|children| (children, indent))
}

fn block_at_path<'a>(
    document: &'a mut KdlDocument,
    path: &[&str],
    create: bool,
) -> Option<(&'a mut KdlDocument, Option<String>)> {
    let mut current = document;
    let mut owner_indent: Option<String> = None;
    for name in path {
        let (next, indent) = open_block(current, owner_indent.as_deref(), name, create)?;
        current = next;
        owner_indent = Some(indent);
    }
    Some((current, owner_indent))
}

fn replace_entry_keeping_format(node: &mut KdlNode, position: usize, mut entry: KdlEntry) {
    let old = &node.entries()[position];
    if let Some(leading) = old.leading() {
        entry.set_leading(leading.to_owned());
    }
    if let Some(trailing) = old.trailing() {
        entry.set_trailing(trailing.to_owned());
    }
    node.entries_mut()[position] = entry;
}

fn set_first_argument(node: &mut KdlNode, value: KdlValue) {
    match node
        .entries()
        .iter()
        .position(|entry| entry.name().is_none())
    {
        Some(position) => replace_entry_keeping_format(node, position, KdlEntry::new(value)),
        None => node.entries_mut().insert(0, KdlEntry::new(value)),
    }
}

fn property_name(entry: &KdlEntry) -> Option<&str> {
    entry.name().map(|name| name.value())
}

fn set_property(node: &mut KdlNode, name: &str, value: Option<KdlValue>) {
    match value {
        Some(value) => {
            let positions: Vec<usize> = node
                .entries()
                .iter()
                .enumerate()
                .filter(|(_, entry)| property_name(entry) == Some(name))
                .map(|(position, _)| position)
                .collect();
            if positions.is_empty() {
                node.entries_mut()
                    .push(KdlEntry::new_prop(name, value.clone()));
            }
            for position in positions {
                replace_entry_keeping_format(
                    node,
                    position,
                    KdlEntry::new_prop(name, value.clone()),
                );
            }
        },
        None => node
            .entries_mut()
            .retain(|entry| property_name(entry) != Some(name)),
    }
}

fn set_arguments(node: &mut KdlNode, values: Vec<KdlValue>) {
    let positions: Vec<usize> = node
        .entries()
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.name().is_none())
        .map(|(position, _)| position)
        .collect();
    for (index, position) in positions.iter().enumerate().rev() {
        if index >= values.len() {
            node.entries_mut().remove(*position);
        }
    }
    let mut insert_at = 0;
    for (index, value) in values.into_iter().enumerate() {
        match positions.get(index) {
            Some(&position) => {
                replace_entry_keeping_format(node, position, KdlEntry::new(value));
                insert_at = position + 1;
            },
            None => {
                node.entries_mut().insert(insert_at, KdlEntry::new(value));
                insert_at += 1;
            },
        }
    }
}

fn set_setting(document: &mut KdlDocument, key: SettingKey, values: Vec<KdlValue>) {
    let (parents, name) = setting_node_path(key);
    let Some((block, owner_indent)) = block_at_path(document, parents, true) else {
        return;
    };
    match block
        .nodes_mut()
        .iter_mut()
        .find(|node| node_name(node) == name)
    {
        Some(node) => set_arguments(node, values),
        None => {
            let indent = child_indent(block, owner_indent.as_deref());
            let mut node = KdlNode::new(name);
            for value in values {
                node.push(KdlEntry::new(value));
            }
            push_node(block, node, &indent, owner_indent.as_deref());
        },
    }
}

fn remove_setting(document: &mut KdlDocument, key: SettingKey) {
    let (parents, name) = setting_node_path(key);
    if let Some((block, _)) = block_at_path(document, parents, false) {
        remove_nodes_named(block, name);
    }
}

fn mode_name(mode: InputMode) -> String {
    format!("{:?}", mode).to_lowercase()
}

fn node_mode(node: &KdlNode) -> Option<InputMode> {
    InputMode::from_str(node_name(node)).ok()
}

fn string_arguments(node: &KdlNode) -> Vec<&str> {
    node.entries()
        .iter()
        .filter(|entry| entry.name().is_none())
        .filter_map(|entry| entry.value().as_string())
        .collect()
}

fn key_matches(text: &str, key: &KeyWithModifier) -> bool {
    KeyWithModifier::from_str(text)
        .map(|parsed| &parsed == key)
        .unwrap_or(false)
}

fn statement_has_key(node: &KdlNode, key: &KeyWithModifier) -> bool {
    string_arguments(node)
        .into_iter()
        .any(|text| key_matches(text, key))
}

fn remove_key_from_statements(block: &mut KdlDocument, kind: &str, key: &KeyWithModifier) -> bool {
    let mut removed_any = false;
    let mut position = 0;
    while position < block.nodes().len() {
        let node = &block.nodes()[position];
        if node_name(node) != kind || !statement_has_key(node, key) {
            position += 1;
            continue;
        }
        removed_any = true;
        let node = &mut block.nodes_mut()[position];
        node.entries_mut().retain(|entry| {
            entry.name().is_some()
                || !entry
                    .value()
                    .as_string()
                    .map(|text| key_matches(text, key))
                    .unwrap_or(false)
        });
        if string_arguments(&block.nodes()[position]).is_empty() {
            remove_node_at(block, position);
        } else {
            position += 1;
        }
    }
    removed_any
}

fn bind_node(key: &KeyWithModifier, actions: &[Action]) -> KdlNode {
    let mut bindings = BTreeMap::new();
    bindings.insert(key.clone(), actions.to_vec());
    Keybinds::default()
        .serialize_mode_keybinds(&bindings)
        .nodes()
        .first()
        .cloned()
        .unwrap_or_else(|| KdlNode::new("bind"))
}

fn unbind_node(key: &KeyWithModifier) -> KdlNode {
    let mut node = KdlNode::new("unbind");
    node.push(key.to_kdl());
    node
}

fn append_to_mode_block(
    keybinds: &mut KdlDocument,
    keybinds_indent: Option<&str>,
    mode: InputMode,
    statement: KdlNode,
) {
    let mode_name = mode_name(mode);
    let position = keybinds
        .nodes()
        .iter()
        .rposition(|node| node_mode(node) == Some(mode));
    let position = match position {
        Some(position) => position,
        None => {
            let indent = child_indent(keybinds, keybinds_indent);
            push_node(keybinds, KdlNode::new(mode_name), &indent, keybinds_indent);
            keybinds.nodes().len() - 1
        },
    };
    append_to_block_at(keybinds, keybinds_indent, position, statement);
}

fn append_to_block_at(
    keybinds: &mut KdlDocument,
    keybinds_indent: Option<&str>,
    position: usize,
    statement: KdlNode,
) {
    let block_indent = node_indent(keybinds, position, keybinds_indent);
    let node = &mut keybinds.nodes_mut()[position];
    if node.children().is_none() {
        node.set_children(KdlDocument::new());
    }
    if let Some(children) = node.children_mut().as_mut() {
        let indent = child_indent(children, Some(&block_indent));
        push_node(children, statement, &indent, Some(&block_indent));
    }
}

pub struct KeyTargets<'a> {
    pub runtime: &'a KeybindChanges,
    pub preset: &'a Keybinds,
}

fn mode_is_cleared(changes: &KeybindChanges, mode: InputMode) -> bool {
    changes.clear_defaults
        || changes
            .modes
            .get(&mode)
            .map(|mode_changes| mode_changes.clear_defaults)
            .unwrap_or(false)
}

fn preset_actions(
    changes: &KeybindChanges,
    preset: &Keybinds,
    mode: InputMode,
    key: &KeyWithModifier,
) -> Option<Vec<Action>> {
    if mode_is_cleared(changes, mode) {
        return None;
    }
    preset.0.get(&mode).and_then(|keys| keys.get(key)).cloned()
}

fn state_actions(
    state: KeyState,
    changes: &KeybindChanges,
    preset: &Keybinds,
    mode: InputMode,
    key: &KeyWithModifier,
) -> Option<Vec<Action>> {
    match state {
        KeyState::Bound(actions) => Some(actions),
        KeyState::Unbound => None,
        KeyState::Untouched => preset_actions(changes, preset, mode, key),
    }
}

pub fn effective_key_actions(
    changes: &KeybindChanges,
    preset: &Keybinds,
    mode: InputMode,
    key: &KeyWithModifier,
) -> Option<Vec<Action>> {
    state_actions(key_state(changes, mode, key), changes, preset, mode, key)
}

fn parsed_keybind_changes(keybinds: &KdlNode) -> Option<KeybindChanges> {
    KeybindChanges::from_kdl(keybinds, &Options::default()).ok()
}

fn remove_own_statements(keybinds: &mut KdlDocument, mode: InputMode, key: &KeyWithModifier) {
    for node in keybinds.nodes_mut() {
        if node_mode(node) != Some(mode) {
            continue;
        }
        if let Some(children) = node.children_mut().as_mut() {
            remove_key_from_statements(children, "bind", key);
            remove_key_from_statements(children, "unbind", key);
        }
    }
}

fn top_level_unbind_has(keybinds: &KdlDocument, key: &KeyWithModifier) -> bool {
    keybinds
        .nodes()
        .iter()
        .find(|node| node_name(node) == "unbind")
        .map(|node| statement_has_key(node, key))
        .unwrap_or(false)
}

fn move_top_level_unbind_to_shared(
    keybinds: &mut KdlDocument,
    keybinds_indent: Option<&str>,
    key: &KeyWithModifier,
) {
    remove_key_from_statements(keybinds, "unbind", key);
    let last_shared = keybinds
        .nodes()
        .iter()
        .rposition(|node| SHARED_BLOCKS.contains(&node_name(node)));
    let position = match last_shared {
        Some(position)
            if node_name(&keybinds.nodes()[position]) == "shared"
                && string_arguments(&keybinds.nodes()[position]).is_empty() =>
        {
            position
        },
        _ => {
            let indent = child_indent(keybinds, keybinds_indent);
            push_node(keybinds, KdlNode::new("shared"), &indent, keybinds_indent);
            keybinds.nodes().len() - 1
        },
    };
    append_to_block_at(keybinds, keybinds_indent, position, unbind_node(key));
}

fn write_mode_statement(
    keybinds: &mut KdlDocument,
    keybinds_indent: Option<&str>,
    mode: InputMode,
    key: &KeyWithModifier,
    actions: Option<Vec<Action>>,
) {
    let statement = match actions {
        Some(actions) => bind_node(key, &actions),
        None => unbind_node(key),
    };
    append_to_mode_block(keybinds, keybinds_indent, mode, statement);
}

fn settle_other_modes(
    node: &mut KdlNode,
    keybinds_indent: Option<&str>,
    mode: InputMode,
    key: &KeyWithModifier,
    targets: &KeyTargets,
) {
    for other in InputMode::iter().filter(|other| *other != mode) {
        let Some(file) = parsed_keybind_changes(node) else {
            return;
        };
        let wanted = key_state(targets.runtime, other, key);
        if key_state(&file, other, key) == wanted
            || effective_key_actions(&file, targets.preset, other, key)
                == effective_key_actions(targets.runtime, targets.preset, other, key)
        {
            continue;
        }
        settle_key(node, keybinds_indent, other, key, &wanted, targets);
    }
}

fn settle_key(
    node: &mut KdlNode,
    keybinds_indent: Option<&str>,
    mode: InputMode,
    key: &KeyWithModifier,
    state: &KeyState,
    targets: &KeyTargets,
) {
    remove_own_statements(keybinds_children(node), mode, key);
    let Some(file) = parsed_keybind_changes(node) else {
        match state {
            KeyState::Bound(actions) => write_mode_statement(
                keybinds_children(node),
                keybinds_indent,
                mode,
                key,
                Some(actions.clone()),
            ),
            KeyState::Unbound => {
                write_mode_statement(keybinds_children(node), keybinds_indent, mode, key, None)
            },
            KeyState::Untouched => {},
        }
        return;
    };
    if key_state(&file, mode, key) == *state {
        return;
    }
    let wanted = state_actions(state.clone(), targets.runtime, targets.preset, mode, key);
    if *state == KeyState::Untouched
        && effective_key_actions(&file, targets.preset, mode, key) == wanted
    {
        return;
    }
    if wanted.is_some() && top_level_unbind_has(keybinds_children(node), key) {
        move_top_level_unbind_to_shared(keybinds_children(node), keybinds_indent, key);
        settle_other_modes(node, keybinds_indent, mode, key, targets);
    }
    write_mode_statement(keybinds_children(node), keybinds_indent, mode, key, wanted);
}

fn keybinds_block<'a>(document: &'a mut KdlDocument) -> (&'a mut KdlNode, Option<String>) {
    let position = match document
        .nodes()
        .iter()
        .position(|node| node_name(node) == KEYBINDS)
    {
        Some(position) => position,
        None => {
            let indent = child_indent(document, None);
            push_node(document, KdlNode::new(KEYBINDS), &indent, None);
            document.nodes().len() - 1
        },
    };
    let indent = node_indent(document, position, None);
    (&mut document.nodes_mut()[position], Some(indent))
}

fn keybinds_children(node: &mut KdlNode) -> &mut KdlDocument {
    if node.children().is_none() {
        node.set_children(KdlDocument::new());
    }
    node.children_mut()
        .as_mut()
        .expect("children were just set")
}

fn only_removes(edit: &ConfigEdit) -> bool {
    matches!(
        edit,
        ConfigEdit::KeybindsAttribute { value: None, .. }
            | ConfigEdit::KeybindsClearDefaults(false)
            | ConfigEdit::Key {
                state: KeyState::Untouched,
                ..
            }
    )
}

fn apply_keybinds_edit(document: &mut KdlDocument, edit: &ConfigEdit, targets: &KeyTargets) {
    let has_keybinds = document
        .nodes()
        .iter()
        .any(|node| node_name(node) == KEYBINDS);
    if !has_keybinds && only_removes(edit) {
        return;
    }
    let (node, indent) = keybinds_block(document);
    match edit {
        ConfigEdit::KeybindsAttribute { name, value } => {
            set_property(node, name, value.clone().map(KdlValue::String));
        },
        ConfigEdit::KeybindsClearDefaults(true) => {
            set_property(node, CLEAR_DEFAULTS, Some(KdlValue::Bool(true)));
        },
        ConfigEdit::KeybindsClearDefaults(false) => {
            set_property(node, CLEAR_DEFAULTS, None);
            if node.children().is_some() {
                node.clear_children();
                node.set_before_children("");
            }
        },
        ConfigEdit::ModeClearDefaults(mode) => {
            let children = keybinds_children(node);
            let position = children
                .nodes()
                .iter()
                .position(|block| node_mode(block) == Some(*mode));
            let position = match position {
                Some(position) => position,
                None => {
                    let child_indent_text = child_indent(children, indent.as_deref());
                    let mut block = KdlNode::new(mode_name(*mode));
                    block.set_children(KdlDocument::new());
                    push_node(children, block, &child_indent_text, indent.as_deref());
                    children.nodes().len() - 1
                },
            };
            set_property(
                &mut children.nodes_mut()[position],
                CLEAR_DEFAULTS,
                Some(KdlValue::Bool(true)),
            );
        },
        ConfigEdit::Key { mode, key, state } => {
            settle_key(node, indent.as_deref(), *mode, key, state, targets);
        },
        _ => {},
    }
}

fn split_leading(leading: &str) -> (String, String) {
    match leading.find('\n') {
        Some(newline) => (
            leading[..=newline].to_owned(),
            leading[newline + 1..].to_owned(),
        ),
        None => (String::new(), leading.to_owned()),
    }
}

fn insert_node_at(
    document: &mut KdlDocument,
    index: usize,
    mut node: KdlNode,
    indent: &str,
    owner_indent: Option<&str>,
    body: Option<&str>,
) {
    let body = body.unwrap_or(indent);
    if index >= document.nodes().len() {
        push_node(document, node, indent, owner_indent);
        if let Some(last) = document.nodes_mut().last_mut() {
            let leading = last.leading().unwrap_or("").to_owned();
            let kept = leading.strip_suffix(indent).unwrap_or(&leading).to_owned();
            last.set_leading(format!("{}{}", kept, body));
        }
        return;
    }
    let existing_leading = document.nodes()[index].leading().unwrap_or("").to_owned();
    let (head, tail) = split_leading(&existing_leading);
    node.set_leading(format!("{}{}", head, body));
    node.set_trailing("\n");
    document.nodes_mut()[index].set_leading(tail);
    document.nodes_mut().insert(index, node);
}

fn take_node_at(document: &mut KdlDocument, position: usize) -> (KdlNode, String) {
    let node = document.nodes_mut().remove(position);
    let leading = node.leading().unwrap_or("").to_owned();
    let (head, body) = split_leading(&leading);
    if !head.is_empty() {
        match document.nodes_mut().get_mut(position) {
            Some(next) => {
                let next_leading = format!("{}{}", head, next.leading().unwrap_or(""));
                next.set_leading(next_leading);
            },
            None => {
                let trailing = format!("{}{}", head, document.trailing().unwrap_or(""));
                document.set_trailing(trailing);
            },
        }
    }
    (node, body)
}

fn replace_node_at(document: &mut KdlDocument, index: usize, mut node: KdlNode) {
    let old = &document.nodes()[index];
    if let Some(leading) = old.leading() {
        node.set_leading(leading.to_owned());
    }
    if let Some(trailing) = old.trailing() {
        node.set_trailing(trailing.to_owned());
    }
    document.nodes_mut()[index] = node;
}

fn apply_node_list_edits<T>(
    block: &mut KdlDocument,
    owner_indent: Option<&str>,
    edits: &[ListEdit<T>],
    make_node: impl Fn(&T) -> Option<KdlNode>,
) {
    edit_node_list(block, owner_indent, edits, make_node, |_, _, _| false);
}

fn edit_node_list<T>(
    block: &mut KdlDocument,
    owner_indent: Option<&str>,
    edits: &[ListEdit<T>],
    make_node: impl Fn(&T) -> Option<KdlNode>,
    edit_in_place: impl Fn(&mut KdlNode, &T, &str) -> bool,
) {
    let indent = child_indent(block, owner_indent);
    for edit in edits {
        match edit {
            ListEdit::Insert { index, item } => {
                if let Some(node) = make_node(item) {
                    insert_node_at(block, *index, node, &indent, owner_indent, None);
                }
            },
            ListEdit::Replace { index, item } => {
                if *index < block.nodes().len() {
                    let node_indent_text = node_indent(block, *index, owner_indent);
                    if edit_in_place(&mut block.nodes_mut()[*index], item, &node_indent_text) {
                        continue;
                    }
                    if let Some(node) = make_node(item) {
                        replace_node_at(block, *index, node);
                    }
                }
            },
            ListEdit::Remove { index } => {
                if *index < block.nodes().len() {
                    remove_node_at(block, *index);
                }
            },
            ListEdit::Move { from, to } => {
                if *from < block.nodes().len() {
                    let (node, body) = take_node_at(block, *from);
                    let body = if body.trim().is_empty() {
                        None
                    } else {
                        Some(body)
                    };
                    insert_node_at(block, *to, node, &indent, owner_indent, body.as_deref());
                }
            },
        }
    }
}

fn rebuild_children<T: PartialEq>(
    block: &mut KdlDocument,
    owner_indent: Option<&str>,
    base: &[T],
    read_node: impl Fn(&KdlNode) -> Option<T>,
    make_node: impl Fn(&T) -> Option<KdlNode>,
) {
    let current: Vec<Option<T>> = block.nodes().iter().map(|node| read_node(node)).collect();
    let matches = current.len() == base.len()
        && current
            .iter()
            .zip(base.iter())
            .all(|(current, base)| current.as_ref() == Some(base));
    if matches {
        return;
    }
    let indent = child_indent(block, owner_indent);
    while !block.nodes().is_empty() {
        let last = block.nodes().len() - 1;
        remove_node_at(block, last);
    }
    block.set_trailing("");
    for item in base {
        if let Some(node) = make_node(item) {
            push_node(block, node, &indent, owner_indent);
        }
    }
}

fn last_block_position(document: &KdlDocument, name: &str) -> Option<usize> {
    document
        .nodes()
        .iter()
        .rposition(|node| node_name(node) == name)
}

fn top_level_block<'a>(
    document: &'a mut KdlDocument,
    name: &str,
    create: bool,
) -> Option<(&'a mut KdlDocument, String)> {
    let position = match last_block_position(document, name) {
        Some(position) => position,
        None => {
            if !create {
                return None;
            }
            let indent = child_indent(document, None);
            push_node(document, KdlNode::new(name), &indent, None);
            document.nodes().len() - 1
        },
    };
    let indent = node_indent(document, position, None);
    let node = &mut document.nodes_mut()[position];
    if node.children().is_none() {
        node.set_children(KdlDocument::new());
    }
    node.children_mut()
        .as_mut()
        .map(|children| (children, indent))
}

fn remove_empty_top_level_blocks(document: &mut KdlDocument, name: &str) {
    while let Some(position) = document.nodes().iter().position(|node| {
        node_name(node) == name
            && node
                .children()
                .map(|children| children.nodes().is_empty())
                .unwrap_or(true)
    }) {
        remove_node_at(document, position);
    }
}

fn set_named_node(document: &mut KdlDocument, block_name: &str, name: &str, node: Option<KdlNode>) {
    edit_named_node(document, block_name, name, node, |_, _| false);
}

fn edit_named_node(
    document: &mut KdlDocument,
    block_name: &str,
    name: &str,
    node: Option<KdlNode>,
    edit_in_place: impl Fn(&mut KdlNode, &str) -> bool,
) {
    let mut placed = false;
    for block in document.nodes_mut() {
        if node_name(block) != block_name {
            continue;
        }
        let block_indent = indent_of_leading(block.leading());
        let Some(children) = block.children_mut().as_mut() else {
            continue;
        };
        let positions: Vec<usize> = children
            .nodes()
            .iter()
            .enumerate()
            .filter(|(_, n)| node_name(n) == name)
            .map(|(position, _)| position)
            .collect();
        for position in positions.into_iter().rev() {
            match &node {
                Some(node) if !placed && position == first_position(children, name) => {
                    let indent = node_indent(children, position, block_indent.as_deref());
                    if !edit_in_place(&mut children.nodes_mut()[position], &indent) {
                        replace_node_at(children, position, node.clone());
                    }
                    placed = true;
                },
                _ => remove_node_at(children, position),
            }
        }
    }
    if let (Some(node), false) = (node, placed) {
        if let Some((block, indent)) = top_level_block(document, block_name, true) {
            let child_indent_text = child_indent(block, Some(&indent));
            push_node(block, node, &child_indent_text, Some(&indent));
        }
    }
}

fn first_position(document: &KdlDocument, name: &str) -> usize {
    document
        .nodes()
        .iter()
        .position(|n| node_name(n) == name)
        .unwrap_or(usize::MAX)
}

fn same_plugin_location(text: &str, location: &str) -> bool {
    text == location
        || RunPluginLocation::parse(text, None)
            .map(|parsed| parsed.display() == location)
            .unwrap_or(false)
}

fn is_single_argument(node: &KdlNode) -> bool {
    node.children().is_none() && node.entries().len() == 1 && node.entries()[0].name().is_none()
}

fn plugin_child_value(name: &str, old: Option<&KdlValue>, value: &str) -> KdlValue {
    if name == "cwd" {
        return KdlValue::String(value.to_owned());
    }
    match value.parse::<i64>() {
        Ok(number) if old.is_some_and(KdlValue::is_i64_value) && number.to_string() == value => {
            KdlValue::Base10(number)
        },
        _ => config_value(value),
    }
}

fn node_cwd(node: &KdlNode) -> Option<&str> {
    crate::kdl_get_string_property_or_child_value!(node, "cwd")
}

fn edit_plugin_children(node: &mut KdlNode, plugin: &PluginEntry, owner_indent: &str) -> bool {
    if node
        .entries()
        .iter()
        .any(|entry| property_name(entry) != Some("location"))
    {
        return false;
    }
    let Ok(configuration) = parse_plugin_user_configuration(node) else {
        return false;
    };
    let mut current = PluginUserConfiguration::new(configuration).inner().clone();
    let mut children = node.children().cloned().unwrap_or_default();
    let one_line = node.children().is_some() && !children.to_string().contains('\n');
    if children.get("location").is_some() {
        return false;
    }
    if let Some(cwd) = node_cwd(node) {
        current.insert("cwd".to_owned(), cwd.to_owned());
    }
    let mut wanted: BTreeMap<String, String> = plugin.configuration.iter().cloned().collect();
    if let Some(cwd) = &plugin.cwd {
        wanted.insert("cwd".to_owned(), cwd.clone());
    }
    let names: BTreeSet<String> = current.keys().chain(wanted.keys()).cloned().collect();
    let indent = child_indent(&children, Some(owner_indent));
    for name in names {
        let positions: Vec<usize> = children
            .nodes()
            .iter()
            .enumerate()
            .filter(|(_, child)| node_name(child) == name)
            .map(|(position, _)| position)
            .collect();
        let read_position = if name == "cwd" {
            positions.first()
        } else {
            positions.last()
        };
        match (wanted.get(&name), read_position) {
            (Some(value), _) if current.get(&name) == Some(value) => {},
            (Some(value), Some(&position)) => {
                let child = &mut children.nodes_mut()[position];
                if !is_single_argument(child) {
                    return false;
                }
                let value = plugin_child_value(&name, Some(child.entries()[0].value()), value);
                set_first_argument(child, value);
            },
            (Some(_), None) if one_line => return false,
            (Some(value), None) => {
                let mut child = KdlNode::new(name.as_str());
                child.push(KdlEntry::new(plugin_child_value(&name, None, value)));
                push_node(&mut children, child, &indent, Some(owner_indent));
            },
            (None, _) => remove_nodes_named(&mut children, &name),
        }
    }
    if node.children().is_none() && !children.nodes().is_empty() {
        node.set_before_children(" ");
    }
    if node.children().is_some() || !children.nodes().is_empty() {
        node.set_children(children);
    }
    true
}

fn edit_plugin_alias_in_place(node: &mut KdlNode, alias: &PluginAliasEntry, indent: &str) -> bool {
    let Some(location_changed) = node
        .get("location")
        .and_then(|entry| entry.value().as_string())
        .map(|location| !same_plugin_location(location, &alias.plugin.location))
    else {
        return false;
    };
    if !edit_plugin_children(node, &alias.plugin, indent) {
        return false;
    }
    if location_changed {
        set_property(
            node,
            "location",
            Some(KdlValue::String(alias.plugin.location.clone())),
        );
    }
    true
}

fn node_plugin_entry(node: &KdlNode, name_is_location: bool) -> PluginEntry {
    let location = if name_is_location {
        node_name(node).to_owned()
    } else {
        node.get("location")
            .and_then(|entry| entry.value().as_string())
            .unwrap_or("")
            .to_owned()
    };
    let mut entry = PluginEntry {
        location,
        cwd: None,
        configuration: vec![],
    };
    if let Some(children) = node.children() {
        for child in children.nodes() {
            let value = child
                .entries()
                .iter()
                .find(|entry| entry.name().is_none())
                .map(|entry| match entry.value() {
                    KdlValue::String(text) | KdlValue::RawString(text) => text.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            if node_name(child) == "cwd" {
                entry.cwd = Some(value);
            } else {
                entry
                    .configuration
                    .push((node_name(child).to_owned(), value));
            }
        }
    }
    entry.configuration.sort();
    entry
}

fn apply_load_plugins_edit(
    document: &mut KdlDocument,
    base: &[PluginEntry],
    edits: &[ListEdit<PluginEntry>],
) {
    let had_block = last_block_position(document, LOAD_PLUGINS).is_some();
    let Some((block, indent)) = top_level_block(document, LOAD_PLUGINS, true) else {
        return;
    };
    if !had_block {
        let child_indent_text = child_indent(block, Some(&indent));
        for entry in config_blocks(default_config(), false, None).load_plugins {
            push_node(
                block,
                load_plugin_node(&entry),
                &child_indent_text,
                Some(&indent),
            );
        }
    }
    let slots: Vec<Option<PluginEntry>> = block
        .nodes()
        .iter()
        .map(|node| Some(node_plugin_entry(node, true)))
        .collect();
    let rebased = rebased_list_edits(base, edits, slots, |entry: &PluginEntry| {
        entry.location.clone()
    });
    edit_node_list(
        block,
        Some(&indent),
        &rebased,
        |entry| Some(load_plugin_node(entry)),
        |node, entry, indent| {
            same_plugin_location(node_name(node), &entry.location)
                && edit_plugin_children(node, entry, indent)
        },
    );
}

fn apply_env_edit(document: &mut KdlDocument, name: &str, value: Option<&str>) {
    let existing = document.nodes_mut().iter_mut().rev().find_map(|block| {
        if node_name(block) != ENV {
            return None;
        }
        block.children_mut().as_mut().and_then(|children| {
            children
                .nodes_mut()
                .iter_mut()
                .find(|n| node_name(n) == name)
        })
    });
    match (existing, value) {
        (Some(node), Some(value)) => set_first_argument(node, KdlValue::String(value.to_owned())),
        (_, value) => set_named_node(
            document,
            ENV,
            name,
            value.map(|value| {
                env_node(&crate::data::EnvVarEntry {
                    name: name.to_owned(),
                    value: value.to_owned(),
                })
            }),
        ),
    }
    remove_empty_top_level_blocks(document, ENV);
}

fn menu_entry_of(node: &KdlNode) -> Option<MenuItemEntry> {
    ContextMenuConfig::entry_from_kdl(node, &Options::default())
        .ok()
        .map(|entry| menu_entries(&[entry], None).remove(0))
}

type MenuItemStatement = MenuStatement<MenuItemEntry>;

fn menu_key(entry: &MenuItemEntry) -> Option<String> {
    entry.label.clone()
}

fn menu_statement_of(node: &KdlNode) -> Option<MenuItemStatement> {
    match ContextMenuConfig::statement_from_kdl(node, &Options::default()).ok()? {
        MenuStatement::Remove(label) => Some(MenuStatement::Remove(label)),
        MenuStatement::Entry { entry, placement } => Some(MenuStatement::Entry {
            entry: menu_entries(&[entry], None).remove(0),
            placement,
        }),
    }
}

fn menu_statement_node(statement: &MenuItemStatement) -> Option<KdlNode> {
    match statement {
        MenuStatement::Remove(label) => {
            let mut node = KdlNode::new("remove");
            node.push(KdlEntry::new(KdlValue::String(label.clone())));
            Some(node)
        },
        MenuStatement::Entry { entry, placement } => {
            let mut node = menu_item_node(entry).ok()?;
            match placement {
                Some(MenuPlacement::After(label)) => {
                    node.push(KdlEntry::new_prop("after", KdlValue::String(label.clone())))
                },
                Some(MenuPlacement::Before(label)) => node.push(KdlEntry::new_prop(
                    "before",
                    KdlValue::String(label.clone()),
                )),
                None => {},
            }
            Some(node)
        },
    }
}

fn merge_menu_items(
    base: &[MenuItemEntry],
    statements: Vec<MenuItemStatement>,
) -> Vec<MenuItemEntry> {
    merge_menu_statements(base, statements, menu_key, true)
}

fn node_clears_defaults(node: &KdlNode) -> bool {
    node.get(CLEAR_DEFAULTS)
        .map(|entry| entry.value().as_bool() == Some(true))
        .unwrap_or(false)
}

fn context_menu_clears_everything(document: &KdlDocument) -> bool {
    document
        .nodes()
        .iter()
        .filter(|node| node_name(node) == CONTEXT_MENU)
        .any(node_clears_defaults)
}

fn section_statements(node: &KdlNode) -> Option<Vec<MenuItemStatement>> {
    match node.children() {
        Some(children) => children.nodes().iter().map(menu_statement_of).collect(),
        None => Some(vec![]),
    }
}

fn merged_section_base(section: &str, earlier: &[KdlNode]) -> Option<Vec<MenuItemEntry>> {
    let mut base = menu_section(&default_config().context_menu, section);
    for node in earlier {
        let statements = section_statements(node)?;
        base = if node_clears_defaults(node) {
            merge_menu_statements(&[], statements, menu_key, false)
        } else {
            merge_menu_items(&base, statements)
        };
    }
    Some(base)
}

fn has_duplicate_labels(entries: &[MenuItemEntry]) -> bool {
    let mut seen = BTreeSet::new();
    entries
        .iter()
        .filter_map(|entry| entry.label.as_deref())
        .any(|label| !seen.insert(label))
}

fn desired_menu_statements(
    base: &[MenuItemEntry],
    target: &[MenuItemEntry],
    existing: &[MenuItemStatement],
) -> Option<Vec<MenuItemStatement>> {
    if has_duplicate_labels(base) || has_duplicate_labels(target) {
        return None;
    }
    let base_labels: BTreeSet<&str> = base.iter().filter_map(|e| e.label.as_deref()).collect();
    let target_labels: BTreeSet<&str> = target.iter().filter_map(|e| e.label.as_deref()).collect();
    let mut free: Vec<MenuItemStatement> = base
        .iter()
        .filter_map(|entry| entry.label.as_deref())
        .filter(|label| !target_labels.contains(label))
        .map(|label| MenuStatement::Remove(label.to_owned()))
        .collect();
    let kept: Vec<&MenuItemEntry> = base
        .iter()
        .filter(|entry| {
            entry
                .label
                .as_deref()
                .map(|label| target_labels.contains(label))
                .unwrap_or(true)
        })
        .collect();
    let (n, m) = (kept.len(), target.len());
    let mut common = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            common[i][j] = if kept[i].label == target[j].label {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let mut kept_matched = vec![false; n];
    let mut placed = vec![false; m];
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if kept[i].label == target[j].label {
            kept_matched[i] = true;
            placed[j] = true;
            if kept[i] != &target[j] {
                free.push(MenuStatement::plain(target[j].clone()));
            }
            i += 1;
            j += 1;
        } else if common[i + 1][j] >= common[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    if kept
        .iter()
        .zip(kept_matched.iter())
        .any(|(entry, matched)| !matched && entry.label.is_none())
    {
        return None;
    }
    let mut ordered: Vec<MenuItemStatement> = vec![];
    while placed.iter().any(|done| !done) {
        let mut progressed = false;
        for j in 0..m {
            if placed[j] {
                continue;
            }
            let is_new = target[j]
                .label
                .as_deref()
                .map(|label| !base_labels.contains(label))
                .unwrap_or(true);
            let at_end =
                placed[..j].iter().all(|done| *done) && !placed[j + 1..].iter().any(|done| *done);
            let previous = if j > 0 && placed[j - 1] {
                target[j - 1].label.clone()
            } else {
                None
            };
            let next = if j + 1 < m && placed[j + 1] {
                target[j + 1].label.clone()
            } else {
                None
            };
            let placement = if is_new && at_end {
                Some(None)
            } else if let Some(label) = previous {
                Some(Some(MenuPlacement::After(label)))
            } else if let Some(label) = next {
                Some(Some(MenuPlacement::Before(label)))
            } else {
                None
            };
            if let Some(placement) = placement {
                ordered.push(MenuStatement::Entry {
                    entry: target[j].clone(),
                    placement,
                });
                placed[j] = true;
                progressed = true;
            }
        }
        if !progressed {
            return None;
        }
    }
    let mut result: Vec<MenuItemStatement> = vec![];
    let mut next_ordered = 0;
    for statement in existing {
        if let Some(position) = free.iter().position(|wanted| wanted == statement) {
            result.push(free.remove(position));
            continue;
        }
        if let Some(offset) = ordered[next_ordered..]
            .iter()
            .position(|wanted| wanted == statement)
        {
            result.extend(
                ordered[next_ordered..=next_ordered + offset]
                    .iter()
                    .cloned(),
            );
            next_ordered += offset + 1;
            continue;
        }
        if let MenuStatement::Remove(label) = statement {
            if !base_labels.contains(label.as_str())
                && !target_labels.contains(label.as_str())
                && !result.contains(statement)
            {
                result.push(statement.clone());
            }
        }
    }
    result.extend(free);
    result.extend(ordered.into_iter().skip(next_ordered));
    Some(result)
}

fn context_menu_section_node<'a>(
    document: &'a mut KdlDocument,
    section: &str,
) -> Option<(&'a mut KdlNode, String, Vec<KdlNode>)> {
    let (block, owner_indent) = top_level_block(document, CONTEXT_MENU, true)?;
    let position = match block
        .nodes()
        .iter()
        .rposition(|node| node_name(node) == section)
    {
        Some(position) => position,
        None => {
            let indent = child_indent(block, Some(&owner_indent));
            let mut node = KdlNode::new(section);
            node.set_children(KdlDocument::new());
            push_node(block, node, &indent, Some(&owner_indent));
            block.nodes().len() - 1
        },
    };
    let indent = node_indent(block, position, Some(&owner_indent));
    let earlier: Vec<KdlNode> = block.nodes()[..position]
        .iter()
        .filter(|node| node_name(node) == section)
        .cloned()
        .collect();
    let node = &mut block.nodes_mut()[position];
    if node.children().is_none() {
        node.set_children(KdlDocument::new());
    }
    Some((node, indent, earlier))
}

fn edited_list(base: &[MenuItemEntry], edits: &[ListEdit<MenuItemEntry>]) -> Vec<MenuItemEntry> {
    let mut list = base.to_vec();
    apply_list_edits(&mut list, edits);
    list
}

fn edit_merged_section(
    node: &mut KdlNode,
    indent: &str,
    section_base: &[MenuItemEntry],
    base: &[MenuItemEntry],
    edits: &[ListEdit<MenuItemEntry>],
) -> Result<(), Vec<MenuItemEntry>> {
    let Some(existing) = section_statements(node) else {
        return Err(edited_list(base, edits));
    };
    let current = merge_menu_items(section_base, existing.clone());
    let target = rebased_list(base, edits, &current, menu_key);
    if current == target {
        return Ok(());
    }
    let Some(desired) = desired_menu_statements(section_base, &target, &existing) else {
        return Err(target);
    };
    if merge_menu_items(section_base, desired.clone()) != target {
        return Err(target);
    }
    if existing.is_empty() && desired.len() > target.len() {
        return Err(target);
    }
    let statement_edits = list_edits(&existing, &desired);
    if let Some(children) = node.children_mut().as_mut() {
        apply_node_list_edits(
            children,
            Some(indent),
            &statement_edits,
            menu_statement_node,
        );
    }
    Ok(())
}

fn replace_section_items(node: &mut KdlNode, indent: &str, target: &[MenuItemEntry]) {
    set_property(node, CLEAR_DEFAULTS, Some(KdlValue::Bool(true)));
    let Some(children) = node.children_mut().as_mut() else {
        return;
    };
    let old: Vec<Option<MenuItemEntry>> = children
        .nodes()
        .iter()
        .map(|child| match menu_statement_of(child) {
            Some(MenuStatement::Entry {
                entry,
                placement: None,
            }) => Some(entry),
            _ => None,
        })
        .collect();
    let new: Vec<Option<MenuItemEntry>> = target.iter().cloned().map(Some).collect();
    let edits = list_edits(&old, &new);
    apply_node_list_edits(children, Some(indent), &edits, |entry| {
        entry.as_ref().and_then(|entry| menu_item_node(entry).ok())
    });
}

fn apply_context_menu_items(
    document: &mut KdlDocument,
    section: &str,
    base: &[MenuItemEntry],
    edits: &[ListEdit<MenuItemEntry>],
) {
    let clears_everything = context_menu_clears_everything(document);
    let Some((node, indent, earlier)) = context_menu_section_node(document, section) else {
        return;
    };
    if !clears_everything && !node_clears_defaults(node) {
        let outcome = match merged_section_base(section, &earlier) {
            Some(section_base) => edit_merged_section(node, &indent, &section_base, base, edits),
            None => Err(edited_list(base, edits)),
        };
        if let Err(target) = outcome {
            replace_section_items(node, &indent, &target);
        }
        return;
    }
    let Some(children) = node.children_mut().as_mut() else {
        return;
    };
    let slots: Vec<Option<MenuItemEntry>> = children.nodes().iter().map(menu_entry_of).collect();
    let rebased = rebased_list_edits(base, edits, slots, menu_key);
    apply_node_list_edits(children, Some(&indent), &rebased, |entry| {
        menu_item_node(entry).ok()
    });
}

fn apply_context_menu_defaults(
    document: &mut KdlDocument,
    section: &str,
    entries: &[MenuItemEntry],
) {
    if context_menu_clears_everything(document) {
        if let Some((node, indent, _)) = context_menu_section_node(document, section) {
            if let Some(children) = node.children_mut().as_mut() {
                rebuild_children(children, Some(&indent), entries, menu_entry_of, |entry| {
                    menu_item_node(entry).ok()
                });
            }
        }
        return;
    }
    for block in document.nodes_mut() {
        if node_name(block) != CONTEXT_MENU {
            continue;
        }
        if let Some(children) = block.children_mut().as_mut() {
            remove_nodes_named(children, section);
        }
    }
}

// As the parser reads a theme: its `terminal_colors` block says nothing of its format.
fn is_palette_theme(node: &KdlNode) -> bool {
    node.children()
        .map(|children| {
            let declarations: Vec<&KdlNode> = children
                .nodes()
                .iter()
                .filter(|child| node_name(child) != TERMINAL_COLOURS)
                .collect();
            children.nodes().is_empty()
                || (!declarations.is_empty()
                    && declarations
                        .iter()
                        .all(|child| PALETTE_COLOURS.contains(&node_name(child))))
        })
        .unwrap_or(false)
}

fn style_declaration_node(theme: &ThemeEntry, style: &str) -> Option<KdlNode> {
    theme_node(theme).children().and_then(|children| {
        children
            .nodes()
            .iter()
            .find(|node| node_name(node) == style)
            .cloned()
    })
}

fn colour_node(theme: &ThemeEntry, style: &str, component: &str) -> Option<KdlNode> {
    style_declaration_node(theme, style)?
        .children()?
        .nodes()
        .iter()
        .find(|node| node_name(node) == component)
        .cloned()
}

// The theme's node in the file and where it is, when a colour edit changes
// colours inside it rather than writing the whole theme.
fn theme_for_colours<'a>(
    document: &'a KdlDocument,
    name: &str,
) -> Option<(&'a KdlNode, usize, usize)> {
    let (theme, block, position) =
        document
            .nodes()
            .iter()
            .enumerate()
            .rev()
            .find_map(|(block, node)| {
                if node_name(node) != THEMES {
                    return None;
                }
                let themes = node.children()?.nodes();
                let position = themes.iter().rposition(|n| node_name(n) == name)?;
                Some((&themes[position], block, position))
            })?;
    (!is_palette_theme(theme) && theme.children().is_some()).then_some((theme, block, position))
}

fn theme_styles_in_file(document: &KdlDocument, name: &str) -> Option<BTreeSet<String>> {
    let (theme, _, _) = theme_for_colours(document, name)?;
    let styles = theme.children()?.nodes();
    Some(
        styles
            .iter()
            .map(|style| node_name(style).to_owned())
            .collect(),
    )
}

fn apply_theme_colours(
    document: &mut KdlDocument,
    name: &str,
    theme: &ThemeEntry,
    slots: &[(&'static str, &'static str)],
) {
    let Some((_, block, position)) = theme_for_colours(document, name) else {
        set_named_node(document, THEMES, name, Some(theme_node(theme)));
        return;
    };
    let Some(themes) = document.nodes_mut()[block].children_mut().as_mut() else {
        return;
    };
    let theme_node_in_file = &mut themes.nodes_mut()[position];
    let theme_indent = indent_of_leading(theme_node_in_file.leading()).unwrap_or_default();
    let Some(styles) = theme_node_in_file.children_mut().as_mut() else {
        return;
    };
    let styles_indent = child_indent(styles, Some(&theme_indent));
    let mut handled_styles: BTreeSet<&str> = BTreeSet::new();
    for (style, component) in slots {
        if handled_styles.contains(style) {
            continue;
        }
        let style_position = styles.nodes().iter().position(|n| node_name(n) == *style);
        let replacement = style_declaration_node(theme, style);
        match (style_position, replacement) {
            (None, Some(node)) => {
                push_node(styles, node, &styles_indent, Some(&theme_indent));
                handled_styles.insert(*style);
            },
            (Some(position), None) => {
                remove_node_at(styles, position);
                handled_styles.insert(*style);
            },
            (Some(position), Some(_)) => {
                let style_indent = node_indent(styles, position, Some(&theme_indent));
                let style_node = &mut styles.nodes_mut()[position];
                if style_node.children().is_none() {
                    style_node.set_children(KdlDocument::new());
                }
                let Some(components) = style_node.children_mut().as_mut() else {
                    continue;
                };
                let existing_position = components
                    .nodes()
                    .iter()
                    .position(|n| node_name(n) == *component);
                // Only a terminal colour can be unset on its own; a style sets all its colours.
                let Some(new_colour) = colour_node(theme, style, component) else {
                    if let Some(position) = existing_position {
                        remove_node_at(components, position);
                    }
                    continue;
                };
                match existing_position.map(|position| &mut components.nodes_mut()[position]) {
                    Some(existing) => {
                        let first_entry = existing.entries().first().cloned();
                        existing.clear_entries();
                        for (index, entry) in new_colour.entries().iter().enumerate() {
                            let mut entry = entry.clone();
                            if index == 0 {
                                if let Some(leading) =
                                    first_entry.as_ref().and_then(|e| e.leading())
                                {
                                    entry.set_leading(leading.to_owned());
                                }
                            }
                            existing.push(entry);
                        }
                    },
                    None => {
                        let component_indent = child_indent(components, Some(&style_indent));
                        push_node(
                            components,
                            new_colour,
                            &component_indent,
                            Some(&style_indent),
                        );
                    },
                }
            },
            (None, None) => {},
        }
    }
}

fn apply_theme_edit(document: &mut KdlDocument, name: &str, theme: Option<&ThemeEntry>) {
    set_named_node(document, THEMES, name, theme.map(theme_node));
    remove_empty_top_level_blocks(document, THEMES);
}

fn apply_mousebinds_edit(document: &mut KdlDocument, text: Option<&str>) {
    let new_node = text
        .and_then(|text| text.parse::<KdlDocument>().ok())
        .and_then(|parsed| parsed.nodes().first().cloned());
    let position = document
        .nodes()
        .iter()
        .position(|node| node_name(node) == MOUSEBINDS);
    match (position, new_node) {
        (Some(position), Some(mut node)) => {
            let existing = &document.nodes()[position];
            node.set_leading(existing.leading().unwrap_or("").to_owned());
            node.set_trailing(existing.trailing().unwrap_or("\n").to_owned());
            document.nodes_mut()[position] = node;
            while let Some(extra) = document
                .nodes()
                .iter()
                .enumerate()
                .skip(position + 1)
                .find(|(_, node)| node_name(node) == MOUSEBINDS)
                .map(|(index, _)| index)
            {
                remove_node_at(document, extra);
            }
        },
        (None, Some(node)) => push_node(document, node, "", None),
        (_, None) => remove_nodes_named(document, MOUSEBINDS),
    }
}

fn apply_block_edit(document: &mut KdlDocument, edit: &ConfigEdit) {
    match edit {
        ConfigEdit::MousebindsBlock(text) => apply_mousebinds_edit(document, text.as_deref()),
        ConfigEdit::PluginAlias { name, alias } => edit_named_node(
            document,
            PLUGINS,
            name,
            alias.as_ref().map(plugin_alias_node),
            |node, indent| {
                alias
                    .as_ref()
                    .is_some_and(|alias| edit_plugin_alias_in_place(node, alias, indent))
            },
        ),
        ConfigEdit::LoadPlugins { base, edits } => apply_load_plugins_edit(document, base, edits),
        ConfigEdit::EnvVar { name, value } => apply_env_edit(document, name, value.as_deref()),
        ConfigEdit::ContextMenuItems {
            section,
            base,
            edits,
        } => apply_context_menu_items(document, section, base, edits),
        ConfigEdit::ContextMenuDefaults { section, entries } => {
            apply_context_menu_defaults(document, section, entries)
        },
        ConfigEdit::Theme { name, theme } => apply_theme_edit(document, name, theme.as_ref()),
        ConfigEdit::ThemeColours { name, theme, slots } => {
            apply_theme_colours(document, name, theme, slots)
        },
        _ => {},
    }
}

pub fn apply_edits(
    file_contents: Option<&str>,
    edits: &[ConfigEdit],
    runtime: &Config,
) -> Result<String, String> {
    let preset = if edits
        .iter()
        .any(|edit| matches!(edit, ConfigEdit::Key { .. }))
    {
        runtime.preset_keybinds()
    } else {
        Keybinds::default()
    };
    let targets = KeyTargets {
        runtime: &runtime.keybinds_layers.user.changes,
        preset: &preset,
    };
    let mut document: KdlDocument = match file_contents {
        Some(text) if !text.trim().is_empty() => text
            .parse()
            .map_err(|e: kdl::KdlError| format!("The config file could not be read: {}", e))?,
        Some(text) => {
            let mut document = KdlDocument::new();
            document.set_leading("");
            document.set_trailing(text.to_owned());
            document
        },
        None => KdlDocument::new(),
    };
    for edit in edits {
        match edit {
            ConfigEdit::SetSetting { key, values } => {
                set_setting(&mut document, *key, values.clone())
            },
            ConfigEdit::RemoveSetting(key) => remove_setting(&mut document, *key),
            ConfigEdit::KeybindsAttribute { .. }
            | ConfigEdit::KeybindsClearDefaults(_)
            | ConfigEdit::ModeClearDefaults(_)
            | ConfigEdit::Key { .. } => apply_keybinds_edit(&mut document, edit, &targets),
            _ => apply_block_edit(&mut document, edit),
        }
    }
    Ok(document.to_string())
}

fn normalized_keybinds(selection: &KeybindsSelection, options: &Options) -> KeybindsSelection {
    match selection.to_kdl() {
        Some(node) => {
            let text = node.to_string();
            text.parse::<KdlDocument>()
                .ok()
                .and_then(|document| document.get(KEYBINDS).cloned())
                .and_then(|node| KeybindsSelection::from_kdl(&node, options).ok())
                .unwrap_or_else(|| selection.clone())
        },
        None => KeybindsSelection::default(),
    }
}

pub fn parse_saved_file(file_contents: &str, runtime: &Config) -> Result<Config, String> {
    let defaults = Config::from_default_assets().map_err(|e| e.to_string())?;
    let mut parsed = Config::from_kdl(file_contents, Some(defaults)).map_err(|e| e.to_string())?;
    parsed.keybinds_layers.config_dir = runtime.keybinds_layers.config_dir.clone();
    parsed.keybinds_layers.keybinds_dir_override =
        runtime.keybinds_layers.keybinds_dir_override.clone();
    parsed.resolve_keybinds();
    Ok(parsed)
}

fn keybinds_equivalent(
    read_back: &KeybindsSelection,
    expected: &KeybindsSelection,
    preset: &Keybinds,
) -> bool {
    if read_back.preset != expected.preset
        || read_back.primary != expected.primary
        || read_back.secondary != expected.secondary
        || read_back.unlock != expected.unlock
        || read_back.changes.clear_defaults != expected.changes.clear_defaults
    {
        return false;
    }
    let (read_back, expected) = (&read_back.changes, &expected.changes);
    let modes: BTreeSet<InputMode> = read_back
        .modes
        .keys()
        .chain(expected.modes.keys())
        .copied()
        .collect();
    modes.into_iter().all(|mode| {
        if mode_is_cleared(read_back, mode) != mode_is_cleared(expected, mode) {
            return false;
        }
        let keys: BTreeSet<KeyWithModifier> = [read_back, expected]
            .iter()
            .filter_map(|changes| changes.modes.get(&mode))
            .flat_map(|mode_changes| {
                mode_changes
                    .bind
                    .keys()
                    .chain(mode_changes.unbind.iter())
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .collect();
        keys.iter().all(|key| {
            effective_key_actions(read_back, preset, mode, key)
                == effective_key_actions(expected, preset, mode, key)
        })
    })
}

pub fn written_file_matches(
    file_contents: &str,
    runtime: &Config,
    edits: &[ConfigEdit],
) -> Result<(), String> {
    let parsed = parse_saved_file(file_contents, runtime)?;
    for edit in edits {
        block_edit_reads_back(&parsed, runtime, edit)?;
    }
    for key in edited_settings(edits) {
        if key.is_block() && key != SettingKey::Keybinds {
            continue;
        }
        if key == SettingKey::Keybinds {
            let expected = normalized_keybinds(&runtime.keybinds_layers.user, &parsed.options);
            if parsed.keybinds_layers.user != expected
                && !keybinds_equivalent(
                    &parsed.keybinds_layers.user,
                    &expected,
                    &runtime.preset_keybinds(),
                )
            {
                return Err("the keybindings read back differ from the ones saved".to_owned());
            }
        } else if setting_value(&parsed, key) != setting_value(runtime, key) {
            return Err(format!("{} reads back differently", key));
        }
    }
    Ok(())
}

fn config_file_theme_colours(config: &Config, name: &str) -> Option<(Vec<String>, Vec<String>)> {
    config
        .themes
        .get_theme(name)
        .filter(|theme| !theme.sourced_from_external_file)
        .map(|theme| {
            (
                styling_colours(&theme.palette),
                terminal_colour_texts(theme.terminal_colors.as_ref()),
            )
        })
}

fn block_edit_reads_back(
    parsed: &Config,
    runtime: &Config,
    edit: &ConfigEdit,
) -> Result<(), String> {
    let matches = match edit {
        ConfigEdit::PluginAlias { name, .. } => {
            parsed.plugins.aliases.get(name) == runtime.plugins.aliases.get(name)
        },
        ConfigEdit::LoadPlugins { .. } => {
            config_blocks(parsed, false, None).load_plugins
                == config_blocks(runtime, false, None).load_plugins
        },
        ConfigEdit::EnvVar { name, .. } => {
            parsed.env.inner().get(name) == runtime.env.inner().get(name)
        },
        ConfigEdit::ContextMenuItems { section, .. }
        | ConfigEdit::ContextMenuDefaults { section, .. } => {
            menu_section(&parsed.context_menu, section)
                == menu_section(&runtime.context_menu, section)
        },
        ConfigEdit::Theme { name, .. } | ConfigEdit::ThemeColours { name, .. } => {
            config_file_theme_colours(parsed, name) == config_file_theme_colours(runtime, name)
        },
        ConfigEdit::MousebindsBlock(_) => {
            parsed.keybinds_layers.user_mouse == runtime.keybinds_layers.user_mouse
        },
        _ => true,
    };
    if matches {
        Ok(())
    } else {
        Err(format!(
            "{:?} reads back differently",
            edited_settings(&[edit.clone()])
        ))
    }
}

fn copy_block_edit(new_saved: &mut Config, runtime: &Config, edit: &ConfigEdit) {
    match edit {
        ConfigEdit::PluginAlias { name, .. } => match runtime.plugins.aliases.get(name) {
            Some(alias) => {
                new_saved
                    .plugins
                    .aliases
                    .insert(name.clone(), alias.clone());
            },
            None => {
                new_saved.plugins.aliases.remove(name);
            },
        },
        ConfigEdit::LoadPlugins { .. } => {
            new_saved.background_plugins = runtime.background_plugins.clone()
        },
        ConfigEdit::EnvVar { name, .. } => {
            let mut env = new_saved.env.inner().clone();
            match runtime.env.inner().get(name) {
                Some(value) => env.insert(name.clone(), value.clone()),
                None => env.remove(name),
            };
            new_saved.env = crate::envs::EnvironmentVariables::from_data(env);
        },
        ConfigEdit::ContextMenuItems { section, .. }
        | ConfigEdit::ContextMenuDefaults { section, .. } => {
            if let (Some(target), Some(source)) = (
                new_saved.context_menu.section_mut(section),
                runtime.context_menu.section(section),
            ) {
                *target = source.clone();
            }
        },
        ConfigEdit::Theme { name, .. } | ConfigEdit::ThemeColours { name, .. } => {
            match runtime.themes.get_theme(name) {
                Some(theme) => new_saved.themes.insert(name.clone(), theme.clone()),
                None => {
                    new_saved.themes.remove(name);
                },
            }
        },
        ConfigEdit::MousebindsBlock(_) => {
            new_saved.keybinds_layers.user_mouse = runtime.keybinds_layers.user_mouse.clone();
            new_saved.resolve_keybinds();
        },
        _ => {},
    }
}

pub fn saved_config_after_edits(saved: &Config, runtime: &Config, edits: &[ConfigEdit]) -> Config {
    let mut new_saved = saved.clone();
    for key in edited_settings(edits) {
        if !key.is_block() || key == SettingKey::Keybinds {
            copy_setting(&mut new_saved, runtime, key);
        }
    }
    for edit in edits {
        copy_block_edit(&mut new_saved, runtime, edit);
    }
    new_saved
}

pub fn set_keybinding_preset_in(path: &Path, preset: &str) -> Result<(), String> {
    let current = read_config_file(path)
        .map_err(|e| format!("{} could not be read: {}", path.display(), e))?;
    let edits = [ConfigEdit::KeybindsAttribute {
        name: "preset",
        value: Some(preset.to_owned()),
    }];
    let new_contents = apply_edits(current.as_deref(), &edits, &Config::default())?;
    if let Some(current) = current.as_deref() {
        back_up(path, current)
            .map_err(|backup| format!("{} could not be written", backup.display()))?;
    }
    std::fs::write(path, new_contents.as_bytes())
        .map_err(|e| format!("{} could not be written: {}", path.display(), e))
}

pub fn read_config_file(path: &Path) -> Result<Option<String>, std::io::Error> {
    match std::fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn restore_previous_file(path: &Path, previous: Option<&str>) {
    let restored = match previous {
        Some(contents) => std::fs::write(path, contents),
        None => std::fs::remove_file(path),
    };
    if let Err(e) = restored {
        log::error!("Failed to restore {}: {}", path.display(), e);
    }
}

fn back_up(path: &Path, contents: &str) -> Result<(), PathBuf> {
    let backup_path = Config::backup_file_path(path);
    std::fs::write(&backup_path, contents).map_err(|e| {
        log::error!("Failed to back up {}: {}", path.display(), e);
        backup_path.clone()
    })?;
    match std::fs::read_to_string(&backup_path) {
        Ok(backed_up) if backed_up == contents => Ok(()),
        _ => Err(backup_path),
    }
}

const LEGACY_BACKUP_HEADER: &str = "THE PREVIOUS FILE AT THIS LOCATION WAS COPIED TO: ";

fn legacy_header_line(contents: &str, backup_path: &Path) -> Option<String> {
    let backup = backup_path.display().to_string();
    contents
        .lines()
        .find(|line| {
            line.split_once(LEGACY_BACKUP_HEADER)
                .map(|(_, named)| named.trim_end() == backup)
                .unwrap_or(false)
        })
        .map(|line| line.to_owned())
}

fn free_numbered_backup_path(backup_path: &Path) -> Option<PathBuf> {
    let name = backup_path.file_name()?.to_str()?.to_owned();
    (1..1000)
        .map(|number| backup_path.with_file_name(format!("{}.{}", name, number)))
        .find(|candidate| !candidate.exists())
}

fn keep_legacy_backup(
    path: &Path,
    current: &str,
    new_contents: &mut String,
) -> Result<Option<PathBuf>, PathBuf> {
    let backup_path = Config::backup_file_path(path);
    if !backup_path.exists() {
        return Ok(None);
    }
    let Some(header_line) = legacy_header_line(current, &backup_path) else {
        return Ok(None);
    };
    let Some(moved_to) = free_numbered_backup_path(&backup_path) else {
        return Err(backup_path);
    };
    if let Err(e) = std::fs::rename(&backup_path, &moved_to) {
        log::error!(
            "Failed to move {} to {}: {}",
            backup_path.display(),
            moved_to.display(),
            e
        );
        return Err(backup_path);
    }
    let new_header_line = header_line.replacen(
        &backup_path.display().to_string(),
        &moved_to.display().to_string(),
        1,
    );
    *new_contents = new_contents.replacen(&header_line, &new_header_line, 1);
    Ok(Some(moved_to))
}

fn restore_legacy_backup(path: &Path, moved_to: Option<&Path>) {
    if let Some(moved_to) = moved_to {
        if let Err(e) = std::fs::rename(moved_to, Config::backup_file_path(path)) {
            log::error!("Failed to restore {}: {}", moved_to.display(), e);
        }
    }
}

fn plugin_from_entry(
    entry: &PluginEntry,
    sources: &[&Config],
) -> Option<crate::input::layout::RunPluginOrAlias> {
    sources
        .iter()
        .flat_map(|config| config.background_plugins.iter())
        .find(|plugin| &load_plugin_entry(plugin) == entry)
        .cloned()
}

fn menu_entry_from_item(
    item: &MenuItemEntry,
    section: &str,
    sources: &[&Config],
) -> Option<crate::data::ContextMenuEntry> {
    sources
        .iter()
        .filter_map(|config| config.context_menu.section(section))
        .flat_map(|entries| entries.iter())
        .find(|entry| &menu_entries(std::slice::from_ref(*entry), None)[0] == item)
        .cloned()
}

// The session's theme with the colours the file holds once a colour edit is
// written. The edit writes single colours inside the styles the file's theme
// declares, and a whole style it lacks; the file keeps its other colours. The
// `terminal_colors` block is edited the same way.
fn rebased_theme(
    current: &Config,
    runtime: &Config,
    name: &str,
    theme: &ThemeEntry,
    slots: &[(&'static str, &'static str)],
    styles_in_file: &BTreeSet<String>,
) -> Option<Theme> {
    let theme_in_file = current.themes.get_theme(name)?;
    let in_file = &theme_in_file.palette;
    let mut rebased = runtime.themes.get_theme(name)?.clone();
    let whole_styles: BTreeSet<&str> = slots
        .iter()
        .map(|(style, _)| *style)
        .filter(|style| {
            !styles_in_file.contains(*style) || style_declaration_node(theme, style).is_none()
        })
        .collect();
    for (style, component) in theme_slots() {
        if whole_styles.contains(style) || slots.contains(&(style, component)) {
            continue;
        }
        let colour = slot_colour(in_file, style, component);
        if colour != slot_colour(&rebased.palette, style, component) {
            match colour {
                Some(colour) => set_slot_colour(&mut rebased.palette, style, component, colour),
                None => copy_style(&mut rebased.palette, in_file, style),
            }
        }
    }
    let edited_terminal_colours: Vec<usize> = terminal_colour_slots()
        .iter()
        .enumerate()
        .filter(|(_, slot)| slots.contains(slot))
        .map(|(index, _)| index)
        .collect();
    if edited_terminal_colours.is_empty() {
        rebased.terminal_colors = theme_in_file.terminal_colors;
    } else if !whole_styles.contains(TERMINAL_COLOURS) {
        let mut table = theme_in_file.terminal_colors.unwrap_or_default();
        let from_session = rebased.terminal_colors.unwrap_or_default();
        for index in edited_terminal_colours {
            match from_session.get(index) {
                Some(colour) => table.set(index, colour),
                None => table.unset(index),
            }
        }
        rebased.terminal_colors = Some(table);
    }
    Some(rebased)
}

// The config the file should read as once these edits are written to it.
pub fn rebased_expected_config(
    file_contents: &str,
    runtime: &Config,
    edits: &[ConfigEdit],
) -> Result<Config, String> {
    let current = parse_saved_file(file_contents, runtime)?;
    let document: KdlDocument = file_contents
        .parse()
        .map_err(|e: kdl::KdlError| e.to_string())?;
    let mut expected = current.clone();
    for key in edited_settings(edits) {
        if !key.is_block() {
            copy_setting(&mut expected, runtime, key);
        }
    }
    let whole_keybinds = edits.iter().any(|edit| {
        matches!(
            edit,
            ConfigEdit::KeybindsAttribute { .. }
                | ConfigEdit::KeybindsClearDefaults(_)
                | ConfigEdit::ModeClearDefaults(_)
        )
    });
    if whole_keybinds {
        copy_setting(&mut expected, runtime, SettingKey::Keybinds);
    }
    let sources = [runtime, &current];
    for edit in edits {
        match edit {
            ConfigEdit::Key { mode, key, .. } => {
                if whole_keybinds {
                    continue;
                }
                let changes = &mut expected.keybinds_layers.user.changes;
                match key_state(&runtime.keybinds_layers.user.changes, *mode, key) {
                    KeyState::Bound(actions) => changes.bind(*mode, key.clone(), actions),
                    KeyState::Unbound => changes.unbind(*mode, key.clone()),
                    KeyState::Untouched => {
                        if let Some(mode_changes) = changes.modes.get_mut(mode) {
                            mode_changes.bind.remove(key);
                            mode_changes.unbind.remove(key);
                            if mode_changes.is_empty() {
                                changes.modes.remove(mode);
                            }
                        }
                    },
                }
            },
            ConfigEdit::LoadPlugins { base, edits } => {
                let current_entries = config_blocks(&current, false, None).load_plugins;
                let entries = rebased_list(base, edits, &current_entries, |entry: &PluginEntry| {
                    entry.location.clone()
                });
                expected.background_plugins = entries
                    .iter()
                    .filter_map(|entry| plugin_from_entry(entry, &sources))
                    .collect();
            },
            ConfigEdit::ContextMenuItems {
                section,
                base,
                edits,
            } => {
                let current_items = menu_section(&current.context_menu, section);
                let items = rebased_list(base, edits, &current_items, menu_key);
                let entries: Vec<crate::data::ContextMenuEntry> = items
                    .iter()
                    .filter_map(|item| menu_entry_from_item(item, section, &sources))
                    .collect();
                if let Some(target) = expected.context_menu.section_mut(section) {
                    *target = entries;
                }
            },
            ConfigEdit::ThemeColours { name, theme, slots } => {
                let rebased = theme_styles_in_file(&document, name).and_then(|styles| {
                    rebased_theme(&current, runtime, name, theme, slots, &styles)
                });
                match rebased {
                    Some(rebased) => expected.themes.insert(name.clone(), rebased),
                    None => copy_block_edit(&mut expected, runtime, edit),
                }
            },
            other => copy_block_edit(&mut expected, runtime, other),
        }
    }
    Ok(expected)
}

pub fn save_config_in_place(
    path: &Path,
    last_read: Option<&str>,
    saved: &Config,
    base: &Config,
    target: &Config,
    overwrite: bool,
) -> SaveOutcome {
    let current = match read_config_file(path) {
        Ok(current) => current,
        Err(e) => {
            log::error!("Failed to read {}: {}", path.display(), e);
            return SaveOutcome::Failed(Some(path.to_path_buf()));
        },
    };
    let changed_outside = current.as_deref() != last_read;
    if !overwrite && changed_outside {
        return SaveOutcome::ChangedOutside;
    }
    let edits = edits_between(base, target);
    if edits.is_empty() {
        return SaveOutcome::Written {
            file_contents: current,
            saved_config: saved.clone(),
            changed_outside,
        };
    }
    let mut new_contents = match apply_edits(current.as_deref(), &edits, target) {
        Ok(new_contents) => new_contents,
        Err(e) => {
            log::error!("Failed to edit {}: {}", path.display(), e);
            return SaveOutcome::Failed(None);
        },
    };
    let expected = match rebased_expected_config(current.as_deref().unwrap_or(""), target, &edits) {
        Ok(expected) => expected,
        Err(e) => {
            log::error!("{} could not be read as a config: {}", path.display(), e);
            target.clone()
        },
    };
    let mut legacy_backup = None;
    if let Some(current) = current.as_deref() {
        legacy_backup = match keep_legacy_backup(path, current, &mut new_contents) {
            Ok(moved_to) => moved_to,
            Err(backup_path) => return SaveOutcome::Failed(Some(backup_path)),
        };
        if let Err(backup_path) = back_up(path, current) {
            restore_legacy_backup(path, legacy_backup.as_deref());
            return SaveOutcome::Failed(Some(backup_path));
        }
    }
    if let Err(e) = std::fs::write(path, new_contents.as_bytes()) {
        log::error!("Failed to write {}: {}", path.display(), e);
        restore_previous_file(path, current.as_deref());
        restore_legacy_backup(path, legacy_backup.as_deref());
        return SaveOutcome::Failed(Some(path.to_path_buf()));
    }
    let check = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|written| {
            if written != new_contents {
                return Err("the file read back differs from what was written".to_owned());
            }
            written_file_matches(&written, &expected, &edits)
        });
    if let Err(e) = check {
        log::error!("The saved config did not read back correctly: {}", e);
        restore_previous_file(path, current.as_deref());
        restore_legacy_backup(path, legacy_backup.as_deref());
        return SaveOutcome::Failed(Some(path.to_path_buf()));
    }
    SaveOutcome::Written {
        file_contents: Some(new_contents),
        saved_config: saved_config_after_edits(saved, &expected, &edits),
        changed_outside,
    }
}

#[cfg(test)]
#[path = "./unit/config_file_edit_test.rs"]
mod config_file_edit_test;

#[cfg(test)]
mod keybinding_preset_file_tests {
    use super::*;

    #[test]
    fn the_keybinding_preset_is_written_and_the_rest_of_the_file_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.kdl");
        std::fs::write(&path, "// my notes\ntheme \"dracula\"\n").unwrap();
        set_keybinding_preset_in(&path, "unlock-first").unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("// my notes"), "{}", written);
        assert!(written.contains("theme \"dracula\""), "{}", written);
        assert!(
            written.contains("keybinds preset=\"unlock-first\""),
            "{}",
            written
        );
        set_keybinding_preset_in(&path, "default").unwrap();
        let rewritten = std::fs::read_to_string(&path).unwrap();
        assert!(
            rewritten.contains("keybinds preset=\"default\""),
            "{}",
            rewritten
        );
        assert!(!rewritten.contains("unlock-first"), "{}", rewritten);
    }
}
