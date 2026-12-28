//! What a plugin command that answers its plugin answers when it can't run.
//!
//! A plugin calling such a command reads its answer right after it, and most of `zellij-tile`'s
//! functions `unwrap()` it: with no answer, the plugin panics. Each command's handler answers
//! on every path that runs it; this is the answer when it doesn't run, or fails before
//! answering: the plugin lacks the command's permission, zellij can't read the command (a
//! plugin built against another zellij), or the handler returns an error first.
//!
//! The answer is the command's own message, in its "failed" form: its error where it has one,
//! else its default, which the plugin reads as nothing (no pane, no tab, an empty list).

use prost::Message;
use std::str::FromStr;
#[cfg(test)]
use zellij_utils::data;
use zellij_utils::data::{CommandType, NestedSessionKeybindsError};
use zellij_utils::plugin_api::event::nested_session_keybinds_response_to_protobuf;
use zellij_utils::plugin_api::generated_api::api::{event, plugin_command as command, plugin_ids};
use zellij_utils::plugin_api::plugin_command::CommandName;

/// The command a protobuf command's name stands for, to answer it when zellij can't read the
/// rest: the same name, but for one.
pub(crate) fn command_named(name: CommandName) -> Option<CommandType> {
    match name {
        CommandName::OpenCommandInPlace => Some(CommandType::OpenCommandPaneInPlace),
        name => CommandType::from_str(name.as_str_name()).ok(),
    }
}

/// An answer in its "failed" form, saying `reason` where it can.
trait FailedAnswer: Message + Sized {
    fn failed(reason: &str) -> Self;
}

/// Answers with no room for an error: their default, which plugins read as nothing.
macro_rules! failed_as_default {
    ($($answer:ty),* $(,)?) => {
        $(impl FailedAnswer for $answer {
            fn failed(_reason: &str) -> Self {
                Self::default()
            }
        })*
    };
}

/// Answers whose `oneof` has an error: `oneof result { …; string error = 2; }`.
macro_rules! failed_in_oneof {
    ($($answer:ty => $field:ident: $error:path),* $(,)?) => {
        $(impl FailedAnswer for $answer {
            fn failed(reason: &str) -> Self {
                Self {
                    $field: Some($error(reason.to_owned())),
                    ..Default::default()
                }
            }
        })*
    };
}

/// Answers with an error field: `optional string error`.
macro_rules! failed_in_field {
    ($($answer:ty),* $(,)?) => {
        $(impl FailedAnswer for $answer {
            fn failed(reason: &str) -> Self {
                Self {
                    error: Some(reason.to_owned()),
                    ..Default::default()
                }
            }
        })*
    };
}

failed_as_default!(
    plugin_ids::PluginIds,
    plugin_ids::ZellijVersion,
    command::GenerateRandomNameResponse,
    command::GetLayoutDirResponse,
    command::GetSessionEnvironmentVariablesResponse,
    command::GetPaneInfoResponse,
    command::GetTabInfoResponse,
    command::CurrentSessionLastSavedTimeResponse,
    command::OpenFileResponse,
    command::OpenFileFloatingResponse,
    command::OpenFileInPlaceResponse,
    command::OpenFileNearPluginResponse,
    command::OpenFileFloatingNearPluginResponse,
    command::OpenFileInPlaceOfPluginResponse,
    command::OpenTerminalResponse,
    command::OpenTerminalNearPluginResponse,
    command::OpenTerminalFloatingResponse,
    command::OpenTerminalFloatingNearPluginResponse,
    command::OpenTerminalInPlaceResponse,
    command::OpenTerminalInPlaceOfPluginResponse,
    command::OpenCommandPaneResponse,
    command::OpenCommandPaneNearPluginResponse,
    command::OpenCommandPaneFloatingResponse,
    command::OpenCommandPaneFloatingNearPluginResponse,
    command::OpenCommandPaneInPlaceResponse,
    command::OpenCommandPaneInPlaceOfPluginResponse,
    command::OpenCommandPaneInPlaceOfPaneIdResponse,
    command::OpenTerminalPaneInPlaceOfPaneIdResponse,
    command::OpenEditPaneInPlaceOfPaneIdResponse,
    command::OpenCommandPaneBackgroundResponse,
    command::NewTabsResponse,
    command::NewTabResponse,
    command::NewTabUnfocusedResponse,
    command::NewTiledPaneInTabResponse,
    command::OpenPaneInNewTabResponse,
    command::OpenPluginPaneFloatingResponse,
    command::FocusOrCreateTabResponse,
    command::ReadConfigResponse,
    command::BreakPanesToNewTabResponse,
    command::BreakPanesToTabWithIndexResponse,
    command::BreakPanesToTabWithIdResponse,
);

