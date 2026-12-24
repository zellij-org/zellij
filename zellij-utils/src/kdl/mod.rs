mod kdl_layout_parser;
use crate::data::ClientId;
use crate::data::{
    BareKey, BorderStyleOverride, Direction, FloatingPaneCoordinates, InputMode, KeyWithModifier,
    LayoutInfo, LayoutMetadata, LineStyle, MouseTarget, MouseTrigger, MultiplayerColors, Palette,
    PaletteColor, PaneId, PaneInfo, PaneManifest, PermissionType, Resize, SessionInfo,
    StyleDeclaration, Styling, TabInfo, ThemeHue, WebSharing, DEFAULT_STYLES,
};
use crate::data::{
    ClickedPaneAction, ClickedTabAction, ContextMenuAction, ContextMenuEntry, HiddenBars,
    TAB_POSITION_END,
};
use crate::envs::EnvironmentVariables;
use crate::home::{find_default_config_dir, get_layout_dir};
use crate::input::config::{Config, ConfigError, KdlError};
use crate::input::context_menu::{
    context_menu_statements_against, merge_context_menu_entries, ContextMenuConfig, MenuPlacement,
    MenuStatement, CONTEXT_MENU_SECTIONS,
};
use crate::input::keybind_presets::{
    BindChanges, KeybindChanges, KeybindsLayer, KeybindsSelection, MousebindChanges,
};
use crate::input::keybinds::Keybinds;
use crate::input::layout::{
    Layout, PercentOrFixed, PluginUserConfiguration, RunPlugin, RunPluginOrAlias, TabLayoutInfo,
};
use crate::input::mousebinds::{MouseBehaviour, MouseBinding, MouseBindingKind};
use crate::input::options::{
    Clipboard, OnForceClose, Options, PaneFrameStyle, StackListOrientation, DEFAULT_WORD_SEPARATORS,
};
use crate::input::permission::{GrantedPermission, PermissionCache};
use crate::input::plugins::PluginAliases;
use crate::input::session_suggestions::SessionSuggestionsConfig;
use crate::input::terminal::TerminalConfig;
use crate::input::theme::{
    FrameConfig, TerminalColors, Theme, Themes, UiConfig, TERMINAL_COLOR_NAMES,
};
use crate::input::web_client::WebClientConfig;
use kdl_layout_parser::KdlLayoutParser;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use strum::IntoEnumIterator;
use uuid::Uuid;

use miette::NamedSource;

use kdl::{KdlDocument, KdlEntry, KdlNode, KdlValue};

use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use crate::input::actions::{Action, SearchDirection, SearchOption};
use crate::input::command::RunCommandAction;

#[macro_export]
macro_rules! parse_kdl_action_arguments {
    ( $action_name:expr, $action_arguments:expr, $action_node:expr ) => {{
        $crate::kdl::action_without_arguments(
            $action_name,
            !$action_arguments.is_empty(),
            $action_node,
        )
    }};
}

#[inline(never)]
pub fn action_without_arguments(
    action_name: &str,
    has_arguments: bool,
    action_node: &KdlNode,
) -> Result<Action, ConfigError> {
    if has_arguments {
        return Err(ConfigError::new_kdl_error(
            format!("Action '{}' must have arguments", action_name),
            action_node.span().offset(),
            action_node.span().len(),
        ));
    }
    match action_name {
        "Quit" => Ok(Action::Quit),
        "FocusNextPane" => Ok(Action::FocusNextPane),
        "FocusPreviousPane" => Ok(Action::FocusPreviousPane),
        "FocusLastPane" => Ok(Action::FocusLastPane),
        "FocusHostSession" => Ok(Action::FocusHostSession),
        "FocusGuestSession" => Ok(Action::FocusGuestSession),
        "ToggleHostFullscreen" => Ok(Action::ToggleHostFullscreen),
        "SwitchFocus" => Ok(Action::SwitchFocus),
        "EditScrollback" => Ok(Action::EditScrollback { ansi: false }),
        "ScrollUp" => Ok(Action::ScrollUp),
        "ScrollDown" => Ok(Action::ScrollDown),
        "ScrollToBottom" => Ok(Action::ScrollToBottom),
        "ScrollToTop" => Ok(Action::ScrollToTop),
        "ScrollToPreviousPrompt" => Ok(Action::ScrollToPreviousPrompt),
        "ScrollToNextPrompt" => Ok(Action::ScrollToNextPrompt),
        "SelectCommandAtScrollPosition" => Ok(Action::SelectCommandAtScrollPosition),
        "CopyLastCommandOutput" => Ok(Action::CopyLastCommandOutput),
        "PageScrollUp" => Ok(Action::PageScrollUp),
        "PageScrollDown" => Ok(Action::PageScrollDown),
        "HalfPageScrollUp" => Ok(Action::HalfPageScrollUp),
        "HalfPageScrollDown" => Ok(Action::HalfPageScrollDown),
        "ToggleFocusFullscreen" => Ok(Action::ToggleFocusFullscreen),
        "ToggleFocusNoUiFullscreen" => Ok(Action::ToggleFocusNoUiFullscreen),
        "TogglePaneFrames" => Ok(Action::TogglePaneFrames),
        "ToggleStackListOrientation" => Ok(Action::ToggleStackListOrientation),
        "ToggleActiveSyncTab" => Ok(Action::ToggleActiveSyncTab),
        "TogglePaneEmbedOrFloating" => Ok(Action::TogglePaneEmbedOrFloating),
        "ToggleFloatingPanes" => Ok(Action::ToggleFloatingPanes),
        "ShowFloatingPanes" => Ok(Action::ShowFloatingPanes { tab_id: None }),
        "HideFloatingPanes" => Ok(Action::HideFloatingPanes { tab_id: None }),
        "ToggleBars" => Ok(Action::ToggleBars { bars: vec![] }),
        "HideBars" => Ok(Action::HideBars { bars: vec![] }),
        "ShowBars" => Ok(Action::ShowBars),
        "CloseFocus" => Ok(Action::CloseFocus),
        "UndoRenamePane" => Ok(Action::UndoRenamePane),
        "NoOp" => Ok(Action::NoOp),
        "GoToNextTab" => Ok(Action::GoToNextTab),
        "GoToPreviousTab" => Ok(Action::GoToPreviousTab),
        "CloseTab" => Ok(Action::CloseTab),
        "ToggleTab" => Ok(Action::ToggleTab),
        "UndoRenameTab" => Ok(Action::UndoRenameTab),
        "UndoRenameSession" => Ok(Action::UndoRenameSession),
        "Detach" => Ok(Action::Detach),
        "SetDarkTheme" => Ok(Action::SetDarkTheme),
        "SetLightTheme" => Ok(Action::SetLightTheme),
        "ToggleTheme" => Ok(Action::ToggleTheme),
        "DismissInfoPopups" => Ok(Action::DismissInfoPopups),
        "OpenContextMenu" => Ok(Action::OpenContextMenu),
        "ToggleSessionCard" => Ok(Action::ToggleSessionCard),
        "MutePane" => Ok(Action::MutePane),
        "IgnorePaneOutput" => Ok(Action::IgnorePaneOutput),
        "WatchPane" => Ok(Action::WatchPane),
        "MuteTab" => Ok(Action::MuteTab),
        "MuteSession" => Ok(Action::MuteSession),
        "ToggleSession" => Ok(Action::ToggleSession),
        "GoToPreviousSession" => Ok(Action::GoToPreviousSession),
        "GoToNextSession" => Ok(Action::GoToNextSession),
        "GoToNextAttention" => Ok(Action::GoToNextAttention),
        "ToggleTrayIcon" => Ok(Action::ToggleTrayIcon),
        "OpenSessionInTerminal" => Ok(Action::OpenSessionInTerminal),
        "ToggleMirrorResize" => Ok(Action::ToggleMirrorResize),
        "MarkPaneSeen" => Ok(Action::MarkPaneSeen {
            session: None,
            pane_id: None,
        }),
        "MarkAllSeen" => Ok(Action::MarkAllSeen {
            session: None,
            this_session: false,
        }),
        "Copy" => Ok(Action::Copy),
        "Confirm" => Ok(Action::Confirm),
        "Deny" => Ok(Action::Deny),
        "ToggleMouseMode" => Ok(Action::ToggleMouseMode),
        "PreviousSwapLayout" => Ok(Action::PreviousSwapLayout),
        "NextSwapLayout" => Ok(Action::NextSwapLayout),
        "Clear" => Ok(Action::ClearScreen),
        _ => Err(ConfigError::new_kdl_error(
            format!("Unsupported action: {:?}", action_name),
            action_node.span().offset(),
            action_node.span().len(),
        )),
    }
}

#[macro_export]
macro_rules! parse_kdl_action_u8_arguments {
    ( $action_name:expr, $action_arguments:expr, $action_node:expr ) => {{
        let mut bytes = vec![];
        for kdl_entry in $action_arguments.iter() {
            match kdl_entry.value().as_i64() {
                Some(int_value) => bytes.push(int_value as u8),
                None => {
                    return Err(ConfigError::new_kdl_error(
                        format!("Arguments for '{}' must be integers", $action_name),
                        kdl_entry.span().offset(),
                        kdl_entry.span().len(),
                    ));
                },
            }
        }
        Action::new_from_bytes($action_name, bytes, $action_node)
    }};
}

#[macro_export]
macro_rules! kdl_parsing_error {
    ( $message:expr, $entry:expr ) => {
        ConfigError::new_kdl_error($message, $entry.span().offset(), $entry.span().len())
    };
}

#[macro_export]
macro_rules! kdl_entries_as_i64 {
    ( $node:expr ) => {
        $node
            .entries()
            .iter()
            .map(|kdl_node| kdl_node.value().as_i64())
    };
}

#[macro_export]
macro_rules! kdl_first_entry_as_string {
    ( $node:expr ) => {
        $node
            .entries()
            .iter()
            .next()
            .and_then(|s| s.value().as_string())
    };
}

#[macro_export]
macro_rules! kdl_first_entry_as_i64 {
    ( $node:expr ) => {
        $node
            .entries()
            .iter()
            .next()
            .and_then(|i| i.value().as_i64())
    };
}

#[macro_export]
macro_rules! kdl_first_entry_as_bool {
    ( $node:expr ) => {
        $node
            .entries()
            .iter()
            .next()
            .and_then(|i| i.value().as_bool())
    };
}

#[macro_export]
macro_rules! entry_count {
    ( $node:expr ) => {{
        $node.entries().iter().len()
    }};
}

#[macro_export]
macro_rules! parse_kdl_action_char_or_string_arguments {
    ( $action_name:expr, $action_arguments:expr, $action_node:expr ) => {{
        let mut chars_to_write = String::new();
        for kdl_entry in $action_arguments.iter() {
            match kdl_entry.value().as_string() {
                Some(string_value) => chars_to_write.push_str(string_value),
                None => {
                    return Err(ConfigError::new_kdl_error(
                        format!("All entries for action '{}' must be strings", $action_name),
                        kdl_entry.span().offset(),
                        kdl_entry.span().len(),
                    ))
                },
            }
        }
        Action::new_from_string($action_name, chars_to_write, $action_node)
    }};
}

#[macro_export]
macro_rules! kdl_arg_is_truthy {
    ( $kdl_node:expr, $arg_name:expr ) => {
        match $kdl_node.get($arg_name) {
            Some(arg) => match arg.value().as_bool() {
                Some(value) => value,
                None => {
                    return Err(ConfigError::new_kdl_error(
                        format!("Argument must be true or false, found: {}", arg.value()),
                        arg.span().offset(),
                        arg.span().len(),
                    ))
                },
            },
            None => false,
        }
    };
}

#[macro_export]
macro_rules! kdl_children_nodes_or_error {
    ( $kdl_node:expr, $error:expr ) => {
        $kdl_node
            .children()
            .ok_or(ConfigError::new_kdl_error(
                $error.into(),
                $kdl_node.span().offset(),
                $kdl_node.span().len(),
            ))?
            .nodes()
    };
}

#[macro_export]
macro_rules! kdl_children_nodes {
    ( $kdl_node:expr ) => {
        $kdl_node.children().map(|c| c.nodes())
    };
}

#[macro_export]
macro_rules! kdl_property_nodes {
    ( $kdl_node:expr ) => {{
        $kdl_node
            .entries()
            .iter()
            .filter_map(|e| e.name())
            .map(|e| e.value())
    }};
}

#[macro_export]
macro_rules! kdl_children_or_error {
    ( $kdl_node:expr, $error:expr ) => {
        $kdl_node.children().ok_or(ConfigError::new_kdl_error(
            $error.into(),
            $kdl_node.span().offset(),
            $kdl_node.span().len(),
        ))?
    };
}

#[macro_export]
macro_rules! kdl_children {
    ( $kdl_node:expr ) => {
        $kdl_node.children().iter().copied().collect()
    };
}

#[macro_export]
macro_rules! kdl_get_string_property_or_child_value {
    ( $kdl_node:expr, $name:expr ) => {
        $kdl_node
            .get($name)
            .and_then(|e| e.value().as_string())
            .or_else(|| {
                $kdl_node
                    .children()
                    .and_then(|c| c.get($name))
                    .and_then(|c| c.get(0))
                    .and_then(|c| c.value().as_string())
            })
    };
}

#[macro_export]
macro_rules! kdl_string_arguments {
    ( $kdl_node:expr ) => {{
        let res: Result<Vec<_>, _> = $kdl_node
            .entries()
            .iter()
            .map(|e| {
                e.value().as_string().ok_or(ConfigError::new_kdl_error(
                    "Not a string".into(),
                    e.span().offset(),
                    e.span().len(),
                ))
            })
            .collect();
        res?
    }};
}

#[macro_export]
macro_rules! kdl_property_names {
    ( $kdl_node:expr ) => {{
        $kdl_node
            .entries()
            .iter()
            .filter_map(|e| e.name())
            .map(|e| e.value())
    }};
}

#[macro_export]
macro_rules! kdl_argument_values {
    ( $kdl_node:expr ) => {
        $kdl_node.entries().iter().collect()
    };
}

#[macro_export]
macro_rules! kdl_name {
    ( $kdl_node:expr ) => {
        $kdl_node.name().value()
    };
}

#[macro_export]
macro_rules! kdl_document_name {
    ( $kdl_node:expr ) => {
        $kdl_node.node().name().value()
    };
}

#[macro_export]
macro_rules! keys_from_kdl {
    ( $kdl_node:expr ) => {
        kdl_string_arguments!($kdl_node)
            .iter()
            .map(|k| {
                KeyWithModifier::from_str(k).map_err(|_| {
                    ConfigError::new_kdl_error(
                        format!("Invalid key: '{}'", k),
                        $kdl_node.span().offset(),
                        $kdl_node.span().len(),
                    )
                })
            })
            .collect::<Result<_, _>>()?
    };
}

#[macro_export]
macro_rules! actions_from_kdl {
    ( $kdl_node:expr, $config_options:expr ) => {
        kdl_children_nodes_or_error!($kdl_node, "no actions found for key_block")
            .iter()
            .map(|kdl_action| Action::try_from((kdl_action, $config_options)))
            .collect::<Result<_, _>>()?
    };
}

pub fn kdl_arguments_that_are_strings<'a>(
    arguments: impl Iterator<Item = &'a KdlEntry>,
) -> Result<Vec<String>, ConfigError> {
    let mut args: Vec<String> = vec![];
    for kdl_entry in arguments {
        match kdl_entry.value().as_string() {
            Some(string_value) => args.push(string_value.to_string()),
            None => {
                return Err(ConfigError::new_kdl_error(
                    format!("Argument must be a string"),
                    kdl_entry.span().offset(),
                    kdl_entry.span().len(),
                ));
            },
        }
    }
    Ok(args)
}

pub fn kdl_arguments_that_are_digits<'a>(
    arguments: impl Iterator<Item = &'a KdlEntry>,
) -> Result<Vec<i64>, ConfigError> {
    let mut args: Vec<i64> = vec![];
    for kdl_entry in arguments {
        match kdl_entry.value().as_i64() {
            Some(digit_value) => {
                args.push(digit_value);
            },
            None => {
                return Err(ConfigError::new_kdl_error(
                    format!("Argument must be a digit"),
                    kdl_entry.span().offset(),
                    kdl_entry.span().len(),
                ));
            },
        }
    }
    Ok(args)
}

pub fn kdl_child_string_value_for_entry<'a>(
    command_metadata: &'a KdlDocument,
    entry_name: &'a str,
) -> Option<&'a str> {
    command_metadata
        .get(entry_name)
        .and_then(|cwd| cwd.entries().iter().next())
        .and_then(|cwd_value| cwd_value.value().as_string())
}

/// A child's value as a string, or an integer as its text: a coordinate, `5` or `"10%"`.
pub fn kdl_child_string_or_integer_value_for_entry(
    command_metadata: &KdlDocument,
    entry_name: &str,
) -> Option<String> {
    let value = command_metadata
        .get(entry_name)
        .and_then(|node| node.entries().iter().next())
        .map(|entry| entry.value())?;
    value
        .as_string()
        .map(str::to_owned)
        .or_else(|| value.as_i64().map(|integer| integer.to_string()))
}

pub fn kdl_child_bool_value_for_entry<'a>(
    command_metadata: &'a KdlDocument,
    entry_name: &'a str,
) -> Option<bool> {
    command_metadata
        .get(entry_name)
        .and_then(|cwd| cwd.entries().iter().next())
        .and_then(|cwd_value| cwd_value.value().as_bool())
}

impl Action {
    pub fn new_from_bytes(
        action_name: &str,
        bytes: Vec<u8>,
        action_node: &KdlNode,
    ) -> Result<Self, ConfigError> {
        match action_name {
            "Write" => Ok(Action::Write {
                key_with_modifier: None,
                bytes,
                is_kitty_keyboard_protocol: false,
            }),
            "PaneNameInput" => Ok(Action::PaneNameInput { input: bytes }),
            "TabNameInput" => Ok(Action::TabNameInput { input: bytes }),
            "SessionNameInput" => Ok(Action::SessionNameInput { input: bytes }),
            "SearchInput" => Ok(Action::SearchInput { input: bytes }),
            "GoToTab" => {
                let tab_index = *bytes.get(0).ok_or_else(|| {
                    ConfigError::new_kdl_error(
                        format!("Missing tab index"),
                        action_node.span().offset(),
                        action_node.span().len(),
                    )
                })? as u32;
                Ok(Action::GoToTab { index: tab_index })
            },
            _ => Err(ConfigError::new_kdl_error(
                "Failed to parse action".into(),
                action_node.span().offset(),
                action_node.span().len(),
            )),
        }
    }
    pub fn new_from_string(
        action_name: &str,
        string: String,
        action_node: &KdlNode,
    ) -> Result<Self, ConfigError> {
        match action_name {
            "WriteChars" => Ok(Action::WriteChars { chars: string }),
            "ApplyTiledSwapLayout" => Ok(Action::ApplyTiledSwapLayout { name: string }),
            "ApplyFloatingSwapLayout" => Ok(Action::ApplyFloatingSwapLayout { name: string }),
            "SetPaneFrameStyle" => {
                let style = PaneFrameStyle::from_str(string.as_str()).map_err(|e| {
                    ConfigError::new_kdl_error(
                        format!("{}", e),
                        action_node.span().offset(),
                        action_node.span().len(),
                    )
                })?;
                Ok(Action::SetPaneFrameStyle(style))
            },
            "SwitchToMode" => match InputMode::from_str(string.as_str()) {
                Ok(input_mode) => Ok(Action::SwitchToMode { input_mode }),
                Err(_e) => {
                    return Err(ConfigError::new_kdl_error(
                        format!("Unknown InputMode '{}'", string),
                        action_node.span().offset(),
                        action_node.span().len(),
                    ))
                },
            },
            "Resize" => {
                let mut resize: Option<Resize> = None;
                let mut direction: Option<Direction> = None;
                for word in string.to_ascii_lowercase().split_whitespace() {
                    match Resize::from_str(word) {
                        Ok(value) => resize = Some(value),
                        Err(_) => match Direction::from_str(word) {
                            Ok(value) => direction = Some(value),
                            Err(_) => {
                                return Err(ConfigError::new_kdl_error(
                                    format!(
                                    "failed to read either of resize type or direction from '{}'",
                                    word
                                ),
                                    action_node.span().offset(),
                                    action_node.span().len(),
                                ))
                            },
                        },
                    }
                }
                let resize = resize.unwrap_or(Resize::Increase);
                Ok(Action::Resize { resize, direction })
            },
            "MoveFocus" => {
                let direction = Direction::from_str(string.as_str()).map_err(|_| {
                    ConfigError::new_kdl_error(
                        format!("Invalid direction: '{}'", string),
                        action_node.span().offset(),
                        action_node.span().len(),
                    )
                })?;
                Ok(Action::MoveFocus { direction })
            },
            "MoveFocusOrTab" => {
                let direction = Direction::from_str(string.as_str()).map_err(|_| {
                    ConfigError::new_kdl_error(
                        format!("Invalid direction: '{}'", string),
                        action_node.span().offset(),
                        action_node.span().len(),
                    )
                })?;
                Ok(Action::MoveFocusOrTab { direction })
            },
            "MoveTab" => {
                let direction = Direction::from_str(string.as_str()).map_err(|_| {
                    ConfigError::new_kdl_error(
                        format!("Invalid direction: '{}'", string),
                        action_node.span().offset(),
                        action_node.span().len(),
                    )
                })?;
                if direction.is_vertical() {
                    Err(ConfigError::new_kdl_error(
                        format!("Invalid horizontal direction: '{}'", string),
                        action_node.span().offset(),
                        action_node.span().len(),
                    ))
                } else {
                    Ok(Action::MoveTab { direction })
                }
            },
            "MovePane" => {
                if string.is_empty() {
                    return Ok(Action::MovePane { direction: None });
                } else {
                    let direction = Direction::from_str(string.as_str()).map_err(|_| {
                        ConfigError::new_kdl_error(
                            format!("Invalid direction: '{}'", string),
                            action_node.span().offset(),
                            action_node.span().len(),
                        )
                    })?;
                    Ok(Action::MovePane {
                        direction: Some(direction),
                    })
                }
            },
            "MovePaneBackwards" => Ok(Action::MovePaneBackwards),
            "DumpScreen" => Ok(Action::DumpScreen {
                file_path: Some(string),
                include_scrollback: false,
                pane_id: None,
                ansi: false,
            }),
            "DumpLayout" => Ok(Action::DumpLayout),
            "NewPane" => {
                if string.is_empty() {
                    return Ok(Action::NewPane {
                        direction: None,
                        pane_name: None,
                        start_suppressed: false,
                    });
                } else if string == "stacked" {
                    return Ok(Action::NewStackedPane {
                        command: None,
                        pane_name: None,
                        near_current_pane: false,
                        no_focus: false,
                        tab_id: None,
                    });
                } else {
                    let direction = Direction::from_str(string.as_str()).map_err(|_| {
                        ConfigError::new_kdl_error(
                            format!("Invalid direction: '{}'", string),
                            action_node.span().offset(),
                            action_node.span().len(),
                        )
                    })?;
                    Ok(Action::NewPane {
                        direction: Some(direction),
                        pane_name: None,
                        start_suppressed: false,
                    })
                }
            },
            "SearchToggleOption" => {
                let toggle_option = SearchOption::from_str(string.as_str()).map_err(|_| {
                    ConfigError::new_kdl_error(
                        format!("Invalid direction: '{}'", string),
                        action_node.span().offset(),
                        action_node.span().len(),
                    )
                })?;
                Ok(Action::SearchToggleOption {
                    option: toggle_option,
                })
            },
            "Search" => {
                let search_direction =
                    SearchDirection::from_str(string.as_str()).map_err(|_| {
                        ConfigError::new_kdl_error(
                            format!("Invalid direction: '{}'", string),
                            action_node.span().offset(),
                            action_node.span().len(),
                        )
                    })?;
                Ok(Action::Search {
                    direction: search_direction,
                })
            },
            "RenameSession" => Ok(Action::RenameSession { name: string }),
            _ => Err(ConfigError::new_kdl_error(
                format!("Unsupported action: {}", action_name),
                action_node.span().offset(),
                action_node.span().len(),
            )),
        }
    }
    pub fn to_kdl(&self) -> Option<KdlNode> {
        match self {
            Action::Quit => Some(KdlNode::new("Quit")),
            Action::Write {
                key_with_modifier: _key,
                bytes,
                is_kitty_keyboard_protocol: _is_kitty,
            } => {
                let mut node = KdlNode::new("Write");
                for byte in bytes {
                    node.push(KdlValue::Base10(*byte as i64));
                }
                Some(node)
            },
            Action::WriteChars { chars: string } => {
                let mut node = KdlNode::new("WriteChars");
                node.push(string.clone());
                Some(node)
            },
            Action::SwitchToMode { input_mode } => {
                let mut node = KdlNode::new("SwitchToMode");
                node.push(format!("{:?}", input_mode).to_lowercase());
                Some(node)
            },
            Action::Resize {
                resize,
                direction: resize_direction,
            } => {
                let mut node = KdlNode::new("Resize");
                let resize = match resize {
                    Resize::Increase => "Increase",
                    Resize::Decrease => "Decrease",
                };
                if let Some(resize_direction) = resize_direction {
                    let resize_direction = match resize_direction {
                        Direction::Left => "left",
                        Direction::Right => "right",
                        Direction::Up => "up",
                        Direction::Down => "down",
                    };
                    node.push(format!("{} {}", resize, resize_direction));
                } else {
                    node.push(format!("{}", resize));
                }
                Some(node)
            },
            Action::FocusNextPane => Some(KdlNode::new("FocusNextPane")),
            Action::FocusPreviousPane => Some(KdlNode::new("FocusPreviousPane")),
            Action::FocusLastPane => Some(KdlNode::new("FocusLastPane")),
            Action::SwitchFocus => Some(KdlNode::new("SwitchFocus")),
            Action::MoveFocus { direction } => {
                let mut node = KdlNode::new("MoveFocus");
                let direction = match direction {
                    Direction::Left => "left",
                    Direction::Right => "right",
                    Direction::Up => "up",
                    Direction::Down => "down",
                };
                node.push(direction);
                Some(node)
            },
            Action::MoveFocusOrTab { direction } => {
                let mut node = KdlNode::new("MoveFocusOrTab");
                let direction = match direction {
                    Direction::Left => "left",
                    Direction::Right => "right",
                    Direction::Up => "up",
                    Direction::Down => "down",
                };
                node.push(direction);
                Some(node)
            },
            Action::MovePane { direction } => {
                let mut node = KdlNode::new("MovePane");
                if let Some(direction) = direction {
                    let direction = match direction {
                        Direction::Left => "left",
                        Direction::Right => "right",
                        Direction::Up => "up",
                        Direction::Down => "down",
                    };
                    node.push(direction);
                }
                Some(node)
            },
            Action::MovePaneBackwards => Some(KdlNode::new("MovePaneBackwards")),
            Action::DumpScreen {
                file_path: Some(file),
                include_scrollback: _,
                pane_id: _,
                ansi: _,
            } => {
                let mut node = KdlNode::new("DumpScreen");
                node.push(file.clone());
                Some(node)
            },
            Action::DumpScreen {
                file_path: None, ..
            } => None,
            Action::DumpLayout => Some(KdlNode::new("DumpLayout")),
            Action::EditScrollback { ansi } => {
                let mut node = KdlNode::new("EditScrollback");
                if *ansi {
                    let mut children = KdlDocument::new();
                    let mut ansi_node = KdlNode::new("ansi");
                    ansi_node.push(KdlValue::Bool(true));
                    children.nodes_mut().push(ansi_node);
                    node.set_children(children);
                }
                Some(node)
            },
            Action::ScrollUp => Some(KdlNode::new("ScrollUp")),
            Action::ScrollDown => Some(KdlNode::new("ScrollDown")),
            Action::ScrollToBottom => Some(KdlNode::new("ScrollToBottom")),
            Action::ScrollToTop => Some(KdlNode::new("ScrollToTop")),
            Action::ScrollToPreviousPrompt => Some(KdlNode::new("ScrollToPreviousPrompt")),
            Action::ScrollToNextPrompt => Some(KdlNode::new("ScrollToNextPrompt")),
            Action::SelectCommandAtScrollPosition => {
                Some(KdlNode::new("SelectCommandAtScrollPosition"))
            },
            Action::CopyLastCommandOutput => Some(KdlNode::new("CopyLastCommandOutput")),
            Action::PageScrollUp => Some(KdlNode::new("PageScrollUp")),
            Action::PageScrollDown => Some(KdlNode::new("PageScrollDown")),
            Action::HalfPageScrollUp => Some(KdlNode::new("HalfPageScrollUp")),
            Action::HalfPageScrollDown => Some(KdlNode::new("HalfPageScrollDown")),
            Action::ToggleFocusFullscreen => Some(KdlNode::new("ToggleFocusFullscreen")),
            Action::ToggleFocusNoUiFullscreen => Some(KdlNode::new("ToggleFocusNoUiFullscreen")),
            Action::TogglePaneFrames => Some(KdlNode::new("TogglePaneFrames")),
            Action::ToggleStackListOrientation => Some(KdlNode::new("ToggleStackListOrientation")),
            Action::SetPaneFrameStyle(style) => {
                let mut node = KdlNode::new("SetPaneFrameStyle");
                let style = match style {
                    PaneFrameStyle::Full => "full",
                    PaneFrameStyle::Titles => "titles",
                    PaneFrameStyle::None => "none",
                };
                node.push(style);
                Some(node)
            },
            Action::ToggleActiveSyncTab => Some(KdlNode::new("ToggleActiveSyncTab")),
            Action::ClearScreen => Some(KdlNode::new("Clear")),
            Action::RenameSession { name } => {
                let mut node = KdlNode::new("RenameSession");
                node.push(name.clone());
                Some(node)
            },
            Action::NewPane {
                direction,
                pane_name: _,
                start_suppressed: _,
            } => {
                let mut node = KdlNode::new("NewPane");
                if let Some(direction) = direction {
                    let direction = match direction {
                        Direction::Left => "left",
                        Direction::Right => "right",
                        Direction::Up => "up",
                        Direction::Down => "down",
                    };
                    node.push(direction);
                }
                Some(node)
            },
            Action::TogglePaneEmbedOrFloating => Some(KdlNode::new("TogglePaneEmbedOrFloating")),
            Action::ToggleFloatingPanes => Some(KdlNode::new("ToggleFloatingPanes")),
            Action::ShowFloatingPanes { tab_id } => {
                let mut node = KdlNode::new("ShowFloatingPanes");
                if let Some(id) = tab_id {
                    node.push(KdlValue::Base10(*id as i64));
                }
                Some(node)
            },
            Action::HideFloatingPanes { tab_id } => {
                let mut node = KdlNode::new("HideFloatingPanes");
                if let Some(id) = tab_id {
                    node.push(KdlValue::Base10(*id as i64));
                }
                Some(node)
            },
            Action::ToggleBars { bars } | Action::HideBars { bars } => {
                let name = match self {
                    Action::ToggleBars { .. } => "ToggleBars",
                    _ => "HideBars",
                };
                let mut node = KdlNode::new(name);
                for bar in bars {
                    node.push(bar.clone());
                }
                Some(node)
            },
            Action::ShowBars => Some(KdlNode::new("ShowBars")),
            Action::CloseFocus => Some(KdlNode::new("CloseFocus")),
            Action::PaneNameInput { input: bytes } => {
                let mut node = KdlNode::new("PaneNameInput");
                for byte in bytes {
                    node.push(KdlValue::Base10(*byte as i64));
                }
                Some(node)
            },
            Action::UndoRenamePane => Some(KdlNode::new("UndoRenamePane")),
            Action::NewTab {
                tiled_layout: _,
                floating_layouts: _,
                swap_tiled_layouts: _,
                swap_floating_layouts: _,
                tab_name: name,
                should_change_focus_to_new_tab,
                cwd,
                initial_panes: _,
                first_pane_unblock_condition: _,
            } => {
                let mut node = KdlNode::new("NewTab");
                let mut children = KdlDocument::new();
                if let Some(name) = name {
                    let mut name_node = KdlNode::new("name");
                    if !should_change_focus_to_new_tab {
                        let mut should_change_focus_to_new_tab_node =
                            KdlNode::new("should_change_focus_to_new_tab");
                        should_change_focus_to_new_tab_node.push(KdlValue::Bool(false));
                        children
                            .nodes_mut()
                            .push(should_change_focus_to_new_tab_node);
                    }
                    name_node.push(name.clone());
                    children.nodes_mut().push(name_node);
                }
                if let Some(cwd) = cwd {
                    let mut cwd_node = KdlNode::new("cwd");
                    cwd_node.push(cwd.display().to_string());
                    children.nodes_mut().push(cwd_node);
                }
                if name.is_some() || cwd.is_some() {
                    node.set_children(children);
                }
                Some(node)
            },
            Action::GoToNextTab => Some(KdlNode::new("GoToNextTab")),
            Action::GoToPreviousTab => Some(KdlNode::new("GoToPreviousTab")),
            Action::CloseTab => Some(KdlNode::new("CloseTab")),
            Action::GoToTab { index } => {
                let mut node = KdlNode::new("GoToTab");
                node.push(KdlValue::Base10(*index as i64));
                Some(node)
            },
            Action::ToggleTab => Some(KdlNode::new("ToggleTab")),
            Action::TabNameInput { input: bytes } => {
                let mut node = KdlNode::new("TabNameInput");
                for byte in bytes {
                    node.push(KdlValue::Base10(*byte as i64));
                }
                Some(node)
            },
            Action::UndoRenameTab => Some(KdlNode::new("UndoRenameTab")),
            Action::SessionNameInput { input: bytes } => {
                let mut node = KdlNode::new("SessionNameInput");
                for byte in bytes {
                    node.push(KdlValue::Base10(*byte as i64));
                }
                Some(node)
            },
            Action::UndoRenameSession => Some(KdlNode::new("UndoRenameSession")),
            Action::MoveTab { direction } => {
                let mut node = KdlNode::new("MoveTab");
                let direction = match direction {
                    Direction::Left => "left",
                    Direction::Right => "right",
                    Direction::Up => "up",
                    Direction::Down => "down",
                };
                node.push(direction);
                Some(node)
            },
            Action::NewTiledPane {
                direction,
                command: run_command_action,
                pane_name: name,
                near_current_pane: false,
                borderless,
                border_style,
                ..
            } => {
                let mut node = KdlNode::new("Run");
                let mut node_children = KdlDocument::new();
                if let Some(run_command_action) = run_command_action {
                    node.push(run_command_action.command.display().to_string());
                    for arg in &run_command_action.args {
                        node.push(arg.clone());
                    }
                    if let Some(cwd) = &run_command_action.cwd {
                        let mut cwd_node = KdlNode::new("cwd");
                        cwd_node.push(cwd.display().to_string());
                        node_children.nodes_mut().push(cwd_node);
                    }
                    if run_command_action.hold_on_start {
                        let mut hos_node = KdlNode::new("start_suspended");
                        hos_node.push(KdlValue::Bool(true));
                        node_children.nodes_mut().push(hos_node);
                    }
                    if !run_command_action.hold_on_close {
                        let mut hoc_node = KdlNode::new("close_on_exit");
                        hoc_node.push(KdlValue::Bool(true));
                        node_children.nodes_mut().push(hoc_node);
                    }
                }
                if let Some(name) = name {
                    let mut name_node = KdlNode::new("name");
                    name_node.push(name.clone());
                    node_children.nodes_mut().push(name_node);
                }
                if let Some(direction) = direction {
                    let mut direction_node = KdlNode::new("direction");
                    let direction = match direction {
                        Direction::Left => "left",
                        Direction::Right => "right",
                        Direction::Up => "up",
                        Direction::Down => "down",
                    };
                    direction_node.push(direction);
                    node_children.nodes_mut().push(direction_node);
                }
                if let Some(borderless) = borderless {
                    let mut borderless_node = KdlNode::new("borderless");
                    borderless_node.push(KdlValue::Bool(*borderless));
                    node_children.nodes_mut().push(borderless_node);
                }
                if let Some(border_style) = border_style {
                    border_style_override_to_kdl_children(
                        border_style,
                        "border",
                        &mut node_children,
                    );
                }
                if !node_children.nodes().is_empty() {
                    node.set_children(node_children);
                }
                Some(node)
            },
            Action::NewFloatingPane {
                command: None,
                pane_name: None,
                coordinates: None,
                near_current_pane: false,
                ..
            } => Some(KdlNode::new("NewFloatingPane")),
            Action::NewFloatingPane {
                command: run_command_action,
                pane_name: name,
                coordinates: floating_pane_coordinates,
                near_current_pane: false,
                ..
            } => {
                let mut node = KdlNode::new("Run");
                let mut node_children = KdlDocument::new();
                let mut floating_pane = KdlNode::new("floating");
                floating_pane.push(KdlValue::Bool(true));
                node_children.nodes_mut().push(floating_pane);
                if let Some(run_command_action) = run_command_action {
                    node.push(run_command_action.command.display().to_string());
                    for arg in &run_command_action.args {
                        node.push(arg.clone());
                    }
                    if let Some(cwd) = &run_command_action.cwd {
                        let mut cwd_node = KdlNode::new("cwd");
                        cwd_node.push(cwd.display().to_string());
                        node_children.nodes_mut().push(cwd_node);
                    }
                    if run_command_action.hold_on_start {
                        let mut hos_node = KdlNode::new("start_suspended");
                        hos_node.push(KdlValue::Bool(true));
                        node_children.nodes_mut().push(hos_node);
                    }
                    if !run_command_action.hold_on_close {
                        let mut hoc_node = KdlNode::new("close_on_exit");
                        hoc_node.push(KdlValue::Bool(true));
                        node_children.nodes_mut().push(hoc_node);
                    }
                }
                if let Some(floating_pane_coordinates) = floating_pane_coordinates {
                    if let Some(x) = floating_pane_coordinates.x {
                        let mut x_node = KdlNode::new("x");
                        match x {
                            PercentOrFixed::Percent(x) => {
                                x_node.push(format!("{}%", x));
                            },
                            PercentOrFixed::Fixed(x) => {
                                x_node.push(KdlValue::Base10(x as i64));
                            },
                        };
                        node_children.nodes_mut().push(x_node);
                    }
                    if let Some(y) = floating_pane_coordinates.y {
                        let mut y_node = KdlNode::new("y");
                        match y {
                            PercentOrFixed::Percent(y) => {
                                y_node.push(format!("{}%", y));
                            },
                            PercentOrFixed::Fixed(y) => {
                                y_node.push(KdlValue::Base10(y as i64));
                            },
                        };
                        node_children.nodes_mut().push(y_node);
                    }
                    if let Some(width) = floating_pane_coordinates.width {
                        let mut width_node = KdlNode::new("width");
                        match width {
                            PercentOrFixed::Percent(width) => {
                                width_node.push(format!("{}%", width));
                            },
                            PercentOrFixed::Fixed(width) => {
                                width_node.push(KdlValue::Base10(width as i64));
                            },
                        };
                        node_children.nodes_mut().push(width_node);
                    }
                    if let Some(height) = floating_pane_coordinates.height {
                        let mut height_node = KdlNode::new("height");
                        match height {
                            PercentOrFixed::Percent(height) => {
                                height_node.push(format!("{}%", height));
                            },
                            PercentOrFixed::Fixed(height) => {
                                height_node.push(KdlValue::Base10(height as i64));
                            },
                        };
                        node_children.nodes_mut().push(height_node);
                    }
                    if let Some(pinned) = floating_pane_coordinates.pinned {
                        let mut pinned_node = KdlNode::new("pinned");
                        pinned_node.push(KdlValue::Bool(pinned));
                        node_children.nodes_mut().push(pinned_node);
                    }
                    if let Some(borderless) = floating_pane_coordinates.borderless {
                        let mut borderless_node = KdlNode::new("borderless");
                        borderless_node.push(KdlValue::Bool(borderless));
                        node_children.nodes_mut().push(borderless_node);
                    }
                    if let Some(border_style) = &floating_pane_coordinates.border_style {
                        border_style_override_to_kdl_children(
                            border_style,
                            "border",
                            &mut node_children,
                        );
                    }
                }
                if let Some(name) = name {
                    let mut name_node = KdlNode::new("name");
                    name_node.push(name.clone());
                    node_children.nodes_mut().push(name_node);
                }
                if !node_children.nodes().is_empty() {
                    node.set_children(node_children);
                }
                Some(node)
            },
            Action::NewInPlacePane {
                command: run_command_action,
                pane_name: name,
                near_current_pane: false,
                pane_id_to_replace: None,
                close_replaced_pane,
                ..
            } => {
                let mut node = KdlNode::new("Run");
                let mut node_children = KdlDocument::new();
                let mut in_place_node = KdlNode::new("in_place");
                in_place_node.push(KdlValue::Bool(true));
                node_children.nodes_mut().push(in_place_node);
                if let Some(run_command_action) = run_command_action {
                    node.push(run_command_action.command.display().to_string());
                    for arg in &run_command_action.args {
                        node.push(arg.clone());
                    }
                    if let Some(cwd) = &run_command_action.cwd {
                        let mut cwd_node = KdlNode::new("cwd");
                        cwd_node.push(cwd.display().to_string());
                        node_children.nodes_mut().push(cwd_node);
                    }
                    if run_command_action.hold_on_start {
                        let mut hos_node = KdlNode::new("start_suspended");
                        hos_node.push(KdlValue::Bool(true));
                        node_children.nodes_mut().push(hos_node);
                    }
                    if !run_command_action.hold_on_close {
                        let mut hoc_node = KdlNode::new("close_on_exit");
                        hoc_node.push(KdlValue::Bool(true));
                        node_children.nodes_mut().push(hoc_node);
                    }
                }
                if *close_replaced_pane {
                    let mut crp_node = KdlNode::new("close_replaced_pane");
                    crp_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(crp_node);
                }
                if let Some(name) = name {
                    let mut name_node = KdlNode::new("name");
                    name_node.push(name.clone());
                    node_children.nodes_mut().push(name_node);
                }
                if !node_children.nodes().is_empty() {
                    node.set_children(node_children);
                }
                Some(node)
            },
            Action::NewStackedPane {
                command: run_command_action,
                pane_name: name,
                near_current_pane: _,
                ..
            } => match run_command_action {
                Some(run_command_action) => {
                    let mut node = KdlNode::new("Run");
                    let mut node_children = KdlDocument::new();
                    node.push(run_command_action.command.display().to_string());
                    for arg in &run_command_action.args {
                        node.push(arg.clone());
                    }
                    let mut stacked_node = KdlNode::new("stacked");
                    stacked_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(stacked_node);
                    if let Some(cwd) = &run_command_action.cwd {
                        let mut cwd_node = KdlNode::new("cwd");
                        cwd_node.push(cwd.display().to_string());
                        node_children.nodes_mut().push(cwd_node);
                    }
                    if run_command_action.hold_on_start {
                        let mut hos_node = KdlNode::new("start_suspended");
                        hos_node.push(KdlValue::Bool(true));
                        node_children.nodes_mut().push(hos_node);
                    }
                    if !run_command_action.hold_on_close {
                        let mut hoc_node = KdlNode::new("close_on_exit");
                        hoc_node.push(KdlValue::Bool(true));
                        node_children.nodes_mut().push(hoc_node);
                    }
                    if let Some(name) = name {
                        let mut name_node = KdlNode::new("name");
                        name_node.push(name.clone());
                        node_children.nodes_mut().push(name_node);
                    }
                    if !node_children.nodes().is_empty() {
                        node.set_children(node_children);
                    }
                    Some(node)
                },
                // A name needs `Run`, which without a command runs the default shell.
                None => match name {
                    Some(name) => {
                        let mut node = KdlNode::new("Run");
                        let mut node_children = KdlDocument::new();
                        let mut stacked_node = KdlNode::new("stacked");
                        stacked_node.push(KdlValue::Bool(true));
                        node_children.nodes_mut().push(stacked_node);
                        let mut name_node = KdlNode::new("name");
                        name_node.push(name.clone());
                        node_children.nodes_mut().push(name_node);
                        node.set_children(node_children);
                        Some(node)
                    },
                    None => {
                        let mut node = KdlNode::new("NewPane");
                        node.push("stacked");
                        Some(node)
                    },
                },
            },
            Action::RunInBackground {
                command: run_command_action,
            } => {
                let mut node = KdlNode::new("Run");
                let mut node_children = KdlDocument::new();
                node.push(run_command_action.command.display().to_string());
                for arg in &run_command_action.args {
                    node.push(arg.clone());
                }
                let mut background_node = KdlNode::new("background");
                background_node.push(KdlValue::Bool(true));
                node_children.nodes_mut().push(background_node);
                if let Some(cwd) = &run_command_action.cwd {
                    let mut cwd_node = KdlNode::new("cwd");
                    cwd_node.push(cwd.display().to_string());
                    node_children.nodes_mut().push(cwd_node);
                }
                node.set_children(node_children);
                Some(node)
            },
            Action::Detach => Some(KdlNode::new("Detach")),
            Action::SwitchSession {
                name,
                tab_position,
                pane_id,
                layout,
                cwd,
                close_current,
            } => {
                let mut node = KdlNode::new("SwitchSession");
                if *close_current {
                    node.push(KdlEntry::new_prop("close_current", true));
                }
                node.push(KdlEntry::new_prop("name", name.clone()));
                if let Some(pos) = tab_position {
                    node.push(KdlEntry::new_prop("tab_position", *pos as i64));
                }
                if let Some((id, is_plugin)) = pane_id {
                    node.push(KdlEntry::new_prop("pane_id", *id as i64));
                    if *is_plugin {
                        node.push(KdlEntry::new_prop("is_plugin", true));
                    }
                }
                if let Some(layout_info) = layout {
                    node.push(KdlEntry::new_prop("layout", layout_info.name()));
                }
                if let Some(cwd_path) = cwd {
                    node.push(KdlEntry::new_prop(
                        "cwd",
                        cwd_path.to_string_lossy().to_string(),
                    ));
                }
                Some(node)
            },
            Action::LaunchOrFocusPlugin {
                plugin: run_plugin_or_alias,
                should_float,
                move_to_focused_tab,
                should_open_in_place,
                close_replaced_pane,
                skip_cache: skip_plugin_cache,
                ..
            } => {
                let mut node = KdlNode::new("LaunchOrFocusPlugin");
                let mut node_children = KdlDocument::new();
                let location = run_plugin_or_alias.location_string();
                node.push(location);
                if *should_float {
                    let mut should_float_node = KdlNode::new("floating");
                    should_float_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(should_float_node);
                }
                if *move_to_focused_tab {
                    let mut move_to_focused_tab_node = KdlNode::new("move_to_focused_tab");
                    move_to_focused_tab_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(move_to_focused_tab_node);
                }
                if *should_open_in_place {
                    let mut should_open_in_place_node = KdlNode::new("in_place");
                    should_open_in_place_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(should_open_in_place_node);
                }
                if *close_replaced_pane {
                    let mut crp_node = KdlNode::new("close_replaced_pane");
                    crp_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(crp_node);
                }
                if *skip_plugin_cache {
                    let mut skip_plugin_cache_node = KdlNode::new("skip_plugin_cache");
                    skip_plugin_cache_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(skip_plugin_cache_node);
                }
                if let Some(configuration) = run_plugin_or_alias.get_configuration() {
                    for (config_key, config_value) in configuration.inner().iter() {
                        let mut node = KdlNode::new(config_key.clone());
                        node.push(config_value.clone());
                        node_children.nodes_mut().push(node);
                    }
                }
                if !node_children.nodes().is_empty() {
                    node.set_children(node_children);
                }
                Some(node)
            },
            Action::LaunchPlugin {
                plugin: run_plugin_or_alias,
                should_float,
                should_open_in_place,
                close_replaced_pane,
                skip_cache: skip_plugin_cache,
                cwd,
                ..
            } => {
                let mut node = KdlNode::new("LaunchPlugin");
                let mut node_children = KdlDocument::new();
                let location = run_plugin_or_alias.location_string();
                node.push(location);
                if *should_float {
                    let mut should_float_node = KdlNode::new("floating");
                    should_float_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(should_float_node);
                }
                if *should_open_in_place {
                    let mut should_open_in_place_node = KdlNode::new("in_place");
                    should_open_in_place_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(should_open_in_place_node);
                }
                if *close_replaced_pane {
                    let mut crp_node = KdlNode::new("close_replaced_pane");
                    crp_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(crp_node);
                }
                if *skip_plugin_cache {
                    let mut skip_plugin_cache_node = KdlNode::new("skip_plugin_cache");
                    skip_plugin_cache_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(skip_plugin_cache_node);
                }
                if let Some(cwd) = &cwd {
                    let mut cwd_node = KdlNode::new("cwd");
                    cwd_node.push(cwd.display().to_string());
                    node_children.nodes_mut().push(cwd_node);
                } else if let Some(cwd) = run_plugin_or_alias.get_initial_cwd() {
                    let mut cwd_node = KdlNode::new("cwd");
                    cwd_node.push(cwd.display().to_string());
                    node_children.nodes_mut().push(cwd_node);
                }
                if let Some(configuration) = run_plugin_or_alias.get_configuration() {
                    for (config_key, config_value) in configuration.inner().iter() {
                        let mut node = KdlNode::new(config_key.clone());
                        node.push(config_value.clone());
                        node_children.nodes_mut().push(node);
                    }
                }
                if !node_children.nodes().is_empty() {
                    node.set_children(node_children);
                }
                Some(node)
            },
            Action::Copy => Some(KdlNode::new("Copy")),
            Action::SearchInput { input: bytes } => {
                let mut node = KdlNode::new("SearchInput");
                for byte in bytes {
                    node.push(KdlValue::Base10(*byte as i64));
                }
                Some(node)
            },
            Action::Search {
                direction: search_direction,
            } => {
                let mut node = KdlNode::new("Search");
                let direction = match search_direction {
                    SearchDirection::Down => "down",
                    SearchDirection::Up => "up",
                };
                node.push(direction);
                Some(node)
            },
            Action::SearchToggleOption {
                option: search_toggle_option,
            } => {
                let mut node = KdlNode::new("SearchToggleOption");
                node.push(format!("{:?}", search_toggle_option));
                Some(node)
            },
            Action::ToggleMouseMode => Some(KdlNode::new("ToggleMouseMode")),
            Action::PreviousSwapLayout => Some(KdlNode::new("PreviousSwapLayout")),
            Action::NextSwapLayout => Some(KdlNode::new("NextSwapLayout")),
            Action::ApplyTiledSwapLayout { name } => {
                let mut node = KdlNode::new("ApplyTiledSwapLayout");
                node.push(name.clone());
                Some(node)
            },
            Action::ApplyFloatingSwapLayout { name } => {
                let mut node = KdlNode::new("ApplyFloatingSwapLayout");
                node.push(name.clone());
                Some(node)
            },
            Action::BreakPane => Some(KdlNode::new("BreakPane")),
            Action::BreakPaneRight => Some(KdlNode::new("BreakPaneRight")),
            Action::BreakPaneLeft => Some(KdlNode::new("BreakPaneLeft")),
            Action::KeybindPipe {
                name,
                payload,
                args: _, // currently unsupported
                plugin,
                configuration,
                launch_new,
                skip_cache,
                floating,
                in_place: _, // currently unsupported
                cwd,
                pane_title,
                plugin_id,
            } => {
                if plugin_id.is_some() {
                    log::warn!("Not serializing temporary keybinding MessagePluginId");
                    return None;
                }
                let mut node = KdlNode::new("MessagePlugin");
                let mut node_children = KdlDocument::new();
                if let Some(plugin) = plugin {
                    node.push(plugin.clone());
                }
                if let Some(name) = name {
                    let mut name_node = KdlNode::new("name");
                    name_node.push(name.clone());
                    node_children.nodes_mut().push(name_node);
                }
                if let Some(cwd) = cwd {
                    let mut cwd_node = KdlNode::new("cwd");
                    cwd_node.push(cwd.display().to_string());
                    node_children.nodes_mut().push(cwd_node);
                }
                if let Some(payload) = payload {
                    let mut payload_node = KdlNode::new("payload");
                    payload_node.push(payload.clone());
                    node_children.nodes_mut().push(payload_node);
                }
                if *launch_new {
                    let mut launch_new_node = KdlNode::new("launch_new");
                    launch_new_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(launch_new_node);
                }
                if *skip_cache {
                    let mut skip_cache_node = KdlNode::new("skip_cache");
                    skip_cache_node.push(KdlValue::Bool(true));
                    node_children.nodes_mut().push(skip_cache_node);
                }
                if let Some(floating) = floating {
                    let mut floating_node = KdlNode::new("floating");
                    floating_node.push(KdlValue::Bool(*floating));
                    node_children.nodes_mut().push(floating_node);
                }
                if let Some(title) = pane_title {
                    let mut title_node = KdlNode::new("title");
                    title_node.push(title.clone());
                    node_children.nodes_mut().push(title_node);
                }
                if let Some(configuration) = configuration {
                    // we do this because the constructor removes the relevant config fields from
                    // above, otherwise we would have duplicates
                    let configuration = PluginUserConfiguration::new(configuration.clone());
                    let configuration = configuration.inner();
                    for (config_key, config_value) in configuration.iter() {
                        let mut node = KdlNode::new(config_key.clone());
                        node.push(config_value.clone());
                        node_children.nodes_mut().push(node);
                    }
                }
                if !node_children.nodes().is_empty() {
                    node.set_children(node_children);
                }
                Some(node)
            },
            Action::TogglePanePinned => Some(KdlNode::new("TogglePanePinned")),
            Action::TogglePaneInGroup => Some(KdlNode::new("TogglePaneInGroup")),
            Action::ToggleGroupMarking => Some(KdlNode::new("ToggleGroupMarking")),
            Action::SetDarkTheme => Some(KdlNode::new("SetDarkTheme")),
            Action::SetLightTheme => Some(KdlNode::new("SetLightTheme")),
            Action::ToggleTheme => Some(KdlNode::new("ToggleTheme")),
            Action::DismissInfoPopups => Some(KdlNode::new("DismissInfoPopups")),
            Action::OpenContextMenu => Some(KdlNode::new("OpenContextMenu")),
            Action::ToggleSessionCard => Some(KdlNode::new("ToggleSessionCard")),
            Action::MutePane => Some(KdlNode::new("MutePane")),
            Action::IgnorePaneOutput => Some(KdlNode::new("IgnorePaneOutput")),
            Action::WatchPane => Some(KdlNode::new("WatchPane")),
            Action::MuteTab => Some(KdlNode::new("MuteTab")),
            Action::MuteSession => Some(KdlNode::new("MuteSession")),
            Action::ToggleSession => Some(KdlNode::new("ToggleSession")),
            Action::GoToPreviousSession => Some(KdlNode::new("GoToPreviousSession")),
            Action::GoToNextSession => Some(KdlNode::new("GoToNextSession")),
            Action::GoToNextAttention => Some(KdlNode::new("GoToNextAttention")),
            Action::ToggleTrayIcon => Some(KdlNode::new("ToggleTrayIcon")),
            Action::OpenSessionInTerminal => Some(KdlNode::new("OpenSessionInTerminal")),
            Action::ToggleMirrorResize => Some(KdlNode::new("ToggleMirrorResize")),
            Action::MarkPaneSeen {
                session: None,
                pane_id: None,
            } => Some(KdlNode::new("MarkPaneSeen")),
            Action::MarkAllSeen {
                session: None,
                this_session,
            } => {
                let mut node = KdlNode::new("MarkAllSeen");
                if *this_session {
                    node.push(KdlEntry::new_prop("this_session", true));
                }
                Some(node)
            },
            Action::FocusHostSession => Some(KdlNode::new("FocusHostSession")),
            Action::FocusGuestSession => Some(KdlNode::new("FocusGuestSession")),
            Action::ToggleHostFullscreen => Some(KdlNode::new("ToggleHostFullscreen")),
            Action::CloseFocusByPaneId { pane_id }
            | Action::ToggleFocusFullscreenByPaneId { pane_id }
            | Action::TogglePaneEmbedOrFloatingByPaneId { pane_id }
            | Action::TogglePanePinnedByPaneId { pane_id }
            | Action::TogglePaneInGroupByPaneId { pane_id }
            | Action::MutePaneByPaneId { pane_id }
            | Action::IgnorePaneOutputByPaneId { pane_id }
            | Action::WatchPaneByPaneId { pane_id }
            | Action::HideBarByPaneId { pane_id }
            | Action::PasteFromClipboardByPaneId { pane_id }
            | Action::ToggleStackListOrientationByPaneId { pane_id }
            | Action::StartRenamePaneByPaneId { pane_id } => {
                let name = match self {
                    Action::CloseFocusByPaneId { .. } => "CloseFocusByPaneId",
                    Action::ToggleFocusFullscreenByPaneId { .. } => "ToggleFocusFullscreenByPaneId",
                    Action::TogglePaneEmbedOrFloatingByPaneId { .. } => {
                        "TogglePaneEmbedOrFloatingByPaneId"
                    },
                    Action::TogglePanePinnedByPaneId { .. } => "TogglePanePinnedByPaneId",
                    Action::TogglePaneInGroupByPaneId { .. } => "TogglePaneInGroupByPaneId",
                    Action::MutePaneByPaneId { .. } => "MutePaneByPaneId",
                    Action::IgnorePaneOutputByPaneId { .. } => "IgnorePaneOutputByPaneId",
                    Action::WatchPaneByPaneId { .. } => "WatchPaneByPaneId",
                    Action::HideBarByPaneId { .. } => "HideBarByPaneId",
                    Action::PasteFromClipboardByPaneId { .. } => "PasteFromClipboardByPaneId",
                    Action::ToggleStackListOrientationByPaneId { .. } => {
                        "ToggleStackListOrientationByPaneId"
                    },
                    _ => "StartRenamePaneByPaneId",
                };
                let mut node = KdlNode::new(name);
                node.push(pane_id.to_string());
                Some(node)
            },
            Action::CloseTabById { id }
            | Action::StartRenameTabByTabId { id }
            | Action::MuteTabByTabId { id } => {
                let name = match self {
                    Action::CloseTabById { .. } => "CloseTabById",
                    Action::MuteTabByTabId { .. } => "MuteTabByTabId",
                    _ => "StartRenameTabByTabId",
                };
                let mut node = KdlNode::new(name);
                node.push(KdlValue::Base10(*id as i64));
                Some(node)
            },
            Action::MoveTabByTabId { id, direction } => {
                let mut node = KdlNode::new("MoveTabByTabId");
                let direction = match direction {
                    Direction::Left => "left",
                    Direction::Right => "right",
                    Direction::Up => "up",
                    Direction::Down => "down",
                };
                node.push(direction);
                node.push(KdlValue::Base10(*id as i64));
                Some(node)
            },
            Action::MoveTabToPosition { id, position } => {
                let mut node = KdlNode::new("MoveTabToPosition");
                node.push(tab_position_to_kdl_value(*position));
                node.push(KdlValue::Base10(*id as i64));
                Some(node)
            },
            _ => None,
        }
    }
}

fn tab_position_to_kdl_value(position: u64) -> KdlValue {
    if position == 0 {
        KdlValue::String("start".into())
    } else if position > i64::MAX as u64 {
        KdlValue::String("end".into())
    } else {
        KdlValue::Base10(position as i64)
    }
}

fn tab_position_from_kdl_entry(entry: &KdlEntry) -> Result<u64, ConfigError> {
    match entry.value() {
        KdlValue::String(s) if s == "start" => Ok(0),
        KdlValue::String(s) if s == "end" => Ok(TAB_POSITION_END),
        value => value
            .as_i64()
            .filter(|p| *p >= 0)
            .map(|p| p as u64)
            .ok_or_else(|| {
                kdl_parsing_error!(
                    "MoveTabToPosition expects \"start\", \"end\" or a position starting from 0"
                        .into(),
                    entry
                )
            }),
    }
}

impl TryFrom<(&str, &KdlDocument)> for PaletteColor {
    type Error = ConfigError;

    fn try_from(
        (color_name, theme_colors): (&str, &KdlDocument),
    ) -> Result<PaletteColor, Self::Error> {
        let color = theme_colors
            .get(color_name)
            .ok_or(ConfigError::new_kdl_error(
                format!("Missing theme color: {}", color_name),
                theme_colors.span().offset(),
                theme_colors.span().len(),
            ))?;
        let entry_count = entry_count!(color);
        let is_rgb = || entry_count == 3;
        let is_three_digit_hex = || {
            match kdl_first_entry_as_string!(color) {
                // 4 including the '#' character
                Some(s) => entry_count == 1 && s.starts_with('#') && s.len() == 4,
                None => false,
            }
        };
        let is_six_digit_hex = || {
            match kdl_first_entry_as_string!(color) {
                // 7 including the '#' character
                Some(s) => entry_count == 1 && s.starts_with('#') && s.len() == 7,
                None => false,
            }
        };
        let is_eight_bit = || kdl_first_entry_as_i64!(color).is_some() && entry_count == 1;
        let out_of_range = || {
            ConfigError::new_kdl_error(
                "color values must be numbers from 0 to 255".into(),
                color.span().offset(),
                color.span().len(),
            )
        };
        let channel = |value: Option<i64>| -> Result<u8, ConfigError> {
            let value = value.ok_or(ConfigError::new_kdl_error(
                format!("invalid rgb color"),
                color.span().offset(),
                color.span().len(),
            ))?;
            u8::try_from(value).map_err(|_| out_of_range())
        };
        if is_rgb() {
            let mut channels = kdl_entries_as_i64!(color);
            let r = channel(channels.next().unwrap())?;
            let g = channel(channels.next().unwrap())?;
            let b = channel(channels.next().unwrap())?;
            Ok(PaletteColor::Rgb((r, g, b)))
        } else if is_three_digit_hex() {
            // eg. #fff (hex, will be converted to rgb)
            let mut s = String::from(kdl_first_entry_as_string!(color).unwrap());
            s.remove(0);
            let r = u8::from_str_radix(&s[0..1], 16).map_err(|_| {
                ConfigError::new_kdl_error(
                    "Failed to parse hex color".into(),
                    color.span().offset(),
                    color.span().len(),
                )
            })? * 0x11;
            let g = u8::from_str_radix(&s[1..2], 16).map_err(|_| {
                ConfigError::new_kdl_error(
                    "Failed to parse hex color".into(),
                    color.span().offset(),
                    color.span().len(),
                )
            })? * 0x11;
            let b = u8::from_str_radix(&s[2..3], 16).map_err(|_| {
                ConfigError::new_kdl_error(
                    "Failed to parse hex color".into(),
                    color.span().offset(),
                    color.span().len(),
                )
            })? * 0x11;
            Ok(PaletteColor::Rgb((r, g, b)))
        } else if is_six_digit_hex() {
            // eg. #ffffff (hex, will be converted to rgb)
            let mut s = String::from(kdl_first_entry_as_string!(color).unwrap());
            s.remove(0);
            let r = u8::from_str_radix(&s[0..2], 16).map_err(|_| {
                ConfigError::new_kdl_error(
                    "Failed to parse hex color".into(),
                    color.span().offset(),
                    color.span().len(),
                )
            })?;
            let g = u8::from_str_radix(&s[2..4], 16).map_err(|_| {
                ConfigError::new_kdl_error(
                    "Failed to parse hex color".into(),
                    color.span().offset(),
                    color.span().len(),
                )
            })?;
            let b = u8::from_str_radix(&s[4..6], 16).map_err(|_| {
                ConfigError::new_kdl_error(
                    "Failed to parse hex color".into(),
                    color.span().offset(),
                    color.span().len(),
                )
            })?;
            Ok(PaletteColor::Rgb((r, g, b)))
        } else if is_eight_bit() {
            let n = kdl_first_entry_as_i64!(color).ok_or(ConfigError::new_kdl_error(
                "Failed to parse color".into(),
                color.span().offset(),
                color.span().len(),
            ))?;
            Ok(PaletteColor::EightBit(channel(Some(n))?))
        } else if let Some(colour) = kdl_first_entry_as_string!(color)
            .filter(|_| entry_count == 1)
            .and_then(crate::input::config_blocks::parse_colour)
        {
            Ok(colour)
        } else {
            Err(ConfigError::new_kdl_error(
                "Failed to parse color".into(),
                color.span().offset(),
                color.span().len(),
            ))
        }
    }
}

pub fn palette_color_refusing_index(
    color_name: &str,
    colors: &KdlDocument,
) -> Result<PaletteColor, ConfigError> {
    let color = PaletteColor::try_from((color_name, colors))?;
    if let PaletteColor::EightBit(_) = color {
        let node = colors.get(color_name);
        let (offset, len) = node
            .map(|node| (node.span().offset(), node.span().len()))
            .unwrap_or((colors.span().offset(), colors.span().len()));
        return Err(ConfigError::new_kdl_error(
            format!(
                "{} must be given as rgb or as a hex string: a palette index would resolve \
                 through the very table it is defining",
                color_name
            ),
            offset,
            len,
        ));
    }
    Ok(color)
}

impl TerminalColors {
    pub fn from_kdl(kdl: &KdlNode) -> Result<Self, ConfigError> {
        let mut table = TerminalColors::default();
        let Some(colors) = kdl.children() else {
            return Ok(table);
        };
        for (slot, name) in TERMINAL_COLOR_NAMES.iter().enumerate() {
            if colors.get(name).is_none() {
                continue;
            }
            table.set(slot, palette_color_refusing_index(name, colors)?);
        }
        Ok(table)
    }

    pub fn to_kdl(&self) -> KdlNode {
        let mut node = KdlNode::new("terminal_colors");
        let mut doc = KdlDocument::new();
        for (slot, name) in TERMINAL_COLOR_NAMES.iter().enumerate() {
            if let Some(color) = self.get(slot) {
                doc.nodes_mut().push(color.to_kdl(name));
            }
        }
        node.set_children(doc);
        node
    }
}

impl PaletteColor {
    pub fn to_kdl(&self, color_name: &str) -> KdlNode {
        let mut node = KdlNode::new(color_name);
        match self {
            PaletteColor::Rgb((r, g, b)) => {
                node.push(KdlValue::Base10(*r as i64));
                node.push(KdlValue::Base10(*g as i64));
                node.push(KdlValue::Base10(*b as i64));
            },
            PaletteColor::EightBit(color_index) => {
                node.push(KdlValue::Base10(*color_index as i64));
            },
        }
        node
    }
}

impl StyleDeclaration {
    pub fn to_kdl(&self, declaration_name: &str) -> KdlNode {
        let mut node = KdlNode::new(declaration_name);
        let mut doc = KdlDocument::new();

        doc.nodes_mut().push(self.base.to_kdl("base"));
        doc.nodes_mut().push(self.background.to_kdl("background"));
        doc.nodes_mut().push(self.emphasis_0.to_kdl("emphasis_0"));
        doc.nodes_mut().push(self.emphasis_1.to_kdl("emphasis_1"));
        doc.nodes_mut().push(self.emphasis_2.to_kdl("emphasis_2"));
        doc.nodes_mut().push(self.emphasis_3.to_kdl("emphasis_3"));
        node.set_children(doc);
        node
    }
}

impl MultiplayerColors {
    pub fn to_kdl(&self) -> KdlNode {
        let mut node = KdlNode::new("multiplayer_user_colors");
        let mut doc = KdlDocument::new();
        doc.nodes_mut().push(self.player_1.to_kdl("player_1"));
        doc.nodes_mut().push(self.player_2.to_kdl("player_2"));
        doc.nodes_mut().push(self.player_3.to_kdl("player_3"));
        doc.nodes_mut().push(self.player_4.to_kdl("player_4"));
        doc.nodes_mut().push(self.player_5.to_kdl("player_5"));
        doc.nodes_mut().push(self.player_6.to_kdl("player_6"));
        doc.nodes_mut().push(self.player_7.to_kdl("player_7"));
        doc.nodes_mut().push(self.player_8.to_kdl("player_8"));
        doc.nodes_mut().push(self.player_9.to_kdl("player_9"));
        doc.nodes_mut().push(self.player_10.to_kdl("player_10"));
        node.set_children(doc);
        node
    }
}

impl TryFrom<(&KdlNode, &Options)> for Action {
    type Error = ConfigError;
    fn try_from((kdl_action, config_options): (&KdlNode, &Options)) -> Result<Self, Self::Error> {
        let action_name = kdl_name!(kdl_action);
        let action_arguments: Vec<&KdlEntry> = kdl_argument_values!(kdl_action);
        let action_children: Vec<&KdlDocument> = kdl_children!(kdl_action);
        match action_name {
            "Quit" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "FocusNextPane" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "FocusPreviousPane" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "FocusLastPane" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "FocusHostSession" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "FocusGuestSession" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ToggleHostFullscreen" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "SwitchFocus" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "EditScrollback" => {
                let ansi = crate::kdl_get_bool_property_or_child_value!(kdl_action, "ansi")
                    .unwrap_or(false);
                Ok(Action::EditScrollback { ansi })
            },
            "ScrollUp" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "ScrollDown" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "ScrollToBottom" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ScrollToTop" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ScrollToPreviousPrompt" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ScrollToNextPrompt" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "SelectCommandAtScrollPosition" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "CopyLastCommandOutput" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "PageScrollUp" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "PageScrollDown" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "HalfPageScrollUp" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "HalfPageScrollDown" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ToggleFocusFullscreen" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ToggleFocusNoUiFullscreen" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "TogglePaneFrames" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ToggleStackListOrientation" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ToggleActiveSyncTab" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "TogglePaneEmbedOrFloating" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ToggleFloatingPanes" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ShowFloatingPanes" => {
                let tab_id = action_arguments
                    .first()
                    .and_then(|v| v.value().as_i64())
                    .map(|n| n as usize);
                Ok(Action::ShowFloatingPanes { tab_id })
            },
            "HideFloatingPanes" => {
                let tab_id = action_arguments
                    .first()
                    .and_then(|v| v.value().as_i64())
                    .map(|n| n as usize);
                Ok(Action::HideFloatingPanes { tab_id })
            },
            "ToggleBars" | "HideBars" => {
                let bars = kdl_arguments_that_are_strings(action_arguments.iter().copied())?;
                if action_name == "ToggleBars" {
                    Ok(Action::ToggleBars { bars })
                } else {
                    Ok(Action::HideBars { bars })
                }
            },
            "ShowBars" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "CloseFocus" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "UndoRenamePane" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "NoOp" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "GoToNextTab" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "GoToPreviousTab" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "CloseTab" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "ToggleTab" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "UndoRenameTab" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "UndoRenameSession" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ToggleMouseMode" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "Detach" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "SetDarkTheme" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "SetLightTheme" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ToggleTheme" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "DismissInfoPopups" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "OpenContextMenu" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "ToggleSessionCard"
            | "MutePane"
            | "IgnorePaneOutput"
            | "WatchPane"
            | "MuteTab"
            | "MuteSession"
            | "ToggleSession"
            | "GoToPreviousSession"
            | "GoToNextSession"
            | "GoToNextAttention"
            | "ToggleTrayIcon"
            | "OpenSessionInTerminal"
            | "ToggleMirrorResize"
            | "MarkPaneSeen" => {
                parse_kdl_action_arguments!(action_name, action_arguments, kdl_action)
            },
            "MarkAllSeen" => {
                let this_session =
                    crate::kdl_get_bool_property_or_child_value!(kdl_action, "this_session")
                        .unwrap_or(false);
                Ok(Action::MarkAllSeen {
                    session: None,
                    this_session,
                })
            },
            "SwitchSession" => {
                let name = kdl_get_string_property_or_child_value!(kdl_action, "name")
                    .map(|s| s.to_string())
                    .ok_or(ConfigError::new_kdl_error(
                        "SwitchSession action requires a 'name' property".into(),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    ))?;
                let tab_position =
                    crate::kdl_get_int_property_or_child_value!(kdl_action, "tab_position")
                        .map(|i| i as usize);
                let pane_id = crate::kdl_get_int_property_or_child_value!(kdl_action, "pane_id")
                    .map(|i| i as u32);
                let is_plugin =
                    crate::kdl_get_bool_property_or_child_value!(kdl_action, "is_plugin")
                        .unwrap_or(false);
                let pane_id_tuple = pane_id.map(|id| (id, is_plugin));

                // Parse layout
                let layout = if let Some(layout_str) =
                    kdl_get_string_property_or_child_value!(kdl_action, "layout")
                {
                    let layout_path = PathBuf::from(layout_str);
                    let layout_dir = config_options
                        .layout_dir
                        .clone()
                        .or_else(|| get_layout_dir(find_default_config_dir()));
                    LayoutInfo::from_config(&layout_dir, &Some(layout_path))
                } else {
                    None
                };

                // Parse cwd
                let cwd =
                    kdl_get_string_property_or_child_value!(kdl_action, "cwd").map(PathBuf::from);

                let close_current =
                    crate::kdl_get_bool_property_or_child_value!(kdl_action, "close_current")
                        .unwrap_or(false);
                Ok(Action::SwitchSession {
                    name,
                    tab_position,
                    pane_id: pane_id_tuple,
                    layout,
                    cwd,
                    close_current,
                })
            },
            "Copy" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "Clear" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "Confirm" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "Deny" => parse_kdl_action_arguments!(action_name, action_arguments, kdl_action),
            "Write" => parse_kdl_action_u8_arguments!(action_name, action_arguments, kdl_action),
            "WriteChars" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "SwitchToMode" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "SetPaneFrameStyle" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "Search" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "Resize" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "ResizeNew" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "MoveFocus" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "MoveTab" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "MoveFocusOrTab" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "MovePane" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "MovePaneBackwards" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "DumpScreen" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "DumpLayout" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "NewPane" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "PaneNameInput" => {
                parse_kdl_action_u8_arguments!(action_name, action_arguments, kdl_action)
            },
            "NewTab" => {
                let command_metadata = action_children.iter().next();
                if command_metadata.is_none() {
                    return Ok(Action::NewTab {
                        tiled_layout: None,
                        floating_layouts: vec![],
                        swap_tiled_layouts: None,
                        swap_floating_layouts: None,
                        tab_name: None,
                        should_change_focus_to_new_tab: true,
                        cwd: None,
                        initial_panes: None,
                        first_pane_unblock_condition: None,
                    });
                }

                let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

                let layout = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "layout"))
                    .map(|layout_string| PathBuf::from(layout_string))
                    .or_else(|| config_options.default_layout.clone());
                let cwd = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "cwd"))
                    .map(|cwd_string| PathBuf::from(cwd_string))
                    .map(|cwd| current_dir.join(cwd));
                let name = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "name"))
                    .map(|name_string| name_string.to_string());

                let layout_dir = config_options
                    .layout_dir
                    .clone()
                    .or_else(|| get_layout_dir(find_default_config_dir()));
                let (path_to_raw_layout, raw_layout, swap_layouts) =
                    Layout::stringified_from_path_or_default(layout.as_ref(), layout_dir).map_err(
                        |e| {
                            ConfigError::new_kdl_error(
                                format!("Failed to load layout: {}", e),
                                kdl_action.span().offset(),
                                kdl_action.span().len(),
                            )
                        },
                    )?;

                let layout = Layout::from_str(
                    &raw_layout,
                    path_to_raw_layout,
                    swap_layouts.as_ref().map(|(f, p)| (f.as_str(), p.as_str())),
                    cwd.clone(),
                )
                .map_err(|e| {
                    ConfigError::new_kdl_error(
                        format!("Failed to load layout: {}", e),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    )
                })?;

                let swap_tiled_layouts = Some(layout.swap_tiled_layouts.clone());
                let swap_floating_layouts = Some(layout.swap_floating_layouts.clone());

                let mut tabs = layout.tabs();
                if tabs.len() > 1 {
                    return Err(ConfigError::new_kdl_error(
                        "Tab layout cannot itself have tabs".to_string(),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    ));
                } else if !tabs.is_empty() {
                    let (tab_name, layout, floating_panes_layout) = tabs.drain(..).next().unwrap();
                    let name = tab_name.or(name);
                    let should_change_focus_to_new_tab = layout.focus.unwrap_or(true);

                    Ok(Action::NewTab {
                        tiled_layout: Some(layout),
                        floating_layouts: floating_panes_layout,
                        swap_tiled_layouts,
                        swap_floating_layouts,
                        tab_name: name,
                        should_change_focus_to_new_tab,
                        cwd,
                        initial_panes: None,
                        first_pane_unblock_condition: None,
                    })
                } else {
                    let (layout, floating_panes_layout) = layout.new_tab();
                    let should_change_focus_to_new_tab = layout.focus.unwrap_or(true);

                    Ok(Action::NewTab {
                        tiled_layout: Some(layout),
                        floating_layouts: floating_panes_layout,
                        swap_tiled_layouts,
                        swap_floating_layouts,
                        tab_name: name,
                        should_change_focus_to_new_tab,
                        cwd,
                        initial_panes: None,
                        first_pane_unblock_condition: None,
                    })
                }
            },
            "OverrideLayout" => {
                let command_metadata = action_children.iter().next();
                if command_metadata.is_none() {
                    return Ok(Action::OverrideLayout {
                        tabs: vec![],
                        retain_existing_terminal_panes: false,
                        retain_existing_plugin_panes: false,
                        apply_only_to_active_tab: false,
                    });
                }

                let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

                let layout = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "layout"))
                    .map(|layout_string| PathBuf::from(layout_string))
                    .or_else(|| config_options.default_layout.clone());
                let cwd = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "cwd"))
                    .map(|cwd_string| PathBuf::from(cwd_string))
                    .map(|cwd| current_dir.join(cwd));
                let name = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "name"))
                    .map(|name_string| name_string.to_string());
                let retain_existing_terminal_panes = command_metadata
                    .and_then(|c_m| {
                        kdl_child_bool_value_for_entry(c_m, "retain_existing_terminal_panes")
                    })
                    .unwrap_or(false);
                let retain_existing_plugin_panes = command_metadata
                    .and_then(|c_m| {
                        kdl_child_bool_value_for_entry(c_m, "retain_existing_plugin_panes")
                    })
                    .unwrap_or(false);
                let apply_only_to_active_tab = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "apply_only_to_active_tab"))
                    .unwrap_or(false);

                let layout_dir = config_options
                    .layout_dir
                    .clone()
                    .or_else(|| get_layout_dir(find_default_config_dir()));
                let (path_to_raw_layout, raw_layout, swap_layouts) =
                    Layout::stringified_from_path_or_default(layout.as_ref(), layout_dir).map_err(
                        |e| {
                            ConfigError::new_kdl_error(
                                format!("Failed to load layout: {}", e),
                                kdl_action.span().offset(),
                                kdl_action.span().len(),
                            )
                        },
                    )?;

                let layout = Layout::from_str(
                    &raw_layout,
                    path_to_raw_layout,
                    swap_layouts.as_ref().map(|(f, p)| (f.as_str(), p.as_str())),
                    cwd.clone(),
                )
                .map_err(|e| {
                    ConfigError::new_kdl_error(
                        format!("Failed to load layout: {}", e),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    )
                })?;

                let swap_tiled_layouts = Some(layout.swap_tiled_layouts.clone());
                let swap_floating_layouts = Some(layout.swap_floating_layouts.clone());

                let mut tabs = layout.tabs();
                if tabs.len() > 1 {
                    return Err(ConfigError::new_kdl_error(
                        "Tab layout cannot itself have tabs".to_string(),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    ));
                } else if !tabs.is_empty() {
                    let (tab_name, layout, floating_panes_layout) = tabs.drain(..).next().unwrap();
                    let name = tab_name.or(name);

                    let tab_layout_info = TabLayoutInfo {
                        tab_index: 0,
                        tab_name: name,
                        tiled_layout: layout,
                        floating_layouts: floating_panes_layout,
                        swap_tiled_layouts,
                        swap_floating_layouts,
                    };

                    Ok(Action::OverrideLayout {
                        tabs: vec![tab_layout_info],
                        retain_existing_terminal_panes,
                        retain_existing_plugin_panes,
                        apply_only_to_active_tab,
                    })
                } else {
                    let (layout, floating_panes_layout) = layout.new_tab();

                    let tab_layout_info = TabLayoutInfo {
                        tab_index: 0,
                        tab_name: name,
                        tiled_layout: layout,
                        floating_layouts: floating_panes_layout,
                        swap_tiled_layouts,
                        swap_floating_layouts,
                    };

                    Ok(Action::OverrideLayout {
                        tabs: vec![tab_layout_info],
                        retain_existing_terminal_panes,
                        retain_existing_plugin_panes,
                        apply_only_to_active_tab,
                    })
                }
            },
            "GoToTab" => parse_kdl_action_u8_arguments!(action_name, action_arguments, kdl_action),
            "TabNameInput" => {
                parse_kdl_action_u8_arguments!(action_name, action_arguments, kdl_action)
            },
            "SessionNameInput" => {
                parse_kdl_action_u8_arguments!(action_name, action_arguments, kdl_action)
            },
            "SearchInput" => {
                parse_kdl_action_u8_arguments!(action_name, action_arguments, kdl_action)
            },
            "SearchToggleOption" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "Run" => {
                let arguments = action_arguments.iter().copied();
                let mut args = kdl_arguments_that_are_strings(arguments)?;
                // Without a command, the pane runs the default shell, as `new-pane` without one
                // does: in `cwd`, if one is given.
                let command = if args.is_empty() {
                    None
                } else {
                    Some(args.remove(0))
                };
                let command_metadata = action_children.iter().next();
                let cwd = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "cwd"))
                    .map(|cwd_string| PathBuf::from(cwd_string));
                let name = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "name"))
                    .map(|name_string| name_string.to_string());
                let direction = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "direction"))
                    .and_then(|direction_string| Direction::from_str(direction_string).ok());
                let hold_on_close = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "close_on_exit"))
                    .and_then(|close_on_exit| Some(!close_on_exit))
                    .unwrap_or(true);
                let hold_on_start = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "start_suspended"))
                    .unwrap_or(false);
                let floating = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "floating"))
                    .unwrap_or(false);
                let in_place = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "in_place"))
                    .unwrap_or(false);
                let close_replaced_pane = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "close_replaced_pane"))
                    .unwrap_or(false);
                let stacked = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "stacked"))
                    .unwrap_or(false);
                let background = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "background"))
                    .unwrap_or(false);
                if background {
                    let Some(command) = command else {
                        return Err(ConfigError::new_kdl_error(
                            "No command found in Run action".into(),
                            kdl_action.span().offset(),
                            kdl_action.span().len(),
                        ));
                    };
                    return Ok(Action::RunInBackground {
                        command: RunCommandAction {
                            command: PathBuf::from(command),
                            args,
                            cwd,
                            ..Default::default()
                        },
                    });
                }
                // The default shell in `cwd` is an empty command (`RunCommandAction::default_shell_in`).
                let run_command_action =
                    (command.is_some() || cwd.is_some()).then(|| RunCommandAction {
                        command: PathBuf::from(command.unwrap_or_default()),
                        args,
                        cwd,
                        direction,
                        hold_on_close,
                        hold_on_start,
                        ..Default::default()
                    });
                let x = command_metadata
                    .and_then(|c_m| kdl_child_string_or_integer_value_for_entry(c_m, "x"));
                let y = command_metadata
                    .and_then(|c_m| kdl_child_string_or_integer_value_for_entry(c_m, "y"));
                let width = command_metadata
                    .and_then(|c_m| kdl_child_string_or_integer_value_for_entry(c_m, "width"));
                let height = command_metadata
                    .and_then(|c_m| kdl_child_string_or_integer_value_for_entry(c_m, "height"));
                let pinned =
                    command_metadata.and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "pinned"));
                let borderless = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "borderless"));
                let border_style = match command_metadata {
                    Some(command_metadata) => {
                        border_style_override_from_kdl_document(command_metadata, "border")?
                            .none_if_empty()
                    },
                    None => None,
                };
                if floating {
                    Ok(Action::NewFloatingPane {
                        command: run_command_action,
                        pane_name: name,
                        coordinates: FloatingPaneCoordinates::merge_border_style(
                            FloatingPaneCoordinates::new(x, y, width, height, pinned, borderless),
                            border_style,
                        ),
                        near_current_pane: false,
                        no_focus: false,
                        tab_id: None,
                    })
                } else if in_place {
                    Ok(Action::NewInPlacePane {
                        command: run_command_action,
                        pane_name: name,
                        near_current_pane: false,
                        no_focus: false,
                        pane_id_to_replace: None,
                        close_replaced_pane,
                        tab_id: None,
                    })
                } else if stacked {
                    Ok(Action::NewStackedPane {
                        command: run_command_action,
                        pane_name: name,
                        near_current_pane: false,
                        no_focus: false,
                        tab_id: None,
                    })
                } else {
                    Ok(Action::NewTiledPane {
                        direction,
                        command: run_command_action,
                        pane_name: name,
                        near_current_pane: false,
                        no_focus: false,
                        borderless,
                        border_style,
                        tab_id: None,
                    })
                }
            },
            "LaunchOrFocusPlugin" => {
                let arguments = action_arguments.iter().copied();
                let mut args = kdl_arguments_that_are_strings(arguments)?;
                if args.is_empty() {
                    return Err(ConfigError::new_kdl_error(
                        "No plugin found to launch in LaunchOrFocusPlugin".into(),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    ));
                }
                let plugin_path = args.remove(0);

                let command_metadata = action_children.iter().next();
                let should_float = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "floating"))
                    .unwrap_or(false);
                let move_to_focused_tab = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "move_to_focused_tab"))
                    .unwrap_or(false);
                let should_open_in_place = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "in_place"))
                    .unwrap_or(false);
                let close_replaced_pane = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "close_replaced_pane"))
                    .unwrap_or(false);
                let skip_plugin_cache = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "skip_plugin_cache"))
                    .unwrap_or(false);
                let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                let configuration = KdlLayoutParser::parse_plugin_user_configuration(&kdl_action)?;
                let initial_cwd = kdl_get_string_property_or_child_value!(kdl_action, "cwd")
                    .map(|s| PathBuf::from(s));
                let run_plugin_or_alias = RunPluginOrAlias::from_url(
                    &plugin_path,
                    &Some(configuration.inner().clone()),
                    None,
                    Some(current_dir),
                )
                .map_err(|e| {
                    ConfigError::new_kdl_error(
                        format!("Failed to parse plugin: {}", e),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    )
                })?
                .with_initial_cwd(initial_cwd);
                Ok(Action::LaunchOrFocusPlugin {
                    plugin: run_plugin_or_alias,
                    should_float,
                    move_to_focused_tab,
                    should_open_in_place,
                    close_replaced_pane,
                    skip_cache: skip_plugin_cache,
                    tab_id: None,
                })
            },
            "LaunchPlugin" => {
                let arguments = action_arguments.iter().copied();
                let mut args = kdl_arguments_that_are_strings(arguments)?;
                if args.is_empty() {
                    return Err(ConfigError::new_kdl_error(
                        "No plugin found to launch in LaunchPlugin".into(),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    ));
                }
                let plugin_path = args.remove(0);

                let command_metadata = action_children.iter().next();
                let should_float = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "floating"))
                    .unwrap_or(false);
                let should_open_in_place = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "in_place"))
                    .unwrap_or(false);
                let close_replaced_pane = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "close_replaced_pane"))
                    .unwrap_or(false);
                let skip_plugin_cache = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "skip_plugin_cache"))
                    .unwrap_or(false);
                let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                let configuration = KdlLayoutParser::parse_plugin_user_configuration(&kdl_action)?;
                let run_plugin_or_alias = RunPluginOrAlias::from_url(
                    &plugin_path,
                    &Some(configuration.inner().clone()),
                    None,
                    Some(current_dir),
                )
                .map_err(|e| {
                    ConfigError::new_kdl_error(
                        format!("Failed to parse plugin: {}", e),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    )
                })?;
                Ok(Action::LaunchPlugin {
                    plugin: run_plugin_or_alias,
                    should_float,
                    should_open_in_place,
                    close_replaced_pane,
                    skip_cache: skip_plugin_cache,
                    cwd: None, // we explicitly do not send the current dir here so that it will be
                    // filled from the active pane == better UX
                    no_focus: false,
                    tab_id: None,
                })
            },
            "PreviousSwapLayout" => Ok(Action::PreviousSwapLayout),
            "NextSwapLayout" => Ok(Action::NextSwapLayout),
            "ApplyTiledSwapLayout" | "ApplyFloatingSwapLayout" => {
                parse_kdl_action_char_or_string_arguments!(
                    action_name,
                    action_arguments,
                    kdl_action
                )
            },
            "BreakPane" => Ok(Action::BreakPane),
            "BreakPaneRight" => Ok(Action::BreakPaneRight),
            "BreakPaneLeft" => Ok(Action::BreakPaneLeft),
            "RenameSession" => parse_kdl_action_char_or_string_arguments!(
                action_name,
                action_arguments,
                kdl_action
            ),
            "MessagePlugin" => {
                let arguments = action_arguments.iter().copied();
                let mut args = kdl_arguments_that_are_strings(arguments)?;
                let plugin_path = if args.is_empty() {
                    None
                } else {
                    Some(args.remove(0))
                };

                let command_metadata = action_children.iter().next();
                let launch_new = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "launch_new"))
                    .unwrap_or(false);
                let skip_cache = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "skip_cache"))
                    .unwrap_or(false);
                let should_float = command_metadata
                    .and_then(|c_m| kdl_child_bool_value_for_entry(c_m, "floating"))
                    .unwrap_or(false);
                let name = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "name"))
                    .map(|n| n.to_owned());
                let payload = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "payload"))
                    .map(|p| p.to_owned());
                let title = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "title"))
                    .map(|t| t.to_owned());
                let configuration = KdlLayoutParser::parse_plugin_user_configuration(&kdl_action)?;
                let configuration = if configuration.inner().is_empty() {
                    None
                } else {
                    Some(configuration.inner().clone())
                };
                let cwd = kdl_get_string_property_or_child_value!(kdl_action, "cwd")
                    .map(|s| PathBuf::from(s));

                let name = name
                    // first we try to take the explicitly supplied message name
                    // then we use the plugin, to facilitate using aliases
                    .or_else(|| plugin_path.clone())
                    // then we use a uuid to at least have some sort of identifier for this message
                    .or_else(|| Some(Uuid::new_v4().to_string()));

                Ok(Action::KeybindPipe {
                    name,
                    payload,
                    args: None, // TODO: consider supporting this if there's a need
                    plugin: plugin_path,
                    configuration,
                    launch_new,
                    skip_cache,
                    floating: Some(should_float),
                    in_place: None, // TODO: support this
                    cwd,
                    pane_title: title,
                    plugin_id: None,
                })
            },
            "MessagePluginId" => {
                let arguments = action_arguments.iter().copied();
                let mut args = kdl_arguments_that_are_digits(arguments)?;
                let plugin_id = if args.is_empty() {
                    None
                } else {
                    Some(args.remove(0) as u32)
                };

                let command_metadata = action_children.iter().next();
                let launch_new = false;
                let skip_cache = false;
                let name = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "name"))
                    .map(|n| n.to_owned());
                let payload = command_metadata
                    .and_then(|c_m| kdl_child_string_value_for_entry(c_m, "payload"))
                    .map(|p| p.to_owned());
                let configuration = None;

                let name = name
                    // if no name is provided, we use a uuid to at least have some sort of identifier for this message
                    .or_else(|| Some(Uuid::new_v4().to_string()));

                Ok(Action::KeybindPipe {
                    name,
                    payload,
                    args: None, // TODO: consider supporting this if there's a need
                    plugin: None,
                    configuration,
                    launch_new,
                    skip_cache,
                    floating: None,
                    in_place: None, // TODO: support this
                    cwd: None,
                    pane_title: None,
                    plugin_id,
                })
            },
            "TogglePanePinned" => Ok(Action::TogglePanePinned),
            "NewFloatingPane" => Ok(Action::NewFloatingPane {
                command: None,
                pane_name: None,
                coordinates: None,
                near_current_pane: false,
                no_focus: false,
                tab_id: None,
            }),
            "CloseFocusByPaneId"
            | "ToggleFocusFullscreenByPaneId"
            | "TogglePaneEmbedOrFloatingByPaneId"
            | "TogglePanePinnedByPaneId"
            | "TogglePaneInGroupByPaneId"
            | "MutePaneByPaneId"
            | "IgnorePaneOutputByPaneId"
            | "WatchPaneByPaneId"
            | "HideBarByPaneId"
            | "PasteFromClipboardByPaneId"
            | "ToggleStackListOrientationByPaneId"
            | "StartRenamePaneByPaneId" => {
                let entry = action_arguments.first().ok_or_else(|| {
                    ConfigError::new_kdl_error(
                        format!(
                            "{} needs a pane id such as \"terminal_1\" (it can only be left out inside context_menu)",
                            action_name
                        ),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    )
                })?;
                let pane_id_string = entry.value().as_string().ok_or_else(|| {
                    kdl_parsing_error!(
                        format!("{} expects a pane id such as \"terminal_1\"", action_name),
                        entry
                    )
                })?;
                let pane_id = PaneId::from_str(pane_id_string).map_err(|_| {
                    kdl_parsing_error!(format!("Malformed pane id: {}", pane_id_string), entry)
                })?;
                Ok(match action_name {
                    "CloseFocusByPaneId" => Action::CloseFocusByPaneId { pane_id },
                    "ToggleFocusFullscreenByPaneId" => {
                        Action::ToggleFocusFullscreenByPaneId { pane_id }
                    },
                    "TogglePaneEmbedOrFloatingByPaneId" => {
                        Action::TogglePaneEmbedOrFloatingByPaneId { pane_id }
                    },
                    "TogglePanePinnedByPaneId" => Action::TogglePanePinnedByPaneId { pane_id },
                    "TogglePaneInGroupByPaneId" => Action::TogglePaneInGroupByPaneId { pane_id },
                    "MutePaneByPaneId" => Action::MutePaneByPaneId { pane_id },
                    "IgnorePaneOutputByPaneId" => Action::IgnorePaneOutputByPaneId { pane_id },
                    "WatchPaneByPaneId" => Action::WatchPaneByPaneId { pane_id },
                    "HideBarByPaneId" => Action::HideBarByPaneId { pane_id },
                    "PasteFromClipboardByPaneId" => Action::PasteFromClipboardByPaneId { pane_id },
                    "ToggleStackListOrientationByPaneId" => {
                        Action::ToggleStackListOrientationByPaneId { pane_id }
                    },
                    _ => Action::StartRenamePaneByPaneId { pane_id },
                })
            },
            "CloseTabById" | "StartRenameTabByTabId" | "MuteTabByTabId" => {
                let entry = action_arguments.first().ok_or_else(|| {
                    ConfigError::new_kdl_error(
                        format!(
                            "{} needs a tab id (it can only be left out inside context_menu)",
                            action_name
                        ),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    )
                })?;
                let id = entry.value().as_i64().ok_or_else(|| {
                    kdl_parsing_error!(format!("{} expects a tab id", action_name), entry)
                })? as u64;
                if action_name == "CloseTabById" {
                    Ok(Action::CloseTabById { id })
                } else if action_name == "MuteTabByTabId" {
                    Ok(Action::MuteTabByTabId { id })
                } else {
                    Ok(Action::StartRenameTabByTabId { id })
                }
            },
            "MoveTabByTabId" => {
                let direction_entry = action_arguments.first().ok_or_else(|| {
                    ConfigError::new_kdl_error(
                        "MoveTabByTabId expects a direction".into(),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    )
                })?;
                let direction = direction_entry
                    .value()
                    .as_string()
                    .and_then(|d| Direction::from_str(d).ok())
                    .filter(|d| !d.is_vertical())
                    .ok_or_else(|| {
                        kdl_parsing_error!(
                            "MoveTabByTabId expects \"left\" or \"right\"".into(),
                            direction_entry
                        )
                    })?;
                let id_entry = action_arguments.get(1).ok_or_else(|| {
                    ConfigError::new_kdl_error(
                        "MoveTabByTabId needs a tab id after the direction (it can only be left out inside context_menu)".into(),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    )
                })?;
                let id = id_entry.value().as_i64().ok_or_else(|| {
                    kdl_parsing_error!("MoveTabByTabId expects a tab id".into(), id_entry)
                })? as u64;
                Ok(Action::MoveTabByTabId { id, direction })
            },
            "MoveTabToPosition" => {
                let position_entry = action_arguments.first().ok_or_else(|| {
                    ConfigError::new_kdl_error(
                        "MoveTabToPosition expects a position".into(),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    )
                })?;
                let position = tab_position_from_kdl_entry(position_entry)?;
                let id_entry = action_arguments.get(1).ok_or_else(|| {
                    ConfigError::new_kdl_error(
                        "MoveTabToPosition needs a tab id after the position (it can only be left out inside context_menu)".into(),
                        kdl_action.span().offset(),
                        kdl_action.span().len(),
                    )
                })?;
                let id = id_entry.value().as_i64().ok_or_else(|| {
                    kdl_parsing_error!("MoveTabToPosition expects a tab id".into(), id_entry)
                })? as u64;
                Ok(Action::MoveTabToPosition { id, position })
            },
            "TogglePaneInGroup" => Ok(Action::TogglePaneInGroup),
            "ToggleGroupMarking" => Ok(Action::ToggleGroupMarking),
            _ => Err(ConfigError::new_kdl_error(
                format!("Unsupported action: {}", action_name).into(),
                kdl_action.span().offset(),
                kdl_action.span().len(),
            )),
        }
    }
}

#[macro_export]
macro_rules! kdl_property_first_arg_as_string {
    ( $kdl_node:expr, $property_name:expr ) => {
        $kdl_node
            .get($property_name)
            .and_then(|p| p.entries().iter().next())
            .and_then(|p| p.value().as_string())
    };
}

#[macro_export]
macro_rules! kdl_property_first_arg_as_string_or_error {
    ( $kdl_node:expr, $property_name:expr ) => {{
        match $kdl_node.get($property_name) {
            Some(property) => match property.entries().iter().next() {
                Some(first_entry) => match first_entry.value().as_string() {
                    Some(string_entry) => Some((string_entry, first_entry)),
                    None => {
                        return Err(ConfigError::new_kdl_error(
                            format!(
                                "Property {} must be a string, found: {}",
                                $property_name,
                                first_entry.value()
                            ),
                            property.span().offset(),
                            property.span().len(),
                        ));
                    },
                },
                None => {
                    return Err(ConfigError::new_kdl_error(
                        format!("Property {} must have a value", $property_name),
                        property.span().offset(),
                        property.span().len(),
                    ));
                },
            },
            None => None,
        }
    }};
}

#[macro_export]
macro_rules! kdl_property_first_arg_as_bool_or_error {
    ( $kdl_node:expr, $property_name:expr ) => {{
        match $kdl_node.get($property_name) {
            Some(property) => match property.entries().iter().next() {
                Some(first_entry) => match first_entry.value().as_bool() {
                    Some(bool_entry) => Some((bool_entry, first_entry)),
                    None => {
                        return Err(ConfigError::new_kdl_error(
                            format!(
                                "Property {} must be true or false, found {}",
                                $property_name,
                                first_entry.value()
                            ),
                            property.span().offset(),
                            property.span().len(),
                        ));
                    },
                },
                None => {
                    return Err(ConfigError::new_kdl_error(
                        format!("Property {} must have a value", $property_name),
                        property.span().offset(),
                        property.span().len(),
                    ));
                },
            },
            None => None,
        }
    }};
}

#[macro_export]
macro_rules! kdl_property_first_arg_as_i64_or_error {
    ( $kdl_node:expr, $property_name:expr ) => {{
        match $kdl_node.get($property_name) {
            Some(property) => match property.entries().iter().next() {
                Some(first_entry) => match first_entry.value().as_i64() {
                    Some(int_entry) => Some((int_entry, first_entry)),
                    None => {
                        return Err(ConfigError::new_kdl_error(
                            format!(
                                "Property {} must be numeric, found {}",
                                $property_name,
                                first_entry.value()
                            ),
                            property.span().offset(),
                            property.span().len(),
                        ));
                    },
                },
                None => {
                    return Err(ConfigError::new_kdl_error(
                        format!("Property {} must have a value", $property_name),
                        property.span().offset(),
                        property.span().len(),
                    ));
                },
            },
            None => None,
        }
    }};
}

#[macro_export]
macro_rules! kdl_has_string_argument {
    ( $kdl_node:expr, $string_argument:expr ) => {
        $kdl_node
            .entries()
            .iter()
            .find(|e| e.value().as_string() == Some($string_argument))
            .is_some()
    };
}

#[macro_export]
macro_rules! kdl_children_property_first_arg_as_string {
    ( $kdl_node:expr, $property_name:expr ) => {
        $kdl_node
            .children()
            .and_then(|c| c.get($property_name))
            .and_then(|p| p.entries().iter().next())
            .and_then(|p| p.value().as_string())
    };
}

#[macro_export]
macro_rules! kdl_property_first_arg_as_bool {
    ( $kdl_node:expr, $property_name:expr ) => {
        $kdl_node
            .get($property_name)
            .and_then(|p| p.entries().iter().next())
            .and_then(|p| p.value().as_bool())
    };
}

#[macro_export]
macro_rules! kdl_children_property_first_arg_as_bool {
    ( $kdl_node:expr, $property_name:expr ) => {
        $kdl_node
            .children()
            .and_then(|c| c.get($property_name))
            .and_then(|p| p.entries().iter().next())
            .and_then(|p| p.value().as_bool())
    };
}

#[macro_export]
macro_rules! kdl_property_first_arg_as_i64 {
    ( $kdl_node:expr, $property_name:expr ) => {
        $kdl_node
            .get($property_name)
            .and_then(|p| p.entries().iter().next())
            .and_then(|p| p.value().as_i64())
    };
}

#[macro_export]
macro_rules! kdl_get_child {
    ( $kdl_node:expr, $child_name:expr ) => {
        $kdl_node.children().and_then(|c| c.get($child_name))
    };
}

#[macro_export]
macro_rules! kdl_get_child_entry_bool_value {
    ( $kdl_node:expr, $child_name:expr ) => {
        $kdl_node
            .children()
            .and_then(|c| c.get($child_name))
            .and_then(|c| c.get(0))
            .and_then(|c| c.value().as_bool())
    };
}

#[macro_export]
macro_rules! kdl_get_child_entry_string_value {
    ( $kdl_node:expr, $child_name:expr ) => {
        $kdl_node
            .children()
            .and_then(|c| c.get($child_name))
            .and_then(|c| c.get(0))
            .and_then(|c| c.value().as_string())
    };
}

#[macro_export]
macro_rules! kdl_get_bool_property_or_child_value {
    ( $kdl_node:expr, $name:expr ) => {
        $kdl_node
            .get($name)
            .and_then(|e| e.value().as_bool())
            .or_else(|| {
                $kdl_node
                    .children()
                    .and_then(|c| c.get($name))
                    .and_then(|c| c.get(0))
                    .and_then(|c| c.value().as_bool())
            })
    };
}

#[macro_export]
macro_rules! kdl_get_bool_property_or_child_value_with_error {
    ( $kdl_node:expr, $name:expr ) => {
        match $kdl_node.get($name) {
            Some(e) => match e.value().as_bool() {
                Some(bool_value) => Some(bool_value),
                None => {
                    return Err(kdl_parsing_error!(
                        format!(
                            "{} should be either true or false, found {}",
                            $name,
                            e.value()
                        ),
                        e
                    ))
                },
            },
            None => {
                let child_value = $kdl_node
                    .children()
                    .and_then(|c| c.get($name))
                    .and_then(|c| c.get(0));
                match child_value {
                    Some(e) => match e.value().as_bool() {
                        Some(bool_value) => Some(bool_value),
                        None => {
                            return Err(kdl_parsing_error!(
                                format!(
                                    "{} should be either true or false, found {}",
                                    $name,
                                    e.value()
                                ),
                                e
                            ))
                        },
                    },
                    None => {
                        if let Some(child_node) = kdl_child_with_name!($kdl_node, $name) {
                            return Err(kdl_parsing_error!(
                                format!(
                                    "{} must have a value, eg. '{} true'",
                                    child_node.name().value(),
                                    child_node.name().value()
                                ),
                                child_node
                            ));
                        }
                        None
                    },
                }
            },
        }
    };
}

#[macro_export]
macro_rules! kdl_property_or_child_value_node {
    ( $kdl_node:expr, $name:expr ) => {
        $kdl_node.get($name).or_else(|| {
            $kdl_node
                .children()
                .and_then(|c| c.get($name))
                .and_then(|c| c.get(0))
        })
    };
}

#[macro_export]
macro_rules! kdl_child_with_name {
    ( $kdl_node:expr, $name:expr ) => {{
        $kdl_node
            .children()
            .and_then(|children| children.nodes().iter().find(|c| c.name().value() == $name))
    }};
}

#[macro_export]
macro_rules! kdl_child_with_name_or_error {
    ( $kdl_node:expr, $name:expr) => {{
        $kdl_node
            .children()
            .and_then(|children| children.nodes().iter().find(|c| c.name().value() == $name))
            .ok_or(ConfigError::new_kdl_error(
                format!("Missing node {}", $name).into(),
                $kdl_node.span().offset(),
                $kdl_node.span().len(),
            ))
    }};
}

#[macro_export]
macro_rules! kdl_get_string_property_or_child_value_with_error {
    ( $kdl_node:expr, $name:expr ) => {
        match $kdl_node.get($name) {
            Some(e) => match e.value().as_string() {
                Some(string_value) => Some(string_value),
                None => {
                    return Err(kdl_parsing_error!(
                        format!(
                            "{} should be a string, found {} - not a string",
                            $name,
                            e.value()
                        ),
                        e
                    ))
                },
            },
            None => {
                let child_value = $kdl_node
                    .children()
                    .and_then(|c| c.get($name))
                    .and_then(|c| c.get(0));
                match child_value {
                    Some(e) => match e.value().as_string() {
                        Some(string_value) => Some(string_value),
                        None => {
                            return Err(kdl_parsing_error!(
                                format!(
                                    "{} should be a string, found {} - not a string",
                                    $name,
                                    e.value()
                                ),
                                e
                            ))
                        },
                    },
                    None => {
                        if let Some(child_node) = kdl_child_with_name!($kdl_node, $name) {
                            return Err(kdl_parsing_error!(
                                format!(
                                    "{} must have a value, eg. '{} \"foo\"'",
                                    child_node.name().value(),
                                    child_node.name().value()
                                ),
                                child_node
                            ));
                        }
                        None
                    },
                }
            },
        }
    };
}

#[macro_export]
macro_rules! kdl_get_property_or_child {
    ( $kdl_node:expr, $name:expr ) => {
        $kdl_node.get($name).or_else(|| {
            $kdl_node
                .children()
                .and_then(|c| c.get($name))
                .and_then(|c| c.get(0))
        })
    };
}

#[macro_export]
macro_rules! kdl_get_int_property_or_child_value {
    ( $kdl_node:expr, $name:expr ) => {
        $kdl_node
            .get($name)
            .and_then(|e| e.value().as_i64())
            .or_else(|| {
                $kdl_node
                    .children()
                    .and_then(|c| c.get($name))
                    .and_then(|c| c.get(0))
                    .and_then(|c| c.value().as_i64())
            })
    };
}

#[macro_export]
macro_rules! kdl_get_string_entry {
    ( $kdl_node:expr, $entry_name:expr ) => {
        $kdl_node
            .get($entry_name)
            .and_then(|e| e.value().as_string())
    };
}

#[macro_export]
macro_rules! kdl_get_int_entry {
    ( $kdl_node:expr, $entry_name:expr ) => {
        $kdl_node.get($entry_name).and_then(|e| e.value().as_i64())
    };
}

impl Options {
    pub fn from_kdl(kdl_options: &KdlDocument) -> Result<Self, ConfigError> {
        let on_force_close =
            match kdl_property_first_arg_as_string_or_error!(kdl_options, "on_force_close") {
                Some((string, entry)) => Some(OnForceClose::from_str(string).map_err(|_| {
                    kdl_parsing_error!(
                        format!("Invalid value for on_force_close: '{}'", string),
                        entry
                    )
                })?),
                None => None,
            };
        let simplified_ui =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "simplified_ui").map(|(v, _)| v);
        let default_shell =
            kdl_property_first_arg_as_string_or_error!(kdl_options, "default_shell")
                .map(|(string, _entry)| PathBuf::from(string));
        let default_cwd = kdl_property_first_arg_as_string_or_error!(kdl_options, "default_cwd")
            .map(|(string, _entry)| PathBuf::from(string));
        let pane_frames =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "pane_frames").map(|(v, _)| v);
        let pane_frame_style =
            match kdl_property_first_arg_as_string_or_error!(kdl_options, "pane_frame_style") {
                Some((string, entry)) => Some(PaneFrameStyle::from_str(string).map_err(|_| {
                    kdl_parsing_error!(
                        format!("Invalid value for pane_frame_style: '{}'", string),
                        entry
                    )
                })?),
                None => None,
            };
        let auto_layout =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "auto_layout").map(|(v, _)| v);
        let theme = kdl_property_first_arg_as_string_or_error!(kdl_options, "theme")
            .map(|(theme, _entry)| theme.to_string());
        let theme_dark = kdl_property_first_arg_as_string_or_error!(kdl_options, "theme_dark")
            .map(|(theme, _entry)| theme.to_string());
        let theme_light = kdl_property_first_arg_as_string_or_error!(kdl_options, "theme_light")
            .map(|(theme, _entry)| theme.to_string());
        let explicit_theme_hue =
            match kdl_property_first_arg_as_string_or_error!(kdl_options, "explicit_theme_hue") {
                Some((string, entry)) => Some(ThemeHue::from_str(string).map_err(|_| {
                    kdl_parsing_error!(
                        format!("Invalid value for explicit_theme_hue: '{}'", string),
                        entry
                    )
                })?),
                None => None,
            };
        let default_mode =
            match kdl_property_first_arg_as_string_or_error!(kdl_options, "default_mode") {
                Some((string, entry)) => Some(InputMode::from_str(string).map_err(|_| {
                    kdl_parsing_error!(format!("Invalid input mode: '{}'", string), entry)
                })?),
                None => None,
            };
        let default_layout =
            kdl_property_first_arg_as_string_or_error!(kdl_options, "default_layout")
                .map(|(string, _entry)| PathBuf::from(string));
        let layout_dir = kdl_property_first_arg_as_string_or_error!(kdl_options, "layout_dir")
            .map(|(string, _entry)| PathBuf::from(string));
        let theme_dir = kdl_property_first_arg_as_string_or_error!(kdl_options, "theme_dir")
            .map(|(string, _entry)| PathBuf::from(string));
        let keybinds_dir = kdl_property_first_arg_as_string_or_error!(kdl_options, "keybinds_dir")
            .map(|(string, _entry)| PathBuf::from(string));
        let double_tap_delay =
            match kdl_property_first_arg_as_i64_or_error!(kdl_options, "double_tap_delay") {
                Some((value, entry)) => Some(u64::try_from(value).map_err(|_| {
                    kdl_parsing_error!("double_tap_delay must be non-negative".to_owned(), entry)
                })?),
                None => None,
            };
        let mouse_mode =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "mouse_mode").map(|(v, _)| v);
        let scroll_buffer_size =
            kdl_property_first_arg_as_i64_or_error!(kdl_options, "scroll_buffer_size")
                .map(|(scroll_buffer_size, _entry)| scroll_buffer_size as usize);
        let copy_command = kdl_property_first_arg_as_string_or_error!(kdl_options, "copy_command")
            .map(|(copy_command, _entry)| copy_command.to_string());
        let copy_clipboard =
            match kdl_property_first_arg_as_string_or_error!(kdl_options, "copy_clipboard") {
                Some((string, entry)) => Some(Clipboard::from_str(string).map_err(|_| {
                    kdl_parsing_error!(
                        format!("Invalid value for copy_clipboard: '{}'", string),
                        entry
                    )
                })?),
                None => None,
            };
        let copy_on_select =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "copy_on_select").map(|(v, _)| v);
        let osc8_hyperlinks =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "osc8_hyperlinks")
                .map(|(v, _)| v);
        let scrollback_editor =
            kdl_property_first_arg_as_string_or_error!(kdl_options, "scrollback_editor")
                .map(|(string, _entry)| PathBuf::from(string));
        let mirror_session =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "mirror_session").map(|(v, _)| v);
        let session_name = kdl_property_first_arg_as_string_or_error!(kdl_options, "session_name")
            .map(|(session_name, _entry)| session_name.to_string());
        let attach_to_session =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "attach_to_session")
                .map(|(v, _)| v);
        let session_serialization =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "session_serialization")
                .map(|(v, _)| v);
        let serialize_pane_viewport =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "serialize_pane_viewport")
                .map(|(v, _)| v);
        let scrollback_lines_to_serialize =
            kdl_property_first_arg_as_i64_or_error!(kdl_options, "scrollback_lines_to_serialize")
                .map(|(v, _)| v as usize);
        let styled_underlines =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "styled_underlines")
                .map(|(v, _)| v);
        let serialization_interval =
            kdl_property_first_arg_as_i64_or_error!(kdl_options, "serialization_interval")
                .map(|(scroll_buffer_size, _entry)| scroll_buffer_size as u64);
        let disable_session_metadata =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "disable_session_metadata")
                .map(|(v, _)| v);
        let support_kitty_keyboard_protocol = kdl_property_first_arg_as_bool_or_error!(
            kdl_options,
            "support_kitty_keyboard_protocol"
        )
        .map(|(v, _)| v);
        let support_kitty_graphics_protocol = kdl_property_first_arg_as_bool_or_error!(
            kdl_options,
            "support_kitty_graphics_protocol"
        )
        .map(|(v, _)| v);
        let grapheme_clusters =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "grapheme_clusters")
                .map(|(v, _)| v);
        let nested_session_host_check =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "nested_session_host_check")
                .map(|(v, _)| v);
        let mirror_resizes_source_pane =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "mirror_resizes_source_pane")
                .map(|(v, _)| v);
        let live_view_release_key =
            kdl_property_first_arg_as_string_or_error!(kdl_options, "live_view_release_key")
                .map(|(key, _entry)| key.to_string());
        let web_server =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "web_server").map(|(v, _)| v);
        let web_sharing =
            match kdl_property_first_arg_as_string_or_error!(kdl_options, "web_sharing") {
                Some((string, entry)) => Some(WebSharing::from_str(string).map_err(|_| {
                    kdl_parsing_error!(
                        format!("Invalid value for web_sharing: '{}'", string),
                        entry
                    )
                })?),
                None => None,
            };
        let stacked_resize =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "stacked_resize").map(|(v, _)| v);
        let stacked_pane_list =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "stacked_pane_list")
                .map(|(v, _)| v);
        let stacked_pane_list_orientation = match kdl_property_first_arg_as_string_or_error!(
            kdl_options,
            "stacked_pane_list_orientation"
        ) {
            Some((string, entry)) => {
                Some(StackListOrientation::from_str(string).map_err(|_| {
                    kdl_parsing_error!(
                        format!(
                            "Invalid value for stacked_pane_list_orientation: '{}'",
                            string
                        ),
                        entry
                    )
                })?)
            },
            None => None,
        };
        let show_startup_tips =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "show_startup_tips")
                .map(|(v, _)| v);
        let redact_diagnostics =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "redact_diagnostics")
                .map(|(v, _)| v);
        let show_release_notes =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "show_release_notes")
                .map(|(v, _)| v);
        let show_setup_screen =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "show_setup_screen")
                .map(|(v, _)| v);
        let advanced_mouse_actions =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "advanced_mouse_actions")
                .map(|(v, _)| v);
        let mouse_scroll_resize =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "mouse_scroll_resize")
                .map(|(v, _)| v);
        let scroll_mode_sync =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "scroll_mode_sync")
                .map(|(v, _)| v);
        let mouse_hover_effects =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "mouse_hover_effects")
                .map(|(v, _)| v);
        let mouse_hover_tips =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "mouse_hover_tips")
                .map(|(v, _)| v);
        let web_server_ip =
            match kdl_property_first_arg_as_string_or_error!(kdl_options, "web_server_ip") {
                Some((string, entry)) => Some(IpAddr::from_str(string).map_err(|_| {
                    kdl_parsing_error!(
                        format!("Invalid value for web_server_ip: '{}'", string),
                        entry
                    )
                })?),
                None => None,
            };
        let web_server_port =
            kdl_property_first_arg_as_i64_or_error!(kdl_options, "web_server_port")
                .map(|(web_server_port, _entry)| web_server_port as u16);
        let web_server_cert =
            kdl_property_first_arg_as_string_or_error!(kdl_options, "web_server_cert")
                .map(|(string, _entry)| PathBuf::from(string));
        let web_server_key =
            kdl_property_first_arg_as_string_or_error!(kdl_options, "web_server_key")
                .map(|(string, _entry)| PathBuf::from(string));
        let enforce_https_for_localhost =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "enforce_https_for_localhost")
                .map(|(v, _)| v);
        let dangerously_allow_web_serving_without_a_certificate =
            kdl_property_first_arg_as_bool_or_error!(
                kdl_options,
                "dangerously_allow_web_serving_without_a_certificate"
            )
            .map(|(v, _)| v);
        let post_command_discovery_hook =
            kdl_property_first_arg_as_string_or_error!(kdl_options, "post_command_discovery_hook")
                .map(|(hook, _entry)| hook.to_string());
        let client_async_worker_tasks =
            match kdl_property_first_arg_as_i64_or_error!(kdl_options, "client_async_worker_tasks")
            {
                Some((value, _)) if value >= 0 => Some(value as usize),
                Some((value, entry)) => {
                    return Err(kdl_parsing_error!(
                        format!(
                        "Number of client async worker tasks must be greater than 0, found '{}'",
                        value
                    ),
                        entry
                    ));
                },
                None => None,
            };
        let visual_bell =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "visual_bell").map(|(v, _)| v);
        let focus_follows_mouse =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "focus_follows_mouse")
                .map(|(v, _)| v);
        let mouse_click_through =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "mouse_click_through")
                .map(|(v, _)| v);
        let context_menu_enabled =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "context_menu_enabled")
                .map(|(v, _)| v);
        let osc133_command_selection =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "osc133_command_selection")
                .map(|(v, _)| v);
        let word_separators =
            kdl_property_first_arg_as_string_or_error!(kdl_options, "word_separators")
                .map(|(separators, _entry)| separators.to_string());
        let nested_session_handling = match kdl_property_first_arg_as_string_or_error!(
            kdl_options,
            "nested_session_handling"
        ) {
            Some((value, entry)) => {
                use crate::input::options::NestedSessionHandling;
                match value.parse::<NestedSessionHandling>() {
                    Ok(v) => Some(v),
                    Err(e) => return Err(kdl_parsing_error!(e, entry)),
                }
            },
            None => None,
        };
        let host_notification_protocol = match kdl_property_first_arg_as_string_or_error!(
            kdl_options,
            "host_notification_protocol"
        ) {
            Some((value, entry)) => {
                use crate::input::options::HostNotificationProtocol;
                match value.parse::<HostNotificationProtocol>() {
                    Ok(v) => Some(v),
                    Err(e) => return Err(kdl_parsing_error!(e, entry)),
                }
            },
            None => None,
        };
        let dangerously_enable_paste_buffer_read = kdl_property_first_arg_as_bool_or_error!(
            kdl_options,
            "dangerously_enable_paste_buffer_read"
        )
        .map(|(v, _)| v);
        let session_indicator =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "session_indicator")
                .map(|(v, _)| v);
        let swap_layout_notification =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "swap_layout_notification")
                .map(|(v, _)| v);
        let on_quit = match kdl_property_first_arg_as_string_or_error!(kdl_options, "on_quit") {
            Some((value, entry)) => match value.parse::<crate::input::options::OnQuit>() {
                Ok(v) => Some(v),
                Err(e) => return Err(kdl_parsing_error!(e, entry)),
            },
            None => None,
        };
        let bars_hidden_on_start = match kdl_options.get("bars_hidden_on_start") {
            Some(property) => {
                let names = kdl_arguments_that_are_strings(property.entries().iter())?;
                let joined = names.join(",");
                match joined.parse::<HiddenBars>() {
                    Ok(hidden_bars) => Some(hidden_bars),
                    Err(e) => {
                        return Err(ConfigError::new_kdl_error(
                            e,
                            property.span().offset(),
                            property.span().len(),
                        ))
                    },
                }
            },
            None => None,
        };
        let hidden_bars_notification =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "hidden_bars_notification")
                .map(|(v, _)| v);
        let mode_hints_when_bars_hidden =
            kdl_property_first_arg_as_bool_or_error!(kdl_options, "mode_hints_when_bars_hidden")
                .map(|(v, _)| v);

        Ok(Options {
            simplified_ui,
            theme,
            theme_dark,
            theme_light,
            explicit_theme_hue,
            default_mode,
            default_shell,
            default_cwd,
            default_layout,
            layout_dir,
            theme_dir,
            keybinds_dir,
            keybinds_preset: None,
            keybinds_primary: None,
            keybinds_secondary: None,
            keybinds_unlock: None,
            mouse_mode,
            double_tap_delay,
            pane_frames,
            pane_frame_style,
            mirror_session,
            on_force_close,
            scroll_buffer_size,
            copy_command,
            copy_clipboard,
            copy_on_select,
            osc8_hyperlinks,
            scrollback_editor,
            session_name,
            attach_to_session,
            auto_layout,
            session_serialization,
            serialize_pane_viewport,
            scrollback_lines_to_serialize,
            styled_underlines,
            serialization_interval,
            disable_session_metadata,
            support_kitty_keyboard_protocol,
            support_kitty_graphics_protocol,
            grapheme_clusters,
            nested_session_host_check,
            mirror_resizes_source_pane,
            live_view_release_key,
            web_server,
            web_sharing,
            stacked_resize,
            stacked_pane_list,
            stacked_pane_list_orientation,
            show_startup_tips,
            redact_diagnostics,
            show_release_notes,
            show_setup_screen,
            advanced_mouse_actions,
            mouse_scroll_resize,
            scroll_mode_sync,
            mouse_hover_effects,
            mouse_hover_tips,
            visual_bell,
            focus_follows_mouse,
            mouse_click_through,
            context_menu_enabled,
            osc133_command_selection,
            word_separators,
            host_notification_protocol,
            web_server_ip,
            web_server_port,
            web_server_cert,
            web_server_key,
            enforce_https_for_localhost,
            dangerously_allow_web_serving_without_a_certificate,
            post_command_discovery_hook,
            client_async_worker_tasks,
            nested_session_handling,
            dangerously_enable_paste_buffer_read,
            session_indicator,
            swap_layout_notification,
            on_quit,
            bars_hidden_on_start,
            hidden_bars_notification,
            mode_hints_when_bars_hidden,
        })
    }
    pub fn from_string(stringified_keybindings: &String) -> Result<Self, ConfigError> {
        let document: KdlDocument = stringified_keybindings.parse()?;
        Options::from_kdl(&document)
    }
    fn simplified_ui_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Use a simplified UI without special fonts (arrow glyphs)",
            "// Options:",
            "//   - true",
            "//   - false (Default)",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("simplified_ui");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(simplified_ui) = self.simplified_ui {
            let mut node = create_node(simplified_ui);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(true);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn osc8_hyperlinks_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Enable OSC8 hyperlink output",
            "// Options:",
            "//   - true (Default)",
            "//   - false",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("osc8_hyperlinks");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(osc8_hyperlinks) = self.osc8_hyperlinks {
            let mut node = create_node(osc8_hyperlinks);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(true);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn theme_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// Choose the theme that is specified in the themes section.",
            "// Default: default",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("theme");
            node.push(node_value.to_owned());
            node
        };
        if let Some(theme) = &self.theme {
            let mut node = create_node(theme);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("dracula");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn theme_dark_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// Theme to use when the host terminal reports a dark color palette.",
            "// Requires `theme_light` to also be set; otherwise `theme` is used.",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("theme_dark");
            node.push(node_value.to_owned());
            node
        };
        if let Some(theme) = &self.theme_dark {
            let mut node = create_node(theme);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("dracula");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn theme_light_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// Theme to use when the host terminal reports a light color palette.",
            "// Requires `theme_dark` to also be set; otherwise `theme` is used.",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("theme_light");
            node.push(node_value.to_owned());
            node
        };
        if let Some(theme) = &self.theme_light {
            let mut node = create_node(theme);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("solarized-light");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn explicit_theme_hue_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}",
            " ",
            "// Pin the session to a dark or light appearance, ignoring what the",
            "// host terminal reports. When unset, the host terminal decides.",
            "// Options: dark, light",
            "// ",
        );

        let create_node = |hue: &ThemeHue| -> KdlNode {
            let mut node = KdlNode::new("explicit_theme_hue");
            node.push(format!("{}", hue));
            node
        };
        if let Some(explicit_theme_hue) = &self.explicit_theme_hue {
            let mut node = create_node(explicit_theme_hue);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(&ThemeHue::Dark);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn default_mode_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ", "// Choose the base input mode of zellij.", "// Default: normal", "// "
        );

        let create_node = |default_mode: &InputMode| -> KdlNode {
            let mut node = KdlNode::new("default_mode");
            node.push(format!("{:?}", default_mode).to_lowercase());
            node
        };
        if let Some(default_mode) = &self.default_mode {
            let mut node = create_node(default_mode);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(&InputMode::Locked);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn default_shell_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text =
            format!("{}\n{}\n{}\n{}",
            " ",
            "// Choose the path to the default shell that zellij will use for opening new panes",
            "// Default: $SHELL",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("default_shell");
            node.push(node_value.to_owned());
            node
        };
        if let Some(default_shell) = &self.default_shell {
            let mut node = create_node(&default_shell.display().to_string());
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("fish");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn default_cwd_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ",
            "// Choose the path to override cwd that zellij will use for opening new panes",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("default_cwd");
            node.push(node_value.to_owned());
            node
        };
        if let Some(default_cwd) = &self.default_cwd {
            let mut node = create_node(&default_cwd.display().to_string());
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("/tmp");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn default_layout_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// The name of the default layout to load on startup",
            "// Default: \"default\"",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("default_layout");
            node.push(node_value.to_owned());
            node
        };
        if let Some(default_layout) = &self.default_layout {
            let mut node = create_node(&default_layout.display().to_string());
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("compact");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn layout_dir_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// The folder in which Zellij will look for layouts",
            "// (Requires restart)",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("layout_dir");
            node.push(node_value.to_owned());
            node
        };
        if let Some(layout_dir) = &self.layout_dir {
            let mut node = create_node(&layout_dir.display().to_string());
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("/tmp");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn theme_dir_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// The folder in which Zellij will look for themes",
            "// (Requires restart)",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("theme_dir");
            node.push(node_value.to_owned());
            node
        };
        if let Some(theme_dir) = &self.theme_dir {
            let mut node = create_node(&theme_dir.display().to_string());
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("/tmp");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn keybinds_dir_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ", "// The folder in which Zellij will look for keybinding presets", "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("keybinds_dir");
            node.push(node_value.to_owned());
            node
        };
        if let Some(keybinds_dir) = &self.keybinds_dir {
            let mut node = create_node(&keybinds_dir.display().to_string());
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("/tmp");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn mouse_mode_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Toggle enabling the mouse mode.",
            "// On certain configurations, or terminals this could",
            "// potentially interfere with copying text.",
            "// Options:",
            "//   - true (default)",
            "//   - false",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("mouse_mode");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(mouse_mode) = self.mouse_mode {
            let mut node = create_node(mouse_mode);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn pane_frames_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Toggle having pane frames around the panes",
            "// Options:",
            "//   - true (default, enabled)",
            "//   - false",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("pane_frames");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(pane_frames) = self.pane_frames {
            let mut node = create_node(pane_frames);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn pane_frame_style_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Set the pane frame style when pane_frames is enabled",
            "// Options:",
            "//   - full",
            "//   - titles (default)",
            "// ",
        );

        let style_as_str = |style: &PaneFrameStyle| -> &'static str {
            match style {
                PaneFrameStyle::Full => "full",
                PaneFrameStyle::Titles => "titles",
                PaneFrameStyle::None => "none",
            }
        };

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("pane_frame_style");
            node.push(node_value.to_owned());
            node
        };
        if let Some(pane_frame_style) = &self.pane_frame_style {
            let mut node = create_node(style_as_str(pane_frame_style));
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("titles");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn mirror_session_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// When attaching to an existing session with other users,",
            "// should the session be mirrored (true)",
            "// or should each user have their own cursor (false)",
            "// (Requires restart)",
            "// Default: false",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("mirror_session");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(mirror_session) = self.mirror_session {
            let mut node = create_node(mirror_session);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(true);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn on_force_close_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Choose what to do when zellij receives SIGTERM, SIGINT, SIGQUIT or SIGHUP",
            "// eg. when terminal window with an active zellij session is closed",
            "// (Requires restart)",
            "// Options:",
            "//   - detach (Default)",
            "//   - quit",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("on_force_close");
            node.push(node_value.to_owned());
            node
        };
        if let Some(on_force_close) = &self.on_force_close {
            let mut node = match on_force_close {
                OnForceClose::Detach => create_node("detach"),
                OnForceClose::Quit => create_node("quit"),
            };
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("quit");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn scroll_buffer_size_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Configure the scroll back buffer size",
            "// This is the number of lines zellij stores for each pane in the scroll back",
            "// buffer. Excess number of lines are discarded in a FIFO fashion.",
            "// (Requires restart)",
            "// Valid values: positive integers",
            "// Default value: 10000",
            "// ",
        );

        let create_node = |node_value: usize| -> KdlNode {
            let mut node = KdlNode::new("scroll_buffer_size");
            node.push(KdlValue::Base10(node_value as i64));
            node
        };
        if let Some(scroll_buffer_size) = self.scroll_buffer_size {
            let mut node = create_node(scroll_buffer_size);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(10000);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn copy_command_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Provide a command to execute when copying text. The text will be piped to",
            "// the stdin of the program to perform the copy. This can be used with",
            "// terminal emulators which do not support the OSC 52 ANSI control sequence",
            "// that will be used by default if this option is not set.",
            "// Examples:",
            "//",
            "// copy_command \"xclip -selection clipboard\" // x11",
            "// copy_command \"wl-copy\"                    // wayland",
            "// copy_command \"pbcopy\"                     // osx",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("copy_command");
            node.push(node_value.to_owned());
            node
        };
        if let Some(copy_command) = &self.copy_command {
            let mut node = create_node(copy_command);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("pbcopy");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn copy_clipboard_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!("{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Choose the destination for copied text",
            "// Allows using the primary selection buffer (on x11/wayland) instead of the system clipboard.",
            "// Does not apply when using copy_command.",
            "// Options:",
            "//   - system (default)",
            "//   - primary",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("copy_clipboard");
            node.push(node_value.to_owned());
            node
        };
        if let Some(copy_clipboard) = &self.copy_clipboard {
            let mut node = match copy_clipboard {
                Clipboard::Primary => create_node("primary"),
                Clipboard::System => create_node("system"),
            };
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("primary");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn copy_on_select_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// Enable automatic copying (and clearing) of selection when releasing mouse",
            "// Default: true",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("copy_on_select");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(copy_on_select) = self.copy_on_select {
            let mut node = create_node(copy_on_select);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(true);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn scrollback_editor_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ",
            "// Path to the default editor to use to edit pane scrollbuffer",
            "// Default: $EDITOR or $VISUAL",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("scrollback_editor");
            node.push(node_value.to_owned());
            node
        };
        if let Some(scrollback_editor) = &self.scrollback_editor {
            let mut node = create_node(&scrollback_editor.display().to_string());
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("/usr/bin/vim");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn session_name_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// A fixed name to always give the Zellij session.",
            "// Consider also setting `attach_to_session true,`",
            "// otherwise this will error if such a session exists.",
            "// Default: <RANDOM>",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("session_name");
            node.push(node_value.to_owned());
            node
        };
        if let Some(session_name) = &self.session_name {
            let mut node = create_node(&session_name);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("My singleton session");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn attach_to_session_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}",
            " ",
            "// When `session_name` is provided, attaches to that session",
            "// if it is already running or creates it otherwise.",
            "// Default: false",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("attach_to_session");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(attach_to_session) = self.attach_to_session {
            let mut node = create_node(attach_to_session);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(true);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn auto_layout_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!("{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Toggle between having Zellij lay out panes according to a predefined set of layouts whenever possible",
            "// Options:",
            "//   - true (default)",
            "//   - false",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("auto_layout");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(auto_layout) = self.auto_layout {
            let mut node = create_node(auto_layout);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn session_serialization_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!("{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Whether sessions should be serialized to the cache folder (including their tabs/panes, cwds and running commands) so that they can later be resurrected",
            "// Options:",
            "//   - true (default)",
            "//   - false",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("session_serialization");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(session_serialization) = self.session_serialization {
            let mut node = create_node(session_serialization);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn serialize_pane_viewport_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Whether pane viewports are serialized along with the session, default is false",
            "// Options:",
            "//   - true",
            "//   - false (default)",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("serialize_pane_viewport");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(serialize_pane_viewport) = self.serialize_pane_viewport {
            let mut node = create_node(serialize_pane_viewport);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn scrollback_lines_to_serialize_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!("{}\n{}\n{}\n{}\n{}",
            " ",
            "// Scrollback lines to serialize along with the pane viewport when serializing sessions, 0",
            "// defaults to the scrollback size. If this number is higher than the scrollback size, it will",
            "// also default to the scrollback size. This does nothing if `serialize_pane_viewport` is not true.",
            "// ",
        );

        let create_node = |node_value: usize| -> KdlNode {
            let mut node = KdlNode::new("scrollback_lines_to_serialize");
            node.push(KdlValue::Base10(node_value as i64));
            node
        };
        if let Some(scrollback_lines_to_serialize) = self.scrollback_lines_to_serialize {
            let mut node = create_node(scrollback_lines_to_serialize);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(10000);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn styled_underlines_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Enable or disable the rendering of styled and colored underlines (undercurl).",
            "// May need to be disabled for certain unsupported terminals",
            "// (Requires restart)",
            "// Default: true",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("styled_underlines");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(styled_underlines) = self.styled_underlines {
            let mut node = create_node(styled_underlines);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn serialization_interval_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ", "// How often in seconds sessions are serialized", "// ",
        );

        let create_node = |node_value: u64| -> KdlNode {
            let mut node = KdlNode::new("serialization_interval");
            node.push(KdlValue::Base10(node_value as i64));
            node
        };
        if let Some(serialization_interval) = self.serialization_interval {
            let mut node = create_node(serialization_interval);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(10000);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn disable_session_metadata_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!("{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Enable or disable writing of session metadata to disk (if disabled, other sessions might not know",
            "// metadata info on this session)",
            "// (Requires restart)",
            "// Default: false",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("disable_session_metadata");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(disable_session_metadata) = self.disable_session_metadata {
            let mut node = create_node(disable_session_metadata);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn support_kitty_keyboard_protocol_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!("{}\n{}\n{}\n{}\n{}",
            " ",
            "// Enable or disable support for the enhanced Kitty Keyboard Protocol (the host terminal must also support it)",
            "// (Requires restart)",
            "// Default: true (if the host terminal supports it)",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("support_kitty_keyboard_protocol");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(support_kitty_keyboard_protocol) = self.support_kitty_keyboard_protocol {
            let mut node = create_node(support_kitty_keyboard_protocol);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn nested_session_host_check_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!("{}\n{}\n{}\n{}\n{}",
            " ",
            "// Only announce this session to the terminal it runs in once that terminal identifies itself as Zellij",
            "// This is relevant for nested sessions.",
            "// Default: true",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("nested_session_host_check");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(nested_session_host_check) = self.nested_session_host_check {
            let mut node = create_node(nested_session_host_check);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn grapheme_clusters_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!("{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Count each grapheme cluster (an emoji sequence such as a flag or a skin tone, a letter with its accents) as one unit of width, as the Unicode standard does",
            "// When false, widths are counted per code point, the way older programs expect; programs can still ask for clusters with mode 2027",
            "// (Applies to new panes)",
            "// Default: true",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("grapheme_clusters");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(grapheme_clusters) = self.grapheme_clusters {
            let mut node = create_node(grapheme_clusters);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn mirror_resizes_source_pane_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!("{}\n{}\n{}\n{}",
            " ",
            "// Whether a focused mirror of a pane in this session may resize that pane's program to the mirror's size, and whether new mirrors opened in this session resize their source pane by default",
            "// Default: true",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("mirror_resizes_source_pane");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(mirror_resizes_source_pane) = self.mirror_resizes_source_pane {
            let mut node = create_node(mirror_resizes_source_pane);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn live_view_release_key_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// An extra key that gives typing back to a plugin while a live pane view inside it is taking the keyboard",
            "// Default: not set, Alt Enter, the inbox key or a click outside always do it (a key written twice means pressing it twice quickly)",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("live_view_release_key");
            node.push(node_value.to_owned());
            node
        };
        if let Some(live_view_release_key) = &self.live_view_release_key {
            let mut node = create_node(live_view_release_key);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("Ctrl Alt Home");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn support_kitty_graphics_protocol_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!("{}\n{}\n{}\n{}\n{}",
            " ",
            "// Enable or disable support for the Kitty Graphics Protocol, used to display images (the host terminal must also support it)",
            "// (Requires restart)",
            "// Default: true (if the host terminal supports it)",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("support_kitty_graphics_protocol");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(support_kitty_graphics_protocol) = self.support_kitty_graphics_protocol {
            let mut node = create_node(support_kitty_graphics_protocol);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn web_server_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            "// Whether to make sure a local web server is running when a new Zellij session starts.",
            "// This web server will allow creating new sessions and attaching to existing ones that have",
            "// opted in to being shared in the browser.",
            "// When enabled, navigate to http://127.0.0.1:8082",
            "// (Requires restart)",
            "// ",
            "// Note: a local web server can still be manually started from within a Zellij session or from the CLI.",
            "// If this is not desired, one can use a version of Zellij compiled without",
            "// `web_server_capability`",
            "// ",
            "// Possible values:",
            "// - true",
            "// - false",
            "// Default: false",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("web_server");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(web_server) = self.web_server {
            let mut node = create_node(web_server);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn web_sharing_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            "// Whether to allow sessions started in the terminal to be shared through a local web server, assuming one is",
            "// running (see the `web_server` option for more details).",
            "// (Requires restart)",
            "// ",
            "// Note: This is an administrative separation and not intended as a security measure.",
            "// ",
            "// Possible values:",
            "// - \"on\" (allow web sharing through the local web server if it",
            "// is online)",
            "// - \"off\" (do not allow web sharing unless sessions explicitly opt-in to it)",
            "// - \"disabled\" (do not allow web sharing and do not permit sessions started in the terminal to opt-in to it)",
            "// Default: \"off\"",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("web_sharing");
            node.push(node_value.to_owned());
            node
        };
        if let Some(web_sharing) = &self.web_sharing {
            let mut node = match web_sharing {
                WebSharing::On => create_node("on"),
                WebSharing::Off => create_node("off"),
                WebSharing::Disabled => create_node("disabled"),
            };
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("off");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn web_server_cert_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            "// A path to a certificate file to be used when setting up the web client to serve the",
            "// connection over HTTPs",
            "// ",
        );
        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("web_server_cert");
            node.push(node_value.to_owned());
            node
        };
        if let Some(web_server_cert) = &self.web_server_cert {
            let mut node = create_node(&web_server_cert.display().to_string());
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("/path/to/cert.pem");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn web_server_key_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            "// A path to a key file to be used when setting up the web client to serve the",
            "// connection over HTTPs",
            "// ",
        );
        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("web_server_key");
            node.push(node_value.to_owned());
            node
        };
        if let Some(web_server_key) = &self.web_server_key {
            let mut node = create_node(&web_server_key.display().to_string());
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("/path/to/key.pem");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn enforce_https_for_localhost_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            "/// Whether to enforce https connections to the web server when it is bound to localhost",
            "/// (127.0.0.0/8)",
            "///",
            "/// Note: https is enforced when bound to non-local interfaces, unless",
            "/// dangerously_allow_web_serving_without_a_certificate is set",
            "///",
            "/// Default: false",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("enforce_https_for_localhost");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(enforce_https_for_localhost) = self.enforce_https_for_localhost {
            let mut node = create_node(enforce_https_for_localhost);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn dangerously_allow_web_serving_without_a_certificate_to_kdl(
        &self,
        add_comments: bool,
    ) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// DANGEROUS: allow the web server to serve plain, unencrypted HTTP when bound to a",
            "// non-local interface without web_server_cert and web_server_key.",
            "// Anyone on the network can read and tamper with the traffic, including login tokens.",
            "// Only use behind a trusted TLS-terminating proxy or on a fully trusted network.",
            "// Does not override enforce_https_for_localhost.",
            "// Default: false",
            "// (Requires restart)",
            "//",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("dangerously_allow_web_serving_without_a_certificate");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(value) = self.dangerously_allow_web_serving_without_a_certificate {
            let mut node = create_node(value);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn stacked_resize_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// Whether to stack panes when resizing beyond a certain size",
            "// Default: true",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("stacked_resize");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(stacked_resize) = self.stacked_resize {
            let mut node = create_node(stacked_resize);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn stacked_pane_list_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// Whether stacked panes display as a list with the expanded pane pinned to the bottom",
            "// Default: true",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("stacked_pane_list");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(stacked_pane_list) = self.stacked_pane_list {
            let mut node = create_node(stacked_pane_list);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn stacked_pane_list_orientation_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Whether new stacks show their titles in a column (vertical) or in a row (horizontal)",
            "// Options:",
            "//   - vertical (Default)",
            "//   - horizontal",
            "// ",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("stacked_pane_list_orientation");
            node.push(node_value.to_owned());
            node
        };
        if let Some(orientation) = &self.stacked_pane_list_orientation {
            let mut node = create_node(&orientation.to_string());
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("vertical");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn redact_diagnostics_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Whether diagnostics (DevTools, zellij action dump-diagnostics) leave out",
            "// text from outside Zellij: plugins' arguments, paths, URLs, file names and",
            "// error details, which stay in Zellij's log, and in DevTools pane titles and",
            "// tab names. A plugin's own file name or alias remains: check it before",
            "// sharing a report publicly. Off, every diagnostics reader sees full details,",
            "// of errors logged earlier too: turn it off only to investigate locally. It",
            "// is the session's: on while any attached client turns it on.",
            "// Default: true",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("redact_diagnostics");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(redact_diagnostics) = self.redact_diagnostics {
            let mut node = create_node(redact_diagnostics);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn show_startup_tips_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ", "// Whether to show tips on startup", "// Default: true", "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("show_startup_tips");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(show_startup_tips) = self.show_startup_tips {
            let mut node = create_node(show_startup_tips);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn show_release_notes_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ", "// Whether to show release notes on first version run", "// Default: true", "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("show_release_notes");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(show_release_notes) = self.show_release_notes {
            let mut node = create_node(show_release_notes);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn show_setup_screen_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// Whether to offer the desktop integration setup screen when a new session starts",
            "// Default: true",
            "// ",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("show_setup_screen");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(show_setup_screen) = self.show_setup_screen {
            let mut node = create_node(show_setup_screen);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn advanced_mouse_actions_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ",
            "// Whether to enable mouse hover effects and pane grouping functionality",
            "// default is true",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("advanced_mouse_actions");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(advanced_mouse_actions) = self.advanced_mouse_actions {
            let mut node = create_node(advanced_mouse_actions);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn mouse_scroll_resize_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ", "// Whether Ctrl+ScrollWheel resizes panes", "// default is true",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("mouse_scroll_resize");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(mouse_scroll_resize) = self.mouse_scroll_resize {
            let mut node = create_node(mouse_scroll_resize);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn scroll_mode_sync_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ",
            "// Whether scrolling a pane implicitly enters and exits Scroll mode",
            "// default is true",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("scroll_mode_sync");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(scroll_mode_sync) = self.scroll_mode_sync {
            let mut node = create_node(scroll_mode_sync);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn mouse_hover_tips_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ",
            "// Whether to show mouse hover help-text tips (resize help and group shortcuts)",
            "// default is true",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("mouse_hover_tips");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(mouse_hover_tips) = self.mouse_hover_tips {
            let mut node = create_node(mouse_hover_tips);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn mouse_hover_effects_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ",
            "// Whether to enable mouse hover visual effects (frame highlight and help text)",
            "// default is true",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("mouse_hover_effects");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(mouse_hover_effects) = self.mouse_hover_effects {
            let mut node = create_node(mouse_hover_effects);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn visual_bell_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ",
            "// Whether to show visual bell indicators (pane/tab frame flash and [!] suffix)",
            "// default is true",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("visual_bell");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(visual_bell) = self.visual_bell {
            let mut node = create_node(visual_bell);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(true);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn focus_follows_mouse_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ", "// Whether to focus panes on mouse hover", "// default is false",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("focus_follows_mouse");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(focus_follows_mouse) = self.focus_follows_mouse {
            let mut node = create_node(focus_follows_mouse);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn context_menu_enabled_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// Whether a right click opens the right-click menu (when off, right clicks go to the focused pane only)",
            "// An empty context_menu block opens no menu but keeps this on",
            "// default is true",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("context_menu_enabled");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(context_menu_enabled) = self.context_menu_enabled {
            let mut node = create_node(context_menu_enabled);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn mouse_click_through_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}",
            " ",
            "// Whether clicking a pane to focus it also sends the click into the pane",
            "// default is false",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("mouse_click_through");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(mouse_click_through) = self.mouse_click_through {
            let mut node = create_node(mouse_click_through);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn osc133_command_selection_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// Whether triple-clicking inside command output marked by the shell (OSC 133) selects",
            "// the command and its output instead of the logical line",
            "// default is true",
        );

        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("osc133_command_selection");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(osc133_command_selection) = self.osc133_command_selection {
            let mut node = create_node(osc133_command_selection);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn word_separators_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// Characters that terminate a word when double-clicking to select it",
            "// whitespace is always a separator and need not be listed here",
            "// default is \"[]{}<>()\"",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("word_separators");
            node.push(node_value.to_owned());
            node
        };
        if let Some(word_separators) = &self.word_separators {
            let mut node = create_node(word_separators);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(DEFAULT_WORD_SEPARATORS);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn web_server_ip_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// The ip address the web server should listen on when it starts",
            "// Default: \"127.0.0.1\"",
            "// (Requires restart)",
        );

        let create_node = |node_value: IpAddr| -> KdlNode {
            let mut node = KdlNode::new("web_server_ip");
            node.push(KdlValue::String(node_value.to_string()));
            node
        };
        if let Some(web_server_ip) = self.web_server_ip {
            let mut node = create_node(web_server_ip);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn web_server_port_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}",
            " ",
            "// The port the web server should listen on when it starts",
            "// Default: 8082",
            "// (Requires restart)",
        );

        let create_node = |node_value: u16| -> KdlNode {
            let mut node = KdlNode::new("web_server_port");
            node.push(KdlValue::Base10(node_value as i64));
            node
        };
        if let Some(web_server_port) = self.web_server_port {
            let mut node = create_node(web_server_port);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(8082);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn post_command_discovery_hook_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// A command to run (will be wrapped with sh -c, or cmd /C on Windows, and provided the RESURRECT_COMMAND env variable) ",
            "// after Zellij attempts to discover a command inside a pane when resurrecting sessions, the STDOUT",
            "// of this command will be used instead of the discovered RESURRECT_COMMAND",
            "// can be useful for removing wrappers around commands",
            "// Note: be sure to escape backslashes and similar characters properly",
        );

        let create_node = |node_value: &str| -> KdlNode {
            let mut node = KdlNode::new("post_command_discovery_hook");
            node.push(node_value.to_owned());
            node
        };
        if let Some(post_command_discovery_hook) = &self.post_command_discovery_hook {
            let mut node = create_node(&post_command_discovery_hook);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node("echo $RESURRECT_COMMAND | sed <your_regex_here>");
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn nested_session_handling_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        use crate::input::options::NestedSessionHandling;
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// How to handle a nested Zellij session detected inside a pane.",
            "// Options:",
            "//   - \"ask\" (Default — prompt with a modal)",
            "//   - \"fullscreen\" (always zoom into the nested session)",
            "//   - \"descend\" (always control the nested session on focus)",
            "//   - \"never\" (never prompt or descend; do it manually)",
            "// ",
        );
        let create_node = |value: NestedSessionHandling| -> KdlNode {
            let mut node = KdlNode::new("nested_session_handling");
            let s = match value {
                NestedSessionHandling::Ask => "ask",
                NestedSessionHandling::Fullscreen => "fullscreen",
                NestedSessionHandling::Descend => "descend",
                NestedSessionHandling::Never => "never",
            };
            node.push(KdlValue::String(s.to_string()));
            node
        };
        if let Some(value) = self.nested_session_handling {
            let mut node = create_node(value);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(NestedSessionHandling::Ask);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn host_notification_protocol_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        use crate::input::options::HostNotificationProtocol;
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Which escape sequence desktop notifications coming from panes are",
            "// forwarded to the host terminal with.",
            "// Options:",
            "//   - \"auto\" (Default — detect from the host terminal environment)",
            "//   - \"osc9\" (the legacy iTerm2 protocol, understood by most terminals)",
            "//   - \"osc99\" (kitty's notification protocol)",
            "//   - \"bell\" (ring the terminal bell instead)",
            "//   - \"off\" (do not forward notifications to the host terminal)",
            "// ",
        );
        let create_node = |value: HostNotificationProtocol| -> KdlNode {
            let mut node = KdlNode::new("host_notification_protocol");
            node.push(KdlValue::String(value.as_str().to_string()));
            node
        };
        if let Some(value) = self.host_notification_protocol {
            let mut node = create_node(value);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(HostNotificationProtocol::Auto);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn dangerously_enable_paste_buffer_read_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            " ",
            "// Whether to let programs running inside panes read the paste buffer",
            "// (clipboard) with the OSC 52 escape sequence. When enabled, any program",
            "// in any pane - including one running on a remote machine over SSH - can",
            "// read the clipboard without the user being asked.",
            "// Default: false",
        );
        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new("dangerously_enable_paste_buffer_read");
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(value) = self.dangerously_enable_paste_buffer_read {
            let mut node = create_node(value);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(false);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn client_async_worker_tasks_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = r#"
// Number of background threads used by `zellij attach <url>` when it connects
// from a terminal to a session on another machine. One set of threads is made
// for that program, not one per client. The web server, browser clients and
// local sessions are not affected.
//
// Most of the work runs on the program's main thread, so these threads are
// usually idle. Lower it only to save resources on a very small machine.
// Set to 0 to use the number of (physical) CPU cores."#;
        let create_node = |node_value: usize| -> KdlNode {
            let mut node = KdlNode::new("client_async_worker_tasks");
            node.push(KdlValue::Base10(node_value as i64));
            node
        };
        if let Some(client_async_worker_tasks) = self.client_async_worker_tasks {
            let mut node = create_node(client_async_worker_tasks);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(4usize);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn bool_option_to_kdl(
        name: &str,
        value: Option<bool>,
        comment_lines: &[&str],
        default_value: bool,
        add_comments: bool,
    ) -> Option<KdlNode> {
        let mut comment_text = String::from(" ");
        for line in comment_lines {
            comment_text.push('\n');
            comment_text.push_str(line);
        }
        let create_node = |node_value: bool| -> KdlNode {
            let mut node = KdlNode::new(name);
            node.push(KdlValue::Bool(node_value));
            node
        };
        if let Some(value) = value {
            let mut node = create_node(value);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(default_value);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn session_indicator_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        Self::bool_option_to_kdl(
            "session_indicator",
            self.session_indicator,
            &[
                "// Whether to show the other sessions indicator in the tab bar and compact bar",
                "// default is true",
            ],
            false,
            add_comments,
        )
    }
    fn swap_layout_notification_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        Self::bool_option_to_kdl(
            "swap_layout_notification",
            self.swap_layout_notification,
            &[
                "// Whether to briefly show the name of the new swap layout when it is changed",
                "// default is true",
            ],
            false,
            add_comments,
        )
    }
    fn on_quit_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        use crate::input::options::OnQuit;
        let comment_text = [
            " ",
            "// What the quit action does",
            "// Options:",
            "//   - \"ask_quit\" (Default - ask whether to detach or quit, with quit preselected)",
            "//   - \"ask_detach\" (ask whether to detach or quit, with detach preselected)",
            "//   - \"quit\" (quit without asking)",
            "//   - \"detach\" (detach without asking)",
            "// ",
        ]
        .join("\n");
        let create_node = |value: OnQuit| -> KdlNode {
            let mut node = KdlNode::new("on_quit");
            node.push(KdlValue::String(value.as_str().to_owned()));
            node
        };
        if let Some(value) = self.on_quit {
            let mut node = create_node(value);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(OnQuit::AskQuit);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn bars_hidden_on_start_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        let comment_text = [
            " ",
            "// Which bars a new session starts with hidden",
            "// Options:",
            "//   - \"none\" (Default)",
            "//   - \"all\"",
            "//   - one or more bar names, eg. \"tab-bar\" \"status-bar\"",
            "// ",
        ]
        .join("\n");
        let create_node = |value: &HiddenBars| -> KdlNode {
            let mut node = KdlNode::new("bars_hidden_on_start");
            let names = value.names();
            if names.is_empty() {
                node.push(KdlValue::String("none".to_owned()));
            }
            for name in names {
                node.push(KdlValue::String(name));
            }
            node
        };
        if let Some(value) = &self.bars_hidden_on_start {
            let mut node = create_node(value);
            if add_comments {
                node.set_leading(format!("{}\n", comment_text));
            }
            Some(node)
        } else if add_comments {
            let mut node = create_node(&HiddenBars::None);
            node.set_leading(format!("{}\n// ", comment_text));
            Some(node)
        } else {
            None
        }
    }
    fn hidden_bars_notification_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        Self::bool_option_to_kdl(
            "hidden_bars_notification",
            self.hidden_bars_notification,
            &[
                "// Whether to briefly show what was hidden and how to show it again when bars are hidden",
                "// default is true",
            ],
            false,
            add_comments,
        )
    }
    fn mode_hints_when_bars_hidden_to_kdl(&self, add_comments: bool) -> Option<KdlNode> {
        Self::bool_option_to_kdl(
            "mode_hints_when_bars_hidden",
            self.mode_hints_when_bars_hidden,
            &[
                "// Whether to show the current mode's keys in a corner while the bar that would show them is hidden",
                "// default is true",
            ],
            false,
            add_comments,
        )
    }
    pub fn to_kdl(&self, add_comments: bool) -> Vec<KdlNode> {
        let mut nodes = vec![];
        if let Some(simplified_ui_node) = self.simplified_ui_to_kdl(add_comments) {
            nodes.push(simplified_ui_node);
        }
        if let Some(osc8_hyperlinks_node) = self.osc8_hyperlinks_to_kdl(add_comments) {
            nodes.push(osc8_hyperlinks_node);
        }
        if let Some(theme_node) = self.theme_to_kdl(add_comments) {
            nodes.push(theme_node);
        }
        if let Some(theme_dark_node) = self.theme_dark_to_kdl(add_comments) {
            nodes.push(theme_dark_node);
        }
        if let Some(theme_light_node) = self.theme_light_to_kdl(add_comments) {
            nodes.push(theme_light_node);
        }
        if let Some(explicit_theme_hue_node) = self.explicit_theme_hue_to_kdl(add_comments) {
            nodes.push(explicit_theme_hue_node);
        }
        if let Some(default_mode) = self.default_mode_to_kdl(add_comments) {
            nodes.push(default_mode);
        }
        if let Some(default_shell) = self.default_shell_to_kdl(add_comments) {
            nodes.push(default_shell);
        }
        if let Some(default_cwd) = self.default_cwd_to_kdl(add_comments) {
            nodes.push(default_cwd);
        }
        if let Some(default_layout) = self.default_layout_to_kdl(add_comments) {
            nodes.push(default_layout);
        }
        if let Some(layout_dir) = self.layout_dir_to_kdl(add_comments) {
            nodes.push(layout_dir);
        }
        if let Some(theme_dir) = self.theme_dir_to_kdl(add_comments) {
            nodes.push(theme_dir);
        }
        if let Some(keybinds_dir) = self.keybinds_dir_to_kdl(add_comments) {
            nodes.push(keybinds_dir);
        }
        if let Some(delay) = self.double_tap_delay {
            let mut node = KdlNode::new("double_tap_delay");
            node.push(delay.min(i64::MAX as u64) as i64);
            nodes.push(node);
        }
        if let Some(mouse_mode) = self.mouse_mode_to_kdl(add_comments) {
            nodes.push(mouse_mode);
        }
        if let Some(pane_frames) = self.pane_frames_to_kdl(add_comments) {
            nodes.push(pane_frames);
        }
        if let Some(pane_frame_style) = self.pane_frame_style_to_kdl(add_comments) {
            nodes.push(pane_frame_style);
        }
        if let Some(mirror_session) = self.mirror_session_to_kdl(add_comments) {
            nodes.push(mirror_session);
        }
        if let Some(on_force_close) = self.on_force_close_to_kdl(add_comments) {
            nodes.push(on_force_close);
        }
        if let Some(scroll_buffer_size) = self.scroll_buffer_size_to_kdl(add_comments) {
            nodes.push(scroll_buffer_size);
        }
        if let Some(copy_command) = self.copy_command_to_kdl(add_comments) {
            nodes.push(copy_command);
        }
        if let Some(copy_clipboard) = self.copy_clipboard_to_kdl(add_comments) {
            nodes.push(copy_clipboard);
        }
        if let Some(copy_on_select) = self.copy_on_select_to_kdl(add_comments) {
            nodes.push(copy_on_select);
        }
        if let Some(scrollback_editor) = self.scrollback_editor_to_kdl(add_comments) {
            nodes.push(scrollback_editor);
        }
        if let Some(session_name) = self.session_name_to_kdl(add_comments) {
            nodes.push(session_name);
        }
        if let Some(attach_to_session) = self.attach_to_session_to_kdl(add_comments) {
            nodes.push(attach_to_session);
        }
        if let Some(auto_layout) = self.auto_layout_to_kdl(add_comments) {
            nodes.push(auto_layout);
        }
        if let Some(session_serialization) = self.session_serialization_to_kdl(add_comments) {
            nodes.push(session_serialization);
        }
        if let Some(serialize_pane_viewport) = self.serialize_pane_viewport_to_kdl(add_comments) {
            nodes.push(serialize_pane_viewport);
        }
        if let Some(scrollback_lines_to_serialize) =
            self.scrollback_lines_to_serialize_to_kdl(add_comments)
        {
            nodes.push(scrollback_lines_to_serialize);
        }
        if let Some(styled_underlines) = self.styled_underlines_to_kdl(add_comments) {
            nodes.push(styled_underlines);
        }
        if let Some(serialization_interval) = self.serialization_interval_to_kdl(add_comments) {
            nodes.push(serialization_interval);
        }
        if let Some(disable_session_metadata) = self.disable_session_metadata_to_kdl(add_comments) {
            nodes.push(disable_session_metadata);
        }
        if let Some(support_kitty_keyboard_protocol) =
            self.support_kitty_keyboard_protocol_to_kdl(add_comments)
        {
            nodes.push(support_kitty_keyboard_protocol);
        }
        if let Some(support_kitty_graphics_protocol) =
            self.support_kitty_graphics_protocol_to_kdl(add_comments)
        {
            nodes.push(support_kitty_graphics_protocol);
        }
        if let Some(grapheme_clusters) = self.grapheme_clusters_to_kdl(add_comments) {
            nodes.push(grapheme_clusters);
        }
        if let Some(nested_session_host_check) = self.nested_session_host_check_to_kdl(add_comments)
        {
            nodes.push(nested_session_host_check);
        }
        if let Some(mirror_resizes_source_pane) =
            self.mirror_resizes_source_pane_to_kdl(add_comments)
        {
            nodes.push(mirror_resizes_source_pane);
        }
        if let Some(live_view_release_key) = self.live_view_release_key_to_kdl(add_comments) {
            nodes.push(live_view_release_key);
        }
        if let Some(web_server) = self.web_server_to_kdl(add_comments) {
            nodes.push(web_server);
        }
        if let Some(web_sharing) = self.web_sharing_to_kdl(add_comments) {
            nodes.push(web_sharing);
        }
        if let Some(web_server_cert) = self.web_server_cert_to_kdl(add_comments) {
            nodes.push(web_server_cert);
        }
        if let Some(web_server_key) = self.web_server_key_to_kdl(add_comments) {
            nodes.push(web_server_key);
        }
        if let Some(enforce_https_for_localhost) =
            self.enforce_https_for_localhost_to_kdl(add_comments)
        {
            nodes.push(enforce_https_for_localhost);
        }
        if let Some(dangerously_allow_web_serving_without_a_certificate) =
            self.dangerously_allow_web_serving_without_a_certificate_to_kdl(add_comments)
        {
            nodes.push(dangerously_allow_web_serving_without_a_certificate);
        }
        if let Some(stacked_resize) = self.stacked_resize_to_kdl(add_comments) {
            nodes.push(stacked_resize);
        }
        if let Some(stacked_pane_list) = self.stacked_pane_list_to_kdl(add_comments) {
            nodes.push(stacked_pane_list);
        }
        if let Some(stacked_pane_list_orientation) =
            self.stacked_pane_list_orientation_to_kdl(add_comments)
        {
            nodes.push(stacked_pane_list_orientation);
        }
        if let Some(show_startup_tips) = self.show_startup_tips_to_kdl(add_comments) {
            nodes.push(show_startup_tips);
        }
        if let Some(redact_diagnostics) = self.redact_diagnostics_to_kdl(add_comments) {
            nodes.push(redact_diagnostics);
        }
        if let Some(show_release_notes) = self.show_release_notes_to_kdl(add_comments) {
            nodes.push(show_release_notes);
        }
        if let Some(show_setup_screen) = self.show_setup_screen_to_kdl(add_comments) {
            nodes.push(show_setup_screen);
        }
        if let Some(advanced_mouse_actions) = self.advanced_mouse_actions_to_kdl(add_comments) {
            nodes.push(advanced_mouse_actions);
        }
        if let Some(mouse_scroll_resize) = self.mouse_scroll_resize_to_kdl(add_comments) {
            nodes.push(mouse_scroll_resize);
        }
        if let Some(scroll_mode_sync) = self.scroll_mode_sync_to_kdl(add_comments) {
            nodes.push(scroll_mode_sync);
        }
        if let Some(mouse_hover_effects) = self.mouse_hover_effects_to_kdl(add_comments) {
            nodes.push(mouse_hover_effects);
        }
        if let Some(mouse_hover_tips) = self.mouse_hover_tips_to_kdl(add_comments) {
            nodes.push(mouse_hover_tips);
        }
        if let Some(visual_bell) = self.visual_bell_to_kdl(add_comments) {
            nodes.push(visual_bell);
        }
        if let Some(focus_follows_mouse) = self.focus_follows_mouse_to_kdl(add_comments) {
            nodes.push(focus_follows_mouse);
        }
        if let Some(mouse_click_through) = self.mouse_click_through_to_kdl(add_comments) {
            nodes.push(mouse_click_through);
        }
        if let Some(context_menu_enabled) = self.context_menu_enabled_to_kdl(add_comments) {
            nodes.push(context_menu_enabled);
        }
        if let Some(osc133_command_selection) = self.osc133_command_selection_to_kdl(add_comments) {
            nodes.push(osc133_command_selection);
        }
        if let Some(word_separators) = self.word_separators_to_kdl(add_comments) {
            nodes.push(word_separators);
        }
        if let Some(web_server_ip) = self.web_server_ip_to_kdl(add_comments) {
            nodes.push(web_server_ip);
        }
        if let Some(web_server_port) = self.web_server_port_to_kdl(add_comments) {
            nodes.push(web_server_port);
        }
        if let Some(post_command_discovery_hook) =
            self.post_command_discovery_hook_to_kdl(add_comments)
        {
            nodes.push(post_command_discovery_hook);
        }
        if let Some(client_async_worker_tasks) = self.client_async_worker_tasks_to_kdl(add_comments)
        {
            nodes.push(client_async_worker_tasks);
        }
        if let Some(dangerously_enable_paste_buffer_read) =
            self.dangerously_enable_paste_buffer_read_to_kdl(add_comments)
        {
            nodes.push(dangerously_enable_paste_buffer_read);
        }
        if let Some(nested_session_handling) = self.nested_session_handling_to_kdl(add_comments) {
            nodes.push(nested_session_handling);
        }
        if let Some(host_notification_protocol) =
            self.host_notification_protocol_to_kdl(add_comments)
        {
            nodes.push(host_notification_protocol);
        }
        if let Some(session_indicator) = self.session_indicator_to_kdl(add_comments) {
            nodes.push(session_indicator);
        }
        if let Some(swap_layout_notification) = self.swap_layout_notification_to_kdl(add_comments) {
            nodes.push(swap_layout_notification);
        }
        if let Some(on_quit) = self.on_quit_to_kdl(add_comments) {
            nodes.push(on_quit);
        }
        if let Some(node) = self.bars_hidden_on_start_to_kdl(add_comments) {
            nodes.push(node);
        }
        if let Some(node) = self.hidden_bars_notification_to_kdl(add_comments) {
            nodes.push(node);
        }
        if let Some(node) = self.mode_hints_when_bars_hidden_to_kdl(add_comments) {
            nodes.push(node);
        }
        nodes
    }
}

impl Layout {
    pub fn from_kdl(
        raw_layout: &str,
        file_name: Option<String>,
        raw_swap_layouts: Option<(&str, &str)>, // raw_swap_layouts swap_layouts_file_name
        cwd: Option<PathBuf>,
    ) -> Result<Self, ConfigError> {
        let mut kdl_layout_parser = KdlLayoutParser::new(raw_layout, cwd, file_name.clone());
        let layout = kdl_layout_parser.parse().map_err(|e| match e {
            ConfigError::KdlError(kdl_error) => ConfigError::KdlError(kdl_error.add_src(
                file_name.unwrap_or_else(|| "N/A".to_owned()),
                String::from(raw_layout),
            )),
            ConfigError::KdlDeserializationError(kdl_error) => kdl_layout_error(
                kdl_error,
                file_name.unwrap_or_else(|| "N/A".to_owned()),
                raw_layout,
            ),
            e => e,
        })?;
        match raw_swap_layouts {
            Some((raw_swap_layout_filename, raw_swap_layout)) => {
                // here we use the same parser to parse the swap layout so that we can reuse assets
                // (eg. pane and tab templates)
                kdl_layout_parser
                    .parse_external_swap_layouts(raw_swap_layout, layout)
                    .map_err(|e| match e {
                        ConfigError::KdlError(kdl_error) => {
                            ConfigError::KdlError(kdl_error.add_src(
                                String::from(raw_swap_layout_filename),
                                String::from(raw_swap_layout),
                            ))
                        },
                        ConfigError::KdlDeserializationError(kdl_error) => kdl_layout_error(
                            kdl_error,
                            raw_swap_layout_filename.into(),
                            raw_swap_layout,
                        ),
                        e => e,
                    })
            },
            None => Ok(layout),
        }
    }
}

fn kdl_layout_error(kdl_error: kdl::KdlError, file_name: String, raw_layout: &str) -> ConfigError {
    let error_message = match kdl_error.kind {
        kdl::KdlErrorKind::Context("valid node terminator") => {
            format!("Failed to deserialize KDL node. \nPossible reasons:\n{}\n{}\n{}\n{}",
            "- Missing `;` after a node name, eg. { node; another_node; }",
            "- Missing quotations (\") around an argument node eg. { first_node \"argument_node\"; }",
            "- Missing an equal sign (=) between node arguments on a title line. eg. argument=\"value\"",
            "- Found an extraneous equal sign (=) between node child arguments and their values. eg. { argument=\"value\" }")
        },
        _ => String::from(kdl_error.help.unwrap_or("Kdl Deserialization Error")),
    };
    let kdl_error = KdlError {
        error_message,
        src: Some(NamedSource::new(file_name, String::from(raw_layout))),
        offset: Some(kdl_error.span.offset()),
        len: Some(kdl_error.span.len()),
        help_message: None,
    };
    ConfigError::KdlError(kdl_error)
}

impl EnvironmentVariables {
    pub fn from_kdl(kdl_env_variables: &KdlNode) -> Result<Self, ConfigError> {
        let mut env: HashMap<String, String> = HashMap::new();
        for env_var in kdl_children_nodes_or_error!(kdl_env_variables, "empty env variable block") {
            let env_var_name = kdl_name!(env_var);
            let env_var_str_value =
                kdl_first_entry_as_string!(env_var).map(|s| format!("{}", s.to_string()));
            let env_var_int_value =
                kdl_first_entry_as_i64!(env_var).map(|s| format!("{}", s.to_string()));
            let env_var_value =
                env_var_str_value
                    .or(env_var_int_value)
                    .ok_or(ConfigError::new_kdl_error(
                        format!("Failed to parse env var: {:?}", env_var_name),
                        env_var.span().offset(),
                        env_var.span().len(),
                    ))?;
            env.insert(env_var_name.into(), env_var_value);
        }
        Ok(EnvironmentVariables::from_data(env))
    }
    pub fn to_kdl(&self) -> Option<KdlNode> {
        let mut has_env_vars = false;
        let mut env = KdlNode::new("env");
        let mut env_vars = KdlDocument::new();

        let mut stable_sorted = BTreeMap::new();
        for (env_var_name, env_var_value) in self.inner() {
            stable_sorted.insert(env_var_name, env_var_value);
        }
        for (env_key, env_value) in stable_sorted {
            has_env_vars = true;
            let mut variable_key = KdlNode::new(env_key.to_owned());
            variable_key.push(env_value.to_owned());
            env_vars.nodes_mut().push(variable_key);
        }

        if has_env_vars {
            env.set_children(env_vars);
            Some(env)
        } else {
            None
        }
    }
}

fn parse_bind_blocks<K: Ord + Clone + std::hash::Hash + Eq, V: Clone>(
    kdl_bindings: &KdlNode,
    bind_in_block: &dyn Fn(&KdlNode, InputMode, &mut BindChanges<K, V>) -> Result<(), ConfigError>,
    global_unbind_keys: &dyn Fn(&KdlNode) -> Result<Vec<K>, ConfigError>,
) -> Result<BindChanges<K, V>, ConfigError> {
    let mut changes = BindChanges::default();
    if kdl_arg_is_truthy!(kdl_bindings, "clear-defaults") {
        changes.clear_all();
    }
    let Some(children) = kdl_bindings.children() else {
        return Ok(changes);
    };
    for block in children.nodes() {
        if kdl_name!(block) == "shared_except" || kdl_name!(block) == "shared" {
            let mut modes_to_exclude = vec![];
            for mode_name in kdl_string_arguments!(block) {
                modes_to_exclude.push(InputMode::from_str(mode_name).map_err(|_| {
                    ConfigError::new_kdl_error(
                        format!("Invalid mode: '{}'", mode_name),
                        block.name().span().offset(),
                        block.name().span().len(),
                    )
                })?);
            }
            for mode in InputMode::iter() {
                if modes_to_exclude.contains(&mode) {
                    continue;
                }
                bind_in_block(block, mode, &mut changes)?;
            }
        }
        if kdl_name!(block) == "shared_among" {
            let mut modes_to_include = vec![];
            for mode_name in kdl_string_arguments!(block) {
                modes_to_include.push(InputMode::from_str(mode_name)?);
            }
            for mode in InputMode::iter() {
                if !modes_to_include.contains(&mode) {
                    continue;
                }
                bind_in_block(block, mode, &mut changes)?;
            }
        }
    }
    for mode in children.nodes() {
        if kdl_name!(mode) == "unbind"
            || kdl_name!(mode) == "shared_except"
            || kdl_name!(mode) == "shared_among"
            || kdl_name!(mode) == "shared"
        {
            continue;
        }
        let mode_name = kdl_name!(mode);
        let input_mode = InputMode::from_str(mode_name).map_err(|_| {
            ConfigError::new_kdl_error(
                format!("Invalid mode: '{}'", mode_name),
                mode.name().span().offset(),
                mode.name().span().len(),
            )
        })?;
        if kdl_arg_is_truthy!(mode, "clear-defaults") {
            changes.clear_mode(input_mode);
        }
        bind_in_block(mode, input_mode, &mut changes)?;
    }
    for global_unbind in children
        .nodes()
        .iter()
        .filter(|node| kdl_name!(node) == "unbind")
    {
        let keys = global_unbind_keys(global_unbind)?;
        for mode in InputMode::iter() {
            for key in &keys {
                changes.unbind(mode, key.clone());
            }
        }
    }
    Ok(changes)
}

impl KeybindChanges {
    fn keys_with_text(
        key_block: &KdlNode,
        key_text: &dyn Fn(&str) -> Result<String, String>,
    ) -> Result<Vec<KeyWithModifier>, ConfigError> {
        let mut keys = vec![];
        for key in kdl_string_arguments!(key_block) {
            let text = key_text(key).map_err(|e| {
                ConfigError::new_kdl_error(e, key_block.span().offset(), key_block.span().len())
            })?;
            let key_with_modifier = KeyWithModifier::from_str(&text).map_err(|_| {
                ConfigError::new_kdl_error(
                    format!("Invalid key: '{}'", text),
                    key_block.span().offset(),
                    key_block.span().len(),
                )
            })?;
            keys.push(key_with_modifier);
        }
        Ok(keys)
    }
    fn bind_keys_in_block(
        block: &KdlNode,
        input_mode: InputMode,
        changes: &mut KeybindChanges,
        config_options: &Options,
        key_text: &dyn Fn(&str) -> Result<String, String>,
    ) -> Result<(), ConfigError> {
        let all_nodes = kdl_children_nodes_or_error!(block, "no keybinding block for mode");
        for key_block in all_nodes.iter().filter(|n| kdl_name!(n) == "bind") {
            let keys = KeybindChanges::keys_with_text(key_block, key_text)?;
            let actions: Vec<Action> = actions_from_kdl!(key_block, config_options);
            for key in keys {
                changes.bind(input_mode, key, actions.clone());
            }
        }
        for key_block in all_nodes.iter().filter(|n| kdl_name!(n) == "unbind") {
            for key in KeybindChanges::keys_with_text(key_block, key_text)? {
                changes.unbind(input_mode, key);
            }
        }
        for key_block in all_nodes {
            if kdl_name!(key_block) != "bind" && kdl_name!(key_block) != "unbind" {
                return Err(ConfigError::new_kdl_error(
                    format!("Unknown keybind instruction: '{}'", kdl_name!(key_block)),
                    key_block.span().offset(),
                    key_block.span().len(),
                ));
            }
        }
        Ok(())
    }
    pub fn from_kdl(
        kdl_keybinds: &KdlNode,
        config_options: &Options,
    ) -> Result<KeybindChanges, ConfigError> {
        KeybindChanges::from_kdl_with_key_text(kdl_keybinds, config_options, &|key: &str| {
            Ok(key.to_owned())
        })
    }
    pub fn from_kdl_with_key_text(
        kdl_keybinds: &KdlNode,
        config_options: &Options,
        key_text: &dyn Fn(&str) -> Result<String, String>,
    ) -> Result<KeybindChanges, ConfigError> {
        parse_bind_blocks(
            kdl_keybinds,
            &|block, input_mode, changes| {
                KeybindChanges::bind_keys_in_block(
                    block,
                    input_mode,
                    changes,
                    config_options,
                    key_text,
                )
            },
            &|global_unbind| KeybindChanges::keys_with_text(global_unbind, key_text),
        )
    }
    pub fn to_kdl_children(&self) -> KdlDocument {
        let mut document = KdlDocument::new();
        let serializer = Keybinds::default();
        let mode_name = |mode: &InputMode| format!("{:?}", mode).to_lowercase();
        let unbind_node = |keys: &BTreeSet<KeyWithModifier>| {
            let mut node = KdlNode::new("unbind");
            for key in keys {
                node.push(key.to_kdl());
            }
            node
        };
        for (mode, mode_changes) in &self.modes {
            if !mode_changes.clear_defaults {
                continue;
            }
            let mut node = KdlNode::new(mode_name(mode));
            node.insert("clear-defaults", true);
            let mut children = serializer.serialize_mode_keybinds(&mode_changes.bind);
            if !mode_changes.unbind.is_empty() {
                children.nodes_mut().push(unbind_node(&mode_changes.unbind));
            }
            node.set_children(children);
            document.nodes_mut().push(node);
        }
        let mut bound = Keybinds::default();
        for (mode, mode_changes) in &self.modes {
            if !mode_changes.clear_defaults && !mode_changes.bind.is_empty() {
                bound.0.insert(
                    *mode,
                    mode_changes
                        .bind
                        .iter()
                        .map(|(key, actions)| (key.clone(), actions.clone()))
                        .collect(),
                );
            }
        }
        if !bound.0.is_empty() {
            if let Some(children) = bound.to_kdl(false).children() {
                for node in children.nodes() {
                    document.nodes_mut().push(node.clone());
                }
            }
        }
        let mut unbound_everywhere: Option<BTreeSet<KeyWithModifier>> = None;
        for mode in InputMode::iter() {
            let unbound_in_mode = match self.modes.get(&mode) {
                Some(mode_changes) if !mode_changes.clear_defaults => mode_changes.unbind.clone(),
                _ => BTreeSet::new(),
            };
            unbound_everywhere = Some(match unbound_everywhere {
                Some(so_far) => so_far.intersection(&unbound_in_mode).cloned().collect(),
                None => unbound_in_mode,
            });
        }
        let unbound_everywhere = unbound_everywhere.unwrap_or_default();
        for (mode, mode_changes) in &self.modes {
            if mode_changes.clear_defaults {
                continue;
            }
            let remaining: BTreeSet<KeyWithModifier> = mode_changes
                .unbind
                .difference(&unbound_everywhere)
                .cloned()
                .collect();
            if !remaining.is_empty() {
                let mut node = KdlNode::new(mode_name(mode));
                let mut children = KdlDocument::new();
                children.nodes_mut().push(unbind_node(&remaining));
                node.set_children(children);
                document.nodes_mut().push(node);
            }
        }
        if !unbound_everywhere.is_empty() {
            document.nodes_mut().push(unbind_node(&unbound_everywhere));
        }
        document
    }
}

fn mouse_trigger_target(key_block: &KdlNode) -> Result<MouseTarget, ConfigError> {
    match key_block.get("on") {
        Some(entry) => entry
            .value()
            .as_string()
            .and_then(MouseTarget::from_name)
            .ok_or_else(|| {
                ConfigError::new_kdl_error(
                    "'on' must be \"content\", \"frame\" or \"any\"".to_owned(),
                    entry.span().offset(),
                    entry.span().len(),
                )
            }),
        None => Ok(MouseTarget::Any),
    }
}

fn mouse_triggers_with_text(
    key_block: &KdlNode,
    key_text: &dyn Fn(&str) -> Result<String, String>,
) -> Result<Vec<MouseTrigger>, ConfigError> {
    let target = mouse_trigger_target(key_block)?;
    let error = |message: String| {
        ConfigError::new_kdl_error(message, key_block.span().offset(), key_block.span().len())
    };
    let mut triggers = vec![];
    for entry in key_block.entries().iter().filter(|e| e.name().is_none()) {
        let text = entry
            .value()
            .as_string()
            .ok_or_else(|| error("A mouse trigger must be a string".to_owned()))?;
        let substituted = key_text(text).map_err(error)?;
        match MouseTrigger::parse(&substituted, target) {
            Ok(trigger) => triggers.push(trigger),
            Err(_)
                if text.contains('{')
                    && substituted
                        .split_whitespace()
                        .any(|word| word.eq_ignore_ascii_case("super")) =>
            {
                log::warn!(
                    "Skipping the mouse binding '{}' ('{}'), because terminals do not report Super for mouse events",
                    text,
                    substituted
                );
            },
            Err(e) => return Err(error(e)),
        }
    }
    Ok(triggers)
}

fn mouse_binding_from_kdl(
    key_block: &KdlNode,
    config_options: &Options,
) -> Result<MouseBinding, ConfigError> {
    let app_first = match key_block.get("app_first") {
        Some(entry) => Some(entry.value().as_bool().ok_or_else(|| {
            ConfigError::new_kdl_error(
                "app_first must be true or false".to_owned(),
                entry.span().offset(),
                entry.span().len(),
            )
        })?),
        None => None,
    };
    let nodes = kdl_children_nodes_or_error!(key_block, "no actions found for the mouse binding");
    let is_behaviour = |node: &KdlNode| {
        let name = kdl_name!(node);
        MouseBehaviour::is_behaviour_name(name)
            && !(name == "MovePane" && node.entries().iter().any(|e| e.name().is_none()))
    };
    if let Some(behaviour_node) = nodes.iter().find(|node| is_behaviour(node)) {
        if nodes.len() != 1 {
            return Err(ConfigError::new_kdl_error(
                format!(
                    "{} must be the only item in a mouse binding",
                    kdl_name!(behaviour_node)
                ),
                behaviour_node.span().offset(),
                behaviour_node.span().len(),
            ));
        }
        let mut arguments = vec![];
        for entry in behaviour_node
            .entries()
            .iter()
            .filter(|e| e.name().is_none())
        {
            match (entry.value().as_string(), entry.value().as_i64()) {
                (Some(text), _) => arguments.push(text.to_owned()),
                (None, Some(number)) => arguments.push(number.to_string()),
                _ => {
                    return Err(ConfigError::new_kdl_error(
                        "Mouse behaviour arguments must be strings or numbers".to_owned(),
                        entry.span().offset(),
                        entry.span().len(),
                    ))
                },
            }
        }
        let behaviour =
            MouseBehaviour::from_name_and_arguments(kdl_name!(behaviour_node), &arguments)
                .map_err(|e| {
                    ConfigError::new_kdl_error(
                        e,
                        behaviour_node.span().offset(),
                        behaviour_node.span().len(),
                    )
                })?;
        let behaviour = match behaviour {
            MouseBehaviour::DrawFloatingPane(Some(_)) => {
                let configuration =
                    KdlLayoutParser::parse_plugin_user_configuration(behaviour_node)?;
                MouseBehaviour::draw_floating_plugin_pane(
                    &arguments[0],
                    Some(configuration.inner().clone()),
                    None,
                )
                .map_err(|e| {
                    ConfigError::new_kdl_error(
                        e,
                        behaviour_node.span().offset(),
                        behaviour_node.span().len(),
                    )
                })?
            },
            MouseBehaviour::DrawFloatingPane(None)
                if behaviour_node
                    .children()
                    .map(|children| !children.nodes().is_empty())
                    .unwrap_or(false) =>
            {
                return Err(ConfigError::new_kdl_error(
                    "DrawFloatingPane needs a plugin before its configuration".to_owned(),
                    behaviour_node.span().offset(),
                    behaviour_node.span().len(),
                ));
            },
            behaviour => behaviour,
        };
        return Ok(MouseBinding::behaviour(behaviour).with_app_first(app_first));
    }
    let actions: Vec<Action> = actions_from_kdl!(key_block, config_options);
    Ok(MouseBinding::actions(actions).with_app_first(app_first))
}

pub fn mouse_binding_node(trigger: &MouseTrigger, binding: &MouseBinding) -> KdlNode {
    let mut node = KdlNode::new("bind");
    node.push(trigger.to_kdl());
    if trigger.target != MouseTarget::Any {
        node.insert("on", trigger.target.name());
    }
    if let Some(app_first) = binding.app_first {
        node.insert("app_first", app_first);
    }
    let mut children = KdlDocument::new();
    let mut have_children = false;
    match &binding.kind {
        MouseBindingKind::Behaviour(behaviour) => {
            let mut behaviour_node = KdlNode::new(behaviour.name());
            for argument in behaviour.arguments() {
                match argument.parse::<i64>() {
                    Ok(number) => behaviour_node.push(number),
                    Err(_) => behaviour_node.push(argument),
                }
            }
            let configuration = behaviour.plugin_configuration();
            if !configuration.is_empty() {
                let mut configuration_children = KdlDocument::new();
                for (key, value) in configuration {
                    let mut configuration_node = KdlNode::new(key);
                    configuration_node.push(value);
                    configuration_children.nodes_mut().push(configuration_node);
                }
                behaviour_node.set_children(configuration_children);
                have_children = true;
            }
            children.nodes_mut().push(behaviour_node);
        },
        MouseBindingKind::Actions(actions) => {
            for action in actions {
                if let Some(kdl_action) = action.to_kdl() {
                    if kdl_action.children().is_some() {
                        have_children = true;
                    }
                    children.nodes_mut().push(kdl_action);
                }
            }
        },
    }
    if !have_children {
        for child in children.nodes_mut() {
            child.set_leading("");
            child.set_trailing("; ");
        }
        children.set_leading(" ");
        children.set_trailing("");
    }
    node.set_children(children);
    node
}

fn mouse_unbind_nodes(triggers: &BTreeSet<MouseTrigger>) -> Vec<KdlNode> {
    let mut by_target: BTreeMap<MouseTarget, Vec<&MouseTrigger>> = BTreeMap::new();
    for trigger in triggers {
        by_target.entry(trigger.target).or_default().push(trigger);
    }
    by_target
        .into_iter()
        .map(|(target, triggers)| {
            let mut node = KdlNode::new("unbind");
            for trigger in triggers {
                node.push(trigger.to_kdl());
            }
            if target != MouseTarget::Any {
                node.insert("on", target.name());
            }
            node
        })
        .collect()
}

impl MousebindChanges {
    fn bind_triggers_in_block(
        block: &KdlNode,
        input_mode: InputMode,
        changes: &mut MousebindChanges,
        config_options: &Options,
        key_text: &dyn Fn(&str) -> Result<String, String>,
    ) -> Result<(), ConfigError> {
        let all_nodes = kdl_children_nodes_or_error!(block, "no mouse binding block for mode");
        for key_block in all_nodes.iter().filter(|n| kdl_name!(n) == "bind") {
            let triggers = mouse_triggers_with_text(key_block, key_text)?;
            let binding = mouse_binding_from_kdl(key_block, config_options)?;
            if let Some(behaviour) = binding.as_behaviour() {
                if let Some(trigger) = triggers
                    .iter()
                    .find(|trigger| behaviour.needs_wheel() && !trigger.button.is_wheel())
                {
                    return Err(ConfigError::new_kdl_error(
                        format!(
                            "{} can only be bound to ScrollUp, ScrollDown, ScrollLeft or ScrollRight, not '{}'",
                            behaviour.name(),
                            trigger.to_kdl()
                        ),
                        key_block.span().offset(),
                        key_block.span().len(),
                    ));
                }
            }
            for trigger in triggers {
                changes.bind(input_mode, trigger, binding.clone());
            }
        }
        for key_block in all_nodes.iter().filter(|n| kdl_name!(n) == "unbind") {
            for trigger in mouse_triggers_with_text(key_block, key_text)? {
                changes.unbind(input_mode, trigger);
            }
        }
        for key_block in all_nodes {
            if kdl_name!(key_block) != "bind" && kdl_name!(key_block) != "unbind" {
                return Err(ConfigError::new_kdl_error(
                    format!(
                        "Unknown mouse binding instruction: '{}'",
                        kdl_name!(key_block)
                    ),
                    key_block.span().offset(),
                    key_block.span().len(),
                ));
            }
        }
        Ok(())
    }
    pub fn from_kdl(
        kdl_mousebinds: &KdlNode,
        config_options: &Options,
    ) -> Result<MousebindChanges, ConfigError> {
        MousebindChanges::from_kdl_with_key_text(kdl_mousebinds, config_options, &|key: &str| {
            Ok(key.to_owned())
        })
    }
    pub fn from_kdl_with_key_text(
        kdl_mousebinds: &KdlNode,
        config_options: &Options,
        key_text: &dyn Fn(&str) -> Result<String, String>,
    ) -> Result<MousebindChanges, ConfigError> {
        parse_bind_blocks(
            kdl_mousebinds,
            &|block, input_mode, changes| {
                MousebindChanges::bind_triggers_in_block(
                    block,
                    input_mode,
                    changes,
                    config_options,
                    key_text,
                )
            },
            &|global_unbind| mouse_triggers_with_text(global_unbind, key_text),
        )
    }
    pub fn to_kdl_children(&self) -> KdlDocument {
        let mut document = KdlDocument::new();
        let title_maker = Keybinds::default();
        let mode_name = |mode: &InputMode| format!("{:?}", mode).to_lowercase();
        for (mode, mode_changes) in &self.modes {
            if !mode_changes.clear_defaults {
                continue;
            }
            let mut node = KdlNode::new(mode_name(mode));
            node.insert("clear-defaults", true);
            let mut children = KdlDocument::new();
            for (trigger, binding) in &mode_changes.bind {
                children
                    .nodes_mut()
                    .push(mouse_binding_node(trigger, binding));
            }
            for unbind in mouse_unbind_nodes(&mode_changes.unbind) {
                children.nodes_mut().push(unbind);
            }
            node.set_children(children);
            document.nodes_mut().push(node);
        }
        let mut grouped: Vec<(BTreeSet<InputMode>, MouseTrigger, MouseBinding)> = vec![];
        for (mode, mode_changes) in &self.modes {
            if mode_changes.clear_defaults {
                continue;
            }
            for (trigger, binding) in &mode_changes.bind {
                match grouped
                    .iter_mut()
                    .find(|(_, t, b)| t == trigger && b == binding)
                {
                    Some((modes, _, _)) => {
                        modes.insert(*mode);
                    },
                    None => {
                        grouped.push((BTreeSet::from([*mode]), trigger.clone(), binding.clone()))
                    },
                }
            }
        }
        let mut blocks: Vec<(BTreeSet<InputMode>, KdlDocument)> = vec![];
        for (modes, trigger, binding) in grouped {
            let node = mouse_binding_node(&trigger, &binding);
            match blocks
                .iter_mut()
                .find(|(block_modes, _)| *block_modes == modes)
            {
                Some((_, children)) => children.nodes_mut().push(node),
                None => {
                    let mut children = KdlDocument::new();
                    children.nodes_mut().push(node);
                    blocks.push((modes, children));
                },
            }
        }
        for (modes, children) in blocks {
            let mut title = title_maker.serialize_mode_title_node(&modes);
            title.set_children(children);
            document.nodes_mut().push(title);
        }
        let mut unbound_everywhere: Option<BTreeSet<MouseTrigger>> = None;
        for mode in InputMode::iter() {
            let unbound_in_mode = match self.modes.get(&mode) {
                Some(mode_changes) if !mode_changes.clear_defaults => mode_changes.unbind.clone(),
                _ => BTreeSet::new(),
            };
            unbound_everywhere = Some(match unbound_everywhere {
                Some(so_far) => so_far.intersection(&unbound_in_mode).cloned().collect(),
                None => unbound_in_mode,
            });
        }
        let unbound_everywhere = unbound_everywhere.unwrap_or_default();
        for (mode, mode_changes) in &self.modes {
            if mode_changes.clear_defaults {
                continue;
            }
            let remaining: BTreeSet<MouseTrigger> = mode_changes
                .unbind
                .difference(&unbound_everywhere)
                .cloned()
                .collect();
            if !remaining.is_empty() {
                let mut node = KdlNode::new(mode_name(mode));
                let mut children = KdlDocument::new();
                for unbind in mouse_unbind_nodes(&remaining) {
                    children.nodes_mut().push(unbind);
                }
                node.set_children(children);
                document.nodes_mut().push(node);
            }
        }
        for unbind in mouse_unbind_nodes(&unbound_everywhere) {
            document.nodes_mut().push(unbind);
        }
        document
    }
    pub fn to_kdl(&self) -> Option<KdlNode> {
        if self.is_empty() {
            return None;
        }
        let mut node = KdlNode::new("mousebinds");
        if self.clear_defaults {
            node.insert("clear-defaults", true);
        }
        let children = self.to_kdl_children();
        if !children.nodes().is_empty() {
            node.set_children(children);
        }
        Some(node)
    }
}

impl KeybindsSelection {
    pub fn from_kdl(
        kdl_keybinds: &KdlNode,
        config_options: &Options,
    ) -> Result<KeybindsSelection, ConfigError> {
        let string_property = |name: &str| -> Result<Option<String>, ConfigError> {
            match kdl_keybinds.get(name) {
                Some(entry) => entry
                    .value()
                    .as_string()
                    .map(|value| Some(value.to_owned()))
                    .ok_or_else(|| {
                        ConfigError::new_kdl_error(
                            format!("'{}' must be a string", name),
                            entry.span().offset(),
                            entry.span().len(),
                        )
                    }),
                None => Ok(None),
            }
        };
        Ok(KeybindsSelection {
            preset: string_property("preset")?,
            primary: string_property("primary")?,
            secondary: string_property("secondary")?,
            unlock: string_property("unlock")?,
            changes: KeybindChanges::from_kdl(kdl_keybinds, config_options)?,
        })
    }
    pub fn to_kdl(&self) -> Option<KdlNode> {
        if self.is_empty() {
            return None;
        }
        let mut node = KdlNode::new("keybinds");
        if self.changes.clear_defaults {
            node.insert("clear-defaults", true);
        }
        for (name, value) in [
            ("preset", &self.preset),
            ("primary", &self.primary),
            ("secondary", &self.secondary),
            ("unlock", &self.unlock),
        ] {
            if let Some(value) = value {
                node.insert(name, value.clone());
            }
        }
        let children = self.changes.to_kdl_children();
        if !children.nodes().is_empty() {
            node.set_children(children);
        }
        Some(node)
    }
}

impl Keybinds {
    pub fn from_kdl(
        kdl_keybinds: &KdlNode,
        base_keybinds: Keybinds,
        config_options: &Options,
    ) -> Result<Self, ConfigError> {
        let changes = KeybindChanges::from_kdl(kdl_keybinds, config_options)?;
        let mut keybinds_from_config = base_keybinds;
        changes.apply(&mut keybinds_from_config);
        Ok(keybinds_from_config)
    }
    pub fn from_string(
        stringified_keybindings: String,
        base_keybinds: Keybinds,
        config_options: &Options,
    ) -> Result<Self, ConfigError> {
        let document: KdlDocument = stringified_keybindings.parse()?;
        if let Some(kdl_keybinds) = document.get("keybinds") {
            Keybinds::from_kdl(&kdl_keybinds, base_keybinds, config_options)
        } else {
            Err(ConfigError::new_kdl_error(
                format!("Could not find keybinds node"),
                document.span().offset(),
                document.span().len(),
            ))
        }
    }
    // minimize keybind entries for serialization, so that duplicate entries will appear in
    // "shared" nodes later rather than once per mode
    fn minimize_entries(
        &self,
    ) -> BTreeMap<BTreeSet<InputMode>, BTreeMap<KeyWithModifier, Vec<Action>>> {
        let mut minimized: BTreeMap<BTreeSet<InputMode>, BTreeMap<KeyWithModifier, Vec<Action>>> =
            BTreeMap::new();
        let mut flattened: Vec<BTreeMap<KeyWithModifier, Vec<Action>>> = self
            .0
            .iter()
            .map(|(_input_mode, keybind)| keybind.clone().into_iter().collect())
            .collect();
        for keybind in flattened.drain(..) {
            for (key, actions) in keybind.into_iter() {
                let mut appears_in_modes: BTreeSet<InputMode> = BTreeSet::new();
                for (input_mode, keybinds) in self.0.iter() {
                    if keybinds.get(&key) == Some(&actions) {
                        appears_in_modes.insert(*input_mode);
                    }
                }
                minimized
                    .entry(appears_in_modes)
                    .or_insert_with(Default::default)
                    .insert(key, actions);
            }
        }
        minimized
    }
    fn serialize_mode_title_node(&self, input_modes: &BTreeSet<InputMode>) -> KdlNode {
        let all_modes: Vec<InputMode> = InputMode::iter().collect();
        let total_input_mode_count = all_modes.len();
        if input_modes.len() == 1 {
            let input_mode_name =
                format!("{:?}", input_modes.iter().next().unwrap()).to_lowercase();
            KdlNode::new(input_mode_name)
        } else if input_modes.len() == total_input_mode_count {
            KdlNode::new("shared")
        } else if input_modes.len() < total_input_mode_count / 2 {
            let mut node = KdlNode::new("shared_among");
            for input_mode in input_modes {
                node.push(format!("{:?}", input_mode).to_lowercase());
            }
            node
        } else {
            let mut node = KdlNode::new("shared_except");
            let mut modes = all_modes.clone();
            for input_mode in input_modes {
                modes.retain(|m| m != input_mode)
            }
            for mode in modes {
                node.push(format!("{:?}", mode).to_lowercase());
            }
            node
        }
    }
    pub(crate) fn serialize_mode_keybinds(
        &self,
        keybinds: &BTreeMap<KeyWithModifier, Vec<Action>>,
    ) -> KdlDocument {
        let mut mode_keybinds = KdlDocument::new();
        for keybind in keybinds {
            let mut keybind_node = KdlNode::new("bind");
            keybind_node.push(keybind.0.to_kdl());
            let mut actions = KdlDocument::new();
            let mut actions_have_children = false;
            for action in keybind.1 {
                if let Some(kdl_action) = action.to_kdl() {
                    if kdl_action.children().is_some() {
                        actions_have_children = true;
                    }
                    actions.nodes_mut().push(kdl_action);
                }
            }
            if !actions_have_children {
                for action in actions.nodes_mut() {
                    action.set_leading("");
                    action.set_trailing("; ");
                }
                actions.set_leading(" ");
                actions.set_trailing("");
            }
            keybind_node.set_children(actions);
            mode_keybinds.nodes_mut().push(keybind_node);
        }
        mode_keybinds
    }
    pub fn to_kdl(&self, should_clear_defaults: bool) -> KdlNode {
        let mut keybinds_node = KdlNode::new("keybinds");
        if should_clear_defaults {
            keybinds_node.insert("clear-defaults", true);
        }
        let mut minimized = self.minimize_entries();
        let mut keybinds_children = KdlDocument::new();

        macro_rules! encode_single_input_mode {
            ($mode_name:ident) => {{
                if let Some(keybinds) = minimized.remove(&BTreeSet::from([InputMode::$mode_name])) {
                    let mut mode_node =
                        KdlNode::new(format!("{:?}", InputMode::$mode_name).to_lowercase());
                    let mode_keybinds = self.serialize_mode_keybinds(&keybinds);
                    mode_node.set_children(mode_keybinds);
                    keybinds_children.nodes_mut().push(mode_node);
                }
            }};
        }
        // we do this explicitly so that the sorting order of modes in the config is more Human
        // readable - this is actually less code (and clearer) than implementing Ord in this case
        encode_single_input_mode!(Normal);
        encode_single_input_mode!(Locked);
        encode_single_input_mode!(Pane);
        encode_single_input_mode!(Tab);
        encode_single_input_mode!(Resize);
        encode_single_input_mode!(Move);
        encode_single_input_mode!(Scroll);
        encode_single_input_mode!(Search);
        encode_single_input_mode!(Session);

        for (input_modes, keybinds) in minimized {
            if input_modes.is_empty() {
                log::error!("invalid input mode for keybinds: {:#?}", keybinds);
                continue;
            }
            let mut mode_node = self.serialize_mode_title_node(&input_modes);
            let mode_keybinds = self.serialize_mode_keybinds(&keybinds);
            mode_node.set_children(mode_keybinds);
            keybinds_children.nodes_mut().push(mode_node);
        }
        keybinds_node.set_children(keybinds_children);
        keybinds_node
    }
}

impl KeyWithModifier {
    pub fn to_kdl(&self) -> String {
        if self.key_modifiers.is_empty() {
            self.bare_key.to_kdl()
        } else {
            format!(
                "{} {}",
                self.key_modifiers
                    .iter()
                    .map(|m| m.to_string())
                    .collect::<Vec<_>>()
                    .join(" "),
                self.bare_key.to_kdl()
            )
        }
    }
}

impl BareKey {
    pub fn to_kdl(&self) -> String {
        match self {
            BareKey::PageDown => format!("PageDown"),
            BareKey::PageUp => format!("PageUp"),
            BareKey::Left => format!("left"),
            BareKey::Down => format!("down"),
            BareKey::Up => format!("up"),
            BareKey::Right => format!("right"),
            BareKey::Home => format!("home"),
            BareKey::End => format!("end"),
            BareKey::Backspace => format!("backspace"),
            BareKey::Delete => format!("del"),
            BareKey::Insert => format!("insert"),
            BareKey::F(index) => format!("F{}", index),
            BareKey::Char(' ') => format!("space"),
            BareKey::Char(character) => format!("{}", character),
            BareKey::Tab => format!("tab"),
            BareKey::Esc => format!("esc"),
            BareKey::Enter => format!("enter"),
            BareKey::CapsLock => format!("capslock"),
            BareKey::ScrollLock => format!("scrolllock"),
            BareKey::NumLock => format!("numlock"),
            BareKey::PrintScreen => format!("printscreen"),
            BareKey::Pause => format!("pause"),
            BareKey::Menu => format!("menu"),
        }
    }
}

impl Config {
    pub fn from_kdl(kdl_config: &str, base_config: Option<Config>) -> Result<Config, ConfigError> {
        Config::from_kdl_for_layer(kdl_config, base_config, KeybindsLayer::User)
    }
    pub fn from_layout_kdl(
        kdl_config: &str,
        base_config: Option<Config>,
    ) -> Result<Config, ConfigError> {
        Config::from_kdl_for_layer(kdl_config, base_config, KeybindsLayer::Layout)
    }
    fn from_kdl_for_layer(
        kdl_config: &str,
        base_config: Option<Config>,
        keybinds_layer: KeybindsLayer,
    ) -> Result<Config, ConfigError> {
        let base_was_given = base_config.is_some();
        let mut config = base_config.unwrap_or_else(|| Config::default());
        let kdl_config: KdlDocument = kdl_config.parse()?;

        let previous_keybinds_dir = config.options.keybinds_dir.clone();
        let config_options = Options::from_kdl(&kdl_config)?;
        if let Some(default_mode) = config_options.default_mode {
            config.keybinds_layers.config_default_mode = Some(default_mode);
        }
        config.options = config.options.merge(config_options);
        let mut should_resolve_keybinds =
            !base_was_given || config.options.keybinds_dir != previous_keybinds_dir;

        if let Some(kdl_keybinds) = kdl_config.get("keybinds") {
            let selection = KeybindsSelection::from_kdl(&kdl_keybinds, &config.options)?;
            config.apply_keybinds_selection(keybinds_layer, selection);
            should_resolve_keybinds = true;
        }
        if let Some(kdl_mousebinds) = kdl_config.get("mousebinds") {
            let changes = MousebindChanges::from_kdl(&kdl_mousebinds, &config.options)?;
            config
                .keybinds_layers
                .mouse_layer_mut(keybinds_layer)
                .compose(changes);
            should_resolve_keybinds = true;
        }
        if let Some(kdl_themes) = kdl_config.get("themes") {
            let sourced_from_external_file = false;
            let config_themes = Themes::from_kdl(kdl_themes, sourced_from_external_file)?;
            config.themes = config.themes.merge(config_themes);
        }
        if let Some(kdl_plugin_aliases) = kdl_config.get("plugins") {
            let config_plugins = PluginAliases::from_kdl(kdl_plugin_aliases)?;
            config.plugins.merge(config_plugins);
        }
        if let Some(kdl_load_plugins) = kdl_config.get("load_plugins") {
            let load_plugins = load_plugins_from_kdl(kdl_load_plugins)?;
            config.background_plugins = load_plugins;
        }
        if let Some(kdl_ui_config) = kdl_config.get("ui") {
            config.ui = UiConfig::from_kdl_over(&kdl_ui_config, &config.ui)?;
        }
        if let Some(env_config) = kdl_config.get("env") {
            let config_env = EnvironmentVariables::from_kdl(&env_config)?;
            config.env = config.env.merge(config_env);
        }
        if let Some(web_client_config) = kdl_config.get("web_client") {
            config.web_client =
                WebClientConfig::from_kdl_over(&web_client_config, &config.web_client)?;
        }
        if let Some(context_menu_config) = kdl_config.get("context_menu") {
            config.context_menu = ContextMenuConfig::from_kdl(
                context_menu_config,
                std::mem::take(&mut config.context_menu),
                &config.options,
            )?;
        }
        if should_resolve_keybinds {
            config.resolve_keybinds();
        }
        if let Some(window_config) = kdl_config.get("terminal") {
            let config_window = TerminalConfig::from_kdl(&window_config)?;
            config.terminal = config.terminal.merge(config_window);
        }
        if let Some(session_suggestions_config) = kdl_config.get("session_suggestions") {
            let session_suggestions =
                SessionSuggestionsConfig::from_kdl(&session_suggestions_config)?;
            config.session_suggestions = config.session_suggestions.merge(session_suggestions);
        }
        for attention_config in kdl_config
            .nodes()
            .iter()
            .filter(|node| node.name().value() == "attention")
        {
            let attention = crate::input::attention::AttentionConfig::from_kdl(attention_config)?;
            config.attention = config.attention.merge(attention);
        }
        Ok(config)
    }
    pub fn to_string(&self, add_comments: bool) -> String {
        let mut document = KdlDocument::new();

        if let Some(keybinds) = self.keybinds_layers.user.to_kdl() {
            document.nodes_mut().push(keybinds);
        }

        if let Some(mousebinds) = self.keybinds_layers.user_mouse.to_kdl() {
            document.nodes_mut().push(mousebinds);
        }

        if let Some(themes) = self.themes.to_kdl() {
            document.nodes_mut().push(themes);
        }

        let plugins = self.plugins.to_kdl(add_comments);
        document.nodes_mut().push(plugins);

        let load_plugins = load_plugins_to_kdl(&self.background_plugins, add_comments);
        document.nodes_mut().push(load_plugins);

        if let Some(ui_config) = self.ui.to_kdl() {
            document.nodes_mut().push(ui_config);
        }

        if let Some(env) = self.env.to_kdl() {
            document.nodes_mut().push(env);
        }

        document.nodes_mut().push(self.web_client.to_kdl());

        if let Some(context_menu) = self.context_menu.to_kdl() {
            document.nodes_mut().push(context_menu);
        }

        if let Some(window) = self.terminal.to_kdl() {
            document.nodes_mut().push(window);
        }

        if let Some(session_suggestions) = self.session_suggestions.to_kdl() {
            document.nodes_mut().push(session_suggestions);
        }

        if let Some(attention) = self.attention.to_kdl() {
            document.nodes_mut().push(attention);
        }

        let mut options = self.options.clone();
        let injected_default_mode = self.keybinds_layers.injected_default_mode;
        if injected_default_mode.is_some() && options.default_mode == injected_default_mode {
            options.default_mode = self.keybinds_layers.config_default_mode;
        }
        document
            .nodes_mut()
            .append(&mut options.to_kdl(add_comments));

        document.to_string()
    }
}

impl ContextMenuConfig {
    pub fn from_kdl(
        kdl_context_menu: &KdlNode,
        base: ContextMenuConfig,
        config_options: &Options,
    ) -> Result<ContextMenuConfig, ConfigError> {
        let clear_all_defaults = kdl_arg_is_truthy!(kdl_context_menu, "clear-defaults");
        let mut context_menu = if clear_all_defaults {
            ContextMenuConfig::default()
        } else {
            base
        };
        if let Some(sections) = kdl_children_nodes!(kdl_context_menu) {
            for section_node in sections {
                let section_name = kdl_name!(section_node);
                let clear_section_defaults = kdl_arg_is_truthy!(section_node, "clear-defaults");
                let mut statements = vec![];
                if let Some(entry_nodes) = kdl_children_nodes!(section_node) {
                    for entry_node in entry_nodes {
                        statements.push(Self::statement_from_kdl(entry_node, config_options)?);
                    }
                }
                let section = context_menu.section_mut(section_name).ok_or_else(|| {
                    ConfigError::new_kdl_error(
                        format!(
                            "Unknown context_menu section '{}', expected one of: {}",
                            section_name,
                            CONTEXT_MENU_SECTIONS.join(", ")
                        ),
                        section_node.span().offset(),
                        section_node.span().len(),
                    )
                })?;
                if clear_section_defaults {
                    *section = crate::input::context_menu::context_menu_entries_without_defaults(
                        statements,
                    );
                } else {
                    *section = merge_context_menu_entries(section, statements);
                }
            }
        }
        Ok(context_menu)
    }
    pub fn statement_from_kdl(
        entry_node: &KdlNode,
        config_options: &Options,
    ) -> Result<crate::input::context_menu::MenuStatement<ContextMenuEntry>, ConfigError> {
        if kdl_name!(entry_node) == "remove" {
            let label = entry_node
                .entries()
                .iter()
                .find(|entry| entry.name().is_none())
                .and_then(|entry| entry.value().as_string())
                .ok_or_else(|| {
                    ConfigError::new_kdl_error(
                        "A context_menu remove needs the label of the item to remove, eg. remove \"Close pane\"".into(),
                        entry_node.span().offset(),
                        entry_node.span().len(),
                    )
                })?;
            return Ok(MenuStatement::Remove(label.to_owned()));
        }
        let entry = Self::entry_from_kdl(entry_node, config_options)?;
        let placement_label = |name: &str| -> Result<Option<String>, ConfigError> {
            match entry_node.get(name) {
                Some(property) => property
                    .value()
                    .as_string()
                    .map(|label| Some(label.to_owned()))
                    .ok_or_else(|| {
                        ConfigError::new_kdl_error(
                            format!("'{}' must be the label of another context_menu item", name),
                            property.span().offset(),
                            property.span().len(),
                        )
                    }),
                None => Ok(None),
            }
        };
        let placement = match (placement_label("after")?, placement_label("before")?) {
            (Some(label), _) => Some(MenuPlacement::After(label)),
            (None, Some(label)) => Some(MenuPlacement::Before(label)),
            (None, None) => None,
        };
        Ok(MenuStatement::Entry { entry, placement })
    }
    pub fn entry_from_kdl(
        entry_node: &KdlNode,
        config_options: &Options,
    ) -> Result<ContextMenuEntry, ConfigError> {
        match kdl_name!(entry_node) {
            "separator" => Ok(ContextMenuEntry::Separator),
            "item" => {
                let label = entry_node
                    .entries()
                    .iter()
                    .find(|entry| entry.name().is_none())
                    .and_then(|entry| entry.value().as_string())
                    .ok_or_else(|| {
                        ConfigError::new_kdl_error(
                            "A context_menu item needs a label, eg. item \"Close pane\" { CloseFocusByPaneId; }".into(),
                            entry_node.span().offset(),
                            entry_node.span().len(),
                        )
                    })?;
                let actions: Vec<ContextMenuAction> = kdl_children_nodes_or_error!(
                    entry_node,
                    "no actions found for context_menu item"
                )
                .iter()
                .map(|kdl_action| ContextMenuAction::from_kdl(kdl_action, config_options))
                .collect::<Result<_, _>>()?;
                let toggled_label = entry_node
                    .get("toggled_label")
                    .and_then(|entry| entry.value().as_string())
                    .map(|label| label.to_owned());
                Ok(ContextMenuEntry::Item {
                    label: label.to_owned(),
                    actions,
                    toggled_label,
                })
            },
            other => Err(ConfigError::new_kdl_error(
                format!(
                    "Unknown context_menu entry '{}', expected 'item', 'separator' or 'remove'",
                    other
                ),
                entry_node.span().offset(),
                entry_node.span().len(),
            )),
        }
    }
    pub fn to_kdl(&self) -> Option<KdlNode> {
        let defaults = &crate::input::config_settings::default_config().context_menu;
        if self == defaults {
            return None;
        }
        let mut sections = KdlDocument::new();
        for section_name in CONTEXT_MENU_SECTIONS {
            let (Some(entries), Some(default_entries)) =
                (self.section(section_name), defaults.section(section_name))
            else {
                continue;
            };
            if entries == default_entries {
                continue;
            }
            let mut section_node = KdlNode::new(section_name);
            let mut section_children = KdlDocument::new();
            let statements = if entries.is_empty() {
                None
            } else {
                context_menu_statements_against(entries, default_entries)
            };
            match statements {
                Some(statements) => {
                    for statement in &statements {
                        section_children
                            .nodes_mut()
                            .push(context_menu_statement_to_kdl(statement));
                    }
                },
                None => {
                    section_node.insert("clear-defaults", true);
                    for entry in entries {
                        section_children
                            .nodes_mut()
                            .push(context_menu_entry_to_kdl(entry));
                    }
                },
            }
            section_node.set_children(section_children);
            sections.nodes_mut().push(section_node);
        }
        let mut context_menu_node = KdlNode::new("context_menu");
        context_menu_node.set_children(sections);
        Some(context_menu_node)
    }
}

pub fn context_menu_statement_to_kdl(statement: &MenuStatement<ContextMenuEntry>) -> KdlNode {
    match statement {
        MenuStatement::Remove(label) => {
            let mut node = KdlNode::new("remove");
            node.push(KdlEntry::new(KdlValue::String(label.clone())));
            node
        },
        MenuStatement::Entry { entry, placement } => {
            let mut node = context_menu_entry_to_kdl(entry);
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
            node
        },
    }
}

impl ContextMenuAction {
    pub fn from_kdl(
        kdl_action: &KdlNode,
        config_options: &Options,
    ) -> Result<ContextMenuAction, ConfigError> {
        let action_name = kdl_name!(kdl_action);
        let arguments: Vec<&KdlEntry> = kdl_action
            .entries()
            .iter()
            .filter(|entry| entry.name().is_none())
            .collect();
        if arguments.is_empty() {
            if let Some(action) = ClickedPaneAction::from_kdl_name(action_name) {
                return Ok(ContextMenuAction::ClickedPane(action));
            }
            match action_name {
                "CloseTabById" => {
                    return Ok(ContextMenuAction::ClickedTab(ClickedTabAction::Close))
                },
                "StartRenameTabByTabId" => {
                    return Ok(ContextMenuAction::ClickedTab(ClickedTabAction::StartRename))
                },
                "MuteTabByTabId" => {
                    return Ok(ContextMenuAction::ClickedTab(ClickedTabAction::Mute))
                },
                _ => {},
            }
        }
        if action_name == "MoveTabByTabId" && arguments.len() == 1 {
            let direction = arguments[0]
                .value()
                .as_string()
                .and_then(|d| Direction::from_str(d).ok())
                .filter(|d| !d.is_vertical())
                .ok_or_else(|| {
                    kdl_parsing_error!(
                        "MoveTabByTabId expects \"left\" or \"right\"".into(),
                        arguments[0]
                    )
                })?;
            return Ok(ContextMenuAction::ClickedTab(ClickedTabAction::Move(
                direction,
            )));
        }
        if action_name == "MoveTabToPosition" && arguments.len() == 1 {
            let position = tab_position_from_kdl_entry(arguments[0])?;
            return Ok(ContextMenuAction::ClickedTab(
                ClickedTabAction::MoveToPosition(position),
            ));
        }
        Action::try_from((kdl_action, config_options)).map(ContextMenuAction::Action)
    }
    pub fn to_kdl(&self) -> Option<KdlNode> {
        match self {
            ContextMenuAction::Action(action) => action.to_kdl(),
            ContextMenuAction::ClickedPane(action) => Some(KdlNode::new(action.kdl_name())),
            ContextMenuAction::ClickedTab(action) => {
                let mut node = KdlNode::new(action.kdl_name());
                match action {
                    ClickedTabAction::Move(direction) => {
                        node.push(match direction {
                            Direction::Left => "left",
                            Direction::Right => "right",
                            Direction::Up => "up",
                            Direction::Down => "down",
                        });
                    },
                    ClickedTabAction::MoveToPosition(position) => {
                        node.push(tab_position_to_kdl_value(*position));
                    },
                    _ => {},
                }
                Some(node)
            },
        }
    }
}

pub fn context_menu_entry_to_kdl(entry: &ContextMenuEntry) -> KdlNode {
    match entry {
        ContextMenuEntry::Separator => KdlNode::new("separator"),
        ContextMenuEntry::Item {
            label,
            actions,
            toggled_label,
        } => {
            let action_nodes: Vec<KdlNode> = actions
                .iter()
                .filter_map(|action| action.to_kdl())
                .collect();
            let mut node = context_menu_item_to_kdl(label, action_nodes);
            if let Some(toggled_label) = toggled_label {
                node.push(KdlEntry::new_prop("toggled_label", toggled_label.clone()));
            }
            node
        },
    }
}

pub fn context_menu_item_to_kdl(label: &str, action_nodes: Vec<KdlNode>) -> KdlNode {
    let mut item_node = KdlNode::new("item");
    item_node.push(label.to_owned());
    let mut actions = KdlDocument::new();
    let actions_have_children = action_nodes.iter().any(|node| node.children().is_some());
    for action in action_nodes {
        actions.nodes_mut().push(action);
    }
    if !actions_have_children {
        for action in actions.nodes_mut() {
            action.set_leading("");
            action.set_trailing("; ");
        }
        actions.set_leading(" ");
        actions.set_trailing("");
    }
    item_node.set_children(actions);
    item_node
}

impl PluginAliases {
    pub fn from_kdl(kdl_plugin_aliases: &KdlNode) -> Result<PluginAliases, ConfigError> {
        let mut aliases: BTreeMap<String, RunPlugin> = BTreeMap::new();
        if let Some(kdl_plugin_aliases) = kdl_children_nodes!(kdl_plugin_aliases) {
            for alias_definition in kdl_plugin_aliases {
                let alias_name = kdl_name!(alias_definition);
                if let Some(string_url) =
                    kdl_get_string_property_or_child_value!(alias_definition, "location")
                {
                    let configuration =
                        KdlLayoutParser::parse_plugin_user_configuration(&alias_definition)?;
                    let initial_cwd =
                        kdl_get_string_property_or_child_value!(alias_definition, "cwd")
                            .map(|s| PathBuf::from(s));
                    let run_plugin = RunPlugin::from_url(string_url)?
                        .with_configuration(configuration.inner().clone())
                        .with_initial_cwd(initial_cwd);
                    aliases.insert(alias_name.to_owned(), run_plugin);
                }
            }
        }
        Ok(PluginAliases { aliases })
    }
    pub fn to_kdl(&self, add_comments: bool) -> KdlNode {
        let mut plugins = KdlNode::new("plugins");
        let mut plugins_children = KdlDocument::new();
        for (alias_name, plugin_alias) in self.aliases.iter() {
            let mut plugin_alias_node = KdlNode::new(alias_name.clone());
            let mut plugin_alias_children = KdlDocument::new();
            let location_string = plugin_alias.location.display();

            plugin_alias_node.insert("location", location_string);
            let cwd = plugin_alias.initial_cwd.as_ref();
            let mut has_children = false;
            if let Some(cwd) = cwd {
                has_children = true;
                let mut cwd_node = KdlNode::new("cwd");
                cwd_node.push(cwd.display().to_string());
                plugin_alias_children.nodes_mut().push(cwd_node);
            }
            let configuration = plugin_alias.configuration.inner();
            if !configuration.is_empty() {
                has_children = true;
                for (config_key, config_value) in configuration {
                    let mut node = KdlNode::new(config_key.to_owned());
                    if config_value == "true" {
                        node.push(KdlValue::Bool(true));
                    } else if config_value == "false" {
                        node.push(KdlValue::Bool(false));
                    } else {
                        node.push(config_value.to_string());
                    }
                    plugin_alias_children.nodes_mut().push(node);
                }
            }
            if has_children {
                plugin_alias_node.set_children(plugin_alias_children);
            }
            plugins_children.nodes_mut().push(plugin_alias_node);
        }
        plugins.set_children(plugins_children);

        if add_comments {
            plugins.set_leading(format!(
                "\n{}\n{}\n",
                "// Plugin aliases - can be used to change the implementation of Zellij",
                "// changing these requires a restart to take effect",
            ));
        }
        plugins
    }
}

pub fn load_plugins_to_kdl(background_plugins: &[RunPluginOrAlias], add_comments: bool) -> KdlNode {
    let mut load_plugins = KdlNode::new("load_plugins");
    let mut load_plugins_children = KdlDocument::new();
    for run_plugin_or_alias in background_plugins.iter() {
        let mut background_plugin_node = KdlNode::new(run_plugin_or_alias.location_string());
        let mut background_plugin_children = KdlDocument::new();

        let cwd = match run_plugin_or_alias {
            RunPluginOrAlias::RunPlugin(run_plugin) => run_plugin.initial_cwd.clone(),
            RunPluginOrAlias::Alias(plugin_alias) => plugin_alias.initial_cwd.clone(),
        };
        let mut has_children = false;
        if let Some(cwd) = cwd.as_ref() {
            has_children = true;
            let mut cwd_node = KdlNode::new("cwd");
            cwd_node.push(cwd.display().to_string());
            background_plugin_children.nodes_mut().push(cwd_node);
        }
        let configuration = match run_plugin_or_alias {
            RunPluginOrAlias::RunPlugin(run_plugin) => {
                Some(run_plugin.configuration.inner().clone())
            },
            RunPluginOrAlias::Alias(plugin_alias) => plugin_alias
                .configuration
                .as_ref()
                .map(|c| c.inner().clone()),
        };
        if let Some(configuration) = configuration {
            if !configuration.is_empty() {
                has_children = true;
                for (config_key, config_value) in configuration {
                    let mut node = KdlNode::new(config_key.to_owned());
                    if config_value == "true" {
                        node.push(KdlValue::Bool(true));
                    } else if config_value == "false" {
                        node.push(KdlValue::Bool(false));
                    } else {
                        node.push(config_value.to_string());
                    }
                    background_plugin_children.nodes_mut().push(node);
                }
            }
        }
        if has_children {
            background_plugin_node.set_children(background_plugin_children);
        }
        load_plugins_children
            .nodes_mut()
            .push(background_plugin_node);
    }
    load_plugins.set_children(load_plugins_children);

    if add_comments {
        load_plugins.set_leading(format!(
            "\n{}\n{}\n{}\n",
            "// Plugins to load in the background when a new session starts",
            "// eg. \"file:/path/to/my-plugin.wasm\"",
            "// eg. \"https://example.com/my-plugin.wasm\"",
        ));
    }
    load_plugins
}

pub fn load_plugins_from_kdl(
    kdl_load_plugins: &KdlNode,
) -> Result<Vec<RunPluginOrAlias>, ConfigError> {
    let mut load_plugins: Vec<RunPluginOrAlias> = Vec::new();
    if let Some(kdl_load_plugins) = kdl_children_nodes!(kdl_load_plugins) {
        for plugin_block in kdl_load_plugins {
            let url_node = plugin_block.name();
            let string_url = url_node.value();
            let configuration = KdlLayoutParser::parse_plugin_user_configuration(&plugin_block)?;
            let cwd = kdl_get_string_property_or_child_value!(&plugin_block, "cwd")
                .map(|s| PathBuf::from(s));
            let run_plugin_or_alias = RunPluginOrAlias::from_url(
                &string_url,
                &Some(configuration.inner().clone()),
                None,
                cwd.clone(),
            )
            .map_err(|e| {
                ConfigError::new_kdl_error(
                    format!("Failed to parse plugin: {}", e),
                    url_node.span().offset(),
                    url_node.span().len(),
                )
            })?
            .with_initial_cwd(cwd);
            if !load_plugins.contains(&run_plugin_or_alias) {
                load_plugins.push(run_plugin_or_alias);
            }
        }
    }
    Ok(load_plugins)
}

pub fn line_style_from_kdl(
    kdl_document: &KdlDocument,
    child_name: &str,
) -> Result<Option<LineStyle>, ConfigError> {
    let Some(child) = kdl_document.get(child_name) else {
        return Ok(None);
    };
    let value = child
        .get(0)
        .and_then(|v| v.value().as_string())
        .ok_or_else(|| {
            ConfigError::new_kdl_error(
                format!("'{}' must have a string value", child_name),
                child.span().offset(),
                child.span().len(),
            )
        })?;
    LineStyle::from_str(value)
        .map(Some)
        .map_err(|e| ConfigError::new_kdl_error(e, child.span().offset(), child.span().len()))
}

pub fn border_style_override_from_kdl_document(
    kdl_document: &KdlDocument,
    prefix: &str,
) -> Result<BorderStyleOverride, ConfigError> {
    let rounded_corners = kdl_document
        .get(&format!("{}_rounded_corners", prefix))
        .and_then(|n| n.entries().iter().next())
        .and_then(|e| e.value().as_bool());
    Ok(BorderStyleOverride {
        all: line_style_from_kdl(kdl_document, &format!("{}_style", prefix))?,
        top: line_style_from_kdl(kdl_document, &format!("{}_top", prefix))?,
        right: line_style_from_kdl(kdl_document, &format!("{}_right", prefix))?,
        bottom: line_style_from_kdl(kdl_document, &format!("{}_bottom", prefix))?,
        left: line_style_from_kdl(kdl_document, &format!("{}_left", prefix))?,
        rounded_corners,
    })
}

pub fn border_style_override_from_kdl_children(
    kdl_node: &KdlNode,
    prefix: &str,
) -> Result<BorderStyleOverride, ConfigError> {
    match kdl_node.children() {
        Some(children) => border_style_override_from_kdl_document(children, prefix),
        None => Ok(BorderStyleOverride::default()),
    }
}

pub fn border_style_override_to_kdl_children(
    border_style_override: &BorderStyleOverride,
    prefix: &str,
    children: &mut KdlDocument,
) -> bool {
    let mut has_any = false;
    let mut push = |name: String, line_style: Option<LineStyle>| {
        if let Some(line_style) = line_style {
            let mut node = KdlNode::new(name);
            node.push(KdlValue::String(line_style.to_string()));
            children.nodes_mut().push(node);
            has_any = true;
        }
    };
    push(format!("{}_style", prefix), border_style_override.all);
    push(format!("{}_top", prefix), border_style_override.top);
    push(format!("{}_right", prefix), border_style_override.right);
    push(format!("{}_bottom", prefix), border_style_override.bottom);
    push(format!("{}_left", prefix), border_style_override.left);
    if let Some(rounded_corners) = border_style_override.rounded_corners {
        let mut node = KdlNode::new(format!("{}_rounded_corners", prefix));
        node.push(KdlValue::Bool(rounded_corners));
        children.nodes_mut().push(node);
        has_any = true;
    }
    has_any
}

impl UiConfig {
    pub fn from_kdl(kdl_ui_config: &KdlNode) -> Result<UiConfig, ConfigError> {
        UiConfig::from_kdl_over(kdl_ui_config, &UiConfig::default())
    }
    pub fn from_kdl_over(
        kdl_ui_config: &KdlNode,
        base: &UiConfig,
    ) -> Result<UiConfig, ConfigError> {
        let mut ui_config = base.clone();
        if let Some(pane_frames) = kdl_get_child!(kdl_ui_config, "pane_frames") {
            let base_frames = base.pane_frames;
            let rounded_corners =
                kdl_children_property_first_arg_as_bool!(pane_frames, "rounded_corners")
                    .unwrap_or(base_frames.rounded_corners);
            let hide_session_name =
                kdl_get_child_entry_bool_value!(pane_frames, "hide_session_name")
                    .unwrap_or(base_frames.hide_session_name);
            let border_style =
                base_frames
                    .border_style
                    .merge(&border_style_override_from_kdl_children(
                        pane_frames,
                        "border",
                    )?);
            let floating_border_style =
                base_frames
                    .floating_border_style
                    .merge(&border_style_override_from_kdl_children(
                        pane_frames,
                        "floating_border",
                    )?);
            let frame_config = FrameConfig {
                rounded_corners,
                hide_session_name,
                border_style,
                floating_border_style,
            };
            ui_config.pane_frames = frame_config;
        }
        Ok(ui_config)
    }
    pub fn to_kdl(&self) -> Option<KdlNode> {
        let mut ui_config = KdlNode::new("ui");
        let mut ui_config_children = KdlDocument::new();
        let mut frame_config = KdlNode::new("pane_frames");
        let mut frame_config_children = KdlDocument::new();
        let mut has_ui_config = false;
        if self.pane_frames.rounded_corners {
            has_ui_config = true;
            let mut rounded_corners = KdlNode::new("rounded_corners");
            rounded_corners.push(KdlValue::Bool(true));
            frame_config_children.nodes_mut().push(rounded_corners);
        }
        if self.pane_frames.hide_session_name {
            has_ui_config = true;
            let mut hide_session_name = KdlNode::new("hide_session_name");
            hide_session_name.push(KdlValue::Bool(true));
            frame_config_children.nodes_mut().push(hide_session_name);
        }
        if border_style_override_to_kdl_children(
            &self.pane_frames.border_style,
            "border",
            &mut frame_config_children,
        ) {
            has_ui_config = true;
        }
        if border_style_override_to_kdl_children(
            &self.pane_frames.floating_border_style,
            "floating_border",
            &mut frame_config_children,
        ) {
            has_ui_config = true;
        }
        if has_ui_config {
            frame_config.set_children(frame_config_children);
            ui_config_children.nodes_mut().push(frame_config);
            ui_config.set_children(ui_config_children);
            Some(ui_config)
        } else {
            None
        }
    }
}

impl Themes {
    fn style_declaration_from_node(
        style_node: &KdlNode,
        style_descriptor: &str,
    ) -> Result<Option<StyleDeclaration>, ConfigError> {
        let descriptor_node = kdl_child_with_name!(style_node, style_descriptor);

        match descriptor_node {
            Some(descriptor) => {
                let colors = kdl_children_or_error!(
                    descriptor,
                    format!("Missing colors for {}", style_descriptor)
                );
                Ok(Some(StyleDeclaration {
                    base: PaletteColor::try_from(("base", colors))?,
                    background: PaletteColor::try_from(("background", colors)).unwrap_or_default(),
                    emphasis_0: PaletteColor::try_from(("emphasis_0", colors))?,
                    emphasis_1: PaletteColor::try_from(("emphasis_1", colors))?,
                    emphasis_2: PaletteColor::try_from(("emphasis_2", colors))?,
                    emphasis_3: PaletteColor::try_from(("emphasis_3", colors))?,
                }))
            },
            None => Ok(None),
        }
    }

    fn multiplayer_colors(style_node: &KdlNode) -> Result<MultiplayerColors, ConfigError> {
        let descriptor_node = kdl_child_with_name!(style_node, "multiplayer_user_colors");
        match descriptor_node {
            Some(descriptor) => {
                let colors = kdl_children_or_error!(
                    descriptor,
                    format!("Missing colors for {}", "multiplayer_user_colors")
                );
                Ok(MultiplayerColors {
                    player_1: PaletteColor::try_from(("player_1", colors))
                        .unwrap_or(DEFAULT_STYLES.multiplayer_user_colors.player_1),
                    player_2: PaletteColor::try_from(("player_2", colors))
                        .unwrap_or(DEFAULT_STYLES.multiplayer_user_colors.player_2),
                    player_3: PaletteColor::try_from(("player_3", colors))
                        .unwrap_or(DEFAULT_STYLES.multiplayer_user_colors.player_3),
                    player_4: PaletteColor::try_from(("player_4", colors))
                        .unwrap_or(DEFAULT_STYLES.multiplayer_user_colors.player_4),
                    player_5: PaletteColor::try_from(("player_5", colors))
                        .unwrap_or(DEFAULT_STYLES.multiplayer_user_colors.player_5),
                    player_6: PaletteColor::try_from(("player_6", colors))
                        .unwrap_or(DEFAULT_STYLES.multiplayer_user_colors.player_6),
                    player_7: PaletteColor::try_from(("player_7", colors))
                        .unwrap_or(DEFAULT_STYLES.multiplayer_user_colors.player_7),
                    player_8: PaletteColor::try_from(("player_8", colors))
                        .unwrap_or(DEFAULT_STYLES.multiplayer_user_colors.player_8),
                    player_9: PaletteColor::try_from(("player_9", colors))
                        .unwrap_or(DEFAULT_STYLES.multiplayer_user_colors.player_9),
                    player_10: PaletteColor::try_from(("player_10", colors))
                        .unwrap_or(DEFAULT_STYLES.multiplayer_user_colors.player_10),
                })
            },
            None => Ok(DEFAULT_STYLES.multiplayer_user_colors),
        }
    }

    pub fn from_kdl(
        themes_from_kdl: &KdlNode,
        sourced_from_external_file: bool,
    ) -> Result<Self, ConfigError> {
        let mut themes: HashMap<String, Theme> = HashMap::new();
        for theme_config in kdl_children_nodes_or_error!(themes_from_kdl, "no themes found") {
            let theme_name = kdl_name!(theme_config);
            let theme_colors = kdl_children_or_error!(theme_config, "empty theme");
            let palette_color_names = HashSet::from([
                "fg", "bg", "red", "green", "blue", "yellow", "magenta", "orange", "cyan", "black",
                "white",
            ]);
            let terminal_colors = match kdl_child_with_name!(theme_config, "terminal_colors") {
                Some(node) => Some(TerminalColors::from_kdl(node)?),
                None => None,
            };
            let declarations: Vec<&KdlNode> = theme_colors
                .nodes()
                .iter()
                .filter(|node| node.name().value() != "terminal_colors")
                .collect();
            let looks_like_a_palette = theme_colors.nodes().is_empty()
                || (!declarations.is_empty()
                    && declarations
                        .iter()
                        .all(|n| palette_color_names.contains(n.name().value())));
            let theme = if looks_like_a_palette {
                // Older palette based theme definition
                let palette = Palette {
                    fg: PaletteColor::try_from(("fg", theme_colors))?,
                    bg: PaletteColor::try_from(("bg", theme_colors))?,
                    red: PaletteColor::try_from(("red", theme_colors))?,
                    green: PaletteColor::try_from(("green", theme_colors))?,
                    yellow: PaletteColor::try_from(("yellow", theme_colors))?,
                    blue: PaletteColor::try_from(("blue", theme_colors))?,
                    magenta: PaletteColor::try_from(("magenta", theme_colors))?,
                    orange: PaletteColor::try_from(("orange", theme_colors))?,
                    cyan: PaletteColor::try_from(("cyan", theme_colors))?,
                    black: PaletteColor::try_from(("black", theme_colors))?,
                    white: PaletteColor::try_from(("white", theme_colors))?,
                    ..Default::default()
                };
                Theme {
                    palette: palette.into(),
                    sourced_from_external_file,
                    terminal_colors,
                }
            } else {
                // Newer theme definition with named styles
                let declares_ribbon_unselected =
                    kdl_child_with_name!(theme_config, "ribbon_unselected").is_some();
                let ribbon_unselected =
                    Themes::style_declaration_from_node(theme_config, "ribbon_unselected")?
                        .unwrap_or(DEFAULT_STYLES.ribbon_unselected);
                let ribbon_hover =
                    Themes::style_declaration_from_node(theme_config, "ribbon_hover")?.or(
                        if declares_ribbon_unselected {
                            None
                        } else {
                            DEFAULT_STYLES.ribbon_hover
                        },
                    );
                let s = Styling {
                    text_unselected: Themes::style_declaration_from_node(
                        theme_config,
                        "text_unselected",
                    )
                    .map(|maybe_style| maybe_style.unwrap_or(DEFAULT_STYLES.text_unselected))?,
                    text_selected: Themes::style_declaration_from_node(
                        theme_config,
                        "text_selected",
                    )
                    .map(|maybe_style| maybe_style.unwrap_or(DEFAULT_STYLES.text_selected))?,
                    ribbon_unselected,
                    ribbon_selected: Themes::style_declaration_from_node(
                        theme_config,
                        "ribbon_selected",
                    )
                    .map(|maybe_style| maybe_style.unwrap_or(DEFAULT_STYLES.ribbon_selected))?,
                    ribbon_hover,
                    table_title: Themes::style_declaration_from_node(theme_config, "table_title")
                        .map(|maybe_style| {
                        maybe_style.unwrap_or(DEFAULT_STYLES.table_title)
                    })?,
                    table_cell_unselected: Themes::style_declaration_from_node(
                        theme_config,
                        "table_cell_unselected",
                    )
                    .map(|maybe_style| {
                        maybe_style.unwrap_or(DEFAULT_STYLES.table_cell_unselected)
                    })?,
                    table_cell_selected: Themes::style_declaration_from_node(
                        theme_config,
                        "table_cell_selected",
                    )
                    .map(|maybe_style| maybe_style.unwrap_or(DEFAULT_STYLES.table_cell_selected))?,
                    list_unselected: Themes::style_declaration_from_node(
                        theme_config,
                        "list_unselected",
                    )
                    .map(|maybe_style| maybe_style.unwrap_or(DEFAULT_STYLES.list_unselected))?,
                    list_selected: Themes::style_declaration_from_node(
                        theme_config,
                        "list_selected",
                    )
                    .map(|maybe_style| maybe_style.unwrap_or(DEFAULT_STYLES.list_selected))?,
                    frame_unselected: Themes::style_declaration_from_node(
                        theme_config,
                        "frame_unselected",
                    )?,
                    frame_selected: Themes::style_declaration_from_node(
                        theme_config,
                        "frame_selected",
                    )
                    .map(|maybe_style| maybe_style.unwrap_or(DEFAULT_STYLES.frame_selected))?,
                    frame_highlight: Themes::style_declaration_from_node(
                        theme_config,
                        "frame_highlight",
                    )
                    .map(|maybe_style| maybe_style.unwrap_or(DEFAULT_STYLES.frame_highlight))?,
                    exit_code_success: Themes::style_declaration_from_node(
                        theme_config,
                        "exit_code_success",
                    )
                    .map(|maybe_style| maybe_style.unwrap_or(DEFAULT_STYLES.exit_code_success))?,
                    exit_code_error: Themes::style_declaration_from_node(
                        theme_config,
                        "exit_code_error",
                    )
                    .map(|maybe_style| maybe_style.unwrap_or(DEFAULT_STYLES.exit_code_error))?,
                    multiplayer_user_colors: Themes::multiplayer_colors(theme_config)
                        .unwrap_or_default(),
                };

                Theme {
                    palette: s,
                    sourced_from_external_file,
                    terminal_colors,
                }
            };
            themes.insert(theme_name.into(), theme);
        }
        let themes = Themes::from_data(themes);
        Ok(themes)
    }

    pub fn from_string(
        raw_string: &String,
        sourced_from_external_file: bool,
    ) -> Result<Self, ConfigError> {
        let kdl_config: KdlDocument = raw_string.parse()?;
        let kdl_themes = kdl_config.get("themes").ok_or(ConfigError::new_kdl_error(
            "No theme node found in file".into(),
            kdl_config.span().offset(),
            kdl_config.span().len(),
        ))?;
        let all_themes_in_file = Themes::from_kdl(kdl_themes, sourced_from_external_file)?;
        Ok(all_themes_in_file)
    }

    pub fn from_path(path_to_theme_file: PathBuf) -> Result<Self, ConfigError> {
        // String is the theme name
        let kdl_config = std::fs::read_to_string(&path_to_theme_file)
            .map_err(|e| ConfigError::IoPath(e, path_to_theme_file.clone()))?;
        let sourced_from_external_file = true;
        Themes::from_string(&kdl_config, sourced_from_external_file).map_err(|e| match e {
            ConfigError::KdlError(kdl_error) => ConfigError::KdlError(
                kdl_error.add_src(path_to_theme_file.display().to_string(), kdl_config),
            ),
            ConfigError::KdlDeserializationError(kdl_error) => kdl_layout_error(
                kdl_error,
                path_to_theme_file.display().to_string(),
                &kdl_config,
            ),
            e => e,
        })
    }

    pub fn from_dir(path_to_theme_dir: PathBuf) -> Result<Self, ConfigError> {
        let mut themes = Themes::default();
        for entry in std::fs::read_dir(&path_to_theme_dir)
            .map_err(|e| ConfigError::IoPath(e, path_to_theme_dir.clone()))?
        {
            let entry = entry.map_err(|e| ConfigError::IoPath(e, path_to_theme_dir.clone()))?;
            let path = entry.path();
            if let Some(extension) = path.extension() {
                if extension == "kdl" {
                    themes = themes.merge(Themes::from_path(path)?);
                }
            }
        }
        Ok(themes)
    }
    pub fn to_kdl(&self) -> Option<KdlNode> {
        let mut theme_node = KdlNode::new("themes");
        let mut themes = KdlDocument::new();
        let mut has_themes = false;
        let sorted_themes: BTreeMap<String, Theme> = self.inner().clone().into_iter().collect();
        for (theme_name, theme) in sorted_themes {
            if theme.sourced_from_external_file {
                // we do not serialize themes that have been defined in external files so as not to
                // clog up the configuration file definitions
                continue;
            }
            has_themes = true;
            let mut current_theme_node = theme_to_kdl(&theme_name, &theme.palette);
            if let Some(terminal_colors) = theme.terminal_colors {
                current_theme_node
                    .ensure_children()
                    .nodes_mut()
                    .push(terminal_colors.to_kdl());
            }
            themes.nodes_mut().push(current_theme_node);
        }
        if has_themes {
            theme_node.set_children(themes);
            Some(theme_node)
        } else {
            None
        }
    }
}

pub fn theme_to_kdl(theme_name: &str, palette: &Styling) -> KdlNode {
    let mut theme_node = KdlNode::new(theme_name.to_owned());
    let mut children = KdlDocument::new();
    let styles = [
        ("text_unselected", Some(&palette.text_unselected)),
        ("text_selected", Some(&palette.text_selected)),
        ("ribbon_selected", Some(&palette.ribbon_selected)),
        ("ribbon_unselected", Some(&palette.ribbon_unselected)),
        ("ribbon_hover", palette.ribbon_hover.as_ref()),
        ("table_title", Some(&palette.table_title)),
        ("table_cell_selected", Some(&palette.table_cell_selected)),
        (
            "table_cell_unselected",
            Some(&palette.table_cell_unselected),
        ),
        ("list_selected", Some(&palette.list_selected)),
        ("list_unselected", Some(&palette.list_unselected)),
        ("frame_selected", Some(&palette.frame_selected)),
        ("frame_unselected", palette.frame_unselected.as_ref()),
        ("frame_highlight", Some(&palette.frame_highlight)),
        ("exit_code_success", Some(&palette.exit_code_success)),
        ("exit_code_error", Some(&palette.exit_code_error)),
    ];
    for (name, style) in styles {
        if let Some(style) = style {
            children.nodes_mut().push(style.to_kdl(name));
        }
    }
    children
        .nodes_mut()
        .push(palette.multiplayer_user_colors.to_kdl());
    theme_node.set_children(children);
    theme_node
}

impl PermissionCache {
    pub fn from_string(raw_string: String) -> Result<GrantedPermission, ConfigError> {
        let kdl_document: KdlDocument = raw_string.parse()?;

        let mut granted_permission = GrantedPermission::default();

        for node in kdl_document.nodes() {
            if let Some(children) = node.children() {
                let key = kdl_name!(node);
                let permissions: Vec<PermissionType> = children
                    .nodes()
                    .iter()
                    .filter_map(|p| {
                        let v = kdl_name!(p);
                        PermissionType::from_str(v).ok()
                    })
                    .collect();

                granted_permission.insert(key.into(), permissions);
            }
        }

        Ok(granted_permission)
    }

    pub fn to_string(granted: &GrantedPermission) -> String {
        let mut kdl_doucment = KdlDocument::new();

        granted.iter().for_each(|(k, v)| {
            let mut node = KdlNode::new(k.as_str());
            let mut children = KdlDocument::new();

            let permissions: HashSet<PermissionType> = v.clone().into_iter().collect();
            permissions.iter().for_each(|f| {
                let n = KdlNode::new(f.to_string().as_str());
                children.nodes_mut().push(n);
            });

            node.set_children(children);
            kdl_doucment.nodes_mut().push(node);
        });

        kdl_doucment.fmt();
        kdl_doucment.to_string()
    }
}

impl SessionInfo {
    pub fn from_string(raw_session_info: &str, current_session_name: &str) -> Result<Self, String> {
        let kdl_document: KdlDocument = raw_session_info
            .parse()
            .map_err(|e| format!("Failed to parse kdl document: {}", e))?;
        let name = kdl_document
            .get("name")
            .and_then(|n| n.entries().iter().next())
            .and_then(|e| e.value().as_string())
            .map(|s| s.to_owned())
            .ok_or("Failed to parse session name")?;
        let connected_clients = kdl_document
            .get("connected_clients")
            .and_then(|n| n.entries().iter().next())
            .and_then(|e| e.value().as_i64())
            .map(|c| c as usize)
            .ok_or("Failed to parse connected_clients")?;
        let tabs: Vec<TabInfo> = kdl_document
            .get("tabs")
            .and_then(|t| t.children())
            .and_then(|c| {
                let mut tab_nodes = vec![];
                for tab_node in c.nodes() {
                    if let Some(tab) = tab_node.children() {
                        tab_nodes.push(TabInfo::decode_from_kdl(tab).ok()?);
                    }
                }
                Some(tab_nodes)
            })
            .ok_or("Failed to parse tabs")?;
        let panes: PaneManifest = kdl_document
            .get("panes")
            .and_then(|p| p.children())
            .map(|p| PaneManifest::decode_from_kdl(p))
            .ok_or("Failed to parse panes")?;
        let available_layouts: Vec<LayoutInfo> = kdl_document
            .get("available_layouts")
            .and_then(|p| p.children())
            .map(|e| {
                e.nodes()
                    .iter()
                    .filter_map(|n| {
                        let layout_name = n.name().value().to_owned();
                        let layout_source = n
                            .entries()
                            .iter()
                            .find(|e| e.name().map(|n| n.value()) == Some("source"))
                            .and_then(|e| e.value().as_string());
                        match layout_source {
                            Some(layout_source) => match layout_source {
                                "built-in" => Some(LayoutInfo::BuiltIn(layout_name)),
                                "file" => {
                                    Some(LayoutInfo::File(layout_name, LayoutMetadata::default()))
                                },
                                _ => None,
                            },
                            None => None,
                        }
                    })
                    .collect()
            })
            .ok_or("Failed to parse available_layouts")?;
        let web_client_count = kdl_document
            .get("web_client_count")
            .and_then(|n| n.entries().iter().next())
            .and_then(|e| e.value().as_i64())
            .map(|c| c as usize)
            .unwrap_or(0);
        let web_clients_allowed = kdl_document
            .get("web_clients_allowed")
            .and_then(|n| n.entries().iter().next())
            .and_then(|e| e.value().as_bool())
            .unwrap_or(false);
        let is_current_session = name == current_session_name;
        let mut tab_history = BTreeMap::new();
        if let Some(kdl_tab_history) = kdl_document.get("tab_history").and_then(|p| p.children()) {
            for client_node in kdl_tab_history.nodes() {
                if let Some(client_id) = client_node.children().and_then(|c| {
                    c.get("id")
                        .and_then(|c| c.entries().iter().next().and_then(|e| e.value().as_i64()))
                }) {
                    let mut history = vec![];
                    if let Some(history_entries) = client_node
                        .children()
                        .and_then(|c| c.get("history"))
                        .map(|h| h.entries())
                    {
                        for entry in history_entries {
                            if let Some(entry) = entry.value().as_i64() {
                                history.push(entry as usize);
                            }
                        }
                    }
                    tab_history.insert(client_id as ClientId, history);
                }
            }
        }
        let mut pane_history = BTreeMap::new();
        if let Some(kdl_pane_history) = kdl_document.get("pane_history").and_then(|p| p.children())
        {
            for client_node in kdl_pane_history.nodes() {
                if let Some(client_id) = client_node.children().and_then(|c| {
                    c.get("id")
                        .and_then(|c| c.entries().iter().next().and_then(|e| e.value().as_i64()))
                }) {
                    let mut history = vec![];
                    if let Some(history_node) =
                        client_node.children().and_then(|c| c.get("history"))
                    {
                        if let Some(history_children) = history_node.children() {
                            for pane_id_node in history_children.nodes() {
                                if pane_id_node.name().value() == "pane_id" {
                                    let pane_type = pane_id_node
                                        .entries()
                                        .iter()
                                        .find(|e| e.name().map(|n| n.value()) == Some("type"))
                                        .and_then(|e| e.value().as_string());
                                    let id = pane_id_node
                                        .entries()
                                        .iter()
                                        .find(|e| e.name().is_none())
                                        .and_then(|e| e.value().as_i64())
                                        .map(|i| i as u32);
                                    if let (Some(pane_type), Some(id)) = (pane_type, id) {
                                        let pane_id = match pane_type {
                                            "terminal" => Some(PaneId::Terminal(id)),
                                            "plugin" => Some(PaneId::Plugin(id)),
                                            _ => None,
                                        };
                                        if let Some(pane_id) = pane_id {
                                            history.push(pane_id);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    pane_history.insert(client_id as ClientId, history);
                }
            }
        }
        let creation_time = kdl_document
            .get("creation_time")
            .and_then(|n| n.entries().iter().next())
            .and_then(|e| e.value().as_i64())
            .map(|c| Duration::from_secs(c as u64))
            .unwrap_or_default();
        let attention_muted = kdl_document
            .get("attention_muted")
            .and_then(|n| n.entries().iter().next())
            .and_then(|e| e.value().as_bool())
            .unwrap_or(false);
        let web_sharing_disabled = kdl_document
            .get("web_sharing_disabled")
            .and_then(|n| n.entries().iter().next())
            .and_then(|e| e.value().as_bool())
            .unwrap_or(false);
        Ok(SessionInfo {
            name,
            tabs,
            panes,
            connected_clients,
            is_current_session,
            available_layouts,
            web_client_count,
            web_clients_allowed,
            plugins: Default::default(), // we do not serialize plugin information
            tab_history,
            pane_history,
            creation_time,
            attention_muted,
            web_sharing_disabled,
        })
    }
    pub fn to_string(&self) -> String {
        let mut kdl_document = KdlDocument::new();

        let mut name = KdlNode::new("name");
        name.push(self.name.clone());

        let mut connected_clients = KdlNode::new("connected_clients");
        connected_clients.push(self.connected_clients as i64);

        let mut tabs = KdlNode::new("tabs");
        let mut tab_children = KdlDocument::new();
        for tab_info in &self.tabs {
            let mut tab = KdlNode::new("tab");
            let kdl_tab_info = tab_info.encode_to_kdl();
            tab.set_children(kdl_tab_info);
            tab_children.nodes_mut().push(tab);
        }
        tabs.set_children(tab_children);

        let mut panes = KdlNode::new("panes");
        panes.set_children(self.panes.encode_to_kdl());

        let mut web_client_count = KdlNode::new("web_client_count");
        web_client_count.push(self.web_client_count as i64);

        let mut web_clients_allowed = KdlNode::new("web_clients_allowed");
        web_clients_allowed.push(self.web_clients_allowed);

        let mut available_layouts = KdlNode::new("available_layouts");
        let mut available_layouts_children = KdlDocument::new();
        for layout_info in &self.available_layouts {
            let (layout_name, layout_source) = match layout_info {
                LayoutInfo::File(name, _layout_metadata) => (name.clone(), "file"),
                LayoutInfo::BuiltIn(name) => (name.clone(), "built-in"),
                LayoutInfo::Url(url) => (url.clone(), "url"),
                LayoutInfo::Stringified(_stringified) => ("stringified-layout".to_owned(), "N/A"),
            };
            let mut layout_node = KdlNode::new(format!("{}", layout_name));
            let layout_source = KdlEntry::new_prop("source", layout_source);
            layout_node.entries_mut().push(layout_source);
            available_layouts_children.nodes_mut().push(layout_node);
        }
        available_layouts.set_children(available_layouts_children);

        let mut tab_history = KdlNode::new("tab_history");
        let mut tab_history_children = KdlDocument::new();
        for (client_id, client_tab_history) in &self.tab_history {
            let mut client_document = KdlDocument::new();
            let mut client_node = KdlNode::new("client");
            let mut id = KdlNode::new("id");
            id.push(*client_id as i64);
            client_document.nodes_mut().push(id);
            let mut history = KdlNode::new("history");
            for entry in client_tab_history {
                history.push(*entry as i64);
            }
            client_document.nodes_mut().push(history);
            client_node.set_children(client_document);
            tab_history_children.nodes_mut().push(client_node);
        }
        tab_history.set_children(tab_history_children);

        let mut pane_history = KdlNode::new("pane_history");
        let mut pane_history_children = KdlDocument::new();
        for (client_id, client_pane_history) in &self.pane_history {
            let mut client_document = KdlDocument::new();
            let mut client_node = KdlNode::new("client");
            let mut id = KdlNode::new("id");
            id.push(*client_id as i64);
            client_document.nodes_mut().push(id);
            let mut history = KdlNode::new("history");
            for pane_id in client_pane_history {
                let mut pane_id_node = KdlNode::new("pane_id");
                match pane_id {
                    PaneId::Terminal(id) => {
                        pane_id_node.push(KdlEntry::new_prop("type", "terminal"));
                        pane_id_node.push(*id as i64);
                    },
                    PaneId::Plugin(id) => {
                        pane_id_node.push(KdlEntry::new_prop("type", "plugin"));
                        pane_id_node.push(*id as i64);
                    },
                }
                history.ensure_children().nodes_mut().push(pane_id_node);
            }
            client_document.nodes_mut().push(history);
            client_node.set_children(client_document);
            pane_history_children.nodes_mut().push(client_node);
        }
        pane_history.set_children(pane_history_children);

        kdl_document.nodes_mut().push(name);
        kdl_document.nodes_mut().push(tabs);
        kdl_document.nodes_mut().push(panes);
        kdl_document.nodes_mut().push(connected_clients);
        kdl_document.nodes_mut().push(web_clients_allowed);
        kdl_document.nodes_mut().push(web_client_count);
        kdl_document.nodes_mut().push(available_layouts);
        kdl_document.nodes_mut().push(tab_history);
        kdl_document.nodes_mut().push(pane_history);

        let mut creation_time_node = KdlNode::new("creation_time");
        creation_time_node.push(self.creation_time.as_secs() as i64);
        kdl_document.nodes_mut().push(creation_time_node);

        if self.attention_muted {
            let mut attention_muted_node = KdlNode::new("attention_muted");
            attention_muted_node.push(true);
            kdl_document.nodes_mut().push(attention_muted_node);
        }
        if self.web_sharing_disabled {
            let mut web_sharing_disabled_node = KdlNode::new("web_sharing_disabled");
            web_sharing_disabled_node.push(true);
            kdl_document.nodes_mut().push(web_sharing_disabled_node);
        }

        kdl_document.fmt();
        kdl_document.to_string()
    }
}

impl TabInfo {
    pub fn decode_from_kdl(kdl_document: &KdlDocument) -> Result<Self, String> {
        macro_rules! int_node {
            ($name:expr, $type:ident) => {{
                kdl_document
                    .get($name)
                    .and_then(|n| n.entries().iter().next())
                    .and_then(|e| e.value().as_i64())
                    .map(|e| e as $type)
                    .ok_or(format!("Failed to parse tab {}", $name))?
            }};
        }
        macro_rules! string_node {
            ($name:expr) => {{
                kdl_document
                    .get($name)
                    .and_then(|n| n.entries().iter().next())
                    .and_then(|e| e.value().as_string())
                    .map(|s| s.to_owned())
                    .ok_or(format!("Failed to parse tab {}", $name))?
            }};
        }
        macro_rules! optional_string_node {
            ($name:expr) => {{
                kdl_document
                    .get($name)
                    .and_then(|n| n.entries().iter().next())
                    .and_then(|e| e.value().as_string())
                    .map(|s| s.to_owned())
            }};
        }
        macro_rules! optional_int_node {
            ($name:expr, $type:ident) => {{
                kdl_document
                    .get($name)
                    .and_then(|n| n.entries().iter().next())
                    .and_then(|e| e.value().as_i64())
                    .map(|e| e as $type)
            }};
        }
        macro_rules! bool_node {
            ($name:expr) => {{
                kdl_document
                    .get($name)
                    .and_then(|n| n.entries().iter().next())
                    .and_then(|e| e.value().as_bool())
                    .ok_or(format!("Failed to parse tab {}", $name))?
            }};
        }

        let position = int_node!("position", usize);
        let name = string_node!("name");
        let active = bool_node!("active");
        let panes_to_hide = int_node!("panes_to_hide", usize);
        let is_fullscreen_active = bool_node!("is_fullscreen_active");
        let is_sync_panes_active = bool_node!("is_sync_panes_active");
        let are_floating_panes_visible = bool_node!("are_floating_panes_visible");
        let mut other_focused_clients = vec![];
        if let Some(tab_other_focused_clients) = kdl_document
            .get("other_focused_clients")
            .map(|n| n.entries())
        {
            for entry in tab_other_focused_clients {
                if let Some(entry_parsed) = entry.value().as_i64() {
                    other_focused_clients.push(entry_parsed as ClientId);
                }
            }
        }
        let active_swap_layout_name = optional_string_node!("active_swap_layout_name");
        let viewport_rows = optional_int_node!("viewport_rows", usize).unwrap_or(0);
        let viewport_columns = optional_int_node!("viewport_columns", usize).unwrap_or(0);
        let display_area_rows = optional_int_node!("display_area_rows", usize).unwrap_or(0);
        let display_area_columns = optional_int_node!("display_area_columns", usize).unwrap_or(0);
        let is_swap_layout_dirty = bool_node!("is_swap_layout_dirty");
        let selectable_tiled_panes_count =
            optional_int_node!("selectable_tiled_panes_count", usize).unwrap_or(0);
        let selectable_floating_panes_count =
            optional_int_node!("selectable_floating_panes_count", usize).unwrap_or(0);
        let tab_id = optional_int_node!("tab_id", usize).unwrap_or(0);
        Ok(TabInfo {
            position,
            name,
            active,
            panes_to_hide,
            is_fullscreen_active,
            is_sync_panes_active,
            are_floating_panes_visible,
            other_focused_clients,
            other_focused_client_slots: vec![],
            active_swap_layout_name,
            is_swap_layout_dirty,
            viewport_rows,
            viewport_columns,
            display_area_rows,
            display_area_columns,
            selectable_tiled_panes_count,
            selectable_floating_panes_count,
            tab_id,
            has_bell_notification: false,
            is_flashing_bell: false,
            attention: Default::default(),
        })
    }
    pub fn encode_to_kdl(&self) -> KdlDocument {
        let mut kdl_doucment = KdlDocument::new();

        let mut position = KdlNode::new("position");
        position.push(self.position as i64);
        kdl_doucment.nodes_mut().push(position);

        let mut name = KdlNode::new("name");
        name.push(self.name.clone());
        kdl_doucment.nodes_mut().push(name);

        let mut active = KdlNode::new("active");
        active.push(self.active);
        kdl_doucment.nodes_mut().push(active);

        let mut panes_to_hide = KdlNode::new("panes_to_hide");
        panes_to_hide.push(self.panes_to_hide as i64);
        kdl_doucment.nodes_mut().push(panes_to_hide);

        let mut is_fullscreen_active = KdlNode::new("is_fullscreen_active");
        is_fullscreen_active.push(self.is_fullscreen_active);
        kdl_doucment.nodes_mut().push(is_fullscreen_active);

        let mut is_sync_panes_active = KdlNode::new("is_sync_panes_active");
        is_sync_panes_active.push(self.is_sync_panes_active);
        kdl_doucment.nodes_mut().push(is_sync_panes_active);

        let mut are_floating_panes_visible = KdlNode::new("are_floating_panes_visible");
        are_floating_panes_visible.push(self.are_floating_panes_visible);
        kdl_doucment.nodes_mut().push(are_floating_panes_visible);

        if !self.other_focused_clients.is_empty() {
            let mut other_focused_clients = KdlNode::new("other_focused_clients");
            for client_id in &self.other_focused_clients {
                other_focused_clients.push(*client_id as i64);
            }
            kdl_doucment.nodes_mut().push(other_focused_clients);
        }

        if let Some(active_swap_layout_name) = self.active_swap_layout_name.as_ref() {
            let mut active_swap_layout = KdlNode::new("active_swap_layout_name");
            active_swap_layout.push(active_swap_layout_name.to_string());
            kdl_doucment.nodes_mut().push(active_swap_layout);
        }

        let mut viewport_rows = KdlNode::new("viewport_rows");
        viewport_rows.push(self.viewport_rows as i64);
        kdl_doucment.nodes_mut().push(viewport_rows);

        let mut viewport_columns = KdlNode::new("viewport_columns");
        viewport_columns.push(self.viewport_columns as i64);
        kdl_doucment.nodes_mut().push(viewport_columns);

        let mut display_area_columns = KdlNode::new("display_area_columns");
        display_area_columns.push(self.display_area_columns as i64);
        kdl_doucment.nodes_mut().push(display_area_columns);

        let mut display_area_rows = KdlNode::new("display_area_rows");
        display_area_rows.push(self.display_area_rows as i64);
        kdl_doucment.nodes_mut().push(display_area_rows);

        let mut is_swap_layout_dirty = KdlNode::new("is_swap_layout_dirty");
        is_swap_layout_dirty.push(self.is_swap_layout_dirty);
        kdl_doucment.nodes_mut().push(is_swap_layout_dirty);

        let mut selectable_tiled_panes_count = KdlNode::new("selectable_tiled_panes_count");
        selectable_tiled_panes_count.push(self.selectable_tiled_panes_count as i64);
        kdl_doucment.nodes_mut().push(selectable_tiled_panes_count);

        let mut selectable_floating_panes_count = KdlNode::new("selectable_floating_panes_count");
        selectable_floating_panes_count.push(self.selectable_floating_panes_count as i64);
        kdl_doucment
            .nodes_mut()
            .push(selectable_floating_panes_count);

        let mut tab_id = KdlNode::new("tab_id");
        tab_id.push(self.tab_id as i64);
        kdl_doucment.nodes_mut().push(tab_id);

        kdl_doucment
    }
}

impl PaneManifest {
    pub fn decode_from_kdl(kdl_doucment: &KdlDocument) -> Self {
        let mut panes: HashMap<usize, Vec<PaneInfo>> = HashMap::new();
        for node in kdl_doucment.nodes() {
            if node.name().to_string() == "pane" {
                if let Some(pane_document) = node.children() {
                    if let Ok((tab_position, pane_info)) = PaneInfo::decode_from_kdl(pane_document)
                    {
                        let panes_in_tab_position =
                            panes.entry(tab_position).or_insert_with(Vec::new);
                        panes_in_tab_position.push(pane_info);
                    }
                }
            }
        }
        PaneManifest { panes }
    }
    pub fn encode_to_kdl(&self) -> KdlDocument {
        let mut kdl_doucment = KdlDocument::new();
        for (tab_position, panes) in &self.panes {
            for pane in panes {
                let mut pane_node = KdlNode::new("pane");
                let mut pane = pane.encode_to_kdl();

                let mut position_node = KdlNode::new("tab_position");
                position_node.push(*tab_position as i64);
                pane.nodes_mut().push(position_node);

                pane_node.set_children(pane);
                kdl_doucment.nodes_mut().push(pane_node);
            }
        }
        kdl_doucment
    }
}

impl PaneInfo {
    pub fn decode_from_kdl(kdl_document: &KdlDocument) -> Result<(usize, Self), String> {
        // usize is the tab position
        macro_rules! int_node {
            ($name:expr, $type:ident) => {{
                kdl_document
                    .get($name)
                    .and_then(|n| n.entries().iter().next())
                    .and_then(|e| e.value().as_i64())
                    .map(|e| e as $type)
                    .ok_or(format!("Failed to parse pane {}", $name))?
            }};
        }
        macro_rules! optional_int_node {
            ($name:expr, $type:ident) => {{
                kdl_document
                    .get($name)
                    .and_then(|n| n.entries().iter().next())
                    .and_then(|e| e.value().as_i64())
                    .map(|e| e as $type)
            }};
        }
        macro_rules! bool_node {
            ($name:expr) => {{
                kdl_document
                    .get($name)
                    .and_then(|n| n.entries().iter().next())
                    .and_then(|e| e.value().as_bool())
                    .ok_or(format!("Failed to parse pane {}", $name))?
            }};
        }
        macro_rules! string_node {
            ($name:expr) => {{
                kdl_document
                    .get($name)
                    .and_then(|n| n.entries().iter().next())
                    .and_then(|e| e.value().as_string())
                    .map(|s| s.to_owned())
                    .ok_or(format!("Failed to parse pane {}", $name))?
            }};
        }
        macro_rules! optional_string_node {
            ($name:expr) => {{
                kdl_document
                    .get($name)
                    .and_then(|n| n.entries().iter().next())
                    .and_then(|e| e.value().as_string())
                    .map(|s| s.to_owned())
            }};
        }
        let tab_position = int_node!("tab_position", usize);
        let id = int_node!("id", u32);

        let is_plugin = bool_node!("is_plugin");
        let is_focused = bool_node!("is_focused");
        let is_fullscreen = bool_node!("is_fullscreen");
        let is_floating = bool_node!("is_floating");
        let is_suppressed = bool_node!("is_suppressed");
        let title = string_node!("title");
        let exited = bool_node!("exited");
        let exit_status = optional_int_node!("exit_status", i32);
        let is_held = bool_node!("is_held");
        let pane_x = int_node!("pane_x", usize);
        let pane_content_x = int_node!("pane_content_x", usize);
        let pane_y = int_node!("pane_y", usize);
        let pane_content_y = int_node!("pane_content_y", usize);
        let pane_rows = int_node!("pane_rows", usize);
        let pane_content_rows = int_node!("pane_content_rows", usize);
        let pane_columns = int_node!("pane_columns", usize);
        let pane_content_columns = int_node!("pane_content_columns", usize);
        let cursor_coordinates_in_pane = kdl_document
            .get("cursor_coordinates_in_pane")
            .map(|n| {
                let mut entries = n.entries().iter();
                (entries.next(), entries.next())
            })
            .and_then(|(x, y)| {
                let x = x.and_then(|x| x.value().as_i64()).map(|x| x as usize);
                let y = y.and_then(|y| y.value().as_i64()).map(|y| y as usize);
                match (x, y) {
                    (Some(x), Some(y)) => Some((x, y)),
                    _ => None,
                }
            });
        let terminal_command = optional_string_node!("terminal_command");
        let plugin_url = optional_string_node!("plugin_url");
        let is_selectable = bool_node!("is_selectable");

        let pane_info = PaneInfo {
            id,
            is_plugin,
            is_focused,
            is_fullscreen,
            is_floating,
            is_suppressed,
            is_collapsed: false,
            title,
            exited,
            exit_status,
            is_held,
            pane_x,
            pane_content_x,
            pane_y,
            pane_content_y,
            pane_rows,
            pane_content_rows,
            pane_columns,
            pane_content_columns,
            cursor_coordinates_in_pane,
            terminal_command,
            plugin_url,
            is_selectable,
            index_in_pane_group: Default::default(), // we don't serialize this
            default_fg: None,
            default_bg: None,
            nested_session_name: None,
            attention: Default::default(),
            command_state: Default::default(),
            program_status: vec![],
        };
        Ok((tab_position, pane_info))
    }
    pub fn encode_to_kdl(&self) -> KdlDocument {
        let mut kdl_doucment = KdlDocument::new();
        macro_rules! int_node {
            ($name:expr, $val:expr) => {{
                let mut att = KdlNode::new($name);
                att.push($val as i64);
                kdl_doucment.nodes_mut().push(att);
            }};
        }
        macro_rules! bool_node {
            ($name:expr, $val:expr) => {{
                let mut att = KdlNode::new($name);
                att.push($val);
                kdl_doucment.nodes_mut().push(att);
            }};
        }
        macro_rules! string_node {
            ($name:expr, $val:expr) => {{
                let mut att = KdlNode::new($name);
                att.push($val);
                kdl_doucment.nodes_mut().push(att);
            }};
        }

        int_node!("id", self.id);
        bool_node!("is_plugin", self.is_plugin);
        bool_node!("is_focused", self.is_focused);
        bool_node!("is_fullscreen", self.is_fullscreen);
        bool_node!("is_floating", self.is_floating);
        bool_node!("is_suppressed", self.is_suppressed);
        string_node!("title", self.title.to_string());
        bool_node!("exited", self.exited);
        if let Some(exit_status) = self.exit_status {
            int_node!("exit_status", exit_status);
        }
        bool_node!("is_held", self.is_held);
        int_node!("pane_x", self.pane_x);
        int_node!("pane_content_x", self.pane_content_x);
        int_node!("pane_y", self.pane_y);
        int_node!("pane_content_y", self.pane_content_y);
        int_node!("pane_rows", self.pane_rows);
        int_node!("pane_content_rows", self.pane_content_rows);
        int_node!("pane_columns", self.pane_columns);
        int_node!("pane_content_columns", self.pane_content_columns);
        if let Some((cursor_x, cursor_y)) = self.cursor_coordinates_in_pane {
            let mut cursor_coordinates_in_pane = KdlNode::new("cursor_coordinates_in_pane");
            cursor_coordinates_in_pane.push(cursor_x as i64);
            cursor_coordinates_in_pane.push(cursor_y as i64);
            kdl_doucment.nodes_mut().push(cursor_coordinates_in_pane);
        }
        if let Some(terminal_command) = &self.terminal_command {
            string_node!("terminal_command", terminal_command.to_string());
        }
        if let Some(plugin_url) = &self.plugin_url {
            string_node!("plugin_url", plugin_url.to_string());
        }
        bool_node!("is_selectable", self.is_selectable);
        kdl_doucment
    }
}

pub fn parse_plugin_user_configuration(
    plugin_block: &KdlNode,
) -> Result<BTreeMap<String, String>, ConfigError> {
    let mut configuration = BTreeMap::new();
    for user_configuration_entry in plugin_block.entries() {
        let name = user_configuration_entry.name();
        let value = user_configuration_entry.value();
        if let Some(name) = name {
            let name = name.to_string();
            if KdlLayoutParser::is_a_reserved_plugin_property(&name) {
                continue;
            }
            configuration.insert(name, value.to_string());
        }
    }
    if let Some(user_config) = kdl_children_nodes!(plugin_block) {
        for user_configuration_entry in user_config {
            let config_entry_name = kdl_name!(user_configuration_entry);
            if KdlLayoutParser::is_a_reserved_plugin_property(&config_entry_name) {
                continue;
            }
            let config_entry_str_value = kdl_first_entry_as_string!(user_configuration_entry)
                .map(|s| format!("{}", s.to_string()));
            let config_entry_int_value = kdl_first_entry_as_i64!(user_configuration_entry)
                .map(|s| format!("{}", s.to_string()));
            let config_entry_bool_value = kdl_first_entry_as_bool!(user_configuration_entry)
                .map(|s| format!("{}", s.to_string()));
            let config_entry_children = user_configuration_entry
                .children()
                .map(|s| format!("{}", s.to_string().trim()));
            let config_entry_value = config_entry_str_value
                .or(config_entry_int_value)
                .or(config_entry_bool_value)
                .or(config_entry_children)
                .ok_or(ConfigError::new_kdl_error(
                    format!(
                        "Failed to parse plugin block configuration: {:?}",
                        user_configuration_entry
                    ),
                    plugin_block.span().offset(),
                    plugin_block.span().len(),
                ))?;
            configuration.insert(config_entry_name.into(), config_entry_value);
        }
    }
    Ok(configuration)
}

#[test]
fn serialize_and_deserialize_session_info() {
    let session_info = SessionInfo::default();
    let serialized = session_info.to_string();
    let deserealized = SessionInfo::from_string(&serialized, "not this session").unwrap();
    assert_eq!(session_info, deserealized);
    insta::assert_snapshot!(serialized);
}

#[test]
fn serialize_and_deserialize_session_info_with_data() {
    let panes_list = vec![
        PaneInfo {
            id: 1,
            is_plugin: false,
            is_focused: true,
            is_fullscreen: true,
            is_floating: false,
            is_suppressed: false,
            is_collapsed: false,
            title: "pane 1".to_owned(),
            exited: false,
            exit_status: None,
            is_held: false,
            pane_x: 0,
            pane_content_x: 1,
            pane_y: 0,
            pane_content_y: 1,
            pane_rows: 5,
            pane_content_rows: 4,
            pane_columns: 22,
            pane_content_columns: 21,
            cursor_coordinates_in_pane: Some((0, 0)),
            terminal_command: Some("foo".to_owned()),
            plugin_url: None,
            is_selectable: true,
            index_in_pane_group: Default::default(), // we don't serialize this
            default_fg: None,
            default_bg: None,
            nested_session_name: None,
            attention: Default::default(),
            command_state: Default::default(),
            program_status: Default::default(),
        },
        PaneInfo {
            id: 1,
            is_plugin: true,
            is_focused: true,
            is_fullscreen: true,
            is_floating: false,
            is_suppressed: false,
            is_collapsed: false,
            title: "pane 1".to_owned(),
            exited: false,
            exit_status: None,
            is_held: false,
            pane_x: 0,
            pane_content_x: 1,
            pane_y: 0,
            pane_content_y: 1,
            pane_rows: 5,
            pane_content_rows: 4,
            pane_columns: 22,
            pane_content_columns: 21,
            cursor_coordinates_in_pane: Some((0, 0)),
            terminal_command: None,
            plugin_url: Some("i_am_a_fake_plugin".to_owned()),
            is_selectable: true,
            index_in_pane_group: Default::default(), // we don't serialize this
            default_fg: None,
            default_bg: None,
            nested_session_name: None,
            attention: Default::default(),
            command_state: Default::default(),
            program_status: Default::default(),
        },
    ];
    let mut panes = HashMap::new();
    panes.insert(0, panes_list);
    let session_info = SessionInfo {
        name: "my session name".to_owned(),
        tabs: vec![
            TabInfo {
                position: 0,
                name: "tab 1".to_owned(),
                active: true,
                panes_to_hide: 1,
                is_fullscreen_active: true,
                is_sync_panes_active: false,
                are_floating_panes_visible: true,
                other_focused_clients: vec![2, 3],
                other_focused_client_slots: vec![],
                active_swap_layout_name: Some("BASE".to_owned()),
                is_swap_layout_dirty: true,
                viewport_rows: 10,
                viewport_columns: 10,
                display_area_rows: 10,
                display_area_columns: 10,
                selectable_tiled_panes_count: 10,
                selectable_floating_panes_count: 10,
                tab_id: 0,
                is_flashing_bell: false,
                has_bell_notification: false,
                attention: Default::default(),
            },
            TabInfo {
                position: 1,
                name: "tab 2".to_owned(),
                active: true,
                panes_to_hide: 0,
                is_fullscreen_active: false,
                is_sync_panes_active: true,
                are_floating_panes_visible: true,
                other_focused_clients: vec![2, 3],
                other_focused_client_slots: vec![],
                active_swap_layout_name: None,
                is_swap_layout_dirty: false,
                viewport_rows: 10,
                viewport_columns: 10,
                display_area_rows: 10,
                display_area_columns: 10,
                selectable_tiled_panes_count: 10,
                selectable_floating_panes_count: 10,
                tab_id: 1,
                is_flashing_bell: false,
                has_bell_notification: false,
                attention: Default::default(),
            },
        ],
        panes: PaneManifest { panes },
        connected_clients: 2,
        is_current_session: false,
        available_layouts: vec![
            LayoutInfo::File("layout1".to_owned(), LayoutMetadata::default()),
            LayoutInfo::BuiltIn("layout2".to_owned()),
            LayoutInfo::File("layout3".to_owned(), LayoutMetadata::default()),
        ],
        plugins: Default::default(),
        web_client_count: 2,
        web_clients_allowed: true,
        tab_history: Default::default(),
        pane_history: Default::default(),
        creation_time: Duration::from_secs(300),
        attention_muted: Default::default(),
        web_sharing_disabled: Default::default(),
    };
    let serialized = session_info.to_string();
    let deserealized = SessionInfo::from_string(&serialized, "not this session").unwrap();
    assert_eq!(session_info, deserealized);
    insta::assert_snapshot!(serialized);
}

#[test]
fn keybinds_to_string() {
    let fake_config = r#"
        keybinds {
            normal {
                bind "Ctrl g" { SwitchToMode "Locked"; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let clear_defaults = true;
    let serialized = Keybinds::to_kdl(&deserialized, clear_defaults);
    let deserialized_from_serialized = Keybinds::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("keybinds")
            .unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    insta::assert_snapshot!(serialized.to_string());
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
}

#[test]
fn keybinds_to_string_without_clearing_defaults() {
    let fake_config = r#"
        keybinds {
            normal {
                bind "Ctrl g" { SwitchToMode "Locked"; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let clear_defaults = false;
    let serialized = Keybinds::to_kdl(&deserialized, clear_defaults);
    let deserialized_from_serialized = Keybinds::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("keybinds")
            .unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    insta::assert_snapshot!(serialized.to_string());
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
}

#[test]
fn keybinds_to_string_with_multiple_actions() {
    let fake_config = r#"
        keybinds {
            normal {
                bind "Ctrl n" { NewPane; SwitchToMode "Locked"; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let clear_defaults = true;
    let serialized = Keybinds::to_kdl(&deserialized, clear_defaults);
    let deserialized_from_serialized = Keybinds::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("keybinds")
            .unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn can_bind_open_context_menu_and_write_it_back() {
    let fake_config = r#"
        keybinds {
            pane {
                bind "m" { OpenContextMenu; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let m = KeyWithModifier::new(BareKey::Char('m'));
    assert_eq!(
        deserialized.get_actions_for_key_in_mode(&InputMode::Pane, &m),
        Some(&vec![Action::OpenContextMenu])
    );
    assert_eq!(
        Action::OpenContextMenu
            .to_kdl()
            .map(|node| node.name().value().to_owned()),
        Some("OpenContextMenu".to_owned())
    );
}

#[test]
fn can_bind_toggle_session_card_and_write_it_back() {
    let fake_config = r#"
        keybinds {
            normal {
                bind "F9" { ToggleSessionCard; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let f9 = KeyWithModifier::new(BareKey::F(9));
    assert_eq!(
        deserialized.get_actions_for_key_in_mode(&InputMode::Normal, &f9),
        Some(&vec![Action::ToggleSessionCard])
    );
    assert_eq!(
        Action::ToggleSessionCard
            .to_kdl()
            .map(|node| node.name().value().to_owned()),
        Some("ToggleSessionCard".to_owned())
    );
}

#[test]
fn can_bind_the_seen_and_tray_actions_and_write_them_back() {
    let fake_config = r#"
        keybinds {
            normal {
                bind "Alt 1" { MarkPaneSeen; }
                bind "Alt 2" { MarkAllSeen; }
                bind "Alt 3" { MarkAllSeen this_session=true; }
                bind "Alt 4" { ToggleTrayIcon; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let expected = [
        (
            '1',
            Action::MarkPaneSeen {
                session: None,
                pane_id: None,
            },
        ),
        (
            '2',
            Action::MarkAllSeen {
                session: None,
                this_session: false,
            },
        ),
        (
            '3',
            Action::MarkAllSeen {
                session: None,
                this_session: true,
            },
        ),
        ('4', Action::ToggleTrayIcon),
    ];
    for (character, action) in expected {
        let key = KeyWithModifier::new(BareKey::Char(character)).with_alt_modifier();
        assert_eq!(
            deserialized.get_actions_for_key_in_mode(&InputMode::Normal, &key),
            Some(&vec![action.clone()]),
            "Alt {}",
            character
        );
        let written = action.to_kdl().expect("the action is written back");
        let reparsed = Action::try_from((&written, &Options::default())).unwrap();
        assert_eq!(reparsed, action);
    }
}

#[test]
fn can_bind_dismiss_info_popups_and_write_it_back() {
    let fake_config = r#"
        keybinds {
            normal {
                bind "Alt x" { DismissInfoPopups; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let alt_x = KeyWithModifier::new(BareKey::Char('x')).with_alt_modifier();
    assert_eq!(
        deserialized.get_actions_for_key_in_mode(&InputMode::Normal, &alt_x),
        Some(&vec![Action::DismissInfoPopups])
    );
    assert_eq!(
        Action::DismissInfoPopups
            .to_kdl()
            .map(|node| node.name().value().to_owned()),
        Some("DismissInfoPopups".to_owned())
    );
}

#[test]
fn can_bind_toggle_mirror_resize_and_write_it_back() {
    let fake_config = r#"
        keybinds {
            normal {
                bind "Alt m" { ToggleMirrorResize; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let alt_m = KeyWithModifier::new(BareKey::Char('m')).with_alt_modifier();
    assert_eq!(
        deserialized.get_actions_for_key_in_mode(&InputMode::Normal, &alt_m),
        Some(&vec![Action::ToggleMirrorResize])
    );
    let written = Action::ToggleMirrorResize
        .to_kdl()
        .expect("the action is written back");
    assert_eq!(written.name().value(), "ToggleMirrorResize");
    let reparsed = Action::try_from((&written, &Options::default())).unwrap();
    assert_eq!(reparsed, Action::ToggleMirrorResize);
}

#[test]
fn can_bind_theme_actions() {
    // Regression test for https://github.com/zellij-org/zellij/issues/5297
    // SetDarkTheme / SetLightTheme / ToggleTheme work via the CLI but used to be
    // rejected by the keybinding parser with "Unsupported action".
    let fake_config = r#"
        keybinds {
            normal {
                bind "Ctrl t" { ToggleTheme; }
                bind "Ctrl d" { SetDarkTheme; }
                bind "Ctrl l" { SetLightTheme; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let ctrl_t = KeyWithModifier::new(BareKey::Char('t')).with_ctrl_modifier();
    assert_eq!(
        deserialized.get_actions_for_key_in_mode(&InputMode::Normal, &ctrl_t),
        Some(&vec![Action::ToggleTheme])
    );
    let ctrl_d = KeyWithModifier::new(BareKey::Char('d')).with_ctrl_modifier();
    assert_eq!(
        deserialized.get_actions_for_key_in_mode(&InputMode::Normal, &ctrl_d),
        Some(&vec![Action::SetDarkTheme])
    );
    let ctrl_l = KeyWithModifier::new(BareKey::Char('l')).with_ctrl_modifier();
    assert_eq!(
        deserialized.get_actions_for_key_in_mode(&InputMode::Normal, &ctrl_l),
        Some(&vec![Action::SetLightTheme])
    );
    // The bindings must also survive a serialize -> deserialize round-trip.
    let serialized = Keybinds::to_kdl(&deserialized, true);
    let deserialized_from_serialized = Keybinds::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("keybinds")
            .unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(deserialized, deserialized_from_serialized);
}

#[test]
fn can_bind_named_swap_layout_actions() {
    let fake_config = r#"
        keybinds {
            normal {
                bind "Ctrl t" { ApplyTiledSwapLayout "vertical"; }
                bind "Ctrl f" { ApplyFloatingSwapLayout "staggered"; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let ctrl_t = KeyWithModifier::new(BareKey::Char('t')).with_ctrl_modifier();
    assert_eq!(
        deserialized.get_actions_for_key_in_mode(&InputMode::Normal, &ctrl_t),
        Some(&vec![Action::ApplyTiledSwapLayout {
            name: "vertical".to_owned()
        }])
    );
    let ctrl_f = KeyWithModifier::new(BareKey::Char('f')).with_ctrl_modifier();
    assert_eq!(
        deserialized.get_actions_for_key_in_mode(&InputMode::Normal, &ctrl_f),
        Some(&vec![Action::ApplyFloatingSwapLayout {
            name: "staggered".to_owned()
        }])
    );
    let serialized = Keybinds::to_kdl(&deserialized, true);
    let deserialized_from_serialized = Keybinds::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("keybinds")
            .unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(deserialized, deserialized_from_serialized);
}

#[test]
fn can_bind_session_rename_actions() {
    let fake_config = r#"
        keybinds {
            session {
                bind "r" { SwitchToMode "RenameSession"; SessionNameInput 0; }
            }
            renamesession {
                bind "Esc" { UndoRenameSession; SwitchToMode "Session"; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        deserialized.get_actions_for_key_in_mode(
            &InputMode::Session,
            &KeyWithModifier::new(BareKey::Char('r'))
        ),
        Some(&vec![
            Action::SwitchToMode {
                input_mode: InputMode::RenameSession
            },
            Action::SessionNameInput { input: vec![0] },
        ])
    );
    assert_eq!(
        deserialized.get_actions_for_key_in_mode(
            &InputMode::RenameSession,
            &KeyWithModifier::new(BareKey::Esc)
        ),
        Some(&vec![
            Action::UndoRenameSession,
            Action::SwitchToMode {
                input_mode: InputMode::Session
            },
        ])
    );
    let serialized = Keybinds::to_kdl(&deserialized, true);
    let deserialized_from_serialized = Keybinds::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("keybinds")
            .unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(deserialized, deserialized_from_serialized);
}

#[test]
fn keybinds_to_string_with_all_actions() {
    let fake_config = r#"
        keybinds {
            normal {
                bind "Ctrl a" { Quit; }
                bind "Ctrl b" { Write 102 111 111; }
                bind "Ctrl c" { WriteChars "hi there!"; }
                bind "Ctrl d" { SwitchToMode "Locked"; }
                bind "Ctrl e" { Resize "Increase"; }
                bind "Ctrl f" { FocusNextPane; }
                bind "Ctrl g" { FocusPreviousPane; }
                bind "Ctrl h" { SwitchFocus; }
                bind "Ctrl i" { MoveFocus "Right"; }
                bind "Ctrl j" { MoveFocusOrTab "Right"; }
                bind "Ctrl k" { MovePane "Right"; }
                bind "Ctrl l" { MovePaneBackwards; }
                bind "Ctrl m" { Resize "Decrease Down"; }
                bind "Ctrl n" { DumpScreen "/tmp/dumped"; }
                bind "Ctrl o" { DumpLayout "/tmp/dumped-layout"; }
                bind "Ctrl p" { EditScrollback; }
                bind "Ctrl q" { ScrollUp; }
                bind "Ctrl r" { ScrollDown; }
                bind "Ctrl s" { ScrollToBottom; }
                bind "Ctrl t" { ScrollToTop; }
                bind "Ctrl u" { PageScrollUp; }
                bind "Ctrl v" { PageScrollDown; }
                bind "Ctrl w" { HalfPageScrollUp; }
                bind "Ctrl x" { HalfPageScrollDown; }
                bind "Ctrl y" { ToggleFocusFullscreen; }
                bind "Ctrl z" { TogglePaneFrames; }
                bind "Alt a" { ToggleActiveSyncTab; }
                bind "Alt b" { NewPane "Right"; }
                bind "Alt c" { TogglePaneEmbedOrFloating; }
                bind "Alt d" { ToggleFloatingPanes; }
                bind "Alt e" { CloseFocus; }
                bind "Alt f" { PaneNameInput 0; }
                bind "Alt g" { UndoRenamePane; }
                bind "Alt h" { NewTab; }
                bind "Alt i" { GoToNextTab; }
                bind "Alt j" { GoToPreviousTab; }
                bind "Alt k" { CloseTab; }
                bind "Alt l" { GoToTab 1; }
                bind "Alt m" { ToggleTab; }
                bind "Alt n" { TabNameInput 0; }
                bind "Alt o" { UndoRenameTab; }
                bind "Alt p" { MoveTab "Right"; }
                bind "Alt q" {
                    Run "ls" "-l" {
                        hold_on_start true;
                        hold_on_close false;
                        cwd "/tmp";
                        name "my cool pane";
                    };
                }
                bind "Alt r" {
                    Run "ls" "-l" {
                        hold_on_start true;
                        hold_on_close false;
                        cwd "/tmp";
                        name "my cool pane";
                        floating true;
                    };
                }
                bind "Alt s" {
                    Run "ls" "-l" {
                        hold_on_start true;
                        hold_on_close false;
                        cwd "/tmp";
                        name "my cool pane";
                        in_place true;
                    };
                }
                bind "Alt t" { Detach; }
                bind "Alt u" {
                    LaunchOrFocusPlugin "zellij:session-manager"{
                        floating true;
                        move_to_focused_tab true;
                        skip_plugin_cache true;
                        config_key_1 "config_value_1";
                        config_key_2 "config_value_2";
                    };
                }
                bind "Alt v" {
                    LaunchOrFocusPlugin "zellij:session-manager"{
                        in_place true;
                        move_to_focused_tab true;
                        skip_plugin_cache true;
                        config_key_1 "config_value_1";
                        config_key_2 "config_value_2";
                    };
                }
                bind "Alt w" {
                    LaunchPlugin "zellij:session-manager" {
                        floating true;
                        skip_plugin_cache true;
                        config_key_1 "config_value_1";
                        config_key_2 "config_value_2";
                    };
                }
                bind "Alt x" {
                    LaunchPlugin "zellij:session-manager"{
                        in_place true;
                        skip_plugin_cache true;
                        config_key_1 "config_value_1";
                        config_key_2 "config_value_2";
                    };
                }
                bind "Alt y" { Copy; }
                bind "Alt z" { SearchInput 0; }
                bind "Ctrl Alt a" { Search "Up"; }
                bind "Ctrl Alt b" { SearchToggleOption "CaseSensitivity"; }
                bind "Ctrl Alt c" { ToggleMouseMode; }
                bind "Ctrl Alt d" { PreviousSwapLayout; }
                bind "Ctrl Alt e" { NextSwapLayout; }
                bind "Ctrl Alt g" { BreakPane; }
                bind "Ctrl Alt h" { BreakPaneRight; }
                bind "Ctrl Alt i" { BreakPaneLeft; }
                bind "Ctrl Alt i" { BreakPaneLeft; }
                bind "Ctrl Alt j" {
                    MessagePlugin "zellij:session-manager"{
                        name "message_name";
                        payload "message_payload";
                        cwd "/tmp";
                        launch_new true;
                        skip_cache true;
                        floating true;
                        title "plugin_title";
                        config_key_1 "config_value_1";
                        config_key_2 "config_value_2";
                    };
                }
                bind "Ctrl Alt k" { FocusLastPane; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let clear_defaults = true;
    let serialized = Keybinds::to_kdl(&deserialized, clear_defaults);
    let deserialized_from_serialized = Keybinds::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("keybinds")
            .unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    // uncomment the below lines for more easily debugging a failed assertion here
    //     for (input_mode, input_mode_keybinds) in deserialized.0 {
    //         if let Some(other_input_mode_keybinds) = deserialized_from_serialized.0.get(&input_mode) {
    //             for (keybind, action) in input_mode_keybinds {
    //                 if let Some(other_action) = other_input_mode_keybinds.get(&keybind) {
    //                     assert_eq!(&action, other_action);
    //                 } else {
    //                     eprintln!("keybind: {:?} not found in other", keybind);
    //                 }
    //             }
    //         }
    //     }
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn keybinds_to_string_with_shared_modes() {
    let fake_config = r#"
        keybinds {
            normal {
                bind "Ctrl n" { NewPane; SwitchToMode "Locked"; }
            }
            locked {
                bind "Ctrl n" { NewPane; SwitchToMode "Locked"; }
            }
            shared_except "locked" "pane" {
                bind "Ctrl f" { TogglePaneEmbedOrFloating; }
            }
            shared_among "locked" "pane" {
                bind "Ctrl p" { WriteChars "foo"; }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let clear_defaults = true;
    let serialized = Keybinds::to_kdl(&deserialized, clear_defaults);
    let deserialized_from_serialized = Keybinds::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("keybinds")
            .unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn keybinds_to_string_with_multiple_multiline_actions() {
    let fake_config = r#"
        keybinds {
            shared {
                bind "Ctrl n" {
                    NewPane
                    SwitchToMode "Locked"
                    MessagePlugin "zellij:session-manager"{
                        name "message_name";
                        payload "message_payload";
                        cwd "/tmp";
                        launch_new true;
                        skip_cache true;
                        floating true;
                        title "plugin_title";
                        config_key_1 "config_value_1";
                        config_key_2 "config_value_2";
                    };
                }
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Keybinds::from_kdl(
        document.get("keybinds").unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    let clear_defaults = true;
    let serialized = Keybinds::to_kdl(&deserialized, clear_defaults);
    let deserialized_from_serialized = Keybinds::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("keybinds")
            .unwrap(),
        Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn themes_to_string() {
    let fake_config = r#"
        themes {
           dracula {
                fg 248 248 242
                bg 40 42 54
                black 0 0 0
                red 255 85 85
                green 80 250 123
                yellow 241 250 140
                blue 98 114 164
                magenta 255 121 198
                cyan 139 233 253
                white 255 255 255
                orange 255 184 108
            }
        }"#;
    let document: KdlDocument = fake_config.parse().unwrap();
    let sourced_from_external_file = false;
    let deserialized =
        Themes::from_kdl(document.get("themes").unwrap(), sourced_from_external_file).unwrap();
    let serialized = Themes::to_kdl(&deserialized).unwrap();
    let deserialized_from_serialized = Themes::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("themes")
            .unwrap(),
        sourced_from_external_file,
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config",
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn themes_to_string_with_hex_definitions() {
    let fake_config = r##"
        themes {
            nord {
                fg "#D8DEE9"
                bg "#2E3440"
                black "#3B4252"
                red "#BF616A"
                green "#A3BE8C"
                yellow "#EBCB8B"
                blue "#81A1C1"
                magenta "#B48EAD"
                cyan "#88C0D0"
                white "#E5E9F0"
                orange "#D08770"
            }
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let sourced_from_external_file = false;
    let deserialized =
        Themes::from_kdl(document.get("themes").unwrap(), sourced_from_external_file).unwrap();
    let serialized = Themes::to_kdl(&deserialized).unwrap();
    let deserialized_from_serialized = Themes::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("themes")
            .unwrap(),
        sourced_from_external_file,
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn themes_to_string_with_eight_bit_definitions() {
    let fake_config = r##"
        themes {
            default {
                fg 1
                bg 10
                black 20
                red 30
                green 40
                yellow 50
                blue 60
                magenta 70
                cyan 80
                white 90
                orange 254
            }
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let sourced_from_external_file = false;
    let deserialized =
        Themes::from_kdl(document.get("themes").unwrap(), sourced_from_external_file).unwrap();
    let serialized = Themes::to_kdl(&deserialized).unwrap();
    let deserialized_from_serialized = Themes::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("themes")
            .unwrap(),
        sourced_from_external_file,
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn themes_to_string_with_combined_definitions() {
    let fake_config = r##"
        themes {
            default {
                fg 1
                bg 10
                black 20
                red 30
                green 40
                yellow 50
                blue 60
                magenta 70
                cyan 80
                white 255 255 255
                orange "#D08770"
            }
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let sourced_from_external_file = false;
    let deserialized =
        Themes::from_kdl(document.get("themes").unwrap(), sourced_from_external_file).unwrap();
    let serialized = Themes::to_kdl(&deserialized).unwrap();
    let deserialized_from_serialized = Themes::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("themes")
            .unwrap(),
        sourced_from_external_file,
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn themes_to_string_with_multiple_theme_definitions() {
    let fake_config = r##"
        themes {
           nord {
               fg "#D8DEE9"
               bg "#2E3440"
               black "#3B4252"
               red "#BF616A"
               green "#A3BE8C"
               yellow "#EBCB8B"
               blue "#81A1C1"
               magenta "#B48EAD"
               cyan "#88C0D0"
               white "#E5E9F0"
               orange "#D08770"
           }
           dracula {
                fg 248 248 242
                bg 40 42 54
                black 0 0 0
                red 255 85 85
                green 80 250 123
                yellow 241 250 140
                blue 98 114 164
                magenta 255 121 198
                cyan 139 233 253
                white 255 255 255
                orange 255 184 108
            }
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let sourced_from_external_file = false;
    let deserialized =
        Themes::from_kdl(document.get("themes").unwrap(), sourced_from_external_file).unwrap();
    let serialized = Themes::to_kdl(&deserialized).unwrap();
    let deserialized_from_serialized = Themes::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("themes")
            .unwrap(),
        sourced_from_external_file,
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn themes_to_string_with_terminal_colors() {
    let fake_config = r##"
        themes {
           dracula {
                fg 248 248 242
                bg 40 42 54
                black 0 0 0
                red 255 85 85
                green 80 250 123
                yellow 241 250 140
                blue 98 114 164
                magenta 255 121 198
                cyan 139 233 253
                white 255 255 255
                orange 255 184 108
                terminal_colors {
                    black 33 34 44
                    red 255 85 85
                    bright_white "#ffffff"
                }
            }
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let sourced_from_external_file = false;
    let deserialized =
        Themes::from_kdl(document.get("themes").unwrap(), sourced_from_external_file).unwrap();
    let serialized = Themes::to_kdl(&deserialized).unwrap();
    let deserialized_from_serialized = Themes::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("themes")
            .unwrap(),
        sourced_from_external_file,
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn plugins_to_string() {
    let fake_config = r##"
        plugins {
            tab-bar location="zellij:tab-bar"
            status-bar location="zellij:status-bar"
            strider location="zellij:strider"
            compact-bar location="zellij:compact-bar"
            session-manager location="zellij:session-manager"
            welcome-screen location="zellij:session-manager" {
                welcome_screen true
            }
            filepicker location="zellij:strider" {
                cwd "/"
            }
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = PluginAliases::from_kdl(document.get("plugins").unwrap()).unwrap();
    let serialized = PluginAliases::to_kdl(&deserialized, true);
    let deserialized_from_serialized = PluginAliases::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("plugins")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn plugins_to_string_with_file_and_web() {
    let fake_config = r##"
        plugins {
            tab-bar location="https://foo.com/plugin.wasm"
            filepicker location="file:/path/to/my/plugin.wasm" {
                cwd "/"
            }
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = PluginAliases::from_kdl(document.get("plugins").unwrap()).unwrap();
    let serialized = PluginAliases::to_kdl(&deserialized, true);
    let deserialized_from_serialized = PluginAliases::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("plugins")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn ui_config_to_string() {
    let fake_config = r##"
        ui {
            pane_frames {
                rounded_corners true
                hide_session_name true
            }
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = UiConfig::from_kdl(document.get("ui").unwrap()).unwrap();
    let serialized = UiConfig::to_kdl(&deserialized).unwrap();
    let deserialized_from_serialized = UiConfig::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("ui")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn ui_config_with_border_styles_to_string() {
    let fake_config = r##"
        ui {
            pane_frames {
                rounded_corners true
                border_style "single"
                border_top "double"
                floating_border_style "heavy"
                floating_border_rounded_corners false
            }
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = UiConfig::from_kdl(document.get("ui").unwrap()).unwrap();
    assert_eq!(
        deserialized.pane_frames.border_style,
        BorderStyleOverride {
            all: Some(LineStyle::Single),
            top: Some(LineStyle::Double),
            ..Default::default()
        }
    );
    assert_eq!(
        deserialized.pane_frames.floating_border_style,
        BorderStyleOverride {
            all: Some(LineStyle::Heavy),
            rounded_corners: Some(false),
            ..Default::default()
        }
    );
    let resolved = deserialized.pane_frames.resolved_border_style();
    assert_eq!(resolved.top, LineStyle::Double);
    assert_eq!(resolved.bottom, LineStyle::Single);
    assert!(resolved.rounded_corners);
    let resolved_floating = deserialized.pane_frames.resolved_floating_border_style();
    assert_eq!(resolved_floating.top, LineStyle::Heavy);
    assert!(!resolved_floating.rounded_corners);
    let serialized = UiConfig::to_kdl(&deserialized).unwrap();
    let deserialized_from_serialized = UiConfig::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("ui")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized and serialized ui config are the same"
    );
}

#[test]
fn ui_config_with_invalid_border_style_is_an_error() {
    let fake_config = r##"
        ui {
            pane_frames {
                border_style "squiggly"
            }
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    assert!(UiConfig::from_kdl(document.get("ui").unwrap()).is_err());
}

#[test]
fn ui_config_to_string_with_no_ui_config() {
    let fake_config = r##"
        ui {
            pane_frames {
            }
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = UiConfig::from_kdl(document.get("ui").unwrap()).unwrap();
    assert_eq!(UiConfig::to_kdl(&deserialized), None);
}

#[test]
fn env_vars_to_string() {
    let fake_config = r##"
        env {
            foo "bar"
            bar "foo"
            thing 1
            baz "true"
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = EnvironmentVariables::from_kdl(document.get("env").unwrap()).unwrap();
    let serialized = EnvironmentVariables::to_kdl(&deserialized).unwrap();
    let deserialized_from_serialized = EnvironmentVariables::from_kdl(
        serialized
            .to_string()
            .parse::<KdlDocument>()
            .unwrap()
            .get("env")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn session_options_from_kdl() {
    let fake_config = r##"
        session_indicator true
        swap_layout_notification false
        on_quit "ask_detach"
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let options = Options::from_kdl(&document).unwrap();
    assert_eq!(options.session_indicator, Some(true));
    assert_eq!(options.swap_layout_notification, Some(false));
    assert_eq!(
        options.on_quit,
        Some(crate::input::options::OnQuit::AskDetach)
    );
    let mut serialized = Options::to_kdl(&options, false);
    let mut fake_document = KdlDocument::new();
    fake_document.nodes_mut().append(&mut serialized);
    let reparsed =
        Options::from_kdl(&fake_document.to_string().parse::<KdlDocument>().unwrap()).unwrap();
    assert_eq!(options, reparsed);
    insta::assert_snapshot!(fake_document.to_string());
}

#[test]
fn session_suggestions_to_string() {
    let fake_config = r##"
        session_suggestions {
            fact "project" command="echo $PROJECT" column="project" at="live"
            match "directory" "git_branch"
            match "project"
            then "alphabetical"
            script "~/.config/zellij/rank.sh" timeout_ms=300 hide_unlisted=false
            record "~/.config/zellij/record.sh"
        }"##;
    let config = Config::from_kdl(fake_config, None).unwrap();
    let serialized = config.session_suggestions.to_kdl().unwrap();
    let reparsed = Config::from_kdl(&serialized.to_string(), None).unwrap();
    assert_eq!(config.session_suggestions, reparsed.session_suggestions);
    insta::assert_snapshot!(serialized.to_string());
}

#[test]
fn env_vars_to_string_with_no_env_vars() {
    let fake_config = r##"
        env {
        }"##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = EnvironmentVariables::from_kdl(document.get("env").unwrap()).unwrap();
    assert_eq!(EnvironmentVariables::to_kdl(&deserialized), None);
}

#[test]
fn selection_options_from_kdl() {
    let fake_config = r##"
        osc133_command_selection false
        word_separators "[]{}<>():,"
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Options::from_kdl(&document).unwrap();
    assert_eq!(deserialized.osc133_command_selection, Some(false));
    assert_eq!(
        deserialized.word_separators,
        Some("[]{}<>():,".to_owned()),
        "word separators are parsed verbatim"
    );
}

#[test]
fn context_menu_enabled_is_parsed_merged_and_written_back() {
    let document: KdlDocument = "context_menu_enabled false".parse().unwrap();
    let deserialized = Options::from_kdl(&document).unwrap();
    assert_eq!(deserialized.context_menu_enabled, Some(false));
    let unset: KdlDocument = "".parse().unwrap();
    assert_eq!(
        Options::from_kdl(&unset).unwrap().context_menu_enabled,
        None
    );
    let written: Vec<String> = deserialized
        .to_kdl(false)
        .iter()
        .map(|node| node.to_string().trim().to_owned())
        .collect();
    assert!(
        written.contains(&"context_menu_enabled false".to_owned()),
        "{:?}",
        written
    );
    let merged = deserialized.merge(Options {
        context_menu_enabled: Some(true),
        ..Default::default()
    });
    assert_eq!(merged.context_menu_enabled, Some(true));
    let kept = deserialized.merge(Options::default());
    assert_eq!(kept.context_menu_enabled, Some(false));
}

#[test]
fn context_menu_enabled_has_a_command_line_flag() {
    use clap::Parser;
    #[derive(Parser)]
    struct OptionsCli {
        #[clap(flatten)]
        options: Options,
    }
    let parsed = OptionsCli::try_parse_from(["zellij", "--context-menu-enabled", "false"]).unwrap();
    assert_eq!(parsed.options.context_menu_enabled, Some(false));
}

#[test]
fn selection_options_default_to_none_when_unspecified() {
    let document: KdlDocument = "".parse().unwrap();
    let deserialized = Options::from_kdl(&document).unwrap();
    assert_eq!(deserialized.osc133_command_selection, None);
    assert_eq!(deserialized.word_separators, None);
}

#[test]
fn scroll_mode_sync_from_kdl() {
    let fake_config = r##"
        scroll_mode_sync false
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Options::from_kdl(&document).unwrap();
    assert_eq!(deserialized.scroll_mode_sync, Some(false));

    let empty_document: KdlDocument = "".parse().unwrap();
    let deserialized_empty = Options::from_kdl(&empty_document).unwrap();
    assert_eq!(
        deserialized_empty.scroll_mode_sync, None,
        "an unspecified scroll_mode_sync stays None so the default applies"
    );
}

#[test]
fn scroll_mode_sync_round_trips_through_kdl() {
    let fake_config = r##"
        scroll_mode_sync false
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Options::from_kdl(&document).unwrap();
    let mut serialized = Options::to_kdl(&deserialized, false);
    let mut fake_document = KdlDocument::new();
    fake_document.nodes_mut().append(&mut serialized);
    let deserialized_from_serialized =
        Options::from_kdl(&fake_document.to_string().parse::<KdlDocument>().unwrap()).unwrap();
    assert_eq!(
        deserialized_from_serialized.scroll_mode_sync,
        Some(false),
        "scroll_mode_sync survives a serialize/parse round trip"
    );
}

#[test]
fn explicit_theme_hue_from_kdl() {
    let fake_config = r##"
        explicit_theme_hue "light"
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Options::from_kdl(&document).unwrap();
    assert_eq!(deserialized.explicit_theme_hue, Some(ThemeHue::Light));

    let empty_document: KdlDocument = "".parse().unwrap();
    let deserialized_empty = Options::from_kdl(&empty_document).unwrap();
    assert_eq!(
        deserialized_empty.explicit_theme_hue, None,
        "an unspecified explicit_theme_hue leaves the host terminal in charge"
    );
}

#[test]
fn explicit_theme_hue_rejects_unknown_values() {
    let fake_config = r##"
        explicit_theme_hue "sepia"
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    assert!(
        Options::from_kdl(&document).is_err(),
        "only 'dark' and 'light' are accepted"
    );
}

#[test]
fn explicit_theme_hue_round_trips_through_kdl() {
    let fake_config = r##"
        explicit_theme_hue "dark"
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Options::from_kdl(&document).unwrap();
    let mut serialized = Options::to_kdl(&deserialized, false);
    let mut fake_document = KdlDocument::new();
    fake_document.nodes_mut().append(&mut serialized);
    let deserialized_from_serialized =
        Options::from_kdl(&fake_document.to_string().parse::<KdlDocument>().unwrap()).unwrap();
    assert_eq!(
        deserialized_from_serialized.explicit_theme_hue,
        Some(ThemeHue::Dark),
        "explicit_theme_hue survives a serialize/parse round trip"
    );
}

#[test]
fn dangerously_allow_web_serving_without_a_certificate_is_parsed_and_round_trips() {
    for (fake_config, expected) in [
        (
            "dangerously_allow_web_serving_without_a_certificate true",
            Some(true),
        ),
        (
            "dangerously_allow_web_serving_without_a_certificate false",
            Some(false),
        ),
        ("", None),
    ] {
        let document: KdlDocument = fake_config.parse().unwrap();
        let deserialized = Options::from_kdl(&document).unwrap();
        assert_eq!(
            deserialized.dangerously_allow_web_serving_without_a_certificate, expected,
            "parsed from {:?}",
            fake_config
        );
        let mut serialized = Options::to_kdl(&deserialized, false);
        let mut fake_document = KdlDocument::new();
        fake_document.nodes_mut().append(&mut serialized);
        let deserialized_from_serialized =
            Options::from_kdl(&fake_document.to_string().parse::<KdlDocument>().unwrap()).unwrap();
        assert_eq!(
            deserialized_from_serialized.dangerously_allow_web_serving_without_a_certificate,
            expected,
            "round trip of {:?}",
            fake_config
        );
    }
}

#[test]
fn dangerously_allow_web_serving_without_a_certificate_rejects_non_bool() {
    let document: KdlDocument = "dangerously_allow_web_serving_without_a_certificate \"yes\""
        .parse()
        .unwrap();
    assert!(Options::from_kdl(&document).is_err());
}

#[test]
fn config_options_to_string() {
    let fake_config = r##"
        simplified_ui true
        theme "dracula"
        default_mode "locked"
        default_shell "fish"
        default_cwd "/tmp/foo"
        default_layout "compact"
        layout_dir "/tmp/layouts"
        theme_dir "/tmp/themes"
        mouse_mode false
        pane_frames false
        mirror_session true
        on_force_close "quit"
        scroll_buffer_size 100
        copy_command "pbcopy"
        copy_clipboard "system"
        copy_on_select false
        scrollback_editor "vim"
        session_name "my_cool_session"
        attach_to_session false
        auto_layout false
        session_serialization true
        serialize_pane_viewport false
        scrollback_lines_to_serialize 1000
        styled_underlines false
        serialization_interval 1
        disable_session_metadata true
        support_kitty_keyboard_protocol false
        web_server true
        web_sharing "disabled"
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Options::from_kdl(&document).unwrap();
    let mut serialized = Options::to_kdl(&deserialized, false);
    let mut fake_document = KdlDocument::new();
    fake_document.nodes_mut().append(&mut serialized);
    let deserialized_from_serialized =
        Options::from_kdl(&fake_document.to_string().parse::<KdlDocument>().unwrap()).unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(fake_document.to_string());
}

#[test]
fn config_options_to_string_with_comments() {
    let fake_config = r##"
        simplified_ui true
        theme "dracula"
        default_mode "locked"
        default_shell "fish"
        default_cwd "/tmp/foo"
        default_layout "compact"
        layout_dir "/tmp/layouts"
        theme_dir "/tmp/themes"
        mouse_mode false
        pane_frames false
        mirror_session true
        on_force_close "quit"
        scroll_buffer_size 100
        copy_command "pbcopy"
        copy_clipboard "system"
        copy_on_select false
        scrollback_editor "vim"
        session_name "my_cool_session"
        attach_to_session false
        auto_layout false
        session_serialization true
        serialize_pane_viewport false
        scrollback_lines_to_serialize 1000
        styled_underlines false
        serialization_interval 1
        disable_session_metadata true
        support_kitty_keyboard_protocol false
        web_server true
        web_sharing "disabled"
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Options::from_kdl(&document).unwrap();
    let mut serialized = Options::to_kdl(&deserialized, true);
    let mut fake_document = KdlDocument::new();
    fake_document.nodes_mut().append(&mut serialized);
    let deserialized_from_serialized =
        Options::from_kdl(&fake_document.to_string().parse::<KdlDocument>().unwrap()).unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(fake_document.to_string());
}

#[test]
fn config_options_to_string_without_options() {
    let fake_config = r##"
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Options::from_kdl(&document).unwrap();
    let mut serialized = Options::to_kdl(&deserialized, false);
    let mut fake_document = KdlDocument::new();
    fake_document.nodes_mut().append(&mut serialized);
    let deserialized_from_serialized =
        Options::from_kdl(&fake_document.to_string().parse::<KdlDocument>().unwrap()).unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(fake_document.to_string());
}

#[test]
fn nested_session_handling_kdl_round_trip_for_every_variant() {
    use crate::input::options::NestedSessionHandling;
    let cases = [
        ("ask", NestedSessionHandling::Ask),
        ("fullscreen", NestedSessionHandling::Fullscreen),
        ("descend", NestedSessionHandling::Descend),
        ("never", NestedSessionHandling::Never),
    ];
    for (value, expected) in cases {
        let fake_config = format!(
            r##"
                nested_session_handling "{value}"
            "##
        );
        let document: KdlDocument = fake_config.parse().unwrap();
        let parsed = Options::from_kdl(&document).unwrap();
        assert_eq!(
            parsed.nested_session_handling,
            Some(expected),
            "case: {value}"
        );

        let mut serialized = Options::to_kdl(&parsed, false);
        let mut fake_document = KdlDocument::new();
        fake_document.nodes_mut().append(&mut serialized);
        let reparsed =
            Options::from_kdl(&fake_document.to_string().parse::<KdlDocument>().unwrap()).unwrap();
        assert_eq!(parsed, reparsed, "round-trip mismatch for {value}");
    }
}

#[test]
fn host_notification_protocol_kdl_round_trip_for_every_variant() {
    use crate::input::options::HostNotificationProtocol;
    let cases = [
        ("auto", HostNotificationProtocol::Auto),
        ("osc9", HostNotificationProtocol::Osc9),
        ("osc99", HostNotificationProtocol::Osc99),
        ("bell", HostNotificationProtocol::Bell),
        ("off", HostNotificationProtocol::Off),
    ];
    for (value, expected) in cases {
        let fake_config = format!(
            r##"
                host_notification_protocol "{value}"
            "##
        );
        let document: KdlDocument = fake_config.parse().unwrap();
        let parsed = Options::from_kdl(&document).unwrap();
        assert_eq!(
            parsed.host_notification_protocol,
            Some(expected),
            "case: {value}"
        );

        let mut serialized = Options::to_kdl(&parsed, false);
        let mut fake_document = KdlDocument::new();
        fake_document.nodes_mut().append(&mut serialized);
        let reparsed =
            Options::from_kdl(&fake_document.to_string().parse::<KdlDocument>().unwrap()).unwrap();
        assert_eq!(parsed, reparsed, "round-trip mismatch for {value}");
    }
}

#[test]
fn an_unknown_host_notification_protocol_is_a_config_error() {
    let fake_config = r##"
        host_notification_protocol "carrier-pigeon"
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    assert!(Options::from_kdl(&document).is_err());
}

#[test]
fn an_unset_host_notification_protocol_parses_as_none() {
    let document: KdlDocument = r##"
        simplified_ui true
    "##
    .parse()
    .unwrap();
    let parsed = Options::from_kdl(&document).unwrap();
    assert_eq!(parsed.host_notification_protocol, None);
}

#[test]
fn config_options_to_string_with_some_options() {
    let fake_config = r##"
        default_layout "compact"
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let deserialized = Options::from_kdl(&document).unwrap();
    let mut serialized = Options::to_kdl(&deserialized, false);
    let mut fake_document = KdlDocument::new();
    fake_document.nodes_mut().append(&mut serialized);
    let deserialized_from_serialized =
        Options::from_kdl(&fake_document.to_string().parse::<KdlDocument>().unwrap()).unwrap();
    assert_eq!(
        deserialized, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(fake_document.to_string());
}

#[test]
fn bare_config_from_default_assets_to_string() {
    let fake_config = Config::from_default_assets().unwrap();
    let fake_config_stringified = fake_config.to_string(false);
    let deserialized_from_serialized = Config::from_kdl(
        &fake_config_stringified,
        Some(Config::from_default_assets().unwrap()),
    )
    .unwrap();
    assert_eq!(
        fake_config, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(fake_config_stringified);
}

#[test]
fn bare_config_from_default_assets_to_string_with_comments() {
    let fake_config = Config::from_default_assets().unwrap();
    let fake_config_stringified = fake_config.to_string(true);
    let deserialized_from_serialized = Config::from_kdl(
        &fake_config_stringified,
        Some(Config::from_default_assets().unwrap()),
    )
    .unwrap();
    assert_eq!(
        fake_config, deserialized_from_serialized,
        "Deserialized serialized config equals original config"
    );
    insta::assert_snapshot!(fake_config_stringified);
}

#[test]
fn osc8_hyperlinks_config_parsing() {
    let config_with_osc8_disabled = r#"
        osc8_hyperlinks false
    "#;
    let config = Config::from_kdl(config_with_osc8_disabled, None).unwrap();
    assert_eq!(config.options.osc8_hyperlinks, Some(false));

    let config_with_osc8_enabled = r#"
        osc8_hyperlinks true
    "#;
    let config = Config::from_kdl(config_with_osc8_enabled, None).unwrap();
    assert_eq!(config.options.osc8_hyperlinks, Some(true));

    // Test serialization roundtrip
    let serialized = config.to_string(false);
    let deserialized = Config::from_kdl(&serialized, None).unwrap();
    assert_eq!(deserialized.options.osc8_hyperlinks, Some(true));
}

#[test]
fn nested_session_host_check_config_parsing() {
    let config = Config::from_kdl("", None).unwrap();
    assert_eq!(config.options.nested_session_host_check, None);
    let config = Config::from_kdl("nested_session_host_check false", None).unwrap();
    assert_eq!(config.options.nested_session_host_check, Some(false));
    let deserialized = Config::from_kdl(&config.to_string(false), None).unwrap();
    assert_eq!(deserialized.options.nested_session_host_check, Some(false));
}

#[test]
fn grapheme_clusters_config_parsing() {
    let config = Config::from_kdl("", None).unwrap();
    assert_eq!(config.options.grapheme_clusters, None);

    let config = Config::from_kdl("grapheme_clusters false", None).unwrap();
    assert_eq!(config.options.grapheme_clusters, Some(false));
    let deserialized = Config::from_kdl(&config.to_string(false), None).unwrap();
    assert_eq!(deserialized.options.grapheme_clusters, Some(false));

    let config = Config::from_kdl("grapheme_clusters true", None).unwrap();
    assert_eq!(config.options.grapheme_clusters, Some(true));
}

#[test]
fn mirror_resizes_source_pane_config_parsing() {
    let config = Config::from_kdl("", None).unwrap();
    assert_eq!(config.options.mirror_resizes_source_pane, None);

    let config = Config::from_kdl("mirror_resizes_source_pane false", None).unwrap();
    assert_eq!(config.options.mirror_resizes_source_pane, Some(false));
    let deserialized = Config::from_kdl(&config.to_string(false), None).unwrap();
    assert_eq!(deserialized.options.mirror_resizes_source_pane, Some(false));

    let config = Config::from_kdl("mirror_resizes_source_pane true", None).unwrap();
    assert_eq!(config.options.mirror_resizes_source_pane, Some(true));
    let deserialized = Config::from_kdl(&config.to_string(false), None).unwrap();
    assert_eq!(deserialized.options.mirror_resizes_source_pane, Some(true));
}

#[cfg(test)]
fn context_menu_from(
    config: &str,
    base: ContextMenuConfig,
) -> Result<ContextMenuConfig, ConfigError> {
    let document: KdlDocument = config.parse().unwrap();
    ContextMenuConfig::from_kdl(
        document.get("context_menu").unwrap(),
        base,
        &Options::default(),
    )
}

#[cfg(test)]
fn context_menu_base() -> ContextMenuConfig {
    context_menu_from(
        r#"
        context_menu {
            pane {
                item "New pane" { NewPane; }
                separator
                item "Close pane" { CloseFocusByPaneId; }
            }
            tab {
                item "Close tab" { CloseTabById; }
            }
            common {
                item "Detach" { Detach; }
            }
        }"#,
        ContextMenuConfig::default(),
    )
    .unwrap()
}

#[test]
fn context_menu_parses_items_separators_and_target_less_actions() {
    let context_menu = context_menu_base();
    assert_eq!(
        context_menu.pane,
        vec![
            ContextMenuEntry::item(
                "New pane",
                vec![Action::NewPane {
                    direction: None,
                    pane_name: None,
                    start_suppressed: false,
                }
                .into()]
            ),
            ContextMenuEntry::Separator,
            ContextMenuEntry::item(
                "Close pane",
                vec![ContextMenuAction::ClickedPane(
                    ClickedPaneAction::CloseFocus
                )]
            ),
        ]
    );
    assert_eq!(
        context_menu.tab,
        vec![ContextMenuEntry::item(
            "Close tab",
            vec![ContextMenuAction::ClickedTab(ClickedTabAction::Close)]
        )]
    );
    assert!(context_menu.bar.is_empty());
    assert_eq!(
        context_menu.common,
        vec![ContextMenuEntry::item(
            "Detach",
            vec![Action::Detach.into()]
        )]
    );
}

#[test]
fn context_menu_parses_explicit_targets_and_new_by_id_actions() {
    let context_menu = context_menu_from(
        r#"
        context_menu {
            pane {
                item "a" { ToggleFocusFullscreenByPaneId "terminal_3"; }
                item "b" { TogglePaneEmbedOrFloatingByPaneId; }
                item "c" { TogglePanePinnedByPaneId "plugin_2"; }
                item "d" { TogglePaneInGroupByPaneId; }
                item "e" { StartRenamePaneByPaneId; }
                item "f" { NewFloatingPane; }
            }
            tab {
                item "g" { MoveTabByTabId "left"; }
                item "h" { MoveTabByTabId "right" 4; }
                item "i" { StartRenameTabByTabId; }
                item "j" { CloseTabById 2; }
            }
        }"#,
        ContextMenuConfig::default(),
    )
    .unwrap();
    let actions: Vec<Vec<ContextMenuAction>> = context_menu
        .pane
        .iter()
        .chain(context_menu.tab.iter())
        .filter_map(|entry| match entry {
            ContextMenuEntry::Item { actions, .. } => Some(actions.clone()),
            ContextMenuEntry::Separator => None,
        })
        .collect();
    assert_eq!(
        actions,
        vec![
            vec![Action::ToggleFocusFullscreenByPaneId {
                pane_id: PaneId::Terminal(3)
            }
            .into()],
            vec![ContextMenuAction::ClickedPane(
                ClickedPaneAction::ToggleEmbedOrFloating
            )],
            vec![Action::TogglePanePinnedByPaneId {
                pane_id: PaneId::Plugin(2)
            }
            .into()],
            vec![ContextMenuAction::ClickedPane(
                ClickedPaneAction::ToggleInGroup
            )],
            vec![ContextMenuAction::ClickedPane(
                ClickedPaneAction::StartRename
            )],
            vec![Action::NewFloatingPane {
                command: None,
                pane_name: None,
                coordinates: None,
                near_current_pane: false,
                no_focus: false,
                tab_id: None,
            }
            .into()],
            vec![ContextMenuAction::ClickedTab(ClickedTabAction::Move(
                Direction::Left
            ))],
            vec![Action::MoveTabByTabId {
                id: 4,
                direction: Direction::Right
            }
            .into()],
            vec![ContextMenuAction::ClickedTab(ClickedTabAction::StartRename)],
            vec![Action::CloseTabById { id: 2 }.into()],
        ]
    );
}

#[test]
fn every_clicked_pane_or_tab_form_is_written_back_as_it_was_read() {
    let names = [
        "CloseFocusByPaneId",
        "ToggleFocusFullscreenByPaneId",
        "TogglePaneEmbedOrFloatingByPaneId",
        "TogglePanePinnedByPaneId",
        "TogglePaneInGroupByPaneId",
        "StartRenamePaneByPaneId",
        "CloseTabById",
        "StartRenameTabByTabId",
        "MoveTabByTabId \"left\"",
        "MoveTabByTabId \"right\"",
        "CloseFocusByPaneId \"terminal_2\"",
        "MoveTabByTabId \"left\" 3",
        "MoveTabToPosition \"start\"",
        "MoveTabToPosition \"end\"",
        "MoveTabToPosition 2",
        "MoveTabToPosition \"end\" 3",
        "MoveTabToPosition 1 3",
    ];
    for text in names {
        let document: KdlDocument = text.parse().unwrap();
        let node = document.nodes().first().unwrap();
        let action = ContextMenuAction::from_kdl(node, &Options::default())
            .unwrap_or_else(|e| panic!("{} does not parse: {:?}", text, e));
        let is_clicked_form = !matches!(action, ContextMenuAction::Action(_));
        assert_eq!(
            is_clicked_form,
            !text.contains("terminal_2") && !text.ends_with(" 3")
        );
        let written = action.to_kdl().unwrap();
        let reparsed = ContextMenuAction::from_kdl(&written, &Options::default()).unwrap();
        assert_eq!(action, reparsed, "{} changed when written back", text);
    }
}

#[test]
fn move_tab_to_position_parses_start_end_and_numbers() {
    let cases = [
        (
            "MoveTabToPosition \"start\"",
            ContextMenuAction::ClickedTab(ClickedTabAction::MoveToPosition(0)),
        ),
        (
            "MoveTabToPosition \"end\"",
            ContextMenuAction::ClickedTab(ClickedTabAction::MoveToPosition(TAB_POSITION_END)),
        ),
        (
            "MoveTabToPosition 2",
            ContextMenuAction::ClickedTab(ClickedTabAction::MoveToPosition(2)),
        ),
        (
            "MoveTabToPosition \"end\" 7",
            Action::MoveTabToPosition {
                id: 7,
                position: TAB_POSITION_END,
            }
            .into(),
        ),
        (
            "MoveTabToPosition 1 7",
            Action::MoveTabToPosition { id: 7, position: 1 }.into(),
        ),
    ];
    for (text, expected) in cases {
        let document: KdlDocument = text.parse().unwrap();
        let node = document.nodes().first().unwrap();
        assert_eq!(
            ContextMenuAction::from_kdl(node, &Options::default()).unwrap(),
            expected,
            "{}",
            text
        );
    }
    for bad in [
        "MoveTabToPosition \"middle\"",
        "MoveTabToPosition -1",
        "MoveTabToPosition",
    ] {
        let document: KdlDocument = bad.parse().unwrap();
        let node = document.nodes().first().unwrap();
        assert!(
            ContextMenuAction::from_kdl(node, &Options::default()).is_err(),
            "{} should be rejected",
            bad
        );
    }
}

#[test]
fn context_menu_rejects_moving_the_clicked_tab_up_or_down() {
    assert!(context_menu_from(
        r#"
        context_menu {
            tab {
                item "Up" { MoveTabByTabId "up"; }
            }
        }"#,
        ContextMenuConfig::default()
    )
    .is_err());
}

#[test]
fn context_menu_user_items_merge_with_defaults() {
    let context_menu = context_menu_from(
        r#"
        context_menu {
            pane {
                item "Close pane" { CloseFocus; }
                item "Clear" { Clear; }
            }
        }"#,
        context_menu_base(),
    )
    .unwrap();
    let labels: Vec<Option<&str>> = context_menu.pane.iter().map(|e| e.label()).collect();
    assert_eq!(
        labels,
        vec![Some("New pane"), None, Some("Close pane"), Some("Clear")]
    );
    assert_eq!(
        context_menu.pane[2],
        ContextMenuEntry::item("Close pane", vec![Action::CloseFocus.into()])
    );
    assert_eq!(context_menu.tab, context_menu_base().tab);
    assert_eq!(context_menu.common, context_menu_base().common);
}

#[test]
fn context_menu_clear_defaults_for_one_section() {
    let context_menu = context_menu_from(
        r#"
        context_menu {
            pane clear-defaults=true {
                item "Clear" { Clear; }
            }
        }"#,
        context_menu_base(),
    )
    .unwrap();
    assert_eq!(
        context_menu.pane,
        vec![ContextMenuEntry::item(
            "Clear",
            vec![Action::ClearScreen.into()]
        )]
    );
    assert_eq!(context_menu.tab, context_menu_base().tab);
    assert_eq!(context_menu.common, context_menu_base().common);
}

#[test]
fn context_menu_clear_defaults_for_whole_block() {
    let context_menu = context_menu_from(
        r#"
        context_menu clear-defaults=true {
            bar {
                item "Clear" { Clear; }
            }
        }"#,
        context_menu_base(),
    )
    .unwrap();
    assert!(context_menu.pane.is_empty());
    assert!(context_menu.tab.is_empty());
    assert!(context_menu.common.is_empty());
    assert_eq!(
        context_menu.bar,
        vec![ContextMenuEntry::item(
            "Clear",
            vec![Action::ClearScreen.into()]
        )]
    );
}

#[test]
fn context_menu_rejects_unknown_sections_and_entries() {
    assert!(context_menu_from(
        r#"
        context_menu {
            panes {
                item "a" { Detach; }
            }
        }"#,
        ContextMenuConfig::default()
    )
    .is_err());
    assert!(context_menu_from(
        r#"
        context_menu {
            pane {
                entry "a" { Detach; }
            }
        }"#,
        ContextMenuConfig::default()
    )
    .is_err());
    assert!(context_menu_from(
        r#"
        context_menu {
            pane {
                item "a"
            }
        }"#,
        ContextMenuConfig::default()
    )
    .is_err());
}

#[test]
fn context_menu_to_kdl_round_trip() {
    let context_menu = context_menu_from(
        r#"
        context_menu {
            pane {
                item "New pane" { NewPane; }
                item "Float" { NewFloatingPane; }
                separator
                item "Rename" { StartRenamePaneByPaneId; }
                item "Close" { CloseFocusByPaneId "terminal_1"; }
            }
            tab {
                item "Left" { MoveTabByTabId "left"; }
                item "Close" { CloseTabById; }
            }
            bar {
                item "New tab" { NewTab; }
            }
            common {
                item "Settings" {
                    LaunchOrFocusPlugin "configuration" {
                        floating true
                        move_to_focused_tab true
                    }
                }
                item "Detach" { Detach; }
            }
        }"#,
        ContextMenuConfig::default(),
    )
    .unwrap();
    let serialized = context_menu.to_kdl().unwrap().to_string();
    let reparsed = context_menu_from(&serialized, default_context_menu()).unwrap();
    assert_eq!(context_menu, reparsed);
}

#[cfg(test)]
fn default_context_menu() -> ContextMenuConfig {
    crate::input::config_settings::default_config()
        .context_menu
        .clone()
}

#[test]
fn a_changed_context_menu_is_written_as_changes_to_the_default_menu() {
    let context_menu = context_menu_from(
        r#"
        context_menu {
            pane {
                remove "New floating pane"
                item "Clear" after="Rename pane…" { Detach; }
                item "Close pane" { CloseFocus; }
            }
            tab {
                item "First" before="New tab" { Detach; }
            }
            bar clear-defaults=true
        }"#,
        default_context_menu(),
    )
    .unwrap();
    let serialized = context_menu.to_kdl().unwrap().to_string();
    assert!(
        !serialized.contains("context_menu clear-defaults"),
        "{}",
        serialized
    );
    assert!(
        serialized.contains("remove \"New floating pane\""),
        "{}",
        serialized
    );
    assert!(
        serialized.contains("after=\"Rename pane…\""),
        "{}",
        serialized
    );
    assert!(
        serialized.contains("bar clear-defaults=true"),
        "{}",
        serialized
    );
    assert!(!serialized.contains("common"), "{}", serialized);
    assert!(!serialized.contains("item \"New tab\""), "{}", serialized);
    let reparsed = Config::from_kdl(&serialized, Some(Config::from_default_assets().unwrap()))
        .unwrap()
        .context_menu;
    assert_eq!(context_menu, reparsed);
    assert!(reparsed.bar.is_empty());
}

#[test]
fn a_first_run_config_has_no_context_menu_block() {
    let config = Config::from_default_assets().unwrap();
    assert!(!config.to_string(true).contains("context_menu {"));
    assert!(!config.to_string(false).contains("context_menu {"));
}

#[test]
fn context_menu_merge_statements_remove_and_place_items() {
    let context_menu = context_menu_from(
        r#"
        context_menu {
            pane {
                remove "New pane"
                remove "Not a default item"
                item "Clear" after="Close pane" { Clear; }
                item "Close pane" before="Clear" { CloseFocus; }
                separator before="Close pane"
                item "Top" before="Missing" { Detach; }
            }
            tab {
                item "First" before="Close tab" { Detach; }
            }
        }"#,
        context_menu_base(),
    )
    .unwrap();
    assert_eq!(
        context_menu.pane,
        vec![
            ContextMenuEntry::Separator,
            ContextMenuEntry::Separator,
            ContextMenuEntry::item("Close pane", vec![Action::CloseFocus.into()]),
            ContextMenuEntry::item("Clear", vec![Action::ClearScreen.into()]),
            ContextMenuEntry::item("Top", vec![Action::Detach.into()]),
        ]
    );
    assert_eq!(
        context_menu.tab,
        vec![
            ContextMenuEntry::item("First", vec![Action::Detach.into()]),
            ContextMenuEntry::item(
                "Close tab",
                vec![ContextMenuAction::ClickedTab(ClickedTabAction::Close)]
            ),
        ]
    );
    assert_eq!(context_menu.common, context_menu_base().common);
}

#[test]
fn context_menu_remove_needs_a_label() {
    assert!(context_menu_from(
        r#"
        context_menu {
            pane {
                remove
            }
        }"#,
        context_menu_base()
    )
    .is_err());
}

#[test]
fn context_menu_files_without_merge_statements_parse_as_before() {
    let text = r#"
        context_menu {
            pane {
                item "Close pane" { CloseFocus; }
                separator
                item "Clear" { Clear; }
                item "Clear" { Detach; }
            }
            tab clear-defaults=true {
                item "A" { Detach; }
                item "A" { Detach; }
                separator
            }
        }"#;
    let context_menu = context_menu_from(text, context_menu_base()).unwrap();
    assert_eq!(
        context_menu.pane,
        vec![
            ContextMenuEntry::item(
                "New pane",
                vec![Action::NewPane {
                    direction: None,
                    pane_name: None,
                    start_suppressed: false,
                }
                .into()]
            ),
            ContextMenuEntry::Separator,
            ContextMenuEntry::item("Close pane", vec![Action::CloseFocus.into()]),
            ContextMenuEntry::Separator,
            ContextMenuEntry::item("Clear", vec![Action::Detach.into()]),
        ]
    );
    assert_eq!(
        context_menu.tab,
        vec![
            ContextMenuEntry::item("A", vec![Action::Detach.into()]),
            ContextMenuEntry::item("A", vec![Action::Detach.into()]),
            ContextMenuEntry::Separator,
        ]
    );
}

#[test]
fn an_empty_context_menu_is_written_with_empty_sections() {
    let serialized = ContextMenuConfig::default().to_kdl().unwrap().to_string();
    let reparsed = context_menu_from(&serialized, default_context_menu()).unwrap();
    assert_eq!(reparsed, ContextMenuConfig::default());
    assert_eq!(default_context_menu().to_kdl(), None);
}

#[test]
fn keybinds_reject_by_id_actions_without_a_target() {
    for action in [
        "CloseFocusByPaneId",
        "CloseTabById",
        "MoveTabByTabId \"left\"",
    ] {
        let config = format!(
            "keybinds {{\n    normal {{\n        bind \"Alt x\" {{ {}; }}\n    }}\n}}",
            action
        );
        assert!(Config::from_kdl(&config, None).is_err(), "{}", action);
    }
}

#[test]
fn keybinds_accept_by_id_actions_with_a_target() {
    let config = r#"
        keybinds {
            normal {
                bind "Alt x" { CloseFocusByPaneId "terminal_1"; }
            }
        }"#;
    let config = Config::from_kdl(config, None).unwrap();
    let actions = config
        .keybinds
        .0
        .get(&InputMode::Normal)
        .and_then(|binds| binds.get(&KeyWithModifier::from_str("Alt x").unwrap()))
        .cloned();
    assert_eq!(
        actions,
        Some(vec![Action::CloseFocusByPaneId {
            pane_id: PaneId::Terminal(1)
        }])
    );
}

#[test]
fn default_config_context_menu_round_trips_through_config_to_string() {
    let config = Config::from_default_assets().unwrap();
    let close_pane = config
        .context_menu
        .pane
        .iter()
        .find(|entry| entry.label() == Some("Close pane"))
        .cloned();
    assert_eq!(
        close_pane,
        Some(ContextMenuEntry::item(
            "Close pane",
            vec![ContextMenuAction::ClickedPane(
                ClickedPaneAction::CloseFocus
            )]
        ))
    );
    assert!(!config.context_menu.tab.is_empty());
    assert!(!config.context_menu.bar.is_empty());
    assert!(!config.context_menu.common.is_empty());
    let serialized = config.to_string(false);
    let reparsed =
        Config::from_kdl(&serialized, Some(Config::from_default_assets().unwrap())).unwrap();
    assert_eq!(config.context_menu, reparsed.context_menu);
}

#[test]
fn config_merge_takes_non_empty_context_menu_sections_from_the_other_config() {
    let mut config = Config::default();
    config.context_menu = context_menu_base();
    let mut other = Config::default();
    other.context_menu.bar = vec![ContextMenuEntry::item(
        "Clear",
        vec![Action::ClearScreen.into()],
    )];
    config.merge(other).unwrap();
    assert_eq!(config.context_menu.pane, context_menu_base().pane);
    assert_eq!(
        config.context_menu.bar,
        vec![ContextMenuEntry::item(
            "Clear",
            vec![Action::ClearScreen.into()]
        )]
    );
}

#[test]
fn run_with_background_parses_and_is_written_back() {
    let text = r#"Run "send-scroll" "--direction" "up" { background true; cwd "/tmp"; floating true; name "ignored"; }"#;
    let document: KdlDocument = text.parse().unwrap();
    let node = document.nodes().first().unwrap();
    let action = Action::try_from((node, &Options::default())).unwrap();
    let expected = Action::RunInBackground {
        command: RunCommandAction {
            command: PathBuf::from("send-scroll"),
            args: vec!["--direction".to_owned(), "up".to_owned()],
            cwd: Some(PathBuf::from("/tmp")),
            ..Default::default()
        },
    };
    assert_eq!(action, expected);
    let written = action.to_kdl().unwrap();
    let reparsed = Action::try_from((&written, &Options::default())).unwrap();
    assert_eq!(reparsed, expected);
}

/// What `to_kdl` writes for any action, the keybind parser reads back, as the same kind of
/// action. (Its fields are their defaults here, so only some round-trip exactly: those with
/// fields that matter are checked one by one below.)
#[test]
fn every_action_written_as_a_keybind_reads_back() {
    for action in Action::iter() {
        let Some(written) = action.to_kdl() else {
            continue;
        };
        let reparsed = Action::try_from((&written, &Options::default())).unwrap_or_else(|error| {
            panic!("{action:?} is written as `{written}`, which doesn't read back: {error:?}")
        });
        assert_eq!(
            std::mem::discriminant(&reparsed),
            std::mem::discriminant(&action),
            "{action:?} is written as `{written}`, which reads back as {reparsed:?}"
        );
    }
}

/// A new pane, with a command or without (the default shell, written as a `Run` without one),
/// reads back with every option it has.
#[test]
fn every_new_pane_option_reads_back() {
    let border = BorderStyleOverride::from_optional_cli_string(Some("double")).unwrap();
    let htop = RunCommandAction {
        command: PathBuf::from("htop"),
        args: vec!["-d".to_owned(), "5".to_owned()],
        cwd: Some(PathBuf::from("/tmp")),
        hold_on_close: false,
        hold_on_start: true,
        ..Default::default()
    };
    let coordinates = FloatingPaneCoordinates::merge_border_style(
        FloatingPaneCoordinates::new(
            Some("10%".to_owned()),
            Some("5".to_owned()),
            Some("50%".to_owned()),
            Some("20".to_owned()),
            Some(true),
            Some(true),
        ),
        border.clone(),
    );
    let mut actions = vec![];
    for command in [None, Some(htop)] {
        // The parser keeps a tiled pane's direction on its command too.
        let tiled_command = command.clone().map(|command| RunCommandAction {
            direction: Some(Direction::Right),
            ..command
        });
        actions.extend([
            Action::NewTiledPane {
                direction: None,
                command: command.clone(),
                pane_name: None,
                near_current_pane: false,
                no_focus: false,
                borderless: None,
                border_style: None,
                tab_id: None,
            },
            Action::NewTiledPane {
                direction: Some(Direction::Right),
                command: tiled_command,
                pane_name: Some("logs".to_owned()),
                near_current_pane: false,
                no_focus: false,
                borderless: Some(true),
                border_style: border.clone(),
                tab_id: None,
            },
            Action::NewFloatingPane {
                command: command.clone(),
                pane_name: Some("scratch".to_owned()),
                coordinates: coordinates.clone(),
                near_current_pane: false,
                no_focus: false,
                tab_id: None,
            },
            Action::NewInPlacePane {
                command: command.clone(),
                pane_name: Some("shell".to_owned()),
                near_current_pane: false,
                no_focus: false,
                pane_id_to_replace: None,
                close_replaced_pane: true,
                tab_id: None,
            },
            Action::NewStackedPane {
                command: command.clone(),
                pane_name: Some("stacked".to_owned()),
                near_current_pane: false,
                no_focus: false,
                tab_id: None,
            },
            Action::NewStackedPane {
                command: command.clone(),
                pane_name: None,
                near_current_pane: false,
                no_focus: false,
                tab_id: None,
            },
        ]);
    }
    for action in actions {
        let written = action.to_kdl().expect("the action is written");
        let reparsed = Action::try_from((&written, &Options::default()))
            .unwrap_or_else(|error| panic!("`{written}` doesn't read back: {error:?}"));
        assert_eq!(reparsed, action, "written as `{written}`");
    }
}

/// A keybind can give a floating pane's place and size as numbers, as a layout can.
#[test]
fn floating_coordinates_read_as_numbers_or_text() {
    let document: KdlDocument = r#"Run "htop" { floating true; x 5; y "10%"; width 40; }"#
        .parse()
        .unwrap();
    let action = Action::try_from((document.nodes().first().unwrap(), &Options::default()));
    let Ok(Action::NewFloatingPane {
        coordinates: Some(coordinates),
        ..
    }) = action
    else {
        panic!("a floating pane: {action:?}");
    };
    assert_eq!(coordinates.x, Some(PercentOrFixed::Fixed(5)));
    assert_eq!(coordinates.y, Some(PercentOrFixed::Percent(10)));
    assert_eq!(coordinates.width, Some(PercentOrFixed::Fixed(40)));
}

/// With a folder and no command, the default shell opens there, as `new-pane --cwd` does.
#[test]
fn a_run_without_a_command_opens_the_default_shell() {
    let parse = |text: &str| {
        let document: KdlDocument = text.parse().unwrap();
        Action::try_from((document.nodes().first().unwrap(), &Options::default()))
    };
    let Ok(Action::NewTiledPane {
        command: Some(command),
        ..
    }) = parse(r#"Run { cwd "/tmp"; }"#)
    else {
        panic!("a pane with a command for the default shell");
    };
    assert!(command.requests_default_shell());
    assert_eq!(command.cwd, Some(PathBuf::from("/tmp")));
    assert!(
        parse(r#"Run { background true; }"#).is_err(),
        "a command in the background needs a command"
    );
}

#[test]
fn clear_and_rename_session_are_written_back() {
    for action in [
        Action::ClearScreen,
        Action::RenameSession {
            name: "work".to_owned(),
        },
    ] {
        let written = action.to_kdl().expect("the action is written");
        let reparsed = Action::try_from((&written, &Options::default())).unwrap();
        assert_eq!(reparsed, action, "written as `{written}`");
    }
}

#[test]
fn hidden_bars_options_round_trip_through_kdl() {
    let fake_config = r##"
        bars_hidden_on_start "tab-bar" "status-bar"
        hidden_bars_notification false
        mode_hints_when_bars_hidden false
    "##;
    let document: KdlDocument = fake_config.parse().unwrap();
    let options = Options::from_kdl(&document).unwrap();
    assert_eq!(
        options.bars_hidden_on_start,
        Some(HiddenBars::from_names(&["tab-bar", "status-bar"]))
    );
    assert_eq!(options.hidden_bars_notification, Some(false));
    assert_eq!(options.mode_hints_when_bars_hidden, Some(false));
    let mut serialized = Options::to_kdl(&options, false);
    let mut fake_document = KdlDocument::new();
    fake_document.nodes_mut().append(&mut serialized);
    let reparsed =
        Options::from_kdl(&fake_document.to_string().parse::<KdlDocument>().unwrap()).unwrap();
    assert_eq!(options, reparsed);
}

#[test]
fn bars_hidden_on_start_accepts_all_and_none() {
    for (value, expected) in [("\"all\"", HiddenBars::All), ("\"none\"", HiddenBars::None)] {
        let document: KdlDocument = format!("bars_hidden_on_start {}", value).parse().unwrap();
        let options = Options::from_kdl(&document).unwrap();
        assert_eq!(options.bars_hidden_on_start, Some(expected));
    }
}

#[test]
fn bar_actions_round_trip_through_keybinds() {
    let config = r#"
        keybinds clear-defaults=true {
            normal {
                bind "Alt a" { ToggleBars; }
                bind "Alt b" { ToggleBars "status-bar" "tab-bar"; }
                bind "Alt c" { HideBars "compact-bar"; }
                bind "Alt d" { ShowBars; }
                bind "Alt e" { HideBarByPaneId "plugin_3"; }
            }
        }"#;
    let config = Config::from_kdl(config, None).unwrap();
    let action_for = |key: &str| {
        config
            .keybinds
            .0
            .get(&InputMode::Normal)
            .and_then(|binds| binds.get(&KeyWithModifier::from_str(key).unwrap()))
            .cloned()
    };
    assert_eq!(
        action_for("Alt a"),
        Some(vec![Action::ToggleBars { bars: vec![] }])
    );
    assert_eq!(
        action_for("Alt b"),
        Some(vec![Action::ToggleBars {
            bars: vec!["status-bar".to_owned(), "tab-bar".to_owned()]
        }])
    );
    assert_eq!(
        action_for("Alt c"),
        Some(vec![Action::HideBars {
            bars: vec!["compact-bar".to_owned()]
        }])
    );
    assert_eq!(action_for("Alt d"), Some(vec![Action::ShowBars]));
    assert_eq!(
        action_for("Alt e"),
        Some(vec![Action::HideBarByPaneId {
            pane_id: PaneId::Plugin(3)
        }])
    );
    for action in [
        Action::ToggleBars { bars: vec![] },
        Action::ToggleBars {
            bars: vec!["status-bar".to_owned()],
        },
        Action::HideBars {
            bars: vec!["compact-bar".to_owned()],
        },
        Action::ShowBars,
    ] {
        let node = action.to_kdl().unwrap();
        let reparsed = Action::try_from((&node, &Options::default())).unwrap();
        assert_eq!(reparsed, action);
    }
}

#[test]
fn the_default_config_offers_to_hide_and_show_bars_in_the_right_click_menu() {
    let config = Config::from_default_assets().unwrap();
    let has_action = |entries: &[ContextMenuEntry], wanted: &ContextMenuAction| {
        entries.iter().any(|entry| match entry {
            ContextMenuEntry::Item { actions, .. } => actions.contains(wanted),
            ContextMenuEntry::Separator => false,
        })
    };
    assert!(has_action(
        &config.context_menu.bar,
        &ContextMenuAction::ClickedPane(ClickedPaneAction::HideBar)
    ));
    assert!(has_action(
        &config.context_menu.bar,
        &ContextMenuAction::Action(Action::HideBars { bars: vec![] })
    ));
    assert!(has_action(
        &config.context_menu.common,
        &ContextMenuAction::Action(Action::ShowBars)
    ));
}

#[cfg(test)]
mod double_tap_tests {
    use super::*;
    use crate::data::KeyModifier;

    #[test]
    fn double_tap_config_round_trips_and_unbinds_independently() {
        let config = Config::from_kdl(
            r#"
            double_tap_delay 250
            keybinds clear-defaults=true {
                normal {
                    bind "Ctrl g" { SwitchToMode "Locked"; }
                    bind "DoubleTap Ctrl g" { SwitchToMode "Pane"; }
                }
            }
        "#,
            None,
        )
        .unwrap();
        let single: KeyWithModifier = "Ctrl g".parse().unwrap();
        let double: KeyWithModifier = "DoubleTap Ctrl g".parse().unwrap();
        assert!(double.key_modifiers.contains(&KeyModifier::DoubleTap));
        assert_eq!(double.to_string(), "DoubleTap Ctrl g");
        assert_ne!(single, double);
        assert_eq!(config.options.double_tap_delay, Some(250));
        let actions = config
            .keybinds
            .get_actions_for_key_in_mode(&InputMode::Normal, &double)
            .unwrap();
        assert_eq!(
            actions,
            &vec![Action::SwitchToMode {
                input_mode: InputMode::Pane
            }]
        );
        let reparsed = Config::from_kdl(&config.to_string(false), None).unwrap();
        assert_eq!(config.options, reparsed.options);
        assert_eq!(config.keybinds, reparsed.keybinds);
        let unbound = Config::from_kdl(
            r#"keybinds { normal { unbind "DoubleTap Ctrl g"; }; }"#,
            Some(config),
        )
        .unwrap();
        assert!(unbound
            .keybinds
            .get_actions_for_key_in_mode(&InputMode::Normal, &double)
            .is_none());
        assert!(unbound
            .keybinds
            .get_actions_for_key_in_mode(&InputMode::Normal, &single)
            .is_some());
    }

    #[test]
    fn double_tap_delay_validates_and_merges() {
        assert!(Config::from_kdl("double_tap_delay -1", None).is_err());
        assert!(Config::from_kdl("double_tap_delay true", None).is_err());
        assert_eq!(Options::default().double_tap_delay.unwrap_or(600), 600);
        let base = Config::from_kdl("double_tap_delay 350", None).unwrap();
        let preserved = Config::from_kdl("", Some(base)).unwrap();
        assert_eq!(preserved.options.double_tap_delay, Some(350));
        let overridden = Config::from_kdl("double_tap_delay 0", Some(preserved)).unwrap();
        assert_eq!(overridden.options.double_tap_delay, Some(0));
    }

    #[test]
    fn double_tap_keys_and_delay_survive_ipc_and_plugin_conversion() {
        use crate::client_server_contract::client_server_contract::Options as ProtoOptions;
        use crate::plugin_api::key::ProtobufKey;
        let key: KeyWithModifier = "DoubleTap Ctrl g".parse().unwrap();
        let wire: ProtobufKey = key.clone().try_into().unwrap();
        assert_eq!(KeyWithModifier::try_from(wire).unwrap(), key);
        let config = Config::from_kdl("double_tap_delay 425", None).unwrap();
        let wire: ProtoOptions = config.options.clone().into();
        let options = Options::try_from(wire).unwrap();
        assert_eq!(options.double_tap_delay, Some(425));
        let proto: crate::client_server_contract::client_server_contract::KeyModifier =
            KeyModifier::DoubleTap.into();
        assert_eq!(
            KeyModifier::try_from(proto).unwrap(),
            KeyModifier::DoubleTap
        );
    }

    #[test]
    fn double_tap_ctrl_j_does_not_resolve_to_single_tap() {
        let config = Config::from_kdl(
            r#"
            keybinds clear-defaults=true {
                normal {
                    bind "Ctrl j" { SwitchToMode "Locked"; }
                    bind "DoubleTap Ctrl j" { SwitchToMode "Pane"; }
                }
            }
        "#,
            None,
        )
        .unwrap();
        let actions = config
            .keybinds
            .get_actions_for_key_in_mode_or_default_action(
                &InputMode::Normal,
                &"DoubleTap Ctrl j".parse().unwrap(),
                vec![10],
                InputMode::Normal,
                false,
            );
        assert_eq!(
            actions,
            vec![Action::SwitchToMode {
                input_mode: InputMode::Pane
            }]
        );
    }
}