failed_in_oneof!(
    command::CopyKeybindPresetResponse => result: command::copy_keybind_preset_response::Result::Error,
    command::DeleteLayoutResponse => result: command::delete_layout_response::Result::Error,
    command::DumpLayoutResponse => result: command::dump_layout_response::Result::Error,
    command::DumpSessionLayoutResponse => result: command::dump_session_layout_response::Result::Error,
    command::EditLayoutResponse => result: command::edit_layout_response::Result::Error,
    command::GetFocusedPaneInfoResponse => result: command::get_focused_pane_info_response::Result::Error,
    command::GetPaneCwdResponse => result: command::get_pane_cwd_response::Result::Error,
    command::GetPanePidResponse => result: command::get_pane_pid_response::Result::Error,
    command::GetPaneRunningCommandResponse => result: command::get_pane_running_command_response::Result::Error,
    command::GetSessionListResponse => result: command::get_session_list_response::Result::Error,
    command::HideFloatingPanesResponse => result: command::hide_floating_panes_response::Result::Error,
    command::RenameLayoutResponse => result: command::rename_layout_response::Result::Error,
    command::SaveLayoutResponse => result: command::save_layout_response::Result::Error,
    command::SaveSessionResponse => result: command::save_session_response::Result::Error,
    command::ShowFloatingPanesResponse => result: command::show_floating_panes_response::Result::Error,
    command::WriteThemeFileResponse => result: command::write_theme_file_response::Result::Error,
    event::PaneScrollbackResponse => response: event::pane_scrollback_response::Response::Err,
);

failed_in_field!(
    command::SlotCommandResponse,
    command::DeleteDeadSessionResponse,
    command::DeleteAllDeadSessionsResponse,
    command::KillSessionsResponse,
    command::CreateTokenResponse,
    command::RevokeTokenResponse,
    command::ListTokensResponse,
    command::RevokeAllWebTokensResponse,
    command::RenameWebTokenResponse,
);

/// A layout's error has no text: the syntax error `parse_layout` falls back to.
impl FailedAnswer for command::ParseLayoutResponse {
    fn failed(_reason: &str) -> Self {
        Self {
            result: Some(command::parse_layout_response::Result::Error(
                event::LayoutParsingError {
                    error_type: Some(event::layout_parsing_error::ErrorType::SyntaxError(
                        event::SyntaxError {},
                    )),
                },
            )),
        }
    }
}

/// Its errors are kinds, not text: the one `get_nested_session_keybinds` falls back to.
impl FailedAnswer for event::NestedSessionKeybindsResponse {
    fn failed(_reason: &str) -> Self {
        nested_session_keybinds_response_to_protobuf(Err(NestedSessionKeybindsError::NotSupported))
            .unwrap_or_default()
    }
}

/// The commands that answer their plugin, each with its answer, and with the Rust type
/// `zellij-tile` converts it to where it does (`as …`): one line per command. A command that
/// answers and isn't here fails a debug assertion when it answers (`host_run_plugin_command`),
/// so the plugin tests catch a command added without its line.
macro_rules! answers {
    ($($command:ident => $answer:ty $(as $rust:ty)?),* $(,)?) => {
        /// The answer `command` gives its plugin when it can't run, saying `reason` where it
        /// can; `None` for a command that doesn't answer.
        pub(crate) fn failure_answer(command: CommandType, reason: &str) -> Option<Vec<u8>> {
            match command {
                $(CommandType::$command => {
                    Some(<$answer as FailedAnswer>::failed(reason).encode_to_vec())
                },)*
                _ => None,
            }
        }

        /// Each command, and how `zellij-tile` reads its answer: decoded, then converted where
        /// it is, as the plugin gets it.
        #[cfg(test)]
        const ANSWERING: &[(CommandType, fn(&[u8]) -> Result<String, String>)] = &[$(
            (CommandType::$command, |bytes| {
                let answer = <$answer>::decode(bytes).map_err(|error| error.to_string())?;
                $(let answer = <$rust>::try_from(answer).map_err(|error| format!("{error:?}"))?;)?
                Ok(format!("{answer:?}"))
            }),
        )*];
    };
}

answers! {
    SetSelectableSlot => command::SlotCommandResponse,
    HideSlot => command::SlotCommandResponse,
    ShowSlot => command::SlotCommandResponse,
    CloseSlot => command::SlotCommandResponse,
    SetCollapsedSlot => command::SlotCommandResponse,
    GetPluginIds => plugin_ids::PluginIds as data::PluginIds,
    GetZellijVersion => plugin_ids::ZellijVersion,
    GenerateRandomName => command::GenerateRandomNameResponse,
    DumpLayout => command::DumpLayoutResponse,
    GetLayoutDir => command::GetLayoutDirResponse,
    GetSessionEnvironmentVariables => command::GetSessionEnvironmentVariablesResponse,
    GetFocusedPaneInfo => command::GetFocusedPaneInfoResponse,
    GetPaneInfo => command::GetPaneInfoResponse,
    GetTabInfo => command::GetTabInfoResponse,
    SaveSession => command::SaveSessionResponse,
    CurrentSessionLastSavedTime => command::CurrentSessionLastSavedTimeResponse,
    OpenFile => command::OpenFileResponse as data::OpenFileResponse,
    OpenFileFloating => command::OpenFileFloatingResponse as data::OpenFileFloatingResponse,
    OpenFileInPlace => command::OpenFileInPlaceResponse as data::OpenFileInPlaceResponse,
    OpenFileNearPlugin => command::OpenFileNearPluginResponse as data::OpenFileNearPluginResponse,
    OpenFileFloatingNearPlugin => command::OpenFileFloatingNearPluginResponse as data::OpenFileFloatingNearPluginResponse,
    OpenFileInPlaceOfPlugin => command::OpenFileInPlaceOfPluginResponse as data::OpenFileInPlaceOfPluginResponse,
    OpenTerminal => command::OpenTerminalResponse as data::OpenTerminalResponse,
    OpenTerminalNearPlugin => command::OpenTerminalNearPluginResponse as data::OpenTerminalNearPluginResponse,
    OpenTerminalFloating => command::OpenTerminalFloatingResponse as data::OpenTerminalFloatingResponse,
    OpenTerminalFloatingNearPlugin => command::OpenTerminalFloatingNearPluginResponse as data::OpenTerminalFloatingNearPluginResponse,
    OpenTerminalInPlace => command::OpenTerminalInPlaceResponse as data::OpenTerminalInPlaceResponse,
    OpenTerminalInPlaceOfPlugin => command::OpenTerminalInPlaceOfPluginResponse as data::OpenTerminalInPlaceOfPluginResponse,
    OpenCommandPane => command::OpenCommandPaneResponse as data::OpenCommandPaneResponse,
    OpenCommandPaneNearPlugin => command::OpenCommandPaneNearPluginResponse as data::OpenCommandPaneNearPluginResponse,
    OpenCommandPaneFloating => command::OpenCommandPaneFloatingResponse as data::OpenCommandPaneFloatingResponse,
    OpenCommandPaneFloatingNearPlugin => command::OpenCommandPaneFloatingNearPluginResponse as data::OpenCommandPaneFloatingNearPluginResponse,
    OpenCommandPaneInPlace => command::OpenCommandPaneInPlaceResponse as data::OpenCommandPaneInPlaceResponse,
    OpenCommandPaneInPlaceOfPlugin => command::OpenCommandPaneInPlaceOfPluginResponse as data::OpenCommandPaneInPlaceOfPluginResponse,
    OpenCommandPaneInPlaceOfPaneId => command::OpenCommandPaneInPlaceOfPaneIdResponse as data::OpenCommandPaneInPlaceOfPaneIdResponse,
    OpenTerminalPaneInPlaceOfPaneId => command::OpenTerminalPaneInPlaceOfPaneIdResponse as data::OpenTerminalPaneInPlaceOfPaneIdResponse,
    OpenEditPaneInPlaceOfPaneId => command::OpenEditPaneInPlaceOfPaneIdResponse as data::OpenEditPaneInPlaceOfPaneIdResponse,
    OpenCommandPaneBackground => command::OpenCommandPaneBackgroundResponse as data::OpenCommandPaneBackgroundResponse,
    NewTabsWithLayout => command::NewTabsResponse as data::NewTabsResponse,
    NewTabsWithLayoutInfo => command::NewTabsResponse as data::NewTabsResponse,
    NewTab => command::NewTabResponse as data::NewTabResponse,
    NewTabUnfocused => command::NewTabUnfocusedResponse as data::NewTabUnfocusedResponse,
    NewTiledPaneInTab => command::NewTiledPaneInTabResponse as data::NewTiledPaneInTabResponse,
    OpenCommandPaneInNewTab => command::OpenPaneInNewTabResponse as data::OpenPaneInNewTabResponse,
    OpenPluginPaneInNewTab => command::OpenPaneInNewTabResponse as data::OpenPaneInNewTabResponse,
    OpenEditorPaneInNewTab => command::OpenPaneInNewTabResponse as data::OpenPaneInNewTabResponse,
    OpenPluginPaneFloating => command::OpenPluginPaneFloatingResponse as data::OpenPluginPaneFloatingResponse,
    GetNestedSessionKeybinds => event::NestedSessionKeybindsResponse,
    FocusOrCreateTab => command::FocusOrCreateTabResponse as data::FocusOrCreateTabResponse,
    DeleteDeadSessionAndReply => command::DeleteDeadSessionResponse,
    DeleteAllDeadSessionsAndReply => command::DeleteAllDeadSessionsResponse,
    KillSessionsAndReply => command::KillSessionsResponse,
    DumpSessionLayout => command::DumpSessionLayoutResponse,
    ParseLayout => command::ParseLayoutResponse,
    ReadConfig => command::ReadConfigResponse,
    SaveKeybindsAsPreset => command::CopyKeybindPresetResponse,
    CopyKeybindPreset => command::CopyKeybindPresetResponse,
    WriteThemeFile => command::WriteThemeFileResponse,
    DeleteThemeFile => command::WriteThemeFileResponse,
    GetPaneScrollback => event::PaneScrollbackResponse as data::PaneScrollbackResponse,
    GetPanePid => command::GetPanePidResponse as data::GetPanePidResponse,
    GetPaneRunningCommand => command::GetPaneRunningCommandResponse,
    GetSessionList => command::GetSessionListResponse,
    GetPaneCwd => command::GetPaneCwdResponse,
    SaveLayout => command::SaveLayoutResponse as data::SaveLayoutResponse,
    DeleteLayout => command::DeleteLayoutResponse as data::DeleteLayoutResponse,
    RenameLayout => command::RenameLayoutResponse as data::RenameLayoutResponse,
    EditLayout => command::EditLayoutResponse as data::EditLayoutResponse,
    BreakPanesToNewTab => command::BreakPanesToNewTabResponse as data::BreakPanesToNewTabResponse,
    BreakPanesToTabWithIndex => command::BreakPanesToTabWithIndexResponse as data::BreakPanesToTabWithIndexResponse,
    BreakPanesToTabWithId => command::BreakPanesToTabWithIdResponse as data::BreakPanesToTabWithIdResponse,
    GenerateWebLoginToken => command::CreateTokenResponse,
    RevokeWebLoginToken => command::RevokeTokenResponse,
    ListWebLoginTokens => command::ListTokensResponse,
    RevokeAllWebLoginTokens => command::RevokeAllWebTokensResponse,
    RenameWebLoginToken => command::RenameWebTokenResponse,
    ShowFloatingPanes => command::ShowFloatingPanesResponse,
    HideFloatingPanes => command::HideFloatingPanesResponse,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_failure_answer_reads_as_its_command_s_answer() {
        for (command, decode) in ANSWERING {
            let answer = failure_answer(*command, "the reason").unwrap();
            let decoded = decode(&answer);
            assert!(decoded.is_ok(), "{command:?}: {decoded:?}");
        }
    }

    #[test]
    fn a_failure_answer_says_why_where_it_can() {
        let says_why = |command: CommandType| {
            let answer = failure_answer(command, "the reason").unwrap();
            let decode = ANSWERING.iter().find(|(c, _)| *c == command).unwrap().1;
            decode(&answer).unwrap().contains("the reason")
        };
        for command in [
            CommandType::GetPanePid,
            CommandType::GetFocusedPaneInfo,
            CommandType::GetPaneScrollback,
            CommandType::SetSelectableSlot,
            CommandType::KillSessionsAndReply,
        ] {
            assert!(says_why(command), "{command:?}");
        }
        for command in [
            CommandType::NewTabsWithLayoutInfo,
            CommandType::OpenFile,
            CommandType::ParseLayout,
        ] {
            assert!(!says_why(command), "{command:?} has no room for a reason");
        }
    }

    #[test]
    fn a_command_that_doesn_t_answer_has_no_failure_answer() {
        assert_eq!(failure_answer(CommandType::Subscribe, "the reason"), None);
        assert_eq!(failure_answer(CommandType::RunAction, "the reason"), None);
    }

    /// A command zellij can't read is answered by its protobuf name.
    #[test]
    fn every_answering_command_has_a_protobuf_name() {
        let named: Vec<CommandType> = (0..1024)
            .filter_map(|number| CommandName::try_from(number).ok())
            .filter_map(command_named)
            .collect();
        for (command, _) in ANSWERING {
            assert!(
                named.contains(command),
                "no protobuf name stands for {command:?}"
            );
        }
    }
}
