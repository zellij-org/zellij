pub use super::generated_api::api::{
    action::{Action as ProtobufAction, Position as ProtobufPosition},
    event::{
        context_menu_action::Action as ProtobufContextMenuActionKind,
        event::Payload as ProtobufEventPayload,
        layout_parsing_error::ErrorType as ProtobufLayoutParsingErrorType,
        pane_scrollback_response, ActionCompletePayload as ProtobufActionCompletePayload,
        ActivePaneScrollPayload as ProtobufActivePaneScrollPayload,
        AvailableKeybindPresetsPayload as ProtobufAvailableKeybindPresetsPayload,
        AvailableLayoutInfoPayload as ProtobufAvailableLayoutInfoPayload,
        ClickedPaneAction as ProtobufClickedPaneAction,
        ClickedTabAction as ProtobufClickedTabAction, ClientInfo as ProtobufClientInfo,
        ClientPaneHistory as ProtobufClientPaneHistory,
        ClientTabHistory as ProtobufClientTabHistory,
        CommandChangedPayload as ProtobufCommandChangedPayload, ContextItem as ProtobufContextItem,
        ContextMenuAction as ProtobufContextMenuAction,
        ContextMenuEntry as ProtobufContextMenuEntry, ContextMenuKind as ProtobufContextMenuKind,
        ContextMenuPayload as ProtobufContextMenuPayload,
        CopyDestination as ProtobufCopyDestination, CwdChangedPayload as ProtobufCwdChangedPayload,
        Event as ProtobufEvent, EventNameList as ProtobufEventNameList,
        EventType as ProtobufEventType, FileMetadata as ProtobufFileMetadata,
        HintTextPayload as ProtobufHintTextPayload,
        HostTerminalThemeChangedPayload as ProtobufHostTerminalThemeChangedPayload,
        HostTerminalThemeIndication as ProtobufHostTerminalThemeIndication,
        InputModeKeybinds as ProtobufInputModeKeybinds, KdlError as ProtobufKdlError,
        KdlErrorVariant as ProtobufKdlErrorVariant, KeyBind as ProtobufKeyBind,
        KeybindPresetExample as ProtobufKeybindPresetExample,
        KeybindPresetInfo as ProtobufKeybindPresetInfo,
        KeybindPresetSource as ProtobufKeybindPresetSource,
        KeybindPresetWithError as ProtobufKeybindPresetWithError, LayoutInfo as ProtobufLayoutInfo,
        LayoutMetadata as ProtobufLayoutMetadata, LayoutParsingError as ProtobufLayoutParsingError,
        LayoutWithError as ProtobufLayoutWithError, LiveViewRelease as ProtobufLiveViewRelease,
        LiveViewSize as ProtobufLiveViewSize,
        LiveViewStateChangedPayload as ProtobufLiveViewStateChangedPayload,
        MirrorClosedReason as ProtobufMirrorClosedReason, MirrorState as ProtobufMirrorState,
        MirrorStateKind as ProtobufMirrorStateKind, ModeUpdatePayload as ProtobufModeUpdatePayload,
        NestedSessionEndReason as ProtobufNestedSessionEndReason,
        NestedSessionKeybindsError as ProtobufNestedSessionKeybindsError,
        NestedSessionKeybindsResponse as ProtobufNestedSessionKeybindsResponse,
        NestedSessionKeybindsResult as ProtobufNestedSessionKeybindsResult,
        PaneAddress as ProtobufPaneAddress, PaneContents as ProtobufPaneContents,
        PaneContentsEntry as ProtobufPaneContentsEntry, PaneFrameStyle as ProtobufPaneFrameStyle,
        PaneId as ProtobufPaneId, PaneInfo as ProtobufPaneInfo,
        PaneManifest as ProtobufPaneManifest, PaneMetadata as ProtobufPaneMetadata,
        PaneRenderReportPayload as ProtobufPaneRenderReportPayload,
        PaneScrollbackResponse as ProtobufPaneScrollbackResponse, PaneType as ProtobufPaneType,
        PluginConfigurationChangedPayload as ProtobufPluginConfigurationChangedPayload,
        PluginInfo as ProtobufPluginInfo,
        PluginSettingsEntriesPayload as ProtobufPluginSettingsEntriesPayload,
        PluginSettingsEntry as ProtobufPluginSettingsEntry,
        PromptResultPayload as ProtobufPromptResultPayload,
        ResurrectableSession as ProtobufResurrectableSession, SelectedText as ProtobufSelectedText,
        SessionManifest as ProtobufSessionManifest,
        SoftKeyboardVisibilityChangedPayload as ProtobufSoftKeyboardVisibilityChangedPayload,
        SyntaxError as ProtobufSyntaxError, TabInfo as ProtobufTabInfo,
        TabMetadata as ProtobufTabMetadata, UserActionPayload as ProtobufUserActionPayload,
        WebServerStatusPayload as ProtobufWebServerStatusPayload, WebSharing as ProtobufWebSharing,
        *,
    },
    input_mode::InputMode as ProtobufInputMode,
    key::Key as ProtobufKey,
    style::{
        Style as ProtobufStyle, StyledText as ProtobufStyledText,
        StyledTextIndices as ProtobufStyledTextIndices,
    },
};
#[allow(hidden_glob_reexports)]
use crate::data::{
    ClickedPaneAction, ClickedTabAction, ClientId, ClientInfo, ContextMenuAction,
    ContextMenuContext, ContextMenuEntry, ContextMenuKind, CopyDestination, Direction, Event,
    EventType, FileMetadata, HiddenBars, HostTerminalThemeMode, InputMode, KeyModifier,
    KeyWithModifier, KeybindPresetInfo, KeybindPresetSource, KeybindPresetWithError, KeybindsVec,
    LayoutInfo, LayoutMetadata, ModeInfo, Mouse, NestedSessionEndReason, NestedSessionKeybinds,
    NestedSessionKeybindsError, NestedSessionKeybindsResponse, PaneContents, PaneId, PaneInfo,
    PaneManifest, PaneMetadata, PaneScrollbackResponse, PermissionStatus, PluginCapabilities,
    PluginInfo, PluginSettingsEntry, SelectedText, SessionInfo, SettingKey, Style, StyledText,
    TabInfo, TabMetadata, WebServerStatus, WebSharing,
};
#[allow(hidden_glob_reexports)]
use crate::data::{HostId, LiveViewRelease, MirrorClosedReason, MirrorState, PaneAddress};

use crate::errors::prelude::*;
use crate::input::actions::Action;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::convert::TryFrom;
use std::net::IpAddr;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

pub fn mouse_modifiers(protobuf_event: &ProtobufEvent) -> std::collections::BTreeSet<KeyModifier> {
    let mut modifiers = std::collections::BTreeSet::new();
    if let Some(event::Payload::MouseEventPayload(payload)) = protobuf_event.payload.as_ref() {
        if payload.shift {
            modifiers.insert(KeyModifier::Shift);
        }
        if payload.ctrl {
            modifiers.insert(KeyModifier::Ctrl);
        }
        if payload.alt {
            modifiers.insert(KeyModifier::Alt);
        }
    }
    modifiers
}

/// Converts a keybinding table into the protobuf form used wherever keybindings cross the
/// plugin boundary.
///
/// Anything that has no protobuf representation is dropped rather than failing the whole
/// table: an unrepresentable action costs only that action, an unrepresentable key only
/// that binding, and an unrepresentable mode only that mode. The reader
/// ([`keybinds_from_protobuf`]) drops on the same terms, so a table survives the trip
/// between builds that do not share every mode, key and action, minus whatever they do not
/// have in common.
pub fn keybinds_to_protobuf(keybinds: KeybindsVec) -> Vec<ProtobufInputModeKeybinds> {
    keybinds_ref_to_protobuf(&keybinds)
}

pub fn keybinds_ref_to_protobuf(keybinds: &KeybindsVec) -> Vec<ProtobufInputModeKeybinds> {
    let mut protobuf_keybinds: Vec<ProtobufInputModeKeybinds> = vec![];
    for (input_mode, input_mode_keybinds) in keybinds {
        let Ok(mode) = ProtobufInputMode::try_from(*input_mode) else {
            continue;
        };
        let mut key_binds: Vec<ProtobufKeyBind> = vec![];
        for (key, actions) in input_mode_keybinds {
            let Ok(protobuf_key) = ProtobufKey::try_from(key.clone()) else {
                continue;
            };
            let mut protobuf_actions: Vec<ProtobufAction> = vec![];
            for action in actions {
                if let Ok(protobuf_action) = action.clone().try_into() {
                    protobuf_actions.push(protobuf_action);
                }
            }
            key_binds.push(ProtobufKeyBind {
                key: Some(protobuf_key),
                action: protobuf_actions,
            });
        }
        protobuf_keybinds.push(ProtobufInputModeKeybinds {
            mode: mode as i32,
            key_bind: key_binds,
        });
    }
    protobuf_keybinds
}

pub fn event_to_protobuf_with_keybinds(
    event: Event,
    keybinds: Option<&KeybindsVec>,
) -> Result<ProtobufEvent, &'static str> {
    let mut protobuf_event: ProtobufEvent = event.try_into()?;
    if let (Some(keybinds), Some(event::Payload::ModeUpdatePayload(payload))) =
        (keybinds, protobuf_event.payload.as_mut())
    {
        payload.keybinds = keybinds_ref_to_protobuf(keybinds);
    }
    Ok(protobuf_event)
}

/// Converts a keybinding table back out of its protobuf form.
///
/// Anything that cannot be understood is dropped rather than failing the whole table: a
/// mode, key, or action a given build does not know about simply does not appear. This
/// keeps a table readable across builds that do not share every mode and action.
pub fn keybinds_from_protobuf(protobuf_keybinds: Vec<ProtobufInputModeKeybinds>) -> KeybindsVec {
    let mut keybinds = Vec::with_capacity(protobuf_keybinds.len());
    keybinds.extend(
        protobuf_keybinds
            .into_iter()
            .filter_map(|input_mode_keybinds| {
                let input_mode: InputMode = ProtobufInputMode::try_from(input_mode_keybinds.mode)
                    .ok()?
                    .try_into()
                    .ok()?;
                let mut key_binds = Vec::with_capacity(input_mode_keybinds.key_bind.len());
                key_binds.extend(
                    input_mode_keybinds
                        .key_bind
                        .into_iter()
                        .filter_map(|key_bind| {
                            let key: KeyWithModifier = key_bind.key?.try_into().ok()?;
                            let mut actions: Vec<Action> =
                                Vec::with_capacity(key_bind.action.len());
                            actions.extend(
                                key_bind
                                    .action
                                    .into_iter()
                                    .filter_map(|action| action.try_into().ok()),
                            );
                            Some((key, actions))
                        }),
                );
                Some((input_mode, key_binds))
            }),
    );
    keybinds
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct InitialKeybindsEventParts {
    #[prost(int32, tag = "1")]
    name: i32,
    #[prost(bytes = "vec", optional, tag = "38")]
    initial_keybinds_payload: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct InitialKeybindsPayloadParts {
    #[prost(bytes = "vec", repeated, tag = "1")]
    keybinds: Vec<Vec<u8>>,
}

fn initial_keybinds_from_protobuf_bytes(bytes: &[u8]) -> Option<Result<Event, &'static str>> {
    use prost::Message;
    let parts = InitialKeybindsEventParts::decode(bytes).ok()?;
    if parts.name != ProtobufEventType::InitialKeybinds as i32 {
        return None;
    }
    let payload = parts.initial_keybinds_payload?;
    let modes = match InitialKeybindsPayloadParts::decode(payload.as_slice()) {
        Ok(payload) => payload.keybinds,
        Err(_) => return Some(Err("Malformed payload for InitialKeybinds Event")),
    };
    drop(payload);
    let mut keybinds = Vec::with_capacity(modes.len());
    for mode_bytes in modes {
        match ProtobufInputModeKeybinds::decode(mode_bytes.as_slice()) {
            Ok(mode) => keybinds.extend(keybinds_from_protobuf(vec![mode])),
            Err(_) => return Some(Err("Malformed payload for InitialKeybinds Event")),
        }
    }
    Some(Ok(Event::InitialKeybinds(keybinds)))
}

pub fn plugin_event_from_protobuf_bytes(
    bytes: &[u8],
) -> Option<(Event, std::collections::BTreeSet<KeyModifier>)> {
    use prost::Message;
    let protobuf_event = ProtobufEvent::decode(bytes).ok()?;
    let modifiers = mouse_modifiers(&protobuf_event);
    match Event::try_from(protobuf_event) {
        Ok(event) => Some((event, modifiers)),
        Err(e) => {
            eprintln!("Skipping an event this plugin cannot read: {}", e);
            None
        },
    }
}

pub fn event_from_protobuf_bytes(bytes: &[u8]) -> Result<Event, &'static str> {
    use prost::Message;
    if let Some(event) = initial_keybinds_from_protobuf_bytes(bytes) {
        return event;
    }
    ProtobufEvent::decode(bytes)
        .map_err(|_| "Failed to decode event")?
        .try_into()
}

impl TryFrom<ProtobufEvent> for Event {
    type Error = &'static str;
    fn try_from(protobuf_event: ProtobufEvent) -> Result<Self, &'static str> {
        match ProtobufEventType::try_from(protobuf_event.name).ok() {
            Some(ProtobufEventType::ModeUpdate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::ModeUpdatePayload(protobuf_mode_update_payload)) => {
                    let mode_info: ModeInfo = protobuf_mode_update_payload.try_into()?;
                    Ok(Event::ModeUpdate(mode_info))
                },
                _ => Err("Malformed payload for the ModeUpdate Event"),
            },
            Some(ProtobufEventType::TabUpdate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::TabUpdatePayload(protobuf_tab_info_payload)) => {
                    let mut tab_infos: Vec<TabInfo> = vec![];
                    for protobuf_tab_info in protobuf_tab_info_payload.tab_info {
                        tab_infos.push(TabInfo::try_from(protobuf_tab_info)?);
                    }
                    Ok(Event::TabUpdate(tab_infos))
                },
                _ => Err("Malformed payload for the TabUpdate Event"),
            },
            Some(ProtobufEventType::PaneUpdate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::PaneUpdatePayload(protobuf_pane_update_payload)) => {
                    let mut pane_manifest: HashMap<usize, Vec<PaneInfo>> = HashMap::new();
                    for protobuf_pane_manifest in protobuf_pane_update_payload.pane_manifest {
                        let tab_index = protobuf_pane_manifest.tab_index as usize;
                        let mut panes = vec![];
                        for protobuf_pane_info in protobuf_pane_manifest.panes {
                            panes.push(protobuf_pane_info.try_into()?);
                        }
                        if pane_manifest.contains_key(&tab_index) {
                            return Err("Duplicate tab definition in pane manifest");
                        }
                        pane_manifest.insert(tab_index, panes);
                    }
                    Ok(Event::PaneUpdate(PaneManifest {
                        panes: pane_manifest,
                    }))
                },
                _ => Err("Malformed payload for the PaneUpdate Event"),
            },
            Some(ProtobufEventType::Key) => match protobuf_event.payload {
                Some(ProtobufEventPayload::KeyPayload(protobuf_key)) => {
                    Ok(Event::Key(protobuf_key.try_into()?))
                },
                _ => Err("Malformed payload for the Key Event"),
            },
            Some(ProtobufEventType::Mouse) => match protobuf_event.payload {
                Some(ProtobufEventPayload::MouseEventPayload(protobuf_mouse)) => {
                    Ok(Event::Mouse(protobuf_mouse.try_into()?))
                },
                _ => Err("Malformed payload for the Mouse Event"),
            },
            Some(ProtobufEventType::Timer) => match protobuf_event.payload {
                Some(ProtobufEventPayload::TimerPayload(seconds)) => {
                    Ok(Event::Timer(seconds as f64))
                },
                _ => Err("Malformed payload for the Timer Event"),
            },
            Some(ProtobufEventType::CopyToClipboard) => match protobuf_event.payload {
                Some(ProtobufEventPayload::CopyToClipboardPayload(copy_to_clipboard)) => {
                    let protobuf_copy_to_clipboard =
                        ProtobufCopyDestination::try_from(copy_to_clipboard)
                            .ok()
                            .ok_or("Malformed copy to clipboard payload")?;
                    Ok(Event::CopyToClipboard(
                        protobuf_copy_to_clipboard.try_into()?,
                    ))
                },
                _ => Err("Malformed payload for the Copy To Clipboard Event"),
            },
            Some(ProtobufEventType::SystemClipboardFailure) => match protobuf_event.payload {
                None => Ok(Event::SystemClipboardFailure),
                _ => Err("Malformed payload for the system clipboard failure Event"),
            },
            Some(ProtobufEventType::InputReceived) => match protobuf_event.payload {
                None => Ok(Event::InputReceived),
                _ => Err("Malformed payload for the input received Event"),
            },
            Some(ProtobufEventType::Visible) => match protobuf_event.payload {
                Some(ProtobufEventPayload::VisiblePayload(is_visible)) => {
                    Ok(Event::Visible(is_visible))
                },
                _ => Err("Malformed payload for the visible Event"),
            },
            Some(ProtobufEventType::CustomMessage) => match protobuf_event.payload {
                Some(ProtobufEventPayload::CustomMessagePayload(custom_message_payload)) => {
                    Ok(Event::CustomMessage(
                        custom_message_payload.message_name,
                        custom_message_payload.payload,
                    ))
                },
                _ => Err("Malformed payload for the custom message Event"),
            },
            Some(ProtobufEventType::FileSystemCreate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::FileListPayload(file_list_payload)) => {
                    let file_paths = file_list_payload
                        .paths
                        .iter()
                        .zip(file_list_payload.paths_metadata.iter())
                        .map(|(p, m)| (PathBuf::from(p), m.into()))
                        .collect();
                    Ok(Event::FileSystemCreate(file_paths))
                },
                _ => Err("Malformed payload for the file system create Event"),
            },
            Some(ProtobufEventType::FileSystemRead) => match protobuf_event.payload {
                Some(ProtobufEventPayload::FileListPayload(file_list_payload)) => {
                    let file_paths = file_list_payload
                        .paths
                        .iter()
                        .zip(file_list_payload.paths_metadata.iter())
                        .map(|(p, m)| (PathBuf::from(p), m.into()))
                        .collect();
                    Ok(Event::FileSystemRead(file_paths))
                },
                _ => Err("Malformed payload for the file system read Event"),
            },
            Some(ProtobufEventType::FileSystemUpdate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::FileListPayload(file_list_payload)) => {
                    let file_paths = file_list_payload
                        .paths
                        .iter()
                        .zip(file_list_payload.paths_metadata.iter())
                        .map(|(p, m)| (PathBuf::from(p), m.into()))
                        .collect();
                    Ok(Event::FileSystemUpdate(file_paths))
                },
                _ => Err("Malformed payload for the file system update Event"),
            },
            Some(ProtobufEventType::FileSystemDelete) => match protobuf_event.payload {
                Some(ProtobufEventPayload::FileListPayload(file_list_payload)) => {
                    let file_paths = file_list_payload
                        .paths
                        .iter()
                        .zip(file_list_payload.paths_metadata.iter())
                        .map(|(p, m)| (PathBuf::from(p), m.into()))
                        .collect();
                    Ok(Event::FileSystemDelete(file_paths))
                },
                _ => Err("Malformed payload for the file system delete Event"),
            },
            Some(ProtobufEventType::PermissionRequestResult) => match protobuf_event.payload {
                Some(ProtobufEventPayload::PermissionRequestResultPayload(payload)) => {
                    if payload.granted {
                        Ok(Event::PermissionRequestResult(PermissionStatus::Granted))
                    } else {
                        Ok(Event::PermissionRequestResult(PermissionStatus::Denied))
                    }
                },
                _ => Err("Malformed payload for the file system delete Event"),
            },
            Some(ProtobufEventType::SessionUpdate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::SessionUpdatePayload(
                    protobuf_session_update_payload,
                )) => {
                    let mut session_infos: Vec<SessionInfo> = vec![];
                    let mut resurrectable_sessions: Vec<(String, Duration)> = vec![];
                    for protobuf_session_info in protobuf_session_update_payload.session_manifests {
                        session_infos.push(SessionInfo::try_from(protobuf_session_info)?);
                    }
                    for protobuf_resurrectable_session in
                        protobuf_session_update_payload.resurrectable_sessions
                    {
                        resurrectable_sessions.push(protobuf_resurrectable_session.into());
                    }
                    Ok(Event::SessionUpdate(
                        session_infos,
                        resurrectable_sessions.into(),
                    ))
                },
                _ => Err("Malformed payload for the SessionUpdate Event"),
            },
            Some(ProtobufEventType::RunCommandResult) => match protobuf_event.payload {
                Some(ProtobufEventPayload::RunCommandResultPayload(run_command_result_payload)) => {
                    Ok(Event::RunCommandResult(
                        run_command_result_payload.exit_code,
                        run_command_result_payload.stdout,
                        run_command_result_payload.stderr,
                        run_command_result_payload
                            .context
                            .into_iter()
                            .map(|c_i| (c_i.name, c_i.value))
                            .collect(),
                    ))
                },
                _ => Err("Malformed payload for the RunCommandResult Event"),
            },
            Some(ProtobufEventType::WebRequestResult) => match protobuf_event.payload {
                Some(ProtobufEventPayload::WebRequestResultPayload(web_request_result_payload)) => {
                    Ok(Event::WebRequestResult(
                        web_request_result_payload.status as u16,
                        web_request_result_payload
                            .headers
                            .into_iter()
                            .map(|h| (h.name, h.value))
                            .collect(),
                        web_request_result_payload.body,
                        web_request_result_payload
                            .context
                            .into_iter()
                            .map(|c_i| (c_i.name, c_i.value))
                            .collect(),
                    ))
                },
                _ => Err("Malformed payload for the WebRequestResult Event"),
            },
            Some(ProtobufEventType::CommandPaneOpened) => match protobuf_event.payload {
                Some(ProtobufEventPayload::CommandPaneOpenedPayload(
                    command_pane_opened_payload,
                )) => Ok(Event::CommandPaneOpened(
                    command_pane_opened_payload.terminal_pane_id,
                    command_pane_opened_payload
                        .context
                        .into_iter()
                        .map(|c_i| (c_i.name, c_i.value))
                        .collect(),
                )),
                _ => Err("Malformed payload for the CommandPaneOpened Event"),
            },
            Some(ProtobufEventType::CommandPaneExited) => match protobuf_event.payload {
                Some(ProtobufEventPayload::CommandPaneExitedPayload(
                    command_pane_exited_payload,
                )) => Ok(Event::CommandPaneExited(
                    command_pane_exited_payload.terminal_pane_id,
                    command_pane_exited_payload.exit_code,
                    command_pane_exited_payload
                        .context
                        .into_iter()
                        .map(|c_i| (c_i.name, c_i.value))
                        .collect(),
                )),
                _ => Err("Malformed payload for the CommandPaneExited Event"),
            },
            Some(ProtobufEventType::PaneClosed) => match protobuf_event.payload {
                Some(ProtobufEventPayload::PaneClosedPayload(pane_closed_payload)) => {
                    let pane_id = pane_closed_payload
                        .pane_id
                        .ok_or("Malformed payload for the PaneClosed Event")?;
                    Ok(Event::PaneClosed(PaneId::try_from(pane_id)?))
                },
                _ => Err("Malformed payload for the PaneClosed Event"),
            },
            Some(ProtobufEventType::EditPaneOpened) => match protobuf_event.payload {
                Some(ProtobufEventPayload::EditPaneOpenedPayload(command_pane_opened_payload)) => {
                    Ok(Event::EditPaneOpened(
                        command_pane_opened_payload.terminal_pane_id,
                        command_pane_opened_payload
                            .context
                            .into_iter()
                            .map(|c_i| (c_i.name, c_i.value))
                            .collect(),
                    ))
                },
                _ => Err("Malformed payload for the EditPaneOpened Event"),
            },
            Some(ProtobufEventType::EditPaneExited) => match protobuf_event.payload {
                Some(ProtobufEventPayload::EditPaneExitedPayload(command_pane_exited_payload)) => {
                    Ok(Event::EditPaneExited(
                        command_pane_exited_payload.terminal_pane_id,
                        command_pane_exited_payload.exit_code,
                        command_pane_exited_payload
                            .context
                            .into_iter()
                            .map(|c_i| (c_i.name, c_i.value))
                            .collect(),
                    ))
                },
                _ => Err("Malformed payload for the EditPaneExited Event"),
            },
            Some(ProtobufEventType::CommandPaneReRun) => match protobuf_event.payload {
                Some(ProtobufEventPayload::CommandPaneRerunPayload(command_pane_rerun_payload)) => {
                    Ok(Event::CommandPaneReRun(
                        command_pane_rerun_payload.terminal_pane_id,
                        command_pane_rerun_payload
                            .context
                            .into_iter()
                            .map(|c_i| (c_i.name, c_i.value))
                            .collect(),
                    ))
                },
                _ => Err("Malformed payload for the CommandPaneReRun Event"),
            },
            Some(ProtobufEventType::FailedToWriteConfigToDisk) => match protobuf_event.payload {
                Some(ProtobufEventPayload::FailedToWriteConfigToDiskPayload(
                    failed_to_write_configuration_payload,
                )) => Ok(Event::FailedToWriteConfigToDisk(
                    failed_to_write_configuration_payload.file_path,
                )),
                _ => Err("Malformed payload for the FailedToWriteConfigToDisk Event"),
            },
            Some(ProtobufEventType::ListClients) => match protobuf_event.payload {
                Some(ProtobufEventPayload::ListClientsPayload(mut list_clients_payload)) => {
                    Ok(Event::ListClients(
                        list_clients_payload
                            .client_info
                            .drain(..)
                            .filter_map(|c| c.try_into().ok())
                            .collect(),
                    ))
                },
                _ => Err("Malformed payload for the FailedToWriteConfigToDisk Event"),
            },
            Some(ProtobufEventType::HostFolderChanged) => match protobuf_event.payload {
                Some(ProtobufEventPayload::HostFolderChangedPayload(
                    host_folder_changed_payload,
                )) => Ok(Event::HostFolderChanged(PathBuf::from(
                    host_folder_changed_payload.new_host_folder_path,
                ))),
                _ => Err("Malformed payload for the HostFolderChanged Event"),
            },
            Some(ProtobufEventType::FailedToChangeHostFolder) => match protobuf_event.payload {
                Some(ProtobufEventPayload::FailedToChangeHostFolderPayload(
                    failed_to_change_host_folder_payload,
                )) => Ok(Event::FailedToChangeHostFolder(
                    failed_to_change_host_folder_payload.error_message,
                )),
                _ => Err("Malformed payload for the FailedToChangeHostFolder Event"),
            },
            Some(ProtobufEventType::PastedText) => match protobuf_event.payload {
                Some(ProtobufEventPayload::PastedTextPayload(pasted_text_payload)) => {
                    Ok(Event::PastedText(pasted_text_payload.pasted_text))
                },
                _ => Err("Malformed payload for the PastedText Event"),
            },
            Some(ProtobufEventType::ConfigWasWrittenToDisk) => match protobuf_event.payload {
                None => Ok(Event::ConfigWasWrittenToDisk),
                _ => Err("Malformed payload for the ConfigWasWrittenToDisk Event"),
            },
            Some(ProtobufEventType::ConfigFileChangedSinceRead) => match protobuf_event.payload {
                None => Ok(Event::ConfigFileChangedSinceRead),
                _ => Err("Malformed payload for the ConfigFileChangedSinceRead Event"),
            },
            Some(ProtobufEventType::SessionSuggestions) => match protobuf_event.payload {
                Some(ProtobufEventPayload::SessionSuggestionsPayload(payload)) => {
                    Ok(Event::SessionSuggestions(payload.into()))
                },
                _ => Err("Malformed payload for the SessionSuggestions Event"),
            },
            Some(ProtobufEventType::SessionCountsUpdate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::SessionCountsUpdatePayload(payload)) => {
                    Ok(Event::SessionCountsUpdate(payload.into()))
                },
                _ => Err("Malformed payload for the SessionCountsUpdate Event"),
            },
            Some(ProtobufEventType::FolderSessionsUpdate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::FolderSessionsUpdatePayload(payload)) => {
                    Ok(Event::FolderSessionsUpdate(payload.into()))
                },
                _ => Err("Malformed payload for the FolderSessionsUpdate Event"),
            },
            Some(ProtobufEventType::TerminalCommandSubmitted) => match protobuf_event.payload {
                None => Ok(Event::TerminalCommandSubmitted),
                _ => Err("Malformed payload for the TerminalCommandSubmitted Event"),
            },
            Some(ProtobufEventType::SessionPreview) => match protobuf_event.payload {
                Some(ProtobufEventPayload::SessionPreviewPayload(payload)) => {
                    Ok(Event::SessionPreview(payload.into()))
                },
                _ => Err("Malformed payload for the SessionPreview Event"),
            },
            Some(ProtobufEventType::SavedSessionPreview) => match protobuf_event.payload {
                Some(ProtobufEventPayload::SavedSessionPreviewPayload(payload)) => {
                    Ok(Event::SavedSessionPreview(payload.into()))
                },
                _ => Err("Malformed payload for the SavedSessionPreview Event"),
            },
            Some(ProtobufEventType::PromptResult) => match protobuf_event.payload {
                Some(ProtobufEventPayload::PromptResultPayload(payload)) => {
                    let result = payload
                        .result
                        .ok_or("Malformed payload for the PromptResult Event")?
                        .try_into()?;
                    Ok(Event::PromptResult(payload.request_id, result))
                },
                _ => Err("Malformed payload for the PromptResult Event"),
            },
            Some(ProtobufEventType::WebServerStatus) => match protobuf_event.payload {
                Some(ProtobufEventPayload::WebServerStatusPayload(web_server_status)) => {
                    Ok(Event::WebServerStatus(web_server_status.try_into()?))
                },
                _ => Err("Malformed payload for the WebServerStatus Event"),
            },
            Some(ProtobufEventType::BeforeClose) => match protobuf_event.payload {
                None => Ok(Event::BeforeClose),
                _ => Err("Malformed payload for the BeforeClose Event"),
            },
            Some(ProtobufEventType::FailedToStartWebServer) => match protobuf_event.payload {
                Some(ProtobufEventPayload::FailedToStartWebServerPayload(
                    failed_to_start_web_server_payload,
                )) => Ok(Event::FailedToStartWebServer(
                    failed_to_start_web_server_payload.error,
                )),
                _ => Err("Malformed payload for the FailedToStartWebServer Event"),
            },
            Some(ProtobufEventType::InterceptedKeyPress) => match protobuf_event.payload {
                Some(ProtobufEventPayload::KeyPayload(protobuf_key)) => {
                    Ok(Event::InterceptedKeyPress(protobuf_key.try_into()?))
                },
                _ => Err("Malformed payload for the InterceptedKeyPress Event"),
            },
            Some(ProtobufEventType::PaneRenderReport) => match protobuf_event.payload {
                Some(ProtobufEventPayload::PaneRenderReportPayload(protobuf_payload)) => {
                    Ok(Event::PaneRenderReport(protobuf_payload.try_into()?))
                },
                _ => Err("Malformed payload for the PaneRenderReport Event"),
            },
            Some(ProtobufEventType::UserAction) => match protobuf_event.payload {
                Some(ProtobufEventPayload::UserActionPayload(protobuf_payload)) => {
                    let action: Action = protobuf_payload
                        .action
                        .ok_or("Missing action in UserAction payload")?
                        .try_into()
                        .map_err(|_| "Failed to convert Action in UserAction payload")?;
                    let client_id = protobuf_payload.client_id as ClientId;
                    let terminal_id = protobuf_payload.terminal_id;
                    let cli_client_id = protobuf_payload.cli_client_id.map(|id| id as ClientId);
                    Ok(Event::UserAction(
                        action,
                        client_id,
                        terminal_id,
                        cli_client_id,
                    ))
                },
                _ => Err("Malformed payload for the UserAction Event"),
            },
            Some(ProtobufEventType::ActionComplete) => match protobuf_event.payload {
                Some(ProtobufEventPayload::ActionCompletePayload(protobuf_payload)) => {
                    let action: Action = protobuf_payload
                        .action
                        .ok_or("Missing action in ActionComplete payload")?
                        .try_into()
                        .map_err(|_| "Failed to convert Action in ActionComplete payload")?;
                    let pane_id = protobuf_payload
                        .pane_id
                        .map(|id| id.try_into())
                        .transpose()
                        .map_err(|_| "Failed to convert PaneId in ActionComplete payload")?;
                    let context: BTreeMap<String, String> = protobuf_payload
                        .context
                        .into_iter()
                        .map(|item| (item.name, item.value))
                        .collect();
                    Ok(Event::ActionComplete(action, pane_id, context))
                },
                _ => Err("Malformed payload for the ActionComplete Event"),
            },
            Some(ProtobufEventType::GlobalAttentionUpdate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::GlobalAttentionUpdatePayload(payload)) => {
                    Ok(Event::GlobalAttentionUpdate(payload.try_into()?))
                },
                _ => Err("Malformed payload for the GlobalAttentionUpdate Event"),
            },
            Some(ProtobufEventType::SessionHistoryUpdate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::SessionHistoryUpdatePayload(payload)) => {
                    Ok(Event::SessionHistoryUpdate(payload.into()))
                },
                _ => Err("Malformed payload for the SessionHistoryUpdate Event"),
            },
            Some(ProtobufEventType::DesktopIntegration) => match protobuf_event.payload {
                Some(ProtobufEventPayload::DesktopIntegrationPayload(payload)) => {
                    Ok(Event::DesktopIntegration(payload))
                },
                _ => Err("Malformed payload for the DesktopIntegration Event"),
            },
            Some(ProtobufEventType::RemoteConnectionsUpdate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::RemoteConnectionsUpdatePayload(payload)) => {
                    crate::remote::RemoteConnections::from_json(&payload)
                        .map(Event::RemoteConnectionsUpdate)
                        .ok_or("Malformed payload for the RemoteConnectionsUpdate Event")
                },
                _ => Err("Malformed payload for the RemoteConnectionsUpdate Event"),
            },
            Some(ProtobufEventType::PluginSettingsEntries) => match protobuf_event.payload {
                Some(ProtobufEventPayload::PluginSettingsEntriesPayload(payload)) => {
                    Ok(Event::PluginSettingsEntries(
                        payload
                            .entries
                            .into_iter()
                            .map(|entry| PluginSettingsEntry {
                                plugin_id: entry.plugin_id,
                                title: entry.title,
                            })
                            .collect(),
                    ))
                },
                _ => Err("Malformed payload for the PluginSettingsEntries Event"),
            },
            Some(ProtobufEventType::Diagnostics) => match protobuf_event.payload {
                Some(ProtobufEventPayload::DiagnosticsPayload(report)) => {
                    Ok(Event::Diagnostics(report.try_into()?))
                },
                _ => Err("Malformed payload for the Diagnostics Event"),
            },
            Some(ProtobufEventType::PluginApiTrace) => match protobuf_event.payload {
                Some(ProtobufEventPayload::PluginApiTracePayload(batch)) => {
                    Ok(Event::PluginApiTrace(batch.into()))
                },
                _ => Err("Malformed payload for the PluginApiTrace Event"),
            },
            Some(ProtobufEventType::LiveViewStateChanged) => match protobuf_event.payload {
                Some(ProtobufEventPayload::LiveViewStateChangedPayload(payload)) => {
                    Ok(Event::LiveViewStateChanged {
                        target: payload.target.map(pane_address_from_protobuf).transpose()?,
                        state: mirror_state_from_protobuf(payload.state),
                        input_captured: payload.input_captured,
                        input_released_by: payload
                            .input_released_by
                            .map(live_view_release_from_protobuf)
                            .transpose()?,
                        resize_allowed: payload.resize_allowed,
                        view_only: payload.view_only,
                        pinned: payload.pinned,
                        source_size: payload.source_size.map(|size| crate::pane_size::Size {
                            cols: size.cols as usize,
                            rows: size.rows as usize,
                        }),
                        release_key: payload.release_key,
                    })
                },
                _ => Err("Malformed payload for the LiveViewStateChanged Event"),
            },
            Some(ProtobufEventType::PaneAttentionChanged) => match protobuf_event.payload {
                Some(ProtobufEventPayload::PaneAttentionChangedPayload(payload)) => {
                    let pane_id: PaneId = payload
                        .pane_id
                        .ok_or("Missing pane_id in PaneAttentionChanged payload")?
                        .try_into()
                        .map_err(|_| "Failed to convert PaneId in PaneAttentionChanged payload")?;
                    Ok(Event::PaneAttentionChanged(
                        pane_id,
                        payload.attention.map(|a| a.into()).unwrap_or_default(),
                    ))
                },
                _ => Err("Malformed payload for the PaneAttentionChanged Event"),
            },
            Some(ProtobufEventType::PromptShown) => match protobuf_event.payload {
                Some(ProtobufEventPayload::PromptShownPayload(payload)) => {
                    let pane_id: PaneId = payload
                        .pane_id
                        .ok_or("Missing pane_id in PromptShown payload")?
                        .try_into()
                        .map_err(|_| "Failed to convert PaneId in PromptShown payload")?;
                    Ok(Event::PromptShown(pane_id))
                },
                _ => Err("Malformed payload for the PromptShown Event"),
            },
            Some(ProtobufEventType::CommandStarted) => match protobuf_event.payload {
                Some(ProtobufEventPayload::CommandStartedPayload(payload)) => {
                    let pane_id: PaneId = payload
                        .pane_id
                        .ok_or("Missing pane_id in CommandStarted payload")?
                        .try_into()
                        .map_err(|_| "Failed to convert PaneId in CommandStarted payload")?;
                    Ok(Event::CommandStarted(
                        pane_id,
                        payload.command.map(|c| c.into()),
                    ))
                },
                _ => Err("Malformed payload for the CommandStarted Event"),
            },
            Some(ProtobufEventType::CommandFinished) => match protobuf_event.payload {
                Some(ProtobufEventPayload::CommandFinishedPayload(payload)) => {
                    let pane_id: PaneId = payload
                        .pane_id
                        .ok_or("Missing pane_id in CommandFinished payload")?
                        .try_into()
                        .map_err(|_| "Failed to convert PaneId in CommandFinished payload")?;
                    let outcome = payload
                        .outcome
                        .ok_or("Missing outcome in CommandFinished payload")?;
                    Ok(Event::CommandFinished(pane_id, outcome.into()))
                },
                _ => Err("Malformed payload for the CommandFinished Event"),
            },
            Some(ProtobufEventType::CwdChanged) => match protobuf_event.payload {
                Some(ProtobufEventPayload::CwdChangedPayload(protobuf_payload)) => {
                    let pane_id: PaneId = protobuf_payload
                        .pane_id
                        .ok_or("Missing pane_id in CwdChanged payload")?
                        .try_into()
                        .map_err(|_| "Failed to convert PaneId in CwdChanged payload")?;
                    let new_cwd = PathBuf::from(protobuf_payload.new_cwd);
                    let focused_client_ids: Vec<ClientId> = protobuf_payload
                        .focused_client_ids
                        .into_iter()
                        .map(|id| id as ClientId)
                        .collect();
                    Ok(Event::CwdChanged(pane_id, new_cwd, focused_client_ids))
                },
                _ => Err("Malformed payload for the CwdChanged Event"),
            },
            Some(ProtobufEventType::CommandChanged) => match protobuf_event.payload {
                Some(ProtobufEventPayload::CommandChangedPayload(p)) => {
                    let pane_id: PaneId = p
                        .pane_id
                        .ok_or("Missing pane_id in CommandChanged payload")?
                        .try_into()
                        .map_err(|_| "Failed to convert PaneId in CommandChanged payload")?;
                    let focused_client_ids: Vec<ClientId> = p
                        .focused_client_ids
                        .into_iter()
                        .map(|id| id as ClientId)
                        .collect();
                    Ok(Event::CommandChanged(
                        pane_id,
                        p.command,
                        p.is_foreground,
                        focused_client_ids,
                    ))
                },
                _ => Err("Malformed payload for the CommandChanged Event"),
            },
            Some(ProtobufEventType::AvailableLayoutInfo) => match protobuf_event.payload {
                Some(ProtobufEventPayload::AvailableLayoutInfoPayload(
                    available_layout_info_payload,
                )) => {
                    let mut available_layouts: Vec<LayoutInfo> = vec![];
                    let mut layouts_with_errors: Vec<crate::data::LayoutWithError> = vec![];

                    for protobuf_layout_info in available_layout_info_payload.available_layouts {
                        available_layouts.push(LayoutInfo::try_from(protobuf_layout_info)?);
                    }

                    for protobuf_error in available_layout_info_payload.layouts_with_errors {
                        layouts_with_errors
                            .push(crate::data::LayoutWithError::try_from(protobuf_error)?);
                    }

                    Ok(Event::AvailableLayoutInfo(
                        available_layouts,
                        layouts_with_errors,
                    ))
                },
                _ => Err("Malformed payload for the AvailableLayoutInfo Event"),
            },
            Some(ProtobufEventType::PluginConfigurationChanged) => match protobuf_event.payload {
                Some(ProtobufEventPayload::PluginConfigurationChangedPayload(payload)) => {
                    let configuration = payload
                        .configuration
                        .into_iter()
                        .map(|item| (item.name, item.value))
                        .collect();
                    Ok(Event::PluginConfigurationChanged(configuration))
                },
                _ => Err("Malformed payload for PluginConfigurationChanged Event"),
            },
            Some(ProtobufEventType::HighlightClicked) => match protobuf_event.payload {
                Some(ProtobufEventPayload::HighlightClickedPayload(p)) => {
                    let pane_id = p
                        .pane_id
                        .ok_or("Missing pane_id in HighlightClicked")?
                        .try_into()?;
                    let context = p
                        .context
                        .into_iter()
                        .map(|item| (item.name, item.value))
                        .collect();
                    Ok(Event::HighlightClicked {
                        pane_id,
                        pattern: p.pattern,
                        matched_string: p.matched_string,
                        context,
                    })
                },
                _ => Err("Malformed payload for HighlightClicked Event"),
            },
            Some(ProtobufEventType::NestedSessionModeUpdate) => match protobuf_event.payload {
                Some(ProtobufEventPayload::NestedSessionModeUpdatePayload(payload)) => {
                    let pane_id = payload
                        .pane_id
                        .ok_or("Malformed payload for the NestedSessionModeUpdate Event")?;
                    let mode: InputMode = ProtobufInputMode::try_from(payload.mode)
                        .map_err(|_| "Malformed InputMode in the NestedSessionModeUpdate Event")?
                        .try_into()?;
                    let base_mode = payload
                        .base_mode
                        .and_then(|base_mode| ProtobufInputMode::try_from(base_mode).ok())
                        .and_then(|base_mode| InputMode::try_from(base_mode).ok());
                    Ok(Event::NestedSessionModeUpdate {
                        pane_id: PaneId::try_from(pane_id)?,
                        session_path: payload.session_path,
                        mode,
                        base_mode,
                        keybinds_generation: payload.keybinds_generation,
                    })
                },
                _ => Err("Malformed payload for the NestedSessionModeUpdate Event"),
            },
            Some(ProtobufEventType::ContextMenu) => match protobuf_event.payload {
                Some(ProtobufEventPayload::ContextMenuPayload(payload)) => {
                    let kind = match ProtobufContextMenuKind::try_from(payload.kind) {
                        Ok(ProtobufContextMenuKind::Pane) => ContextMenuKind::Pane,
                        Ok(ProtobufContextMenuKind::PaneFrame) => ContextMenuKind::PaneFrame,
                        Ok(ProtobufContextMenuKind::Tab) => ContextMenuKind::Tab,
                        Ok(ProtobufContextMenuKind::Bar) => ContextMenuKind::Bar,
                        Err(_) => return Err("Unknown kind in the ContextMenu Event"),
                    };
                    let pane_id = match payload.pane_id {
                        Some(pane_id) => Some(PaneId::try_from(pane_id)?),
                        None => None,
                    };
                    let mut entries = vec![];
                    for entry in payload.entries {
                        if entry.is_separator {
                            entries.push(ContextMenuEntry::Separator);
                        } else {
                            let mut actions = vec![];
                            for action in entry.actions {
                                actions.push(ContextMenuAction::try_from(action)?);
                            }
                            entries.push(ContextMenuEntry::Item {
                                label: entry.label,
                                actions,
                                toggled_label: entry.toggled_label,
                            });
                        }
                    }
                    Ok(Event::ContextMenu(
                        ContextMenuContext {
                            kind,
                            pane_id,
                            pane_is_floating: payload.pane_is_floating,
                            tab_index: payload.tab_index.map(|t| t as usize),
                            tab_id: payload.tab_id.map(|t| t as usize),
                            tab_count: payload.tab_count as usize,
                            line: payload.line as usize,
                            column: payload.column as usize,
                            client_id: payload.client_id as ClientId,
                            paste_shortcut: payload.paste_shortcut,
                        },
                        entries,
                    ))
                },
                _ => Err("Malformed payload for the ContextMenu Event"),
            },
            Some(ProtobufEventType::AvailableKeybindPresets) => match protobuf_event.payload {
                Some(ProtobufEventPayload::AvailableKeybindPresetsPayload(payload)) => {
                    Ok(Event::AvailableKeybindPresets(
                        payload.presets.into_iter().map(Into::into).collect(),
                        payload
                            .presets_with_errors
                            .into_iter()
                            .map(Into::into)
                            .collect(),
                    ))
                },
                _ => Err("Malformed payload for the AvailableKeybindPresets Event"),
            },
            Some(ProtobufEventType::ConfigChangesDropped) => match protobuf_event.payload {
                Some(ProtobufEventPayload::ConfigChangesDroppedPayload(payload)) => {
                    Ok(Event::ConfigChangesDropped(
                        payload
                            .keys
                            .iter()
                            .filter_map(|key| SettingKey::from_id(key))
                            .collect(),
                    ))
                },
                _ => Err("Malformed payload for the ConfigChangesDropped Event"),
            },
            Some(ProtobufEventType::NestedSessionEnded) => match protobuf_event.payload {
                Some(ProtobufEventPayload::NestedSessionEndedPayload(payload)) => {
                    let pane_id = payload
                        .pane_id
                        .ok_or("Malformed payload for the NestedSessionEnded Event")?;
                    let reason = match ProtobufNestedSessionEndReason::try_from(payload.reason) {
                        Ok(ProtobufNestedSessionEndReason::NestedSessionExited) => {
                            NestedSessionEndReason::Exited
                        },
                        Ok(ProtobufNestedSessionEndReason::NestedSessionUnresponsive) => {
                            NestedSessionEndReason::Unresponsive
                        },
                        Err(_) => return Err("Unknown reason in the NestedSessionEnded Event"),
                    };
                    Ok(Event::NestedSessionEnded {
                        pane_id: PaneId::try_from(pane_id)?,
                        reason,
                    })
                },
                _ => Err("Malformed payload for the NestedSessionEnded Event"),
            },
            Some(ProtobufEventType::InitialKeybinds) => match protobuf_event.payload {
                Some(ProtobufEventPayload::InitialKeybindsPayload(p)) => {
                    Ok(Event::InitialKeybinds(keybinds_from_protobuf(p.keybinds)))
                },
                _ => Err("Malformed payload for InitialKeybinds Event"),
            },
            Some(ProtobufEventType::HostTerminalThemeChanged) => match protobuf_event.payload {
                Some(ProtobufEventPayload::HostTerminalThemeChangedPayload(p)) => {
                    let mode = ProtobufHostTerminalThemeIndication::try_from(p.mode)
                        .ok()
                        .ok_or("Unknown HostTerminalThemeIndication")?;
                    Ok(Event::HostTerminalThemeChanged(mode.into()))
                },
                _ => Err("Malformed payload for HostTerminalThemeChanged Event"),
            },
            Some(ProtobufEventType::SoftKeyboardVisibilityChanged) => {
                match protobuf_event.payload {
                    Some(ProtobufEventPayload::SoftKeyboardVisibilityChangedPayload(p)) => {
                        Ok(Event::SoftKeyboardVisibilityChanged(p.visible))
                    },
                    _ => Err("Malformed payload for SoftKeyboardVisibilityChanged Event"),
                }
            },
            Some(ProtobufEventType::HintText) => match protobuf_event.payload {
                Some(ProtobufEventPayload::HintTextPayload(p)) => {
                    let mut hint_text = BTreeMap::new();
                    for (width, styled_text) in p.hint_text {
                        hint_text.insert(width as usize, StyledText::from(styled_text));
                    }
                    Ok(Event::HintText(hint_text))
                },
                _ => Err("Malformed payload for HintText Event"),
            },
            Some(ProtobufEventType::ActivePaneScroll) => match protobuf_event.payload {
                Some(ProtobufEventPayload::ActivePaneScrollPayload(p)) => {
                    let scroll = match (p.position, p.length) {
                        (Some(position), Some(length)) => {
                            Some((position as usize, length as usize))
                        },
                        _ => None,
                    };
                    Ok(Event::ActivePaneScroll(scroll))
                },
                _ => Err("Malformed payload for ActivePaneScroll Event"),
            },
            None => Err("Unknown Protobuf Event"),
        }
    }
}

impl TryFrom<ProtobufClientInfo> for ClientInfo {
    type Error = &'static str;
    fn try_from(protobuf_client_info: ProtobufClientInfo) -> Result<Self, &'static str> {
        Ok(ClientInfo::new(
            protobuf_client_info.client_id as ClientId,
            protobuf_client_info
                .pane_id
                .ok_or("No pane id found")?
                .try_into()?,
            protobuf_client_info.running_command,
            protobuf_client_info.is_current_client,
        ))
    }
}

impl TryFrom<ClientInfo> for ProtobufClientInfo {
    type Error = &'static str;
    fn try_from(client_info: ClientInfo) -> Result<Self, &'static str> {
        Ok(ProtobufClientInfo {
            client_id: client_info.client_id as u32,
            pane_id: Some(client_info.pane_id.try_into()?),
            running_command: client_info.running_command,
            is_current_client: client_info.is_current_client,
        })
    }
}

impl TryFrom<Event> for ProtobufEvent {
    type Error = &'static str;
    fn try_from(event: Event) -> Result<Self, &'static str> {
        match event {
            Event::ModeUpdate(mode_info) => {
                let protobuf_mode_update_payload = mode_info.try_into()?;
                Ok(ProtobufEvent {
                    name: ProtobufEventType::ModeUpdate as i32,
                    payload: Some(event::Payload::ModeUpdatePayload(
                        protobuf_mode_update_payload,
                    )),
                })
            },
            Event::TabUpdate(tab_infos) => {
                let mut protobuf_tab_infos = vec![];
                for tab_info in tab_infos {
                    protobuf_tab_infos.push(tab_info.try_into()?);
                }
                let tab_update_payload = TabUpdatePayload {
                    tab_info: protobuf_tab_infos,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::TabUpdate as i32,
                    payload: Some(event::Payload::TabUpdatePayload(tab_update_payload)),
                })
            },
            Event::PaneUpdate(pane_manifest) => {
                let mut protobuf_pane_manifests = vec![];
                for (tab_index, pane_infos) in pane_manifest.panes {
                    let mut protobuf_pane_infos = vec![];
                    for pane_info in pane_infos {
                        protobuf_pane_infos.push(pane_info.try_into()?);
                    }
                    protobuf_pane_manifests.push(ProtobufPaneManifest {
                        tab_index: tab_index as u32,
                        panes: protobuf_pane_infos,
                    });
                }
                Ok(ProtobufEvent {
                    name: ProtobufEventType::PaneUpdate as i32,
                    payload: Some(event::Payload::PaneUpdatePayload(PaneUpdatePayload {
                        pane_manifest: protobuf_pane_manifests,
                    })),
                })
            },
            Event::Key(key) => Ok(ProtobufEvent {
                name: ProtobufEventType::Key as i32,
                payload: Some(event::Payload::KeyPayload(key.try_into()?)),
            }),
            Event::Mouse(mouse_event) => {
                let protobuf_mouse_payload = mouse_event.try_into()?;
                Ok(ProtobufEvent {
                    name: ProtobufEventType::Mouse as i32,
                    payload: Some(event::Payload::MouseEventPayload(protobuf_mouse_payload)),
                })
            },
            Event::MouseWithModifiers(mouse_event, modifiers) => {
                let mut protobuf_mouse_payload: MouseEventPayload = mouse_event.try_into()?;
                protobuf_mouse_payload.shift = modifiers.contains(&KeyModifier::Shift);
                protobuf_mouse_payload.ctrl = modifiers.contains(&KeyModifier::Ctrl);
                protobuf_mouse_payload.alt = modifiers.contains(&KeyModifier::Alt);
                Ok(ProtobufEvent {
                    name: ProtobufEventType::Mouse as i32,
                    payload: Some(event::Payload::MouseEventPayload(protobuf_mouse_payload)),
                })
            },
            Event::Timer(seconds) => Ok(ProtobufEvent {
                name: ProtobufEventType::Timer as i32,
                payload: Some(event::Payload::TimerPayload(seconds as f32)),
            }),
            Event::CopyToClipboard(clipboard_destination) => {
                let protobuf_copy_destination: ProtobufCopyDestination =
                    clipboard_destination.try_into()?;
                Ok(ProtobufEvent {
                    name: ProtobufEventType::CopyToClipboard as i32,
                    payload: Some(event::Payload::CopyToClipboardPayload(
                        protobuf_copy_destination as i32,
                    )),
                })
            },
            Event::SystemClipboardFailure => Ok(ProtobufEvent {
                name: ProtobufEventType::SystemClipboardFailure as i32,
                payload: None,
            }),
            Event::InputReceived => Ok(ProtobufEvent {
                name: ProtobufEventType::InputReceived as i32,
                payload: None,
            }),
            Event::Visible(is_visible) => Ok(ProtobufEvent {
                name: ProtobufEventType::Visible as i32,
                payload: Some(event::Payload::VisiblePayload(is_visible)),
            }),
            Event::CustomMessage(message, payload) => Ok(ProtobufEvent {
                name: ProtobufEventType::CustomMessage as i32,
                payload: Some(event::Payload::CustomMessagePayload(CustomMessagePayload {
                    message_name: message,
                    payload,
                })),
            }),
            Event::FileSystemCreate(event_paths) => {
                let mut paths = vec![];
                let mut paths_metadata = vec![];
                for (path, path_metadata) in event_paths {
                    paths.push(path.display().to_string());
                    paths_metadata.push(path_metadata.into());
                }
                let file_list_payload = FileListPayload {
                    paths,
                    paths_metadata,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::FileSystemCreate as i32,
                    payload: Some(event::Payload::FileListPayload(file_list_payload)),
                })
            },
            Event::FileSystemRead(event_paths) => {
                let mut paths = vec![];
                let mut paths_metadata = vec![];
                for (path, path_metadata) in event_paths {
                    paths.push(path.display().to_string());
                    paths_metadata.push(path_metadata.into());
                }
                let file_list_payload = FileListPayload {
                    paths,
                    paths_metadata,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::FileSystemRead as i32,
                    payload: Some(event::Payload::FileListPayload(file_list_payload)),
                })
            },
            Event::FileSystemUpdate(event_paths) => {
                let mut paths = vec![];
                let mut paths_metadata = vec![];
                for (path, path_metadata) in event_paths {
                    paths.push(path.display().to_string());
                    paths_metadata.push(path_metadata.into());
                }
                let file_list_payload = FileListPayload {
                    paths,
                    paths_metadata,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::FileSystemUpdate as i32,
                    payload: Some(event::Payload::FileListPayload(file_list_payload)),
                })
            },
            Event::FileSystemDelete(event_paths) => {
                let mut paths = vec![];
                let mut paths_metadata = vec![];
                for (path, path_metadata) in event_paths {
                    paths.push(path.display().to_string());
                    paths_metadata.push(path_metadata.into());
                }
                let file_list_payload = FileListPayload {
                    paths,
                    paths_metadata,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::FileSystemDelete as i32,
                    payload: Some(event::Payload::FileListPayload(file_list_payload)),
                })
            },
            Event::PermissionRequestResult(permission_status) => {
                let granted = match permission_status {
                    PermissionStatus::Granted => true,
                    PermissionStatus::Denied => false,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::PermissionRequestResult as i32,
                    payload: Some(event::Payload::PermissionRequestResultPayload(
                        PermissionRequestResultPayload { granted },
                    )),
                })
            },
            Event::SessionUpdate(session_infos, resurrectable_sessions) => {
                let mut protobuf_session_manifests = vec![];
                for session_info in session_infos {
                    protobuf_session_manifests.push(session_info.try_into()?);
                }
                let mut protobuf_resurrectable_sessions = vec![];
                for resurrectable_session in resurrectable_sessions {
                    protobuf_resurrectable_sessions.push(resurrectable_session.into());
                }
                let session_update_payload = SessionUpdatePayload {
                    session_manifests: protobuf_session_manifests,
                    resurrectable_sessions: protobuf_resurrectable_sessions,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::SessionUpdate as i32,
                    payload: Some(event::Payload::SessionUpdatePayload(session_update_payload)),
                })
            },
            Event::RunCommandResult(exit_code, stdout, stderr, context) => {
                let run_command_result_payload = RunCommandResultPayload {
                    exit_code,
                    stdout,
                    stderr,
                    context: context
                        .into_iter()
                        .map(|(name, value)| ContextItem { name, value })
                        .collect(),
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::RunCommandResult as i32,
                    payload: Some(event::Payload::RunCommandResultPayload(
                        run_command_result_payload,
                    )),
                })
            },
            Event::WebRequestResult(status, headers, body, context) => {
                let web_request_result_payload = WebRequestResultPayload {
                    status: status as i32,
                    headers: headers
                        .into_iter()
                        .map(|(name, value)| Header { name, value })
                        .collect(),
                    body,
                    context: context
                        .into_iter()
                        .map(|(name, value)| ContextItem { name, value })
                        .collect(),
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::WebRequestResult as i32,
                    payload: Some(event::Payload::WebRequestResultPayload(
                        web_request_result_payload,
                    )),
                })
            },
            Event::CommandPaneOpened(terminal_pane_id, context) => {
                let command_pane_opened_payload = CommandPaneOpenedPayload {
                    terminal_pane_id,
                    context: context
                        .into_iter()
                        .map(|(name, value)| ContextItem { name, value })
                        .collect(),
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::CommandPaneOpened as i32,
                    payload: Some(event::Payload::CommandPaneOpenedPayload(
                        command_pane_opened_payload,
                    )),
                })
            },
            Event::CommandPaneExited(terminal_pane_id, exit_code, context) => {
                let command_pane_exited_payload = CommandPaneExitedPayload {
                    terminal_pane_id,
                    exit_code,
                    context: context
                        .into_iter()
                        .map(|(name, value)| ContextItem { name, value })
                        .collect(),
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::CommandPaneExited as i32,
                    payload: Some(event::Payload::CommandPaneExitedPayload(
                        command_pane_exited_payload,
                    )),
                })
            },
            Event::PaneClosed(pane_id) => Ok(ProtobufEvent {
                name: ProtobufEventType::PaneClosed as i32,
                payload: Some(event::Payload::PaneClosedPayload(PaneClosedPayload {
                    pane_id: Some(pane_id.try_into()?),
                })),
            }),
            Event::EditPaneOpened(terminal_pane_id, context) => {
                let command_pane_opened_payload = EditPaneOpenedPayload {
                    terminal_pane_id,
                    context: context
                        .into_iter()
                        .map(|(name, value)| ContextItem { name, value })
                        .collect(),
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::EditPaneOpened as i32,
                    payload: Some(event::Payload::EditPaneOpenedPayload(
                        command_pane_opened_payload,
                    )),
                })
            },
            Event::EditPaneExited(terminal_pane_id, exit_code, context) => {
                let command_pane_exited_payload = EditPaneExitedPayload {
                    terminal_pane_id,
                    exit_code,
                    context: context
                        .into_iter()
                        .map(|(name, value)| ContextItem { name, value })
                        .collect(),
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::EditPaneExited as i32,
                    payload: Some(event::Payload::EditPaneExitedPayload(
                        command_pane_exited_payload,
                    )),
                })
            },
            Event::CommandPaneReRun(terminal_pane_id, context) => {
                let command_pane_rerun_payload = CommandPaneReRunPayload {
                    terminal_pane_id,
                    context: context
                        .into_iter()
                        .map(|(name, value)| ContextItem { name, value })
                        .collect(),
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::CommandPaneReRun as i32,
                    payload: Some(event::Payload::CommandPaneRerunPayload(
                        command_pane_rerun_payload,
                    )),
                })
            },
            Event::FailedToWriteConfigToDisk(file_path) => Ok(ProtobufEvent {
                name: ProtobufEventType::FailedToWriteConfigToDisk as i32,
                payload: Some(event::Payload::FailedToWriteConfigToDiskPayload(
                    FailedToWriteConfigToDiskPayload { file_path },
                )),
            }),
            Event::ListClients(mut client_info_list) => Ok(ProtobufEvent {
                name: ProtobufEventType::ListClients as i32,
                payload: Some(event::Payload::ListClientsPayload(ListClientsPayload {
                    client_info: client_info_list
                        .drain(..)
                        .filter_map(|c| c.try_into().ok())
                        .collect(),
                })),
            }),
            Event::HostFolderChanged(new_host_folder_path) => Ok(ProtobufEvent {
                name: ProtobufEventType::HostFolderChanged as i32,
                payload: Some(event::Payload::HostFolderChangedPayload(
                    HostFolderChangedPayload {
                        new_host_folder_path: new_host_folder_path.display().to_string(),
                    },
                )),
            }),
            Event::FailedToChangeHostFolder(error_message) => Ok(ProtobufEvent {
                name: ProtobufEventType::FailedToChangeHostFolder as i32,
                payload: Some(event::Payload::FailedToChangeHostFolderPayload(
                    FailedToChangeHostFolderPayload { error_message },
                )),
            }),
            Event::PastedText(pasted_text) => Ok(ProtobufEvent {
                name: ProtobufEventType::PastedText as i32,
                payload: Some(event::Payload::PastedTextPayload(PastedTextPayload {
                    pasted_text,
                })),
            }),
            Event::ConfigWasWrittenToDisk => Ok(ProtobufEvent {
                name: ProtobufEventType::ConfigWasWrittenToDisk as i32,
                payload: None,
            }),
            Event::ConfigFileChangedSinceRead => Ok(ProtobufEvent {
                name: ProtobufEventType::ConfigFileChangedSinceRead as i32,
                payload: None,
            }),
            Event::SessionSuggestions(suggestions) => Ok(ProtobufEvent {
                name: ProtobufEventType::SessionSuggestions as i32,
                payload: Some(event::Payload::SessionSuggestionsPayload(
                    suggestions.into(),
                )),
            }),
            Event::SessionCountsUpdate(counts) => Ok(ProtobufEvent {
                name: ProtobufEventType::SessionCountsUpdate as i32,
                payload: Some(event::Payload::SessionCountsUpdatePayload(counts.into())),
            }),
            Event::FolderSessionsUpdate(folder_sessions) => Ok(ProtobufEvent {
                name: ProtobufEventType::FolderSessionsUpdate as i32,
                payload: Some(event::Payload::FolderSessionsUpdatePayload(
                    folder_sessions.into(),
                )),
            }),
            Event::TerminalCommandSubmitted => Ok(ProtobufEvent {
                name: ProtobufEventType::TerminalCommandSubmitted as i32,
                payload: None,
            }),
            Event::SessionPreview(preview) => Ok(ProtobufEvent {
                name: ProtobufEventType::SessionPreview as i32,
                payload: Some(event::Payload::SessionPreviewPayload(preview.into())),
            }),
            Event::SavedSessionPreview(preview) => Ok(ProtobufEvent {
                name: ProtobufEventType::SavedSessionPreview as i32,
                payload: Some(event::Payload::SavedSessionPreviewPayload(preview.into())),
            }),
            Event::PromptResult(request_id, result) => Ok(ProtobufEvent {
                name: ProtobufEventType::PromptResult as i32,
                payload: Some(event::Payload::PromptResultPayload(
                    ProtobufPromptResultPayload {
                        request_id,
                        result: Some(result.into()),
                    },
                )),
            }),
            Event::WebServerStatus(web_server_status) => Ok(ProtobufEvent {
                name: ProtobufEventType::WebServerStatus as i32,
                payload: Some(event::Payload::WebServerStatusPayload(
                    ProtobufWebServerStatusPayload::try_from(web_server_status)?,
                )),
            }),
            Event::BeforeClose => Ok(ProtobufEvent {
                name: ProtobufEventType::BeforeClose as i32,
                payload: None,
            }),
            Event::FailedToStartWebServer(error) => Ok(ProtobufEvent {
                name: ProtobufEventType::FailedToStartWebServer as i32,
                payload: Some(event::Payload::FailedToStartWebServerPayload(
                    FailedToStartWebServerPayload { error },
                )),
            }),
            Event::InterceptedKeyPress(key) => Ok(ProtobufEvent {
                name: ProtobufEventType::InterceptedKeyPress as i32,
                payload: Some(event::Payload::KeyPayload(key.try_into()?)),
            }),
            Event::PaneRenderReport(pane_contents_map) => Ok(ProtobufEvent {
                name: ProtobufEventType::PaneRenderReport as i32,
                payload: Some(event::Payload::PaneRenderReportPayload(
                    pane_contents_map.try_into()?,
                )),
            }),
            Event::UserAction(action, client_id, terminal_id, cli_client_id) => {
                let protobuf_action: ProtobufAction = action
                    .try_into()
                    .map_err(|_| "Failed to convert Action to protobuf")?;
                let protobuf_payload = ProtobufUserActionPayload {
                    action: Some(protobuf_action),
                    client_id: client_id as u32,
                    terminal_id,
                    cli_client_id: cli_client_id.map(|id| id as u32),
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::UserAction as i32,
                    payload: Some(event::Payload::UserActionPayload(protobuf_payload)),
                })
            },
            Event::ActionComplete(action, pane_id, context) => {
                let protobuf_action = action.try_into()?;
                let protobuf_pane_id = pane_id.map(|id| id.try_into()).transpose()?;
                let context_items: Vec<ProtobufContextItem> = context
                    .into_iter()
                    .map(|(name, value)| ProtobufContextItem { name, value })
                    .collect();
                let action_complete_payload = ProtobufActionCompletePayload {
                    action: Some(protobuf_action),
                    pane_id: protobuf_pane_id,
                    context: context_items,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::ActionComplete as i32,
                    payload: Some(event::Payload::ActionCompletePayload(
                        action_complete_payload,
                    )),
                })
            },
            Event::GlobalAttentionUpdate(global) => Ok(ProtobufEvent {
                name: ProtobufEventType::GlobalAttentionUpdate as i32,
                payload: Some(event::Payload::GlobalAttentionUpdatePayload(
                    global.try_into()?,
                )),
            }),
            Event::SessionHistoryUpdate(info) => Ok(ProtobufEvent {
                name: ProtobufEventType::SessionHistoryUpdate as i32,
                payload: Some(event::Payload::SessionHistoryUpdatePayload(info.into())),
            }),
            Event::DesktopIntegration(payload) => Ok(ProtobufEvent {
                name: ProtobufEventType::DesktopIntegration as i32,
                payload: Some(event::Payload::DesktopIntegrationPayload(payload)),
            }),
            Event::RemoteConnectionsUpdate(connections) => Ok(ProtobufEvent {
                name: ProtobufEventType::RemoteConnectionsUpdate as i32,
                payload: Some(event::Payload::RemoteConnectionsUpdatePayload(
                    connections.to_json(),
                )),
            }),
            Event::PluginSettingsEntries(entries) => Ok(ProtobufEvent {
                name: ProtobufEventType::PluginSettingsEntries as i32,
                payload: Some(event::Payload::PluginSettingsEntriesPayload(
                    ProtobufPluginSettingsEntriesPayload {
                        entries: entries
                            .into_iter()
                            .map(|entry| ProtobufPluginSettingsEntry {
                                plugin_id: entry.plugin_id,
                                title: entry.title,
                            })
                            .collect(),
                    },
                )),
            }),
            Event::Diagnostics(report) => Ok(ProtobufEvent {
                name: ProtobufEventType::Diagnostics as i32,
                payload: Some(event::Payload::DiagnosticsPayload(report.into())),
            }),
            Event::PluginApiTrace(batch) => Ok(ProtobufEvent {
                name: ProtobufEventType::PluginApiTrace as i32,
                payload: Some(event::Payload::PluginApiTracePayload(batch.into())),
            }),
            Event::LiveViewStateChanged {
                target,
                state,
                input_captured,
                input_released_by,
                resize_allowed,
                view_only,
                pinned,
                source_size,
                release_key,
            } => Ok(ProtobufEvent {
                name: ProtobufEventType::LiveViewStateChanged as i32,
                payload: Some(event::Payload::LiveViewStateChangedPayload(
                    ProtobufLiveViewStateChangedPayload {
                        target: target.map(pane_address_to_protobuf).transpose()?,
                        state: Some(mirror_state_to_protobuf(state)),
                        input_captured,
                        input_released_by: input_released_by
                            .map(|release| live_view_release_to_protobuf(release) as i32),
                        resize_allowed,
                        view_only,
                        pinned,
                        source_size: source_size.map(|size| ProtobufLiveViewSize {
                            cols: size.cols.min(u32::MAX as usize) as u32,
                            rows: size.rows.min(u32::MAX as usize) as u32,
                        }),
                        release_key,
                    },
                )),
            }),
            Event::PaneAttentionChanged(pane_id, attention) => {
                let protobuf_pane_id: ProtobufPaneId = pane_id.try_into()?;
                Ok(ProtobufEvent {
                    name: ProtobufEventType::PaneAttentionChanged as i32,
                    payload: Some(event::Payload::PaneAttentionChangedPayload(
                        PaneAttentionChangedPayload {
                            pane_id: Some(protobuf_pane_id),
                            attention: Some(attention.into()),
                        },
                    )),
                })
            },
            Event::PromptShown(pane_id) => {
                let protobuf_pane_id: ProtobufPaneId = pane_id.try_into()?;
                Ok(ProtobufEvent {
                    name: ProtobufEventType::PromptShown as i32,
                    payload: Some(event::Payload::PromptShownPayload(PromptShownPayload {
                        pane_id: Some(protobuf_pane_id),
                    })),
                })
            },
            Event::CommandStarted(pane_id, command) => {
                let protobuf_pane_id: ProtobufPaneId = pane_id.try_into()?;
                Ok(ProtobufEvent {
                    name: ProtobufEventType::CommandStarted as i32,
                    payload: Some(event::Payload::CommandStartedPayload(
                        CommandStartedPayload {
                            pane_id: Some(protobuf_pane_id),
                            command: command.map(|c| c.into()),
                        },
                    )),
                })
            },
            Event::CommandFinished(pane_id, outcome) => {
                let protobuf_pane_id: ProtobufPaneId = pane_id.try_into()?;
                Ok(ProtobufEvent {
                    name: ProtobufEventType::CommandFinished as i32,
                    payload: Some(event::Payload::CommandFinishedPayload(
                        CommandFinishedPayload {
                            pane_id: Some(protobuf_pane_id),
                            outcome: Some(outcome.into()),
                        },
                    )),
                })
            },
            Event::CwdChanged(pane_id, new_cwd, focused_client_ids) => {
                let protobuf_pane_id: ProtobufPaneId = pane_id.try_into()?;
                let new_cwd_string = new_cwd
                    .to_str()
                    .ok_or("Failed to convert PathBuf to string")?
                    .to_string();
                let focused_client_ids_u32: Vec<u32> =
                    focused_client_ids.into_iter().map(|id| id as u32).collect();
                let cwd_changed_payload = ProtobufCwdChangedPayload {
                    pane_id: Some(protobuf_pane_id),
                    new_cwd: new_cwd_string,
                    focused_client_ids: focused_client_ids_u32,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::CwdChanged as i32,
                    payload: Some(event::Payload::CwdChangedPayload(cwd_changed_payload)),
                })
            },
            Event::CommandChanged(pane_id, command, is_foreground, focused_client_ids) => {
                let protobuf_pane_id: ProtobufPaneId = pane_id.try_into()?;
                let focused_client_ids_u32: Vec<u32> =
                    focused_client_ids.into_iter().map(|id| id as u32).collect();
                let payload = ProtobufCommandChangedPayload {
                    pane_id: Some(protobuf_pane_id),
                    command,
                    is_foreground,
                    focused_client_ids: focused_client_ids_u32,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::CommandChanged as i32,
                    payload: Some(event::Payload::CommandChangedPayload(payload)),
                })
            },
            Event::AvailableLayoutInfo(available_layouts, layouts_with_errors) => {
                let mut protobuf_available_layouts = vec![];
                let mut protobuf_layouts_with_errors = vec![];

                for layout_info in available_layouts {
                    protobuf_available_layouts.push(layout_info.try_into()?);
                }

                for layout_error in layouts_with_errors {
                    protobuf_layouts_with_errors.push(layout_error.try_into()?);
                }

                let available_layout_info_payload = ProtobufAvailableLayoutInfoPayload {
                    available_layouts: protobuf_available_layouts,
                    layouts_with_errors: protobuf_layouts_with_errors,
                };

                Ok(ProtobufEvent {
                    name: ProtobufEventType::AvailableLayoutInfo as i32,
                    payload: Some(event::Payload::AvailableLayoutInfoPayload(
                        available_layout_info_payload,
                    )),
                })
            },
            Event::PluginConfigurationChanged(configuration) => {
                let configuration_items: Vec<ProtobufContextItem> = configuration
                    .into_iter()
                    .map(|(name, value)| ProtobufContextItem { name, value })
                    .collect();

                let payload = ProtobufPluginConfigurationChangedPayload {
                    configuration: configuration_items,
                };

                Ok(ProtobufEvent {
                    name: ProtobufEventType::PluginConfigurationChanged as i32,
                    payload: Some(event::Payload::PluginConfigurationChangedPayload(payload)),
                })
            },
            Event::HighlightClicked {
                pane_id,
                pattern,
                matched_string,
                context,
            } => Ok(ProtobufEvent {
                name: ProtobufEventType::HighlightClicked as i32,
                payload: Some(event::Payload::HighlightClickedPayload(
                    HighlightClickedPayload {
                        pane_id: pane_id.try_into().ok(),
                        pattern,
                        matched_string,
                        context: context
                            .into_iter()
                            .map(|(name, value)| ProtobufContextItem { name, value })
                            .collect(),
                    },
                )),
            }),
            Event::HostTerminalThemeChanged(mode) => {
                let proto_mode: ProtobufHostTerminalThemeIndication = mode.into();
                let payload = ProtobufHostTerminalThemeChangedPayload {
                    mode: proto_mode as i32,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::HostTerminalThemeChanged as i32,
                    payload: Some(event::Payload::HostTerminalThemeChangedPayload(payload)),
                })
            },
            Event::SoftKeyboardVisibilityChanged(visible) => {
                let payload = ProtobufSoftKeyboardVisibilityChangedPayload { visible };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::SoftKeyboardVisibilityChanged as i32,
                    payload: Some(event::Payload::SoftKeyboardVisibilityChangedPayload(
                        payload,
                    )),
                })
            },
            Event::HintText(hint_text) => {
                let mut proto_hint_text = HashMap::new();
                for (width, styled_text) in hint_text {
                    proto_hint_text.insert(width as u32, ProtobufStyledText::from(styled_text));
                }
                let payload = ProtobufHintTextPayload {
                    hint_text: proto_hint_text,
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::HintText as i32,
                    payload: Some(event::Payload::HintTextPayload(payload)),
                })
            },
            Event::ActivePaneScroll(scroll) => {
                let payload = match scroll {
                    Some((position, length)) => ProtobufActivePaneScrollPayload {
                        position: Some(position as u32),
                        length: Some(length as u32),
                    },
                    None => ProtobufActivePaneScrollPayload {
                        position: None,
                        length: None,
                    },
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::ActivePaneScroll as i32,
                    payload: Some(event::Payload::ActivePaneScrollPayload(payload)),
                })
            },
            Event::NestedSessionModeUpdate {
                pane_id,
                session_path,
                mode,
                base_mode,
                keybinds_generation,
            } => {
                let protobuf_mode: ProtobufInputMode = mode.try_into()?;
                let protobuf_base_mode = base_mode
                    .map(ProtobufInputMode::try_from)
                    .transpose()?
                    .map(|base_mode| base_mode as i32);
                Ok(ProtobufEvent {
                    name: ProtobufEventType::NestedSessionModeUpdate as i32,
                    payload: Some(event::Payload::NestedSessionModeUpdatePayload(
                        NestedSessionModeUpdatePayload {
                            pane_id: Some(pane_id.try_into()?),
                            session_path,
                            mode: protobuf_mode as i32,
                            base_mode: protobuf_base_mode,
                            keybinds_generation,
                        },
                    )),
                })
            },
            Event::NestedSessionEnded { pane_id, reason } => {
                let protobuf_reason = match reason {
                    NestedSessionEndReason::Exited => {
                        ProtobufNestedSessionEndReason::NestedSessionExited
                    },
                    NestedSessionEndReason::Unresponsive => {
                        ProtobufNestedSessionEndReason::NestedSessionUnresponsive
                    },
                };
                Ok(ProtobufEvent {
                    name: ProtobufEventType::NestedSessionEnded as i32,
                    payload: Some(event::Payload::NestedSessionEndedPayload(
                        NestedSessionEndedPayload {
                            pane_id: Some(pane_id.try_into()?),
                            reason: protobuf_reason as i32,
                        },
                    )),
                })
            },
            Event::ContextMenu(context, entries) => {
                let kind = match context.kind {
                    ContextMenuKind::Pane => ProtobufContextMenuKind::Pane,
                    ContextMenuKind::PaneFrame => ProtobufContextMenuKind::PaneFrame,
                    ContextMenuKind::Tab => ProtobufContextMenuKind::Tab,
                    ContextMenuKind::Bar => ProtobufContextMenuKind::Bar,
                };
                let pane_id = match context.pane_id {
                    Some(pane_id) => Some(pane_id.try_into()?),
                    None => None,
                };
                let mut protobuf_entries = vec![];
                for entry in entries {
                    match entry {
                        ContextMenuEntry::Separator => {
                            protobuf_entries.push(ProtobufContextMenuEntry {
                                is_separator: true,
                                label: String::new(),
                                actions: vec![],
                                toggled_label: None,
                            });
                        },
                        ContextMenuEntry::Item {
                            label,
                            actions,
                            toggled_label,
                        } => {
                            let mut protobuf_actions = vec![];
                            for action in actions {
                                protobuf_actions.push(ProtobufContextMenuAction::try_from(action)?);
                            }
                            protobuf_entries.push(ProtobufContextMenuEntry {
                                is_separator: false,
                                label,
                                actions: protobuf_actions,
                                toggled_label,
                            });
                        },
                    }
                }
                Ok(ProtobufEvent {
                    name: ProtobufEventType::ContextMenu as i32,
                    payload: Some(event::Payload::ContextMenuPayload(
                        ProtobufContextMenuPayload {
                            kind: kind as i32,
                            pane_id,
                            pane_is_floating: context.pane_is_floating,
                            tab_index: context.tab_index.map(|t| t as u32),
                            tab_id: context.tab_id.map(|t| t as u32),
                            tab_count: context.tab_count as u32,
                            line: context.line as u32,
                            column: context.column as u32,
                            client_id: context.client_id as u32,
                            entries: protobuf_entries,
                            paste_shortcut: context.paste_shortcut,
                        },
                    )),
                })
            },
            Event::AvailableKeybindPresets(presets, errors) => Ok(ProtobufEvent {
                name: ProtobufEventType::AvailableKeybindPresets as i32,
                payload: Some(event::Payload::AvailableKeybindPresetsPayload(
                    ProtobufAvailableKeybindPresetsPayload {
                        presets: presets.into_iter().map(Into::into).collect(),
                        presets_with_errors: errors.into_iter().map(Into::into).collect(),
                    },
                )),
            }),
            Event::ConfigChangesDropped(keys) => Ok(ProtobufEvent {
                name: ProtobufEventType::ConfigChangesDropped as i32,
                payload: Some(event::Payload::ConfigChangesDroppedPayload(
                    ConfigChangesDroppedPayload {
                        keys: keys.iter().map(|key| key.id()).collect(),
                    },
                )),
            }),
            Event::InitialKeybinds(keybinds) => {
                let protobuf_keybinds = keybinds_to_protobuf(keybinds);
                Ok(ProtobufEvent {
                    name: ProtobufEventType::InitialKeybinds as i32,
                    payload: Some(event::Payload::InitialKeybindsPayload(
                        InitialKeybindsPayload {
                            keybinds: protobuf_keybinds,
                        },
                    )),
                })
            },
        }
    }
}

impl TryFrom<SessionInfo> for ProtobufSessionManifest {
    type Error = &'static str;
    fn try_from(session_info: SessionInfo) -> Result<Self, &'static str> {
        let mut protobuf_pane_manifests = vec![];
        for (tab_index, pane_infos) in session_info.panes.panes {
            let mut protobuf_pane_infos = vec![];
            for pane_info in pane_infos {
                protobuf_pane_infos.push(pane_info.try_into()?);
            }
            protobuf_pane_manifests.push(ProtobufPaneManifest {
                tab_index: tab_index as u32,
                panes: protobuf_pane_infos,
            });
        }
        Ok(ProtobufSessionManifest {
            name: session_info.name,
            panes: protobuf_pane_manifests,
            tabs: session_info
                .tabs
                .iter()
                .filter_map(|t| t.clone().try_into().ok())
                .collect(),
            connected_clients: session_info.connected_clients as u32,
            is_current_session: session_info.is_current_session,
            available_layouts: session_info
                .available_layouts
                .into_iter()
                .filter_map(|l| ProtobufLayoutInfo::try_from(l).ok())
                .collect(),
            plugins: session_info
                .plugins
                .into_iter()
                .map(|p| ProtobufPluginInfo::from(p))
                .collect(),
            web_clients_allowed: session_info.web_clients_allowed,
            web_sharing_disabled: session_info.web_sharing_disabled,
            web_client_count: session_info.web_client_count as u32,
            tab_history: session_info
                .tab_history
                .into_iter()
                .map(|t| ProtobufClientTabHistory::from(t))
                .collect(),
            pane_history: session_info
                .pane_history
                .into_iter()
                .map(|p| ProtobufClientPaneHistory::from(p))
                .collect(),
            creation_time: session_info.creation_time.as_secs(),
            attention_muted: session_info.attention_muted,
        })
    }
}

impl From<(ClientId, Vec<usize>)> for ProtobufClientTabHistory {
    fn from((client_id, tab_history): (ClientId, Vec<usize>)) -> ProtobufClientTabHistory {
        ProtobufClientTabHistory {
            client_id: client_id as u32,
            tab_history: tab_history.into_iter().map(|t| t as u32).collect(),
        }
    }
}

impl From<(ClientId, Vec<PaneId>)> for ProtobufClientPaneHistory {
    fn from((client_id, pane_history): (ClientId, Vec<PaneId>)) -> ProtobufClientPaneHistory {
        ProtobufClientPaneHistory {
            client_id: client_id as u32,
            pane_history: pane_history
                .into_iter()
                .filter_map(|p| p.try_into().ok())
                .collect(),
        }
    }
}
impl From<(u32, PluginInfo)> for ProtobufPluginInfo {
    fn from((plugin_id, plugin_info): (u32, PluginInfo)) -> ProtobufPluginInfo {
        ProtobufPluginInfo {
            plugin_id,
            plugin_url: plugin_info.location,
            plugin_config: plugin_info
                .configuration
                .into_iter()
                .map(|(name, value)| ContextItem { name, value })
                .collect(),
        }
    }
}

impl TryFrom<ProtobufSessionManifest> for SessionInfo {
    type Error = &'static str;
    fn try_from(protobuf_session_manifest: ProtobufSessionManifest) -> Result<Self, &'static str> {
        let mut pane_manifest: HashMap<usize, Vec<PaneInfo>> = HashMap::new();
        for protobuf_pane_manifest in protobuf_session_manifest.panes {
            let tab_index = protobuf_pane_manifest.tab_index as usize;
            let mut panes = vec![];
            for protobuf_pane_info in protobuf_pane_manifest.panes {
                panes.push(protobuf_pane_info.try_into()?);
            }
            if pane_manifest.contains_key(&tab_index) {
                return Err("Duplicate tab definition in pane manifest");
            }
            pane_manifest.insert(tab_index, panes);
        }
        let panes = PaneManifest {
            panes: pane_manifest,
        };
        let mut plugins = BTreeMap::new();
        for plugin_info in protobuf_session_manifest.plugins.into_iter() {
            let mut configuration = BTreeMap::new();
            for context_item in plugin_info.plugin_config.into_iter() {
                configuration.insert(context_item.name, context_item.value);
            }
            plugins.insert(
                plugin_info.plugin_id,
                PluginInfo {
                    location: plugin_info.plugin_url,
                    configuration,
                },
            );
        }
        let mut tab_history = BTreeMap::new();
        for client_tab_history in protobuf_session_manifest.tab_history.into_iter() {
            let client_id = client_tab_history.client_id;
            let tab_history_for_client = client_tab_history
                .tab_history
                .iter()
                .map(|t| *t as usize)
                .collect();
            tab_history.insert(client_id as ClientId, tab_history_for_client);
        }
        let mut pane_history = BTreeMap::new();
        for client_pane_history in protobuf_session_manifest.pane_history.into_iter() {
            let client_id = client_pane_history.client_id;
            let pane_history_for_client = client_pane_history
                .pane_history
                .into_iter()
                .filter_map(|p| p.try_into().ok())
                .collect();
            pane_history.insert(client_id as ClientId, pane_history_for_client);
        }
        Ok(SessionInfo {
            name: protobuf_session_manifest.name,
            tabs: protobuf_session_manifest
                .tabs
                .iter()
                .filter_map(|t| t.clone().try_into().ok())
                .collect(),
            panes,
            connected_clients: protobuf_session_manifest.connected_clients as usize,
            is_current_session: protobuf_session_manifest.is_current_session,
            available_layouts: protobuf_session_manifest
                .available_layouts
                .into_iter()
                .filter_map(|l| LayoutInfo::try_from(l).ok())
                .collect(),
            plugins,
            web_clients_allowed: protobuf_session_manifest.web_clients_allowed,
            web_client_count: protobuf_session_manifest.web_client_count as usize,
            tab_history,
            pane_history,
            creation_time: Duration::from_secs(protobuf_session_manifest.creation_time),
            attention_muted: protobuf_session_manifest.attention_muted,
            web_sharing_disabled: protobuf_session_manifest.web_sharing_disabled,
        })
    }
}

impl TryFrom<LayoutInfo> for ProtobufLayoutInfo {
    type Error = &'static str;
    fn try_from(layout_info: LayoutInfo) -> Result<Self, &'static str> {
        match layout_info {
            LayoutInfo::File(name, layout_metadata) => Ok(ProtobufLayoutInfo {
                source: "file".to_owned(),
                name,
                layout_metadata: Some(layout_metadata.try_into()?),
            }),
            LayoutInfo::BuiltIn(name) => Ok(ProtobufLayoutInfo {
                source: "built-in".to_owned(),
                name,
                layout_metadata: None,
            }),
            LayoutInfo::Url(name) => Ok(ProtobufLayoutInfo {
                source: "url".to_owned(),
                name,
                layout_metadata: None,
            }),
            LayoutInfo::Stringified(stringified_layout) => Ok(ProtobufLayoutInfo {
                source: "stringified".to_owned(),
                name: stringified_layout.clone(),
                layout_metadata: None,
            }),
        }
    }
}

impl TryFrom<ProtobufLayoutInfo> for LayoutInfo {
    type Error = &'static str;
    fn try_from(protobuf_layout_info: ProtobufLayoutInfo) -> Result<Self, &'static str> {
        match protobuf_layout_info.source.as_str() {
            "file" => {
                let layout_metadata = protobuf_layout_info
                    .layout_metadata
                    .map(|m| m.try_into())
                    .transpose()?
                    .unwrap_or_default();
                Ok(LayoutInfo::File(protobuf_layout_info.name, layout_metadata))
            },
            "built-in" => Ok(LayoutInfo::BuiltIn(protobuf_layout_info.name)),
            "url" => Ok(LayoutInfo::Url(protobuf_layout_info.name)),
            "stringified" => Ok(LayoutInfo::Stringified(protobuf_layout_info.name)),
            _ => Err("Unknown source for layout"),
        }
    }
}

impl TryFrom<ProtobufLayoutMetadata> for LayoutMetadata {
    type Error = &'static str;
    fn try_from(protobuf_metadata: ProtobufLayoutMetadata) -> Result<Self, &'static str> {
        let tabs = protobuf_metadata
            .tabs
            .into_iter()
            .map(|t| t.try_into())
            .collect::<Result<Vec<_>, _>>()?;
        Ok(LayoutMetadata {
            tabs,
            creation_time: protobuf_metadata.creation_time,
            update_time: protobuf_metadata.update_time,
        })
    }
}

impl TryFrom<LayoutMetadata> for ProtobufLayoutMetadata {
    type Error = &'static str;
    fn try_from(metadata: LayoutMetadata) -> Result<Self, &'static str> {
        let tabs = metadata
            .tabs
            .into_iter()
            .map(|t| t.try_into())
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ProtobufLayoutMetadata {
            tabs,
            creation_time: metadata.creation_time,
            update_time: metadata.update_time,
        })
    }
}

impl TryFrom<ProtobufTabMetadata> for TabMetadata {
    type Error = &'static str;
    fn try_from(protobuf_metadata: ProtobufTabMetadata) -> Result<Self, &'static str> {
        let panes = protobuf_metadata
            .pane_metadata
            .into_iter()
            .map(|p| p.try_into())
            .collect::<Result<Vec<_>, _>>()?;
        Ok(TabMetadata {
            panes,
            name: protobuf_metadata.name,
        })
    }
}

impl TryFrom<TabMetadata> for ProtobufTabMetadata {
    type Error = &'static str;
    fn try_from(metadata: TabMetadata) -> Result<Self, &'static str> {
        let pane_metadata = metadata
            .panes
            .into_iter()
            .map(|p| p.try_into())
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ProtobufTabMetadata {
            pane_metadata,
            name: metadata.name,
        })
    }
}

impl TryFrom<ProtobufPaneMetadata> for PaneMetadata {
    type Error = &'static str;
    fn try_from(protobuf_metadata: ProtobufPaneMetadata) -> Result<Self, &'static str> {
        Ok(PaneMetadata {
            name: protobuf_metadata.name,
            is_plugin: protobuf_metadata.is_plugin,
            is_builtin_plugin: protobuf_metadata.is_builtin_plugin,
        })
    }
}

impl TryFrom<PaneMetadata> for ProtobufPaneMetadata {
    type Error = &'static str;
    fn try_from(metadata: PaneMetadata) -> Result<Self, &'static str> {
        Ok(ProtobufPaneMetadata {
            name: metadata.name,
            is_plugin: metadata.is_plugin,
            is_builtin_plugin: metadata.is_builtin_plugin,
        })
    }
}

// LayoutWithError conversions
impl TryFrom<ProtobufLayoutWithError> for crate::data::LayoutWithError {
    type Error = &'static str;
    fn try_from(protobuf: ProtobufLayoutWithError) -> Result<Self, Self::Error> {
        Ok(crate::data::LayoutWithError {
            layout_name: protobuf.layout_name,
            error: protobuf.error.ok_or("Missing error field")?.try_into()?,
        })
    }
}

impl TryFrom<crate::data::LayoutWithError> for ProtobufLayoutWithError {
    type Error = &'static str;
    fn try_from(layout_error: crate::data::LayoutWithError) -> Result<Self, Self::Error> {
        Ok(ProtobufLayoutWithError {
            layout_name: layout_error.layout_name,
            error: Some(layout_error.error.try_into()?),
        })
    }
}

// LayoutParsingError conversions
impl TryFrom<ProtobufLayoutParsingError> for crate::data::LayoutParsingError {
    type Error = &'static str;
    fn try_from(protobuf: ProtobufLayoutParsingError) -> Result<Self, Self::Error> {
        match protobuf.error_type.ok_or("Missing error_type")? {
            ProtobufLayoutParsingErrorType::KdlError(kdl_variant) => {
                Ok(crate::data::LayoutParsingError::KdlError {
                    kdl_error: kdl_variant
                        .kdl_error
                        .ok_or("Missing kdl_error")?
                        .try_into()?,
                    file_name: kdl_variant.file_name,
                    source_code: kdl_variant.source_code,
                })
            },
            ProtobufLayoutParsingErrorType::SyntaxError(_) => {
                Ok(crate::data::LayoutParsingError::SyntaxError)
            },
        }
    }
}

impl TryFrom<crate::data::LayoutParsingError> for ProtobufLayoutParsingError {
    type Error = &'static str;
    fn try_from(error: crate::data::LayoutParsingError) -> Result<Self, Self::Error> {
        let error_type = match error {
            crate::data::LayoutParsingError::KdlError {
                kdl_error,
                file_name,
                source_code,
            } => ProtobufLayoutParsingErrorType::KdlError(ProtobufKdlErrorVariant {
                kdl_error: Some(kdl_error.try_into()?),
                file_name,
                source_code,
            }),
            crate::data::LayoutParsingError::SyntaxError => {
                ProtobufLayoutParsingErrorType::SyntaxError(ProtobufSyntaxError {})
            },
        };
        Ok(ProtobufLayoutParsingError {
            error_type: Some(error_type),
        })
    }
}

// KdlError conversions
impl TryFrom<ProtobufKdlError> for crate::input::config::KdlError {
    type Error = &'static str;
    fn try_from(protobuf: ProtobufKdlError) -> Result<Self, Self::Error> {
        Ok(crate::input::config::KdlError {
            error_message: protobuf.error_message,
            src: None, // We don't serialize NamedSource
            offset: protobuf.offset.map(|o| o as usize),
            len: protobuf.len.map(|l| l as usize),
            help_message: protobuf.help_message,
        })
    }
}

impl TryFrom<crate::input::config::KdlError> for ProtobufKdlError {
    type Error = &'static str;
    fn try_from(kdl: crate::input::config::KdlError) -> Result<Self, Self::Error> {
        Ok(ProtobufKdlError {
            error_message: kdl.error_message,
            // src is not serialized
            offset: kdl.offset.map(|o| o as u64),
            len: kdl.len.map(|l| l as u64),
            help_message: kdl.help_message,
        })
    }
}

impl TryFrom<CopyDestination> for ProtobufCopyDestination {
    type Error = &'static str;
    fn try_from(copy_destination: CopyDestination) -> Result<Self, &'static str> {
        match copy_destination {
            CopyDestination::Command => Ok(ProtobufCopyDestination::Command),
            CopyDestination::Primary => Ok(ProtobufCopyDestination::Primary),
            CopyDestination::System => Ok(ProtobufCopyDestination::System),
        }
    }
}

impl TryFrom<ProtobufCopyDestination> for CopyDestination {
    type Error = &'static str;
    fn try_from(protobuf_copy_destination: ProtobufCopyDestination) -> Result<Self, &'static str> {
        match protobuf_copy_destination {
            ProtobufCopyDestination::Command => Ok(CopyDestination::Command),
            ProtobufCopyDestination::Primary => Ok(CopyDestination::Primary),
            ProtobufCopyDestination::System => Ok(CopyDestination::System),
        }
    }
}

impl TryFrom<MouseEventPayload> for Mouse {
    type Error = &'static str;
    fn try_from(mouse_event_payload: MouseEventPayload) -> Result<Self, &'static str> {
        match MouseEventName::try_from(mouse_event_payload.mouse_event_name).ok() {
            Some(MouseEventName::MouseScrollUp) => match mouse_event_payload.mouse_event_payload {
                Some(mouse_event_payload::MouseEventPayload::LineCount(line_count)) => {
                    Ok(Mouse::ScrollUp(line_count as usize))
                },
                _ => Err("Malformed payload for mouse scroll up"),
            },
            Some(MouseEventName::MouseScrollDown) => {
                match mouse_event_payload.mouse_event_payload {
                    Some(mouse_event_payload::MouseEventPayload::LineCount(line_count)) => {
                        Ok(Mouse::ScrollDown(line_count as usize))
                    },
                    _ => Err("Malformed payload for mouse scroll down"),
                }
            },
            Some(MouseEventName::MouseScrollLeft) => {
                match mouse_event_payload.mouse_event_payload {
                    Some(mouse_event_payload::MouseEventPayload::LineCount(line_count)) => {
                        Ok(Mouse::ScrollLeft(line_count as usize))
                    },
                    _ => Err("Malformed payload for mouse scroll left"),
                }
            },
            Some(MouseEventName::MouseScrollRight) => {
                match mouse_event_payload.mouse_event_payload {
                    Some(mouse_event_payload::MouseEventPayload::LineCount(line_count)) => {
                        Ok(Mouse::ScrollRight(line_count as usize))
                    },
                    _ => Err("Malformed payload for mouse scroll right"),
                }
            },
            Some(MouseEventName::MouseLeftClick) => match mouse_event_payload.mouse_event_payload {
                Some(mouse_event_payload::MouseEventPayload::Position(position)) => Ok(
                    Mouse::LeftClick(position.line as isize, position.column as usize),
                ),
                _ => Err("Malformed payload for mouse left click"),
            },
            Some(MouseEventName::MouseRightClick) => {
                match mouse_event_payload.mouse_event_payload {
                    Some(mouse_event_payload::MouseEventPayload::Position(position)) => Ok(
                        Mouse::RightClick(position.line as isize, position.column as usize),
                    ),
                    _ => Err("Malformed payload for mouse right click"),
                }
            },
            Some(MouseEventName::MouseHold) => match mouse_event_payload.mouse_event_payload {
                Some(mouse_event_payload::MouseEventPayload::Position(position)) => Ok(
                    Mouse::Hold(position.line as isize, position.column as usize),
                ),
                _ => Err("Malformed payload for mouse hold"),
            },
            Some(MouseEventName::MouseRelease) => match mouse_event_payload.mouse_event_payload {
                Some(mouse_event_payload::MouseEventPayload::Position(position)) => Ok(
                    Mouse::Release(position.line as isize, position.column as usize),
                ),
                _ => Err("Malformed payload for mouse release"),
            },
            Some(MouseEventName::MouseHover) => match mouse_event_payload.mouse_event_payload {
                Some(mouse_event_payload::MouseEventPayload::Position(position)) => Ok(
                    Mouse::Hover(position.line as isize, position.column as usize),
                ),
                _ => Err("Malformed payload for mouse hover"),
            },
            Some(MouseEventName::MouseDoubleClick) => {
                match mouse_event_payload.mouse_event_payload {
                    Some(mouse_event_payload::MouseEventPayload::Position(position)) => Ok(
                        Mouse::DoubleClick(position.line as isize, position.column as usize),
                    ),
                    _ => Err("Malformed payload for mouse double click"),
                }
            },
            None => Err("Malformed payload for MouseEventName"),
        }
    }
}

impl TryFrom<Mouse> for MouseEventPayload {
    type Error = &'static str;
    fn try_from(mouse: Mouse) -> Result<Self, &'static str> {
        match mouse {
            Mouse::ScrollUp(number_of_lines) => Ok(MouseEventPayload {
                mouse_event_name: MouseEventName::MouseScrollUp as i32,
                mouse_event_payload: Some(mouse_event_payload::MouseEventPayload::LineCount(
                    number_of_lines as u32,
                )),
                ..Default::default()
            }),
            Mouse::ScrollDown(number_of_lines) => Ok(MouseEventPayload {
                mouse_event_name: MouseEventName::MouseScrollDown as i32,
                mouse_event_payload: Some(mouse_event_payload::MouseEventPayload::LineCount(
                    number_of_lines as u32,
                )),
                ..Default::default()
            }),
            Mouse::ScrollLeft(cols) => Ok(MouseEventPayload {
                mouse_event_name: MouseEventName::MouseScrollLeft as i32,
                mouse_event_payload: Some(mouse_event_payload::MouseEventPayload::LineCount(
                    cols as u32,
                )),
                ..Default::default()
            }),
            Mouse::ScrollRight(cols) => Ok(MouseEventPayload {
                mouse_event_name: MouseEventName::MouseScrollRight as i32,
                mouse_event_payload: Some(mouse_event_payload::MouseEventPayload::LineCount(
                    cols as u32,
                )),
                ..Default::default()
            }),
            Mouse::LeftClick(line, column) => Ok(MouseEventPayload {
                mouse_event_name: MouseEventName::MouseLeftClick as i32,
                mouse_event_payload: Some(mouse_event_payload::MouseEventPayload::Position(
                    ProtobufPosition {
                        line: line as i64,
                        column: column as i64,
                    },
                )),
                ..Default::default()
            }),
            Mouse::RightClick(line, column) => Ok(MouseEventPayload {
                mouse_event_name: MouseEventName::MouseRightClick as i32,
                mouse_event_payload: Some(mouse_event_payload::MouseEventPayload::Position(
                    ProtobufPosition {
                        line: line as i64,
                        column: column as i64,
                    },
                )),
                ..Default::default()
            }),
            Mouse::Hold(line, column) => Ok(MouseEventPayload {
                mouse_event_name: MouseEventName::MouseHold as i32,
                mouse_event_payload: Some(mouse_event_payload::MouseEventPayload::Position(
                    ProtobufPosition {
                        line: line as i64,
                        column: column as i64,
                    },
                )),
                ..Default::default()
            }),
            Mouse::Release(line, column) => Ok(MouseEventPayload {
                mouse_event_name: MouseEventName::MouseRelease as i32,
                mouse_event_payload: Some(mouse_event_payload::MouseEventPayload::Position(
                    ProtobufPosition {
                        line: line as i64,
                        column: column as i64,
                    },
                )),
                ..Default::default()
            }),
            Mouse::Hover(line, column) => Ok(MouseEventPayload {
                mouse_event_name: MouseEventName::MouseHover as i32,
                mouse_event_payload: Some(mouse_event_payload::MouseEventPayload::Position(
                    ProtobufPosition {
                        line: line as i64,
                        column: column as i64,
                    },
                )),
                ..Default::default()
            }),
            Mouse::DoubleClick(line, column) => Ok(MouseEventPayload {
                mouse_event_name: MouseEventName::MouseDoubleClick as i32,
                mouse_event_payload: Some(mouse_event_payload::MouseEventPayload::Position(
                    ProtobufPosition {
                        line: line as i64,
                        column: column as i64,
                    },
                )),
                ..Default::default()
            }),
        }
    }
}

impl TryFrom<ProtobufPaneInfo> for PaneInfo {
    type Error = &'static str;
    fn try_from(protobuf_pane_info: ProtobufPaneInfo) -> Result<Self, &'static str> {
        Ok(PaneInfo {
            id: protobuf_pane_info.id,
            is_plugin: protobuf_pane_info.is_plugin,
            is_focused: protobuf_pane_info.is_focused,
            is_fullscreen: protobuf_pane_info.is_fullscreen,
            is_floating: protobuf_pane_info.is_floating,
            is_suppressed: protobuf_pane_info.is_suppressed,
            is_collapsed: protobuf_pane_info.is_collapsed,
            title: protobuf_pane_info.title,
            exited: protobuf_pane_info.exited,
            exit_status: protobuf_pane_info.exit_status,
            is_held: protobuf_pane_info.is_held,
            pane_x: protobuf_pane_info.pane_x as usize,
            pane_content_x: protobuf_pane_info.pane_content_x as usize,
            pane_y: protobuf_pane_info.pane_y as usize,
            pane_content_y: protobuf_pane_info.pane_content_y as usize,
            pane_rows: protobuf_pane_info.pane_rows as usize,
            pane_content_rows: protobuf_pane_info.pane_content_rows as usize,
            pane_columns: protobuf_pane_info.pane_columns as usize,
            pane_content_columns: protobuf_pane_info.pane_content_columns as usize,
            cursor_coordinates_in_pane: protobuf_pane_info
                .cursor_coordinates_in_pane
                .map(|position| (position.column as usize, position.line as usize)),
            terminal_command: protobuf_pane_info.terminal_command,
            plugin_url: protobuf_pane_info.plugin_url,
            is_selectable: protobuf_pane_info.is_selectable,
            index_in_pane_group: protobuf_pane_info
                .index_in_pane_group
                .iter()
                .map(|index_in_pane_group| {
                    (
                        index_in_pane_group.client_id as ClientId,
                        index_in_pane_group.index as usize,
                    )
                })
                .collect(),
            default_fg: protobuf_pane_info.default_fg,
            default_bg: protobuf_pane_info.default_bg,
            nested_session_name: protobuf_pane_info.nested_session_name,
            attention: protobuf_pane_info
                .attention
                .map(|a| a.into())
                .unwrap_or_default(),
            command_state: protobuf_pane_info
                .command_state
                .map(|c| c.into())
                .unwrap_or_default(),
            program_status: protobuf_pane_info
                .program_status
                .into_iter()
                .map(|r| r.into())
                .collect(),
        })
    }
}

impl TryFrom<PaneInfo> for ProtobufPaneInfo {
    type Error = &'static str;
    fn try_from(pane_info: PaneInfo) -> Result<Self, &'static str> {
        Ok(ProtobufPaneInfo {
            id: pane_info.id,
            is_plugin: pane_info.is_plugin,
            is_focused: pane_info.is_focused,
            is_fullscreen: pane_info.is_fullscreen,
            is_floating: pane_info.is_floating,
            is_suppressed: pane_info.is_suppressed,
            is_collapsed: pane_info.is_collapsed,
            title: pane_info.title,
            exited: pane_info.exited,
            exit_status: pane_info.exit_status,
            is_held: pane_info.is_held,
            pane_x: pane_info.pane_x as u32,
            pane_content_x: pane_info.pane_content_x as u32,
            pane_y: pane_info.pane_y as u32,
            pane_content_y: pane_info.pane_content_y as u32,
            pane_rows: pane_info.pane_rows as u32,
            pane_content_rows: pane_info.pane_content_rows as u32,
            pane_columns: pane_info.pane_columns as u32,
            pane_content_columns: pane_info.pane_content_columns as u32,
            cursor_coordinates_in_pane: pane_info.cursor_coordinates_in_pane.map(|(x, y)| {
                ProtobufPosition {
                    column: x as i64,
                    line: y as i64,
                }
            }),
            terminal_command: pane_info.terminal_command,
            plugin_url: pane_info.plugin_url,
            is_selectable: pane_info.is_selectable,
            index_in_pane_group: pane_info
                .index_in_pane_group
                .iter()
                .map(|(&client_id, &index)| IndexInPaneGroup {
                    client_id: client_id as u32,
                    index: index as u32,
                })
                .collect(),
            default_fg: pane_info.default_fg,
            default_bg: pane_info.default_bg,
            nested_session_name: pane_info.nested_session_name,
            attention: Some(pane_info.attention.into()),
            command_state: Some(pane_info.command_state.into()),
            program_status: pane_info
                .program_status
                .into_iter()
                .map(|r| r.into())
                .collect(),
        })
    }
}

impl TryFrom<ProtobufTabInfo> for TabInfo {
    type Error = &'static str;
    fn try_from(protobuf_tab_info: ProtobufTabInfo) -> Result<Self, &'static str> {
        Ok(TabInfo {
            position: protobuf_tab_info.position as usize,
            name: protobuf_tab_info.name,
            active: protobuf_tab_info.active,
            panes_to_hide: protobuf_tab_info.panes_to_hide as usize,
            is_fullscreen_active: protobuf_tab_info.is_fullscreen_active,
            is_sync_panes_active: protobuf_tab_info.is_sync_panes_active,
            are_floating_panes_visible: protobuf_tab_info.are_floating_panes_visible,
            other_focused_clients: protobuf_tab_info
                .other_focused_clients
                .iter()
                .map(|c| *c as ClientId)
                .collect(),
            other_focused_client_slots: protobuf_tab_info
                .other_focused_client_slots
                .iter()
                .map(|s| *s as usize)
                .collect(),
            active_swap_layout_name: protobuf_tab_info.active_swap_layout_name,
            is_swap_layout_dirty: protobuf_tab_info.is_swap_layout_dirty,
            viewport_rows: protobuf_tab_info.viewport_rows as usize,
            viewport_columns: protobuf_tab_info.viewport_columns as usize,
            display_area_rows: protobuf_tab_info.display_area_rows as usize,
            display_area_columns: protobuf_tab_info.display_area_columns as usize,
            selectable_tiled_panes_count: protobuf_tab_info.selectable_tiled_panes_count as usize,
            selectable_floating_panes_count: protobuf_tab_info.selectable_floating_panes_count
                as usize,
            tab_id: protobuf_tab_info.tab_id as usize,
            has_bell_notification: protobuf_tab_info.has_bell_notification,
            is_flashing_bell: protobuf_tab_info.is_flashing_bell,
            attention: protobuf_tab_info
                .attention
                .map(|a| a.into())
                .unwrap_or_default(),
        })
    }
}

impl TryFrom<TabInfo> for ProtobufTabInfo {
    type Error = &'static str;
    fn try_from(tab_info: TabInfo) -> Result<Self, &'static str> {
        Ok(ProtobufTabInfo {
            position: tab_info.position as u32,
            name: tab_info.name,
            active: tab_info.active,
            panes_to_hide: tab_info.panes_to_hide as u32,
            is_fullscreen_active: tab_info.is_fullscreen_active,
            is_sync_panes_active: tab_info.is_sync_panes_active,
            are_floating_panes_visible: tab_info.are_floating_panes_visible,
            other_focused_clients: tab_info
                .other_focused_clients
                .iter()
                .map(|c| *c as u32)
                .collect(),
            other_focused_client_slots: tab_info
                .other_focused_client_slots
                .iter()
                .map(|s| *s as u32)
                .collect(),
            active_swap_layout_name: tab_info.active_swap_layout_name,
            is_swap_layout_dirty: tab_info.is_swap_layout_dirty,
            viewport_rows: tab_info.viewport_rows as u32,
            viewport_columns: tab_info.viewport_columns as u32,
            display_area_rows: tab_info.display_area_rows as u32,
            display_area_columns: tab_info.display_area_columns as u32,
            selectable_tiled_panes_count: tab_info.selectable_tiled_panes_count as u32,
            selectable_floating_panes_count: tab_info.selectable_floating_panes_count as u32,
            tab_id: tab_info.tab_id as u32,
            has_bell_notification: tab_info.has_bell_notification,
            is_flashing_bell: tab_info.is_flashing_bell,
            attention: Some(tab_info.attention.into()),
        })
    }
}

impl TryFrom<ProtobufModeUpdatePayload> for ModeInfo {
    type Error = &'static str;
    fn try_from(
        mut protobuf_mode_update_payload: ProtobufModeUpdatePayload,
    ) -> Result<Self, &'static str> {
        let current_mode: InputMode =
            ProtobufInputMode::try_from(protobuf_mode_update_payload.current_mode)
                .ok()
                .ok_or("Malformed InputMode in the ModeUpdate Event")?
                .try_into()?;
        let base_mode: Option<InputMode> = protobuf_mode_update_payload
            .base_mode
            .and_then(|b_m| ProtobufInputMode::try_from(b_m).ok()?.try_into().ok());
        let keybinds: KeybindsVec =
            keybinds_from_protobuf(std::mem::take(&mut protobuf_mode_update_payload.keybinds));
        let style: Style = protobuf_mode_update_payload
            .style
            .and_then(|m| m.try_into().ok())
            .ok_or("malformed payload for mode_info")?;
        let session_name = protobuf_mode_update_payload.session_name;
        let editor = protobuf_mode_update_payload
            .editor
            .map(|e| PathBuf::from(e));
        let shell = protobuf_mode_update_payload.shell.map(|s| PathBuf::from(s));
        let web_clients_allowed = protobuf_mode_update_payload.web_clients_allowed;
        let web_sharing = protobuf_mode_update_payload
            .web_sharing
            .and_then(|w| ProtobufWebSharing::try_from(w).ok())
            .map(|w| w.into());
        let capabilities = PluginCapabilities {
            arrow_fonts: protobuf_mode_update_payload.arrow_fonts_support,
        };
        let currently_marking_pane_group =
            protobuf_mode_update_payload.currently_marking_pane_group;
        let is_web_client = protobuf_mode_update_payload.is_web_client;

        let web_server_ip = protobuf_mode_update_payload
            .web_server_ip
            .as_ref()
            .and_then(|web_server_ip| IpAddr::from_str(web_server_ip).ok());

        let web_server_port = protobuf_mode_update_payload
            .web_server_port
            .map(|w| w as u16);

        let web_server_capability = protobuf_mode_update_payload.web_server_capability;

        let pane_frame_style = protobuf_mode_update_payload
            .pane_frame_style
            .and_then(|p| ProtobufPaneFrameStyle::try_from(p).ok())
            .map(|p| p.into());

        let session_dimmed = protobuf_mode_update_payload.session_dimmed;

        let session_ancestry = protobuf_mode_update_payload.ancestry;

        let host_fullscreen = protobuf_mode_update_payload.host_fullscreen;

        let nested_ascend_keys = protobuf_mode_update_payload
            .nested_ascend_keys
            .iter()
            .filter_map(|key| KeyWithModifier::from_str(key).ok())
            .collect();

        let session_ascended = protobuf_mode_update_payload.session_ascended;

        let nested_descend_keys = protobuf_mode_update_payload
            .nested_descend_keys
            .iter()
            .filter_map(|key| KeyWithModifier::from_str(key).ok())
            .collect();

        let mode_info = ModeInfo {
            mode: current_mode,
            keybinds,
            style,
            capabilities,
            session_name,
            base_mode,
            editor,
            shell,
            web_clients_allowed,
            web_sharing,
            currently_marking_pane_group,
            is_web_client,
            web_server_ip,
            web_server_port,
            web_server_capability,
            pane_frame_style,
            session_dimmed,
            session_ancestry,
            host_fullscreen,
            nested_ascend_keys,
            session_ascended,
            nested_descend_keys,
            remote_client: protobuf_mode_update_payload.remote_client,
            hidden_bars: HiddenBars::from_names(&protobuf_mode_update_payload.hidden_bars),
        };
        Ok(mode_info)
    }
}

impl TryFrom<ModeInfo> for ProtobufModeUpdatePayload {
    type Error = &'static str;
    fn try_from(mode_info: ModeInfo) -> Result<Self, &'static str> {
        let current_mode: ProtobufInputMode = mode_info.mode.try_into()?;
        let base_mode: Option<ProtobufInputMode> = mode_info
            .base_mode
            .and_then(|mode| ProtobufInputMode::try_from(mode).ok());
        let style: ProtobufStyle = mode_info.style.try_into()?;
        let arrow_fonts_support: bool = mode_info.capabilities.arrow_fonts;
        let session_name = mode_info.session_name;
        let editor = mode_info.editor.map(|e| e.display().to_string());
        let shell = mode_info.shell.map(|s| s.display().to_string());
        let web_clients_allowed = mode_info.web_clients_allowed;
        let web_sharing = mode_info.web_sharing.map(|w| w as i32);
        let currently_marking_pane_group = mode_info.currently_marking_pane_group;
        let is_web_client = mode_info.is_web_client;
        let web_server_ip = mode_info.web_server_ip.map(|i| format!("{}", i));
        let web_server_port = mode_info.web_server_port.map(|p| p as u32);
        let web_server_capability = mode_info.web_server_capability;
        let pane_frame_style = mode_info.pane_frame_style.map(|p| {
            let protobuf_pane_frame_style: ProtobufPaneFrameStyle = p.into();
            protobuf_pane_frame_style as i32
        });
        let session_dimmed = mode_info.session_dimmed;
        let session_ancestry = mode_info.session_ancestry;
        let host_fullscreen = mode_info.host_fullscreen;
        let nested_ascend_keys = mode_info
            .nested_ascend_keys
            .iter()
            .map(|key| key.to_kdl())
            .collect();
        let session_ascended = mode_info.session_ascended;
        let nested_descend_keys = mode_info
            .nested_descend_keys
            .iter()
            .map(|key| key.to_kdl())
            .collect();
        let remote_client = mode_info.remote_client;
        let hidden_bars = mode_info.hidden_bars.names();
        let protobuf_input_mode_keybinds = keybinds_to_protobuf(mode_info.keybinds);
        Ok(ProtobufModeUpdatePayload {
            current_mode: current_mode as i32,
            style: Some(style),
            keybinds: protobuf_input_mode_keybinds,
            arrow_fonts_support,
            session_name,
            base_mode: base_mode.map(|b_m| b_m as i32),
            editor,
            shell,
            web_clients_allowed,
            web_sharing,
            currently_marking_pane_group,
            is_web_client,
            web_server_ip,
            web_server_port,
            web_server_capability,
            pane_frame_style,
            session_dimmed,
            ancestry: session_ancestry,
            host_fullscreen,
            nested_ascend_keys,
            session_ascended,
            nested_descend_keys,
            remote_client,
            hidden_bars,
        })
    }
}

impl TryFrom<ProtobufEventNameList> for HashSet<EventType> {
    type Error = &'static str;
    fn try_from(protobuf_event_name_list: ProtobufEventNameList) -> Result<Self, &'static str> {
        let event_types: Vec<ProtobufEventType> = protobuf_event_name_list
            .event_types
            .iter()
            .filter_map(|i| ProtobufEventType::try_from(*i).ok())
            .collect();
        let event_types: Vec<EventType> = event_types
            .iter()
            .filter_map(|e| EventType::try_from(*e).ok())
            .collect();
        Ok(event_types.into_iter().collect())
    }
}

impl TryFrom<HashSet<EventType>> for ProtobufEventNameList {
    type Error = &'static str;
    fn try_from(event_types: HashSet<EventType>) -> Result<Self, &'static str> {
        let protobuf_event_name_list = ProtobufEventNameList {
            event_types: event_types
                .iter()
                .filter_map(|e| ProtobufEventType::try_from(*e).ok())
                .map(|e| e as i32)
                .collect(),
        };
        Ok(protobuf_event_name_list)
    }
}

impl TryFrom<ProtobufEventType> for EventType {
    type Error = &'static str;
    fn try_from(protobuf_event_type: ProtobufEventType) -> Result<Self, &'static str> {
        Ok(match protobuf_event_type {
            ProtobufEventType::ModeUpdate => EventType::ModeUpdate,
            ProtobufEventType::TabUpdate => EventType::TabUpdate,
            ProtobufEventType::PaneUpdate => EventType::PaneUpdate,
            ProtobufEventType::Key => EventType::Key,
            ProtobufEventType::Mouse => EventType::Mouse,
            ProtobufEventType::Timer => EventType::Timer,
            ProtobufEventType::CopyToClipboard => EventType::CopyToClipboard,
            ProtobufEventType::SystemClipboardFailure => EventType::SystemClipboardFailure,
            ProtobufEventType::InputReceived => EventType::InputReceived,
            ProtobufEventType::Visible => EventType::Visible,
            ProtobufEventType::CustomMessage => EventType::CustomMessage,
            ProtobufEventType::FileSystemCreate => EventType::FileSystemCreate,
            ProtobufEventType::FileSystemRead => EventType::FileSystemRead,
            ProtobufEventType::FileSystemUpdate => EventType::FileSystemUpdate,
            ProtobufEventType::FileSystemDelete => EventType::FileSystemDelete,
            ProtobufEventType::PermissionRequestResult => EventType::PermissionRequestResult,
            ProtobufEventType::SessionUpdate => EventType::SessionUpdate,
            ProtobufEventType::RunCommandResult => EventType::RunCommandResult,
            ProtobufEventType::WebRequestResult => EventType::WebRequestResult,
            ProtobufEventType::CommandPaneOpened => EventType::CommandPaneOpened,
            ProtobufEventType::CommandPaneExited => EventType::CommandPaneExited,
            ProtobufEventType::PaneClosed => EventType::PaneClosed,
            ProtobufEventType::EditPaneOpened => EventType::EditPaneOpened,
            ProtobufEventType::EditPaneExited => EventType::EditPaneExited,
            ProtobufEventType::CommandPaneReRun => EventType::CommandPaneReRun,
            ProtobufEventType::FailedToWriteConfigToDisk => EventType::FailedToWriteConfigToDisk,
            ProtobufEventType::ListClients => EventType::ListClients,
            ProtobufEventType::HostFolderChanged => EventType::HostFolderChanged,
            ProtobufEventType::FailedToChangeHostFolder => EventType::FailedToChangeHostFolder,
            ProtobufEventType::PastedText => EventType::PastedText,
            ProtobufEventType::ConfigWasWrittenToDisk => EventType::ConfigWasWrittenToDisk,
            ProtobufEventType::WebServerStatus => EventType::WebServerStatus,
            ProtobufEventType::BeforeClose => EventType::BeforeClose,
            ProtobufEventType::FailedToStartWebServer => EventType::FailedToStartWebServer,
            ProtobufEventType::InterceptedKeyPress => EventType::InterceptedKeyPress,
            ProtobufEventType::PaneRenderReport => EventType::PaneRenderReport,
            ProtobufEventType::UserAction => EventType::UserAction,
            ProtobufEventType::ActionComplete => EventType::ActionComplete,
            ProtobufEventType::CwdChanged => EventType::CwdChanged,
            ProtobufEventType::PaneAttentionChanged => EventType::PaneAttentionChanged,
            ProtobufEventType::PromptShown => EventType::PromptShown,
            ProtobufEventType::CommandStarted => EventType::CommandStarted,
            ProtobufEventType::CommandFinished => EventType::CommandFinished,
            ProtobufEventType::GlobalAttentionUpdate => EventType::GlobalAttentionUpdate,
            ProtobufEventType::SessionHistoryUpdate => EventType::SessionHistoryUpdate,
            ProtobufEventType::DesktopIntegration => EventType::DesktopIntegration,
            ProtobufEventType::RemoteConnectionsUpdate => EventType::RemoteConnectionsUpdate,
            ProtobufEventType::PluginSettingsEntries => EventType::PluginSettingsEntries,
            ProtobufEventType::Diagnostics => EventType::Diagnostics,
            ProtobufEventType::PluginApiTrace => EventType::PluginApiTrace,
            ProtobufEventType::LiveViewStateChanged => EventType::LiveViewStateChanged,
            ProtobufEventType::CommandChanged => EventType::CommandChanged,
            ProtobufEventType::AvailableLayoutInfo => EventType::AvailableLayoutInfo,
            ProtobufEventType::PluginConfigurationChanged => EventType::PluginConfigurationChanged,
            ProtobufEventType::HighlightClicked => EventType::HighlightClicked,
            ProtobufEventType::InitialKeybinds => EventType::InitialKeybinds,
            ProtobufEventType::HostTerminalThemeChanged => EventType::HostTerminalThemeChanged,
            ProtobufEventType::SoftKeyboardVisibilityChanged => {
                EventType::SoftKeyboardVisibilityChanged
            },
            ProtobufEventType::HintText => EventType::HintText,
            ProtobufEventType::ActivePaneScroll => EventType::ActivePaneScroll,
            ProtobufEventType::NestedSessionModeUpdate => EventType::NestedSessionModeUpdate,
            ProtobufEventType::NestedSessionEnded => EventType::NestedSessionEnded,
            ProtobufEventType::ContextMenu => EventType::ContextMenu,
            ProtobufEventType::ConfigChangesDropped => EventType::ConfigChangesDropped,
            ProtobufEventType::AvailableKeybindPresets => EventType::AvailableKeybindPresets,
            ProtobufEventType::ConfigFileChangedSinceRead => EventType::ConfigFileChangedSinceRead,
            ProtobufEventType::PromptResult => EventType::PromptResult,
            ProtobufEventType::SessionSuggestions => EventType::SessionSuggestions,
            ProtobufEventType::SessionCountsUpdate => EventType::SessionCountsUpdate,
            ProtobufEventType::FolderSessionsUpdate => EventType::FolderSessionsUpdate,
            ProtobufEventType::TerminalCommandSubmitted => EventType::TerminalCommandSubmitted,
            ProtobufEventType::SessionPreview => EventType::SessionPreview,
            ProtobufEventType::SavedSessionPreview => EventType::SavedSessionPreview,
        })
    }
}

impl TryFrom<EventType> for ProtobufEventType {
    type Error = &'static str;
    fn try_from(event_type: EventType) -> Result<Self, &'static str> {
        Ok(match event_type {
            EventType::ModeUpdate => ProtobufEventType::ModeUpdate,
            EventType::TabUpdate => ProtobufEventType::TabUpdate,
            EventType::PaneUpdate => ProtobufEventType::PaneUpdate,
            EventType::Key => ProtobufEventType::Key,
            EventType::Mouse | EventType::MouseWithModifiers => ProtobufEventType::Mouse,
            EventType::Timer => ProtobufEventType::Timer,
            EventType::CopyToClipboard => ProtobufEventType::CopyToClipboard,
            EventType::SystemClipboardFailure => ProtobufEventType::SystemClipboardFailure,
            EventType::InputReceived => ProtobufEventType::InputReceived,
            EventType::Visible => ProtobufEventType::Visible,
            EventType::CustomMessage => ProtobufEventType::CustomMessage,
            EventType::FileSystemCreate => ProtobufEventType::FileSystemCreate,
            EventType::FileSystemRead => ProtobufEventType::FileSystemRead,
            EventType::FileSystemUpdate => ProtobufEventType::FileSystemUpdate,
            EventType::FileSystemDelete => ProtobufEventType::FileSystemDelete,
            EventType::PermissionRequestResult => ProtobufEventType::PermissionRequestResult,
            EventType::SessionUpdate => ProtobufEventType::SessionUpdate,
            EventType::RunCommandResult => ProtobufEventType::RunCommandResult,
            EventType::WebRequestResult => ProtobufEventType::WebRequestResult,
            EventType::CommandPaneOpened => ProtobufEventType::CommandPaneOpened,
            EventType::CommandPaneExited => ProtobufEventType::CommandPaneExited,
            EventType::PaneClosed => ProtobufEventType::PaneClosed,
            EventType::EditPaneOpened => ProtobufEventType::EditPaneOpened,
            EventType::EditPaneExited => ProtobufEventType::EditPaneExited,
            EventType::CommandPaneReRun => ProtobufEventType::CommandPaneReRun,
            EventType::FailedToWriteConfigToDisk => ProtobufEventType::FailedToWriteConfigToDisk,
            EventType::ListClients => ProtobufEventType::ListClients,
            EventType::HostFolderChanged => ProtobufEventType::HostFolderChanged,
            EventType::FailedToChangeHostFolder => ProtobufEventType::FailedToChangeHostFolder,
            EventType::PastedText => ProtobufEventType::PastedText,
            EventType::ConfigWasWrittenToDisk => ProtobufEventType::ConfigWasWrittenToDisk,
            EventType::WebServerStatus => ProtobufEventType::WebServerStatus,
            EventType::BeforeClose => ProtobufEventType::BeforeClose,
            EventType::FailedToStartWebServer => ProtobufEventType::FailedToStartWebServer,
            EventType::InterceptedKeyPress => ProtobufEventType::InterceptedKeyPress,
            EventType::PaneRenderReport => ProtobufEventType::PaneRenderReport,
            EventType::UserAction => ProtobufEventType::UserAction,
            EventType::ActionComplete => ProtobufEventType::ActionComplete,
            EventType::CwdChanged => ProtobufEventType::CwdChanged,
            EventType::PaneAttentionChanged => ProtobufEventType::PaneAttentionChanged,
            EventType::PromptShown => ProtobufEventType::PromptShown,
            EventType::CommandStarted => ProtobufEventType::CommandStarted,
            EventType::CommandFinished => ProtobufEventType::CommandFinished,
            EventType::GlobalAttentionUpdate => ProtobufEventType::GlobalAttentionUpdate,
            EventType::SessionHistoryUpdate => ProtobufEventType::SessionHistoryUpdate,
            EventType::DesktopIntegration => ProtobufEventType::DesktopIntegration,
            EventType::RemoteConnectionsUpdate => ProtobufEventType::RemoteConnectionsUpdate,
            EventType::PluginSettingsEntries => ProtobufEventType::PluginSettingsEntries,
            EventType::Diagnostics => ProtobufEventType::Diagnostics,
            EventType::PluginApiTrace => ProtobufEventType::PluginApiTrace,
            EventType::LiveViewStateChanged => ProtobufEventType::LiveViewStateChanged,
            EventType::CommandChanged => ProtobufEventType::CommandChanged,
            EventType::AvailableLayoutInfo => ProtobufEventType::AvailableLayoutInfo,
            EventType::PluginConfigurationChanged => ProtobufEventType::PluginConfigurationChanged,
            EventType::HighlightClicked => ProtobufEventType::HighlightClicked,
            EventType::InitialKeybinds => ProtobufEventType::InitialKeybinds,
            EventType::HostTerminalThemeChanged => ProtobufEventType::HostTerminalThemeChanged,
            EventType::SoftKeyboardVisibilityChanged => {
                ProtobufEventType::SoftKeyboardVisibilityChanged
            },
            EventType::HintText => ProtobufEventType::HintText,
            EventType::ActivePaneScroll => ProtobufEventType::ActivePaneScroll,
            EventType::NestedSessionModeUpdate => ProtobufEventType::NestedSessionModeUpdate,
            EventType::NestedSessionEnded => ProtobufEventType::NestedSessionEnded,
            EventType::ContextMenu => ProtobufEventType::ContextMenu,
            EventType::ConfigChangesDropped => ProtobufEventType::ConfigChangesDropped,
            EventType::AvailableKeybindPresets => ProtobufEventType::AvailableKeybindPresets,
            EventType::ConfigFileChangedSinceRead => ProtobufEventType::ConfigFileChangedSinceRead,
            EventType::PromptResult => ProtobufEventType::PromptResult,
            EventType::SessionSuggestions => ProtobufEventType::SessionSuggestions,
            EventType::SessionCountsUpdate => ProtobufEventType::SessionCountsUpdate,
            EventType::FolderSessionsUpdate => ProtobufEventType::FolderSessionsUpdate,
            EventType::TerminalCommandSubmitted => ProtobufEventType::TerminalCommandSubmitted,
            EventType::SessionPreview => ProtobufEventType::SessionPreview,
            EventType::SavedSessionPreview => ProtobufEventType::SavedSessionPreview,
        })
    }
}

impl From<StyledText> for ProtobufStyledText {
    fn from(styled_text: StyledText) -> Self {
        ProtobufStyledText {
            text: styled_text.text,
            indices: styled_text
                .indices
                .into_iter()
                .map(|inner| ProtobufStyledTextIndices {
                    indices: inner.into_iter().map(|i| i as u32).collect(),
                })
                .collect(),
        }
    }
}

impl From<ProtobufStyledText> for StyledText {
    fn from(styled_text: ProtobufStyledText) -> Self {
        StyledText {
            text: styled_text.text,
            indices: styled_text
                .indices
                .into_iter()
                .map(|inner| inner.indices.into_iter().map(|i| i as usize).collect())
                .collect(),
        }
    }
}

impl From<HostTerminalThemeMode> for ProtobufHostTerminalThemeIndication {
    fn from(mode: HostTerminalThemeMode) -> Self {
        match mode {
            HostTerminalThemeMode::Dark => ProtobufHostTerminalThemeIndication::Dark,
            HostTerminalThemeMode::Light => ProtobufHostTerminalThemeIndication::Light,
        }
    }
}

impl From<ProtobufHostTerminalThemeIndication> for HostTerminalThemeMode {
    fn from(mode: ProtobufHostTerminalThemeIndication) -> Self {
        match mode {
            ProtobufHostTerminalThemeIndication::Dark => HostTerminalThemeMode::Dark,
            ProtobufHostTerminalThemeIndication::Light => HostTerminalThemeMode::Light,
        }
    }
}

impl From<ProtobufResurrectableSession> for (String, Duration) {
    fn from(protobuf_resurrectable_session: ProtobufResurrectableSession) -> (String, Duration) {
        (
            protobuf_resurrectable_session.name,
            Duration::from_secs(protobuf_resurrectable_session.creation_time),
        )
    }
}

impl From<(String, Duration)> for ProtobufResurrectableSession {
    fn from(session_name_and_creation_time: (String, Duration)) -> ProtobufResurrectableSession {
        ProtobufResurrectableSession {
            name: session_name_and_creation_time.0,
            creation_time: session_name_and_creation_time.1.as_secs(),
        }
    }
}

impl From<&ProtobufFileMetadata> for Option<FileMetadata> {
    fn from(protobuf_file_metadata: &ProtobufFileMetadata) -> Option<FileMetadata> {
        if protobuf_file_metadata.metadata_is_set {
            Some(FileMetadata {
                is_file: protobuf_file_metadata.is_file,
                is_dir: protobuf_file_metadata.is_dir,
                is_symlink: protobuf_file_metadata.is_symlink,
                len: protobuf_file_metadata.len,
            })
        } else {
            None
        }
    }
}

impl From<Option<FileMetadata>> for ProtobufFileMetadata {
    fn from(file_metadata: Option<FileMetadata>) -> ProtobufFileMetadata {
        match file_metadata {
            Some(file_metadata) => ProtobufFileMetadata {
                metadata_is_set: true,
                is_file: file_metadata.is_file,
                is_dir: file_metadata.is_dir,
                is_symlink: file_metadata.is_symlink,
                len: file_metadata.len,
            },
            None => ProtobufFileMetadata {
                metadata_is_set: false,
                ..Default::default()
            },
        }
    }
}

#[test]
fn serialize_mode_update_event() {
    use prost::Message;
    let mode_update_event = Event::ModeUpdate(Default::default());
    let protobuf_event: ProtobufEvent = mode_update_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        mode_update_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_mode_update_event_with_non_default_values() {
    use crate::data::{BareKey, Palette, PaletteColor, ThemeHue};
    use prost::Message;
    let mode_update_event = Event::ModeUpdate(ModeInfo {
        mode: InputMode::Locked,
        keybinds: vec![
            (
                InputMode::Locked,
                vec![(
                    KeyWithModifier::new(BareKey::Char('b')).with_alt_modifier(),
                    vec![Action::SwitchToMode {
                        input_mode: InputMode::Normal,
                    }],
                )],
            ),
            (
                InputMode::Tab,
                vec![(
                    KeyWithModifier::new(BareKey::Up).with_alt_modifier(),
                    vec![Action::SwitchToMode {
                        input_mode: InputMode::Pane,
                    }],
                )],
            ),
            (
                InputMode::Pane,
                vec![
                    (
                        KeyWithModifier::new(BareKey::Char('b')).with_ctrl_modifier(),
                        vec![
                            Action::SwitchToMode {
                                input_mode: InputMode::Tmux,
                            },
                            Action::Write {
                                key_with_modifier: None,
                                bytes: vec![10],
                                is_kitty_keyboard_protocol: false,
                            },
                        ],
                    ),
                    (
                        KeyWithModifier::new(BareKey::Char('a')),
                        vec![Action::WriteChars {
                            chars: "foo".to_owned(),
                        }],
                    ),
                ],
            ),
        ],
        style: Style {
            colors: Palette {
                source: crate::data::PaletteSource::Default,
                theme_hue: ThemeHue::Light,
                fg: PaletteColor::Rgb((1, 1, 1)),
                bg: PaletteColor::Rgb((200, 200, 200)),
                black: PaletteColor::EightBit(1),
                red: PaletteColor::EightBit(2),
                green: PaletteColor::EightBit(2),
                yellow: PaletteColor::EightBit(2),
                blue: PaletteColor::EightBit(2),
                magenta: PaletteColor::EightBit(2),
                cyan: PaletteColor::EightBit(2),
                white: PaletteColor::EightBit(2),
                orange: PaletteColor::EightBit(2),
                gray: PaletteColor::EightBit(2),
                purple: PaletteColor::EightBit(2),
                gold: PaletteColor::EightBit(2),
                silver: PaletteColor::EightBit(2),
                pink: PaletteColor::EightBit(2),
                brown: PaletteColor::Rgb((222, 221, 220)),
            }
            .into(),
            // TODO: replace default
            rounded_corners: true,
            hide_session_name: false,
            border_style: crate::data::BorderStyle::with_rounded_corners(true),
            floating_border_style: crate::data::BorderStyle::with_rounded_corners(true),
        },
        capabilities: PluginCapabilities { arrow_fonts: false },
        session_name: Some("my awesome test session".to_owned()),
        base_mode: Some(InputMode::Locked),
        editor: Some(PathBuf::from("my_awesome_editor")),
        shell: Some(PathBuf::from("my_awesome_shell")),
        web_clients_allowed: Some(true),
        web_sharing: Some(WebSharing::default()),
        currently_marking_pane_group: Some(false),
        is_web_client: Some(false),
        web_server_ip: IpAddr::from_str("127.0.0.1").ok(),
        web_server_port: Some(8082),
        web_server_capability: Some(true),
        pane_frame_style: Some(crate::input::options::PaneFrameStyle::Titles),
        session_dimmed: Some(true),
        session_ancestry: vec!["work".to_owned(), "prod".to_owned()],
        host_fullscreen: Some(true),
        nested_ascend_keys: vec![
            KeyWithModifier::new(BareKey::Char('o')).with_ctrl_modifier(),
            KeyWithModifier::new(BareKey::Up),
        ],
        session_ascended: Some(true),
        nested_descend_keys: vec![
            KeyWithModifier::new(BareKey::Char('o')).with_ctrl_modifier(),
            KeyWithModifier::new(BareKey::Down),
        ],
        remote_client: Some("over SSH from 192.168.1.5".to_owned()),
        hidden_bars: HiddenBars::from_names(&["tab-bar"]),
    });
    let protobuf_event: ProtobufEvent = mode_update_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        mode_update_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_tab_update_event() {
    use prost::Message;
    let tab_update_event = Event::TabUpdate(Default::default());
    let protobuf_event: ProtobufEvent = tab_update_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        tab_update_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_tab_update_event_with_non_default_values() {
    use prost::Message;
    let tab_update_event = Event::TabUpdate(vec![
        TabInfo {
            position: 0,
            name: "First tab".to_owned(),
            active: true,
            panes_to_hide: 2,
            is_fullscreen_active: true,
            is_sync_panes_active: false,
            are_floating_panes_visible: true,
            other_focused_clients: vec![2, 3, 4],
            other_focused_client_slots: vec![1, 2, 3],
            active_swap_layout_name: Some("my cool swap layout".to_owned()),
            is_swap_layout_dirty: false,
            viewport_rows: 10,
            viewport_columns: 10,
            display_area_rows: 10,
            display_area_columns: 10,
            selectable_tiled_panes_count: 10,
            selectable_floating_panes_count: 10,
            tab_id: 0,
            has_bell_notification: false,
            is_flashing_bell: false,
            attention: Default::default(),
        },
        TabInfo {
            position: 1,
            name: "Secondtab".to_owned(),
            active: false,
            panes_to_hide: 5,
            is_fullscreen_active: false,
            is_sync_panes_active: true,
            are_floating_panes_visible: true,
            other_focused_clients: vec![1, 5, 111],
            other_focused_client_slots: vec![1, 2, 3],
            active_swap_layout_name: None,
            is_swap_layout_dirty: true,
            viewport_rows: 10,
            viewport_columns: 10,
            display_area_rows: 10,
            display_area_columns: 10,
            selectable_tiled_panes_count: 10,
            selectable_floating_panes_count: 10,
            tab_id: 1,
            has_bell_notification: false,
            is_flashing_bell: false,
            attention: Default::default(),
        },
        TabInfo::default(),
    ]);
    let protobuf_event: ProtobufEvent = tab_update_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        tab_update_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_pane_update_event() {
    use prost::Message;
    let pane_update_event = Event::PaneUpdate(Default::default());
    let protobuf_event: ProtobufEvent = pane_update_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        pane_update_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_hint_text_event() {
    use prost::Message;
    let hint_text_event = Event::HintText(BTreeMap::from([
        (
            10,
            StyledText {
                text: "group".to_owned(),
                indices: vec![vec![0]],
            },
        ),
        (
            42,
            StyledText {
                text: "resize".to_owned(),
                indices: vec![vec![0, 1], vec![3]],
            },
        ),
    ]));
    let protobuf_event: ProtobufEvent = hint_text_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        hint_text_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_active_pane_scroll_event() {
    use prost::Message;
    for active_pane_scroll_event in [
        Event::ActivePaneScroll(Some((3, 12))),
        Event::ActivePaneScroll(None),
    ] {
        let protobuf_event: ProtobufEvent = active_pane_scroll_event.clone().try_into().unwrap();
        let serialized_protobuf_event = protobuf_event.encode_to_vec();
        let deserialized_protobuf_event: ProtobufEvent =
            Message::decode(serialized_protobuf_event.as_slice()).unwrap();
        let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
        assert_eq!(
            active_pane_scroll_event, deserialized_event,
            "Event properly serialized/deserialized without change"
        );
    }
}

#[test]
fn serialize_key_event() {
    use crate::data::BareKey;
    use prost::Message;
    let key_event = Event::Key(KeyWithModifier::new(BareKey::Char('a')).with_ctrl_modifier());
    let protobuf_event: ProtobufEvent = key_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        key_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_mouse_event() {
    use prost::Message;
    let mouse_event = Event::Mouse(Mouse::LeftClick(1, 1));
    let protobuf_event: ProtobufEvent = mouse_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        mouse_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_mouse_event_without_position() {
    use prost::Message;
    let mouse_event = Event::Mouse(Mouse::ScrollUp(17));
    let protobuf_event: ProtobufEvent = mouse_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        mouse_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_timer_event() {
    use prost::Message;
    let timer_event = Event::Timer(1.5);
    let protobuf_event: ProtobufEvent = timer_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        timer_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_copy_to_clipboard_event() {
    use prost::Message;
    let copy_event = Event::CopyToClipboard(CopyDestination::Primary);
    let protobuf_event: ProtobufEvent = copy_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        copy_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_clipboard_failure_event() {
    use prost::Message;
    let copy_event = Event::SystemClipboardFailure;
    let protobuf_event: ProtobufEvent = copy_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        copy_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_input_received_event() {
    use prost::Message;
    let input_received_event = Event::InputReceived;
    let protobuf_event: ProtobufEvent = input_received_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        input_received_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_visible_event() {
    use prost::Message;
    let visible_event = Event::Visible(true);
    let protobuf_event: ProtobufEvent = visible_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        visible_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_custom_message_event() {
    use prost::Message;
    let custom_message_event = Event::CustomMessage("foo".to_owned(), "bar".to_owned());
    let protobuf_event: ProtobufEvent = custom_message_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        custom_message_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_file_system_create_event() {
    use prost::Message;
    let file_system_event = Event::FileSystemCreate(vec![
        ("/absolute/path".into(), None),
        ("./relative_path".into(), Default::default()),
    ]);
    let protobuf_event: ProtobufEvent = file_system_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        file_system_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_file_system_read_event() {
    use prost::Message;
    let file_system_event = Event::FileSystemRead(vec![
        ("/absolute/path".into(), None),
        ("./relative_path".into(), Default::default()),
    ]);
    let protobuf_event: ProtobufEvent = file_system_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        file_system_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_file_system_update_event() {
    use prost::Message;
    let file_system_event = Event::FileSystemUpdate(vec![
        ("/absolute/path".into(), None),
        ("./relative_path".into(), Some(Default::default())),
    ]);
    let protobuf_event: ProtobufEvent = file_system_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        file_system_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_file_system_delete_event() {
    use prost::Message;
    let file_system_event = Event::FileSystemDelete(vec![
        ("/absolute/path".into(), None),
        ("./relative_path".into(), Default::default()),
    ]);
    let protobuf_event: ProtobufEvent = file_system_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        file_system_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_session_update_event() {
    use prost::Message;
    let session_update_event = Event::SessionUpdate(Default::default(), Default::default());
    let protobuf_event: ProtobufEvent = session_update_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        session_update_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_session_update_event_with_non_default_values() {
    use prost::Message;
    let tab_infos = vec![
        TabInfo {
            position: 0,
            name: "First tab".to_owned(),
            active: true,
            panes_to_hide: 2,
            is_fullscreen_active: true,
            is_sync_panes_active: false,
            are_floating_panes_visible: true,
            other_focused_clients: vec![2, 3, 4],
            other_focused_client_slots: vec![1, 2, 3],
            active_swap_layout_name: Some("my cool swap layout".to_owned()),
            is_swap_layout_dirty: false,
            viewport_rows: 10,
            viewport_columns: 10,
            display_area_rows: 10,
            display_area_columns: 10,
            selectable_tiled_panes_count: 10,
            selectable_floating_panes_count: 10,
            tab_id: 0,
            has_bell_notification: false,
            is_flashing_bell: false,
            attention: Default::default(),
        },
        TabInfo {
            position: 1,
            name: "Secondtab".to_owned(),
            active: false,
            panes_to_hide: 5,
            is_fullscreen_active: false,
            is_sync_panes_active: true,
            are_floating_panes_visible: true,
            other_focused_clients: vec![1, 5, 111],
            other_focused_client_slots: vec![1, 2, 3],
            active_swap_layout_name: None,
            is_swap_layout_dirty: true,
            viewport_rows: 10,
            viewport_columns: 10,
            display_area_rows: 10,
            display_area_columns: 10,
            selectable_tiled_panes_count: 10,
            selectable_floating_panes_count: 10,
            tab_id: 1,
            has_bell_notification: false,
            is_flashing_bell: false,
            attention: Default::default(),
        },
        TabInfo::default(),
    ];
    let mut panes = HashMap::new();
    let mut index_in_pane_group_1 = BTreeMap::new();
    index_in_pane_group_1.insert(1, 0);
    index_in_pane_group_1.insert(2, 0);
    index_in_pane_group_1.insert(3, 0);
    let mut index_in_pane_group_2 = BTreeMap::new();
    index_in_pane_group_2.insert(1, 1);
    index_in_pane_group_2.insert(2, 1);
    index_in_pane_group_2.insert(3, 1);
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
            index_in_pane_group: index_in_pane_group_1,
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
            is_collapsed: true,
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
            index_in_pane_group: index_in_pane_group_2,
            default_fg: None,
            default_bg: None,
            nested_session_name: None,
            attention: Default::default(),
            command_state: Default::default(),
            program_status: Default::default(),
        },
    ];
    panes.insert(0, panes_list);
    let mut plugins = BTreeMap::new();
    let mut plugin_configuration = BTreeMap::new();
    plugin_configuration.insert("config_key".to_owned(), "config_value".to_owned());
    plugins.insert(
        1,
        PluginInfo {
            location: "https://example.com/my-plugin.wasm".to_owned(),
            configuration: plugin_configuration,
        },
    );
    let mut tab_history = BTreeMap::new();
    tab_history.insert(1, vec![1, 2, 3]);
    tab_history.insert(2, vec![1, 2, 3]);
    let session_info_1 = SessionInfo {
        name: "session 1".to_owned(),
        tabs: tab_infos,
        panes: PaneManifest { panes },
        connected_clients: 2,
        is_current_session: true,
        available_layouts: vec![
            LayoutInfo::File(
                "layout 1".to_owned(),
                LayoutMetadata {
                    tabs: vec![],
                    creation_time: "0".to_owned(),
                    update_time: "0".to_owned(),
                },
            ),
            LayoutInfo::BuiltIn("layout2".to_owned()),
            LayoutInfo::File(
                "layout3".to_owned(),
                LayoutMetadata {
                    tabs: vec![],
                    creation_time: "0".to_owned(),
                    update_time: "0".to_owned(),
                },
            ),
        ],
        plugins,
        web_clients_allowed: false,
        web_client_count: 1,
        tab_history,
        pane_history: Default::default(),
        creation_time: Duration::from_secs(100),
        web_sharing_disabled: false,
        attention_muted: Default::default(),
    };
    let session_info_2 = SessionInfo {
        name: "session 2".to_owned(),
        tabs: vec![],
        panes: PaneManifest {
            panes: HashMap::new(),
        },
        connected_clients: 0,
        is_current_session: false,
        available_layouts: vec![
            LayoutInfo::File(
                "layout 1".to_owned(),
                LayoutMetadata {
                    tabs: vec![],
                    creation_time: "0".to_owned(),
                    update_time: "0".to_owned(),
                },
            ),
            LayoutInfo::BuiltIn("layout2".to_owned()),
            LayoutInfo::File(
                "layout3".to_owned(),
                LayoutMetadata {
                    tabs: vec![],
                    creation_time: "0".to_owned(),
                    update_time: "0".to_owned(),
                },
            ),
        ],
        plugins: Default::default(),
        web_clients_allowed: false,
        web_client_count: 0,
        tab_history: Default::default(),
        pane_history: Default::default(),
        creation_time: Duration::from_secs(200),
        web_sharing_disabled: false,
        attention_muted: Default::default(),
    };
    let session_infos = vec![session_info_1, session_info_2];
    let resurrectable_sessions = vec![];

    let session_update_event = Event::SessionUpdate(session_infos, resurrectable_sessions);
    let protobuf_event: ProtobufEvent = session_update_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        session_update_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

// note: ProtobufPaneId and ProtobufPaneType are not the same as the ones defined in plugin_command.rs
// this is a duplicate type - we are forced to do this because protobuffs do not support recursive
// imports
impl TryFrom<ProtobufPaneId> for PaneId {
    type Error = &'static str;
    fn try_from(protobuf_pane_id: ProtobufPaneId) -> Result<Self, &'static str> {
        match ProtobufPaneType::try_from(protobuf_pane_id.pane_type).ok() {
            Some(ProtobufPaneType::Terminal) => Ok(PaneId::Terminal(protobuf_pane_id.id)),
            Some(ProtobufPaneType::Plugin) => Ok(PaneId::Plugin(protobuf_pane_id.id)),
            None => Err("Failed to convert PaneId"),
        }
    }
}

// note: ProtobufPaneId and ProtobufPaneType are not the same as the ones defined in plugin_command.rs
// this is a duplicate type - we are forced to do this because protobuffs do not support recursive
// imports
impl TryFrom<PaneId> for ProtobufPaneId {
    type Error = &'static str;
    fn try_from(pane_id: PaneId) -> Result<Self, &'static str> {
        match pane_id {
            PaneId::Terminal(id) => Ok(ProtobufPaneId {
                pane_type: ProtobufPaneType::Terminal as i32,
                id,
            }),
            PaneId::Plugin(id) => Ok(ProtobufPaneId {
                pane_type: ProtobufPaneType::Plugin as i32,
                id,
            }),
        }
    }
}

impl Into<ProtobufWebSharing> for WebSharing {
    fn into(self) -> ProtobufWebSharing {
        match self {
            WebSharing::On => ProtobufWebSharing::On,
            WebSharing::Off => ProtobufWebSharing::Off,
            WebSharing::Disabled => ProtobufWebSharing::Disabled,
        }
    }
}

impl Into<WebSharing> for ProtobufWebSharing {
    fn into(self) -> WebSharing {
        match self {
            ProtobufWebSharing::On => WebSharing::On,
            ProtobufWebSharing::Off => WebSharing::Off,
            ProtobufWebSharing::Disabled => WebSharing::Disabled,
        }
    }
}

impl Into<ProtobufPaneFrameStyle> for crate::input::options::PaneFrameStyle {
    fn into(self) -> ProtobufPaneFrameStyle {
        match self {
            crate::input::options::PaneFrameStyle::Full => ProtobufPaneFrameStyle::Full,
            crate::input::options::PaneFrameStyle::Titles => ProtobufPaneFrameStyle::Titles,
            crate::input::options::PaneFrameStyle::None => ProtobufPaneFrameStyle::None,
        }
    }
}

impl Into<crate::input::options::PaneFrameStyle> for ProtobufPaneFrameStyle {
    fn into(self) -> crate::input::options::PaneFrameStyle {
        match self {
            ProtobufPaneFrameStyle::Full => crate::input::options::PaneFrameStyle::Full,
            ProtobufPaneFrameStyle::Titles => crate::input::options::PaneFrameStyle::Titles,
            ProtobufPaneFrameStyle::None => crate::input::options::PaneFrameStyle::None,
        }
    }
}

impl TryFrom<WebServerStatus> for ProtobufWebServerStatusPayload {
    type Error = &'static str;
    fn try_from(web_server_status: WebServerStatus) -> Result<Self, &'static str> {
        match web_server_status {
            WebServerStatus::Online(url) => Ok(ProtobufWebServerStatusPayload {
                web_server_status_indication: WebServerStatusIndication::Online as i32,
                payload: Some(url),
            }),
            WebServerStatus::DifferentVersion(version) => Ok(ProtobufWebServerStatusPayload {
                web_server_status_indication: WebServerStatusIndication::DifferentVersion as i32,
                payload: Some(format!("{}", version)),
            }),
            WebServerStatus::Offline => Ok(ProtobufWebServerStatusPayload {
                web_server_status_indication: WebServerStatusIndication::Offline as i32,
                payload: None,
            }),
        }
    }
}

impl TryFrom<ProtobufWebServerStatusPayload> for WebServerStatus {
    type Error = &'static str;
    fn try_from(
        protobuf_web_server_status: ProtobufWebServerStatusPayload,
    ) -> Result<Self, &'static str> {
        match WebServerStatusIndication::try_from(
            protobuf_web_server_status.web_server_status_indication,
        )
        .ok()
        {
            Some(WebServerStatusIndication::Online) => {
                let payload = protobuf_web_server_status
                    .payload
                    .ok_or("payload_not_found")?;
                Ok(WebServerStatus::Online(payload))
            },
            Some(WebServerStatusIndication::DifferentVersion) => {
                let payload = protobuf_web_server_status
                    .payload
                    .ok_or("payload_not_found")?;
                Ok(WebServerStatus::DifferentVersion(payload))
            },
            Some(WebServerStatusIndication::Offline) => Ok(WebServerStatus::Offline),
            None => Err("Unknown status"),
        }
    }
}

impl TryFrom<ProtobufPaneRenderReportPayload> for HashMap<PaneId, PaneContents> {
    type Error = &'static str;
    fn try_from(protobuf_payload: ProtobufPaneRenderReportPayload) -> Result<Self, &'static str> {
        let mut pane_contents_map = HashMap::new();

        for entry in protobuf_payload.pane_contents {
            let pane_id = entry
                .pane_id
                .ok_or("Missing pane_id in PaneContentsEntry")?
                .try_into()?;
            let pane_contents = entry
                .pane_contents
                .ok_or("Missing pane_contents in PaneContentsEntry")?
                .try_into()?;
            pane_contents_map.insert(pane_id, pane_contents);
        }

        Ok(pane_contents_map)
    }
}

impl TryFrom<HashMap<PaneId, PaneContents>> for ProtobufPaneRenderReportPayload {
    type Error = &'static str;
    fn try_from(pane_contents_map: HashMap<PaneId, PaneContents>) -> Result<Self, &'static str> {
        let mut pane_contents_vec = vec![];

        for (pane_id, pane_contents) in pane_contents_map {
            pane_contents_vec.push(ProtobufPaneContentsEntry {
                pane_id: Some(pane_id.try_into()?),
                pane_contents: Some(pane_contents.try_into()?),
            });
        }

        Ok(ProtobufPaneRenderReportPayload {
            pane_contents: pane_contents_vec,
        })
    }
}

impl TryFrom<ProtobufPaneContents> for PaneContents {
    type Error = &'static str;
    fn try_from(protobuf_contents: ProtobufPaneContents) -> Result<Self, &'static str> {
        let selected_text = protobuf_contents
            .selected_text
            .map(|st| st.try_into())
            .transpose()?;
        let cursor = protobuf_contents
            .cursor
            .map(|p| (p.column as usize, p.line as usize));

        Ok(PaneContents {
            viewport: protobuf_contents.viewport,
            selected_text,
            lines_above_viewport: protobuf_contents.lines_above_viewport,
            lines_below_viewport: protobuf_contents.lines_below_viewport,
            cursor,
        })
    }
}

impl TryFrom<PaneContents> for ProtobufPaneContents {
    type Error = &'static str;
    fn try_from(pane_contents: PaneContents) -> Result<Self, &'static str> {
        let selected_text = pane_contents
            .selected_text
            .map(|st| st.try_into())
            .transpose()?;
        let cursor = pane_contents.cursor.map(|(x, y)| ProtobufPosition {
            line: y as i64,
            column: x as i64,
        });

        Ok(ProtobufPaneContents {
            viewport: pane_contents.viewport,
            selected_text,
            lines_above_viewport: pane_contents.lines_above_viewport,
            lines_below_viewport: pane_contents.lines_below_viewport,
            cursor,
        })
    }
}

impl TryFrom<ProtobufPaneScrollbackResponse> for PaneScrollbackResponse {
    type Error = &'static str;
    fn try_from(protobuf_response: ProtobufPaneScrollbackResponse) -> Result<Self, &'static str> {
        match protobuf_response.response {
            Some(pane_scrollback_response::Response::Ok(pane_contents)) => {
                Ok(PaneScrollbackResponse::Ok(pane_contents.try_into()?))
            },
            Some(pane_scrollback_response::Response::Err(error_msg)) => {
                Ok(PaneScrollbackResponse::Err(error_msg))
            },
            None => Err("PaneScrollbackResponse missing response field"),
        }
    }
}

impl TryFrom<PaneScrollbackResponse> for ProtobufPaneScrollbackResponse {
    type Error = &'static str;
    fn try_from(response: PaneScrollbackResponse) -> Result<Self, &'static str> {
        let response_field = match response {
            PaneScrollbackResponse::Ok(pane_contents) => {
                pane_scrollback_response::Response::Ok(pane_contents.try_into()?)
            },
            PaneScrollbackResponse::Err(error_msg) => {
                pane_scrollback_response::Response::Err(error_msg)
            },
        };
        Ok(ProtobufPaneScrollbackResponse {
            response: Some(response_field),
        })
    }
}

fn nested_session_keybinds_error_to_protobuf(
    error: NestedSessionKeybindsError,
) -> ProtobufNestedSessionKeybindsError {
    match error {
        NestedSessionKeybindsError::NotANestedSession => {
            ProtobufNestedSessionKeybindsError::NestedKeybindsNotANestedSession
        },
        NestedSessionKeybindsError::NotSupported => {
            ProtobufNestedSessionKeybindsError::NestedKeybindsNotSupported
        },
        NestedSessionKeybindsError::GuestUnresponsive => {
            ProtobufNestedSessionKeybindsError::NestedKeybindsGuestUnresponsive
        },
        NestedSessionKeybindsError::GuestGone => {
            ProtobufNestedSessionKeybindsError::NestedKeybindsGuestGone
        },
        NestedSessionKeybindsError::TooLarge => {
            ProtobufNestedSessionKeybindsError::NestedKeybindsTooLarge
        },
        NestedSessionKeybindsError::Timeout => {
            ProtobufNestedSessionKeybindsError::NestedKeybindsTimeout
        },
    }
}

fn nested_session_keybinds_error_from_protobuf(
    error: ProtobufNestedSessionKeybindsError,
) -> NestedSessionKeybindsError {
    match error {
        ProtobufNestedSessionKeybindsError::NestedKeybindsNotANestedSession => {
            NestedSessionKeybindsError::NotANestedSession
        },
        ProtobufNestedSessionKeybindsError::NestedKeybindsNotSupported => {
            NestedSessionKeybindsError::NotSupported
        },
        ProtobufNestedSessionKeybindsError::NestedKeybindsGuestUnresponsive => {
            NestedSessionKeybindsError::GuestUnresponsive
        },
        ProtobufNestedSessionKeybindsError::NestedKeybindsGuestGone => {
            NestedSessionKeybindsError::GuestGone
        },
        ProtobufNestedSessionKeybindsError::NestedKeybindsTooLarge => {
            NestedSessionKeybindsError::TooLarge
        },
        ProtobufNestedSessionKeybindsError::NestedKeybindsTimeout => {
            NestedSessionKeybindsError::Timeout
        },
    }
}

pub fn nested_session_keybinds_response_to_protobuf(
    response: NestedSessionKeybindsResponse,
) -> Result<ProtobufNestedSessionKeybindsResponse, &'static str> {
    use super::generated_api::api::event::nested_session_keybinds_response::Response;
    let response_field = match response {
        Ok(nested_session_keybinds) => {
            let mode: ProtobufInputMode = nested_session_keybinds.mode.try_into()?;
            let base_mode = nested_session_keybinds
                .base_mode
                .map(ProtobufInputMode::try_from)
                .transpose()?
                .map(|base_mode| base_mode as i32);
            Response::Ok(ProtobufNestedSessionKeybindsResult {
                session_path: nested_session_keybinds.session_path,
                mode: mode as i32,
                base_mode,
                keybinds: keybinds_to_protobuf(nested_session_keybinds.keybinds),
                keybinds_generation: nested_session_keybinds.keybinds_generation,
            })
        },
        Err(error) => Response::Err(nested_session_keybinds_error_to_protobuf(error) as i32),
    };
    Ok(ProtobufNestedSessionKeybindsResponse {
        response: Some(response_field),
    })
}

pub fn nested_session_keybinds_response_from_protobuf(
    protobuf_response: ProtobufNestedSessionKeybindsResponse,
) -> Result<NestedSessionKeybindsResponse, &'static str> {
    use super::generated_api::api::event::nested_session_keybinds_response::Response;
    match protobuf_response.response {
        Some(Response::Ok(result)) => {
            let mode: InputMode = ProtobufInputMode::try_from(result.mode)
                .map_err(|_| "Malformed InputMode in NestedSessionKeybindsResponse")?
                .try_into()?;
            let base_mode = result
                .base_mode
                .and_then(|base_mode| ProtobufInputMode::try_from(base_mode).ok())
                .and_then(|base_mode| InputMode::try_from(base_mode).ok());
            Ok(Ok(NestedSessionKeybinds {
                session_path: result.session_path,
                mode,
                base_mode,
                keybinds: keybinds_from_protobuf(result.keybinds),
                keybinds_generation: result.keybinds_generation,
            }))
        },
        Some(Response::Err(error)) => {
            let error = ProtobufNestedSessionKeybindsError::try_from(error)
                .map_err(|_| "Unknown error in NestedSessionKeybindsResponse")?;
            Ok(Err(nested_session_keybinds_error_from_protobuf(error)))
        },
        None => Err("NestedSessionKeybindsResponse missing response field"),
    }
}

impl TryFrom<ProtobufSelectedText> for SelectedText {
    type Error = &'static str;
    fn try_from(protobuf_selected_text: ProtobufSelectedText) -> Result<Self, &'static str> {
        Ok(SelectedText {
            start: protobuf_selected_text
                .start
                .ok_or("Missing start in SelectedText")?
                .try_into()?,
            end: protobuf_selected_text
                .end
                .ok_or("Missing end in SelectedText")?
                .try_into()?,
        })
    }
}

impl TryFrom<SelectedText> for ProtobufSelectedText {
    type Error = &'static str;
    fn try_from(selected_text: SelectedText) -> Result<Self, &'static str> {
        Ok(ProtobufSelectedText {
            start: Some(selected_text.start.try_into()?),
            end: Some(selected_text.end.try_into()?),
        })
    }
}

#[test]
fn serialize_nested_session_mode_update_event() {
    use prost::Message;
    let nested_session_mode_update_event = Event::NestedSessionModeUpdate {
        pane_id: PaneId::Terminal(3),
        session_path: vec!["middle".to_owned(), "inner".to_owned()],
        mode: InputMode::Pane,
        base_mode: Some(InputMode::Locked),
        keybinds_generation: 7,
    };
    let protobuf_event: ProtobufEvent =
        nested_session_mode_update_event.clone().try_into().unwrap();
    let serialized_protobuf_event = protobuf_event.encode_to_vec();
    let deserialized_protobuf_event: ProtobufEvent =
        Message::decode(serialized_protobuf_event.as_slice()).unwrap();
    let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
    assert_eq!(
        nested_session_mode_update_event, deserialized_event,
        "Event properly serialized/deserialized without change"
    );
}

#[test]
fn serialize_nested_session_ended_event() {
    use prost::Message;
    for reason in [
        NestedSessionEndReason::Exited,
        NestedSessionEndReason::Unresponsive,
    ] {
        let nested_session_ended_event = Event::NestedSessionEnded {
            pane_id: PaneId::Terminal(3),
            reason,
        };
        let protobuf_event: ProtobufEvent = nested_session_ended_event.clone().try_into().unwrap();
        let serialized_protobuf_event = protobuf_event.encode_to_vec();
        let deserialized_protobuf_event: ProtobufEvent =
            Message::decode(serialized_protobuf_event.as_slice()).unwrap();
        let deserialized_event: Event = deserialized_protobuf_event.try_into().unwrap();
        assert_eq!(nested_session_ended_event, deserialized_event);
    }
}

#[test]
fn serialize_nested_session_keybinds_response() {
    use crate::data::BareKey;
    use prost::Message;
    let ok_response: NestedSessionKeybindsResponse = Ok(NestedSessionKeybinds {
        session_path: vec!["guest session".to_owned()],
        mode: InputMode::Pane,
        base_mode: Some(InputMode::Normal),
        keybinds: vec![
            (
                InputMode::Normal,
                vec![(
                    KeyWithModifier::new(BareKey::Char('g')).with_ctrl_modifier(),
                    vec![Action::SwitchToMode {
                        input_mode: InputMode::Pane,
                    }],
                )],
            ),
            (
                InputMode::Pane,
                vec![(
                    KeyWithModifier::new(BareKey::Char('x')),
                    vec![Action::CloseFocus],
                )],
            ),
        ],
        keybinds_generation: 3,
    });
    let mut responses = vec![ok_response];
    for error in [
        NestedSessionKeybindsError::NotANestedSession,
        NestedSessionKeybindsError::NotSupported,
        NestedSessionKeybindsError::GuestUnresponsive,
        NestedSessionKeybindsError::GuestGone,
        NestedSessionKeybindsError::TooLarge,
        NestedSessionKeybindsError::Timeout,
    ] {
        responses.push(Err(error));
    }
    for response in responses {
        let encoded = nested_session_keybinds_response_to_protobuf(response.clone())
            .unwrap()
            .encode_to_vec();
        let decoded = nested_session_keybinds_response_from_protobuf(
            ProtobufNestedSessionKeybindsResponse::decode(encoded.as_slice()).unwrap(),
        )
        .unwrap();
        assert_eq!(response, decoded);
    }
}

#[test]
fn a_key_with_no_protobuf_form_costs_only_its_own_binding() {
    use crate::data::BareKey;
    // Only f1 through f12 have a protobuf representation.
    let unrepresentable_key = KeyWithModifier::new(BareKey::F(20));
    let representable_key = KeyWithModifier::new(BareKey::Char('x'));
    let keybinds = vec![(
        InputMode::Normal,
        vec![
            (unrepresentable_key, vec![Action::CloseFocus]),
            (representable_key.clone(), vec![Action::CloseFocus]),
        ],
    )];

    let converted = keybinds_from_protobuf(keybinds_to_protobuf(keybinds));

    assert_eq!(
        converted,
        vec![(
            InputMode::Normal,
            vec![(representable_key, vec![Action::CloseFocus])]
        )]
    );
}

#[test]
fn event_to_protobuf_with_keybinds_matches_embedded_keybinds() {
    use crate::data::BareKey;
    use prost::Message;
    let keybinds: KeybindsVec = vec![
        (
            InputMode::Normal,
            vec![
                (
                    KeyWithModifier::new(BareKey::Char('p')).with_ctrl_modifier(),
                    vec![Action::SwitchToMode {
                        input_mode: InputMode::Pane,
                    }],
                ),
                (
                    KeyWithModifier::new(BareKey::Char('q')).with_ctrl_modifier(),
                    vec![Action::Quit],
                ),
            ],
        ),
        (
            InputMode::Pane,
            vec![(
                KeyWithModifier::new(BareKey::Esc),
                vec![Action::SwitchToMode {
                    input_mode: InputMode::Normal,
                }],
            )],
        ),
    ];
    let mode_info_without_keybinds = ModeInfo {
        mode: InputMode::Pane,
        base_mode: Some(InputMode::Normal),
        session_name: Some("session".to_owned()),
        ..Default::default()
    };
    let mode_info_with_keybinds = ModeInfo {
        keybinds: keybinds.clone(),
        ..mode_info_without_keybinds.clone()
    };
    let expected: ProtobufEvent = Event::ModeUpdate(mode_info_with_keybinds)
        .try_into()
        .unwrap();
    let with_shared_keybinds = event_to_protobuf_with_keybinds(
        Event::ModeUpdate(mode_info_without_keybinds.clone()),
        Some(&keybinds),
    )
    .unwrap();
    assert_eq!(
        expected.encode_to_vec(),
        with_shared_keybinds.encode_to_vec()
    );

    let expected_empty: ProtobufEvent = Event::ModeUpdate(mode_info_without_keybinds.clone())
        .try_into()
        .unwrap();
    let without_shared_keybinds =
        event_to_protobuf_with_keybinds(Event::ModeUpdate(mode_info_without_keybinds), None)
            .unwrap();
    assert_eq!(
        expected_empty.encode_to_vec(),
        without_shared_keybinds.encode_to_vec()
    );
}

#[test]
fn event_from_protobuf_bytes_matches_full_decoding() {
    use crate::input::config::Config;
    use prost::Message;
    let keybinds = Config::from_default_assets()
        .unwrap()
        .keybinds
        .to_keybinds_vec();
    let events = vec![
        Event::InitialKeybinds(keybinds.clone()),
        Event::InitialKeybinds(vec![]),
        Event::ModeUpdate(ModeInfo {
            keybinds,
            ..Default::default()
        }),
        Event::TabUpdate(vec![TabInfo {
            name: "tab".to_owned(),
            active: true,
            ..Default::default()
        }]),
        Event::InputReceived,
    ];
    for event in events {
        let bytes = ProtobufEvent::try_from(event.clone())
            .unwrap()
            .encode_to_vec();
        let fully_decoded: Event = ProtobufEvent::decode(bytes.as_slice())
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(event_from_protobuf_bytes(&bytes).unwrap(), fully_decoded);
    }
}
impl From<KeybindPresetInfo> for ProtobufKeybindPresetInfo {
    fn from(info: KeybindPresetInfo) -> Self {
        ProtobufKeybindPresetInfo {
            name: info.name,
            display_name: info.display_name,
            description: info.description,
            source: match info.source {
                KeybindPresetSource::BuiltIn => ProtobufKeybindPresetSource::BuiltIn,
                KeybindPresetSource::Folder => ProtobufKeybindPresetSource::Folder,
                KeybindPresetSource::File => ProtobufKeybindPresetSource::File,
            } as i32,
            placeholders: info.placeholders,
            path: info.path,
            examples: info
                .examples
                .into_iter()
                .map(|(keys, text)| ProtobufKeybindPresetExample { keys, text })
                .collect(),
        }
    }
}

impl From<ProtobufKeybindPresetInfo> for KeybindPresetInfo {
    fn from(info: ProtobufKeybindPresetInfo) -> Self {
        let source = match ProtobufKeybindPresetSource::try_from(info.source).ok() {
            Some(ProtobufKeybindPresetSource::Folder) => KeybindPresetSource::Folder,
            Some(ProtobufKeybindPresetSource::File) => KeybindPresetSource::File,
            _ => KeybindPresetSource::BuiltIn,
        };
        KeybindPresetInfo {
            name: info.name,
            display_name: info.display_name,
            description: info.description,
            source,
            placeholders: info.placeholders,
            path: info.path,
            examples: info
                .examples
                .into_iter()
                .map(|example| (example.keys, example.text))
                .collect(),
        }
    }
}

impl From<KeybindPresetWithError> for ProtobufKeybindPresetWithError {
    fn from(preset: KeybindPresetWithError) -> Self {
        ProtobufKeybindPresetWithError {
            name: preset.name,
            path: preset.path,
            error: preset.error,
        }
    }
}

impl From<ProtobufKeybindPresetWithError> for KeybindPresetWithError {
    fn from(preset: ProtobufKeybindPresetWithError) -> Self {
        KeybindPresetWithError {
            name: preset.name,
            path: preset.path,
            error: preset.error,
        }
    }
}

#[test]
fn a_mouse_event_with_modifiers_keeps_them_across_the_plugin_boundary() {
    use prost::Message;
    let modifiers: std::collections::BTreeSet<KeyModifier> =
        [KeyModifier::Shift, KeyModifier::Ctrl]
            .into_iter()
            .collect();
    let event = Event::MouseWithModifiers(crate::data::Mouse::LeftClick(2, 5), modifiers.clone());
    let protobuf_event: ProtobufEvent = event.try_into().unwrap();
    let decoded: ProtobufEvent =
        Message::decode(protobuf_event.encode_to_vec().as_slice()).unwrap();
    assert_eq!(mouse_modifiers(&decoded), modifiers);
    let plain: Event = decoded.try_into().unwrap();
    assert_eq!(plain, Event::Mouse(crate::data::Mouse::LeftClick(2, 5)));
}

#[test]
fn serialize_prompt_result_event() {
    use crate::prompt::{PromptResult, PromptValue};
    use prost::Message;
    for result in [
        PromptResult::Confirmed(true),
        PromptResult::Answered(PromptValue::Choices(vec!["a".to_owned()])),
        PromptResult::Cancelled,
        PromptResult::TimedOut(None),
        PromptResult::Error("bad".to_owned()),
    ] {
        let event = Event::PromptResult(9, result);
        let protobuf_event: ProtobufEvent = event.clone().try_into().unwrap();
        let decoded: ProtobufEvent =
            Message::decode(protobuf_event.encode_to_vec().as_slice()).unwrap();
        let decoded_event: Event = decoded.try_into().unwrap();
        assert_eq!(event, decoded_event);
    }
    let event_type: ProtobufEventType = EventType::PromptResult.try_into().unwrap();
    assert_eq!(EventType::try_from(event_type), Ok(EventType::PromptResult));
}

impl TryFrom<ProtobufContextMenuAction> for ContextMenuAction {
    type Error = &'static str;
    fn try_from(protobuf_action: ProtobufContextMenuAction) -> Result<Self, &'static str> {
        match protobuf_action.action {
            Some(ProtobufContextMenuActionKind::Plain(action)) => {
                Ok(ContextMenuAction::Action(Action::try_from(action)?))
            },
            Some(ProtobufContextMenuActionKind::ClickedPane(action)) => {
                let action = match ProtobufClickedPaneAction::try_from(action) {
                    Ok(ProtobufClickedPaneAction::CloseFocus) => ClickedPaneAction::CloseFocus,
                    Ok(ProtobufClickedPaneAction::ToggleFocusFullscreen) => {
                        ClickedPaneAction::ToggleFocusFullscreen
                    },
                    Ok(ProtobufClickedPaneAction::ToggleEmbedOrFloating) => {
                        ClickedPaneAction::ToggleEmbedOrFloating
                    },
                    Ok(ProtobufClickedPaneAction::TogglePinned) => ClickedPaneAction::TogglePinned,
                    Ok(ProtobufClickedPaneAction::ToggleInGroup) => {
                        ClickedPaneAction::ToggleInGroup
                    },
                    Ok(ProtobufClickedPaneAction::StartRename) => ClickedPaneAction::StartRename,
                    Ok(ProtobufClickedPaneAction::ToggleMute) => ClickedPaneAction::ToggleMute,
                    Ok(ProtobufClickedPaneAction::ToggleIgnoreOutput) => {
                        ClickedPaneAction::ToggleIgnoreOutput
                    },
                    Ok(ProtobufClickedPaneAction::ToggleWatch) => ClickedPaneAction::ToggleWatch,
                    Ok(ProtobufClickedPaneAction::HideBar) => ClickedPaneAction::HideBar,
                    Ok(ProtobufClickedPaneAction::PasteFromClipboard) => {
                        ClickedPaneAction::PasteFromClipboard
                    },
                    Ok(ProtobufClickedPaneAction::ToggleStackListOrientation) => {
                        ClickedPaneAction::ToggleStackListOrientation
                    },
                    Err(_) => return Err("Unknown clicked pane action in a context menu entry"),
                };
                Ok(ContextMenuAction::ClickedPane(action))
            },
            Some(ProtobufContextMenuActionKind::ClickedTab(action)) => {
                let action = match ProtobufClickedTabAction::try_from(action) {
                    Ok(ProtobufClickedTabAction::Close) => ClickedTabAction::Close,
                    Ok(ProtobufClickedTabAction::StartRename) => ClickedTabAction::StartRename,
                    Ok(ProtobufClickedTabAction::MoveLeft) => {
                        ClickedTabAction::Move(Direction::Left)
                    },
                    Ok(ProtobufClickedTabAction::MoveRight) => {
                        ClickedTabAction::Move(Direction::Right)
                    },
                    Ok(ProtobufClickedTabAction::Mute) => ClickedTabAction::Mute,
                    Err(_) => return Err("Unknown clicked tab action in a context menu entry"),
                };
                Ok(ContextMenuAction::ClickedTab(action))
            },
            Some(ProtobufContextMenuActionKind::ClickedTabMoveToPosition(position)) => Ok(
                ContextMenuAction::ClickedTab(ClickedTabAction::MoveToPosition(position)),
            ),
            None => Err("Empty action in a context menu entry"),
        }
    }
}

impl TryFrom<ContextMenuAction> for ProtobufContextMenuAction {
    type Error = &'static str;
    fn try_from(action: ContextMenuAction) -> Result<Self, &'static str> {
        let action = match action {
            ContextMenuAction::Action(action) => {
                ProtobufContextMenuActionKind::Plain(ProtobufAction::try_from(action)?)
            },
            ContextMenuAction::ClickedPane(action) => {
                let action = match action {
                    ClickedPaneAction::CloseFocus => ProtobufClickedPaneAction::CloseFocus,
                    ClickedPaneAction::ToggleFocusFullscreen => {
                        ProtobufClickedPaneAction::ToggleFocusFullscreen
                    },
                    ClickedPaneAction::ToggleEmbedOrFloating => {
                        ProtobufClickedPaneAction::ToggleEmbedOrFloating
                    },
                    ClickedPaneAction::TogglePinned => ProtobufClickedPaneAction::TogglePinned,
                    ClickedPaneAction::ToggleInGroup => ProtobufClickedPaneAction::ToggleInGroup,
                    ClickedPaneAction::StartRename => ProtobufClickedPaneAction::StartRename,
                    ClickedPaneAction::ToggleMute => ProtobufClickedPaneAction::ToggleMute,
                    ClickedPaneAction::ToggleIgnoreOutput => {
                        ProtobufClickedPaneAction::ToggleIgnoreOutput
                    },
                    ClickedPaneAction::ToggleWatch => ProtobufClickedPaneAction::ToggleWatch,
                    ClickedPaneAction::HideBar => ProtobufClickedPaneAction::HideBar,
                    ClickedPaneAction::PasteFromClipboard => {
                        ProtobufClickedPaneAction::PasteFromClipboard
                    },
                    ClickedPaneAction::ToggleStackListOrientation => {
                        ProtobufClickedPaneAction::ToggleStackListOrientation
                    },
                };
                ProtobufContextMenuActionKind::ClickedPane(action as i32)
            },
            ContextMenuAction::ClickedTab(ClickedTabAction::MoveToPosition(position)) => {
                ProtobufContextMenuActionKind::ClickedTabMoveToPosition(position)
            },
            ContextMenuAction::ClickedTab(action) => {
                let action = match action {
                    ClickedTabAction::Close => ProtobufClickedTabAction::Close,
                    ClickedTabAction::StartRename => ProtobufClickedTabAction::StartRename,
                    ClickedTabAction::Move(Direction::Left) => ProtobufClickedTabAction::MoveLeft,
                    ClickedTabAction::Move(Direction::Right) => ProtobufClickedTabAction::MoveRight,
                    ClickedTabAction::Mute => ProtobufClickedTabAction::Mute,
                    ClickedTabAction::Move(_) => {
                        return Err("Tabs can only be moved left or right")
                    },
                    ClickedTabAction::MoveToPosition(_) => {
                        return Err("Unexpected clicked tab action")
                    },
                };
                ProtobufContextMenuActionKind::ClickedTab(action as i32)
            },
        };
        Ok(ProtobufContextMenuAction {
            action: Some(action),
        })
    }
}

#[cfg(test)]
mod mouse_event_tests {
    use super::*;

    #[test]
    fn every_mouse_event_survives_the_protobuf_round_trip() {
        let events = [
            Mouse::ScrollUp(3),
            Mouse::ScrollDown(2),
            Mouse::ScrollLeft(4),
            Mouse::ScrollRight(5),
            Mouse::LeftClick(1, 2),
            Mouse::RightClick(3, 4),
            Mouse::Hold(5, 6),
            Mouse::Release(7, 8),
            Mouse::Hover(9, 10),
            Mouse::DoubleClick(11, 12),
        ];
        for event in events {
            let payload: MouseEventPayload = event.try_into().expect("encode");
            let decoded: Mouse = payload.try_into().expect("decode");
            assert_eq!(decoded, event);
        }
    }
}

#[cfg(test)]
mod context_menu_tests {
    use super::*;

    fn every_context_menu_action() -> Vec<ContextMenuAction> {
        let mut actions: Vec<ContextMenuAction> = ClickedPaneAction::ALL
            .into_iter()
            .map(ContextMenuAction::ClickedPane)
            .collect();
        actions.extend([
            ContextMenuAction::ClickedTab(ClickedTabAction::Close),
            ContextMenuAction::ClickedTab(ClickedTabAction::StartRename),
            ContextMenuAction::ClickedTab(ClickedTabAction::Move(Direction::Left)),
            ContextMenuAction::ClickedTab(ClickedTabAction::Move(Direction::Right)),
            ContextMenuAction::ClickedTab(ClickedTabAction::MoveToPosition(0)),
            ContextMenuAction::ClickedTab(ClickedTabAction::MoveToPosition(
                crate::data::TAB_POSITION_END,
            )),
            ContextMenuAction::Action(Action::MoveTabToPosition { id: 4, position: 2 }),
            ContextMenuAction::Action(Action::Detach),
            ContextMenuAction::Action(Action::CloseFocusByPaneId {
                pane_id: PaneId::Terminal(3),
            }),
            ContextMenuAction::Action(Action::MoveTabByTabId {
                id: 2,
                direction: Direction::Right,
            }),
        ]);
        actions
    }

    #[test]
    fn every_context_menu_action_survives_protobuf() {
        for original in every_context_menu_action() {
            let protobuf = ProtobufContextMenuAction::try_from(original.clone())
                .unwrap_or_else(|e| panic!("{:?} did not encode: {}", original, e));
            let decoded = ContextMenuAction::try_from(protobuf)
                .unwrap_or_else(|e| panic!("{:?} did not decode: {}", original, e));
            assert_eq!(original, decoded);
        }
    }

    #[test]
    fn tabs_only_move_left_or_right_and_empty_actions_are_rejected() {
        for direction in [Direction::Up, Direction::Down] {
            assert!(
                ProtobufContextMenuAction::try_from(ContextMenuAction::ClickedTab(
                    ClickedTabAction::Move(direction)
                ))
                .is_err()
            );
        }
        assert!(ContextMenuAction::try_from(ProtobufContextMenuAction { action: None }).is_err());
        assert!(ContextMenuAction::try_from(ProtobufContextMenuAction {
            action: Some(ProtobufContextMenuActionKind::ClickedPane(99)),
        })
        .is_err());
        assert!(ContextMenuAction::try_from(ProtobufContextMenuAction {
            action: Some(ProtobufContextMenuActionKind::ClickedTab(99)),
        })
        .is_err());
    }

    #[test]
    fn a_context_menu_event_keeps_its_items_and_their_targets() {
        let context = ContextMenuContext {
            kind: ContextMenuKind::Tab,
            pane_id: None,
            pane_is_floating: false,
            tab_index: Some(1),
            tab_id: Some(4),
            tab_count: 3,
            line: 2,
            column: 7,
            client_id: 1,
            paste_shortcut: Some("Ctrl Shift v".to_owned()),
        };
        let entries = vec![
            ContextMenuEntry::item(
                "Close tab",
                vec![ContextMenuAction::ClickedTab(ClickedTabAction::Close)],
            ),
            ContextMenuEntry::Separator,
            ContextMenuEntry::item("Everything", every_context_menu_action()),
        ];
        let original = Event::ContextMenu(context, entries);
        let protobuf = ProtobufEvent::try_from(original.clone()).unwrap();
        let decoded = Event::try_from(protobuf).unwrap();
        assert_eq!(original, decoded);
    }

    #[test]
    fn a_context_menu_item_keeps_its_alternate_label() {
        let context = ContextMenuContext {
            kind: ContextMenuKind::Pane,
            pane_id: Some(PaneId::Terminal(1)),
            pane_is_floating: false,
            tab_index: Some(0),
            tab_id: Some(0),
            tab_count: 1,
            line: 3,
            column: 4,
            client_id: 1,
            paste_shortcut: None,
        };
        let entries = vec![ContextMenuEntry::Item {
            label: "Watch this pane".to_owned(),
            actions: vec![ContextMenuAction::ClickedPane(
                ClickedPaneAction::ToggleWatch,
            )],
            toggled_label: Some("Stop watching".to_owned()),
        }];
        let original = Event::ContextMenu(context, entries);
        let protobuf = ProtobufEvent::try_from(original.clone()).unwrap();
        let decoded = Event::try_from(protobuf).unwrap();
        assert_eq!(original, decoded);
    }
}

#[cfg(test)]
mod attention_event_tests {
    use super::*;
    use crate::attention::{
        AttentionStatus, CommandOutcome, CommandResult, CommandText, CommandTextSource,
        PaneAttention,
    };
    use prost::Message;

    fn round_trip(event: Event) {
        let protobuf = ProtobufEvent::try_from(event.clone()).unwrap();
        let bytes = protobuf.encode_to_vec();
        let decoded: ProtobufEvent = Message::decode(bytes.as_slice()).unwrap();
        assert_eq!(Event::try_from(decoded).unwrap(), event);
    }

    #[test]
    fn a_muted_session_is_reported_to_plugins() {
        let session = SessionInfo {
            name: "muted".to_owned(),
            attention_muted: true,
            ..Default::default()
        };
        round_trip(Event::SessionUpdate(vec![session], vec![]));
    }

    #[test]
    fn pane_attention_changed_round_trips() {
        round_trip(Event::PaneAttentionChanged(
            PaneId::Terminal(3),
            PaneAttention {
                status: AttentionStatus::Failed,
                text: "exited 1".to_owned(),
                since_ms: 2,
                changed_ms: 3,
                ..Default::default()
            },
        ));
    }

    #[test]
    fn prompt_shown_round_trips() {
        round_trip(Event::PromptShown(PaneId::Terminal(5)));
        round_trip(Event::PromptShown(PaneId::Plugin(2)));
    }

    #[test]
    fn command_started_round_trips() {
        round_trip(Event::CommandStarted(PaneId::Terminal(1), None));
        round_trip(Event::CommandStarted(
            PaneId::Terminal(1),
            Some(CommandText {
                text: "cargo build".to_owned(),
                source: CommandTextSource::Shell,
            }),
        ));
    }

    #[test]
    fn command_finished_round_trips() {
        round_trip(Event::CommandFinished(
            PaneId::Terminal(4),
            CommandOutcome {
                result: CommandResult::Failed,
                exit_code: Some(1),
                err: None,
                duration_ms: Some(1500),
                ended_ms: 9,
                command: Some(CommandText {
                    text: "make".to_owned(),
                    source: CommandTextSource::Shell,
                }),
            },
        ));
    }
}

mod session_suggestion_conversions {
    use crate::data::{
        FolderRelation, FolderSessions, SavedPanePreview, SavedSessionPreview, SavedTabPreview,
        SessionCounts, SessionPreview, SessionSuggestion, SessionSuggestionColumn,
        SessionSuggestions,
    };
    use crate::plugin_api::generated_api::api::event as pb;

    fn folder_relation_to_i32(relation: FolderRelation) -> i32 {
        match relation {
            FolderRelation::Other => pb::FolderRelation::Other as i32,
            FolderRelation::Here => pb::FolderRelation::Here as i32,
            FolderRelation::Subfolder => pb::FolderRelation::Subfolder as i32,
        }
    }

    fn folder_relation_from_i32(value: i32) -> FolderRelation {
        match pb::FolderRelation::try_from(value) {
            Ok(pb::FolderRelation::Here) => FolderRelation::Here,
            Ok(pb::FolderRelation::Subfolder) => FolderRelation::Subfolder,
            _ => FolderRelation::Other,
        }
    }

    impl From<SessionSuggestion> for pb::SessionSuggestionItem {
        fn from(s: SessionSuggestion) -> Self {
            pb::SessionSuggestionItem {
                name: s.name,
                is_running: s.is_running,
                last_used_secs_ago: s.last_used_secs_ago,
                created_secs_ago: s.created_secs_ago,
                folder: s.folder,
                folder_relation: folder_relation_to_i32(s.folder_relation),
                repo: s.repo,
                branch: s.branch,
                facts: s
                    .facts
                    .into_iter()
                    .map(|(name, value)| pb::ContextItem { name, value })
                    .collect(),
                tier: s.tier,
                matching_columns: s.matching_columns,
                script_label: s.script_label,
                tabs: s.tabs.into_iter().map(preview_tab_to_pb).collect(),
                connected_clients: s.connected_clients as u32,
            }
        }
    }

    fn preview_tab_to_pb(tab: crate::data::SessionPreviewTab) -> pb::SessionPreviewTab {
        pb::SessionPreviewTab {
            name: tab.name,
            active: tab.active,
            panes: tab
                .panes
                .into_iter()
                .map(|pane| pb::SessionPreviewPane {
                    id: pane.id,
                    is_plugin: pane.is_plugin,
                    title: pane.title,
                    focused: pane.focused,
                    contents: pane.contents,
                })
                .collect(),
        }
    }

    fn preview_tab_from_pb(tab: pb::SessionPreviewTab) -> crate::data::SessionPreviewTab {
        crate::data::SessionPreviewTab {
            name: tab.name,
            active: tab.active,
            panes: tab
                .panes
                .into_iter()
                .map(|pane| crate::data::SessionPreviewPane {
                    id: pane.id,
                    is_plugin: pane.is_plugin,
                    title: pane.title,
                    focused: pane.focused,
                    contents: pane.contents,
                })
                .collect(),
        }
    }

    impl From<pb::SessionSuggestionItem> for SessionSuggestion {
        fn from(s: pb::SessionSuggestionItem) -> Self {
            SessionSuggestion {
                name: s.name,
                is_running: s.is_running,
                last_used_secs_ago: s.last_used_secs_ago,
                created_secs_ago: s.created_secs_ago,
                folder: s.folder,
                folder_relation: folder_relation_from_i32(s.folder_relation),
                repo: s.repo,
                branch: s.branch,
                facts: s.facts.into_iter().map(|c| (c.name, c.value)).collect(),
                tier: s.tier,
                matching_columns: s.matching_columns,
                script_label: s.script_label,
                tabs: s.tabs.into_iter().map(preview_tab_from_pb).collect(),
                connected_clients: s.connected_clients as usize,
            }
        }
    }

    impl From<SessionSuggestions> for pb::SessionSuggestionsPayload {
        fn from(s: SessionSuggestions) -> Self {
            pb::SessionSuggestionsPayload {
                folder: s.folder,
                branch: s.branch,
                columns: s
                    .columns
                    .into_iter()
                    .map(|c| pb::SessionSuggestionColumn {
                        fact: c.fact,
                        title: c.title,
                    })
                    .collect(),
                suggestions: s.suggestions.into_iter().map(Into::into).collect(),
                command_submitted: s.command_submitted,
                from_script: s.from_script,
                desktop_app_running: s.desktop_app_running,
                desktop_window_sessions: s.desktop_window_sessions,
            }
        }
    }

    impl From<pb::SessionSuggestionsPayload> for SessionSuggestions {
        fn from(s: pb::SessionSuggestionsPayload) -> Self {
            SessionSuggestions {
                folder: s.folder,
                branch: s.branch,
                columns: s
                    .columns
                    .into_iter()
                    .map(|c| SessionSuggestionColumn {
                        fact: c.fact,
                        title: c.title,
                    })
                    .collect(),
                suggestions: s.suggestions.into_iter().map(Into::into).collect(),
                command_submitted: s.command_submitted,
                from_script: s.from_script,
                desktop_app_running: s.desktop_app_running,
                desktop_window_sessions: s.desktop_window_sessions,
            }
        }
    }

    impl From<SessionCounts> for pb::SessionCountsUpdatePayload {
        fn from(c: SessionCounts) -> Self {
            pb::SessionCountsUpdatePayload {
                running: c.running,
                resumable_matching: c.resumable_matching,
                enabled: Some(c.enabled),
            }
        }
    }

    impl From<pb::SessionCountsUpdatePayload> for SessionCounts {
        fn from(c: pb::SessionCountsUpdatePayload) -> Self {
            SessionCounts {
                running: c.running,
                resumable_matching: c.resumable_matching,
                enabled: c.enabled.unwrap_or(true),
            }
        }
    }

    impl From<FolderSessions> for pb::FolderSessionsUpdatePayload {
        fn from(f: FolderSessions) -> Self {
            pb::FolderSessionsUpdatePayload {
                folder: f.folder,
                running: f.running,
                resumable: f.resumable,
                full_match_running: f.full_match_running,
            }
        }
    }

    impl From<pb::FolderSessionsUpdatePayload> for FolderSessions {
        fn from(f: pb::FolderSessionsUpdatePayload) -> Self {
            FolderSessions {
                folder: f.folder,
                running: f.running,
                resumable: f.resumable,
                full_match_running: f.full_match_running,
            }
        }
    }

    impl From<SessionPreview> for pb::SessionPreviewPayload {
        fn from(p: SessionPreview) -> Self {
            pb::SessionPreviewPayload {
                session_name: p.session_name,
                tab_index: p.tab_index.map(|i| i as u32),
                tab_names: p.tab_names,
                contents: p.contents,
                error: p.error,
                active_tab_index: p.active_tab_index.map(|i| i as u32),
                pane_count: p.pane_count as u32,
                connected_clients: p.connected_clients as u32,
                tabs: p
                    .tabs
                    .into_iter()
                    .map(|tab| pb::SessionPreviewTab {
                        name: tab.name,
                        active: tab.active,
                        panes: tab
                            .panes
                            .into_iter()
                            .map(|pane| pb::SessionPreviewPane {
                                id: pane.id,
                                is_plugin: pane.is_plugin,
                                title: pane.title,
                                focused: pane.focused,
                                contents: pane.contents,
                            })
                            .collect(),
                    })
                    .collect(),
                pane_id: p.pane_id.map(|(id, _)| id),
                pane_is_plugin: p.pane_id.map(|(_, is_plugin)| is_plugin).unwrap_or(false),
                anchor_line: p.anchor_line.map(|l| l as u32),
            }
        }
    }

    impl From<pb::SessionPreviewPayload> for SessionPreview {
        fn from(p: pb::SessionPreviewPayload) -> Self {
            SessionPreview {
                session_name: p.session_name,
                tab_index: p.tab_index.map(|i| i as usize),
                active_tab_index: p.active_tab_index.map(|i| i as usize),
                tab_names: p.tab_names,
                contents: p.contents,
                pane_count: p.pane_count as usize,
                connected_clients: p.connected_clients as usize,
                error: p.error,
                tabs: p
                    .tabs
                    .into_iter()
                    .map(|tab| crate::data::SessionPreviewTab {
                        name: tab.name,
                        active: tab.active,
                        panes: tab
                            .panes
                            .into_iter()
                            .map(|pane| crate::data::SessionPreviewPane {
                                id: pane.id,
                                is_plugin: pane.is_plugin,
                                title: pane.title,
                                focused: pane.focused,
                                contents: pane.contents,
                            })
                            .collect(),
                    })
                    .collect(),
                pane_id: p.pane_id.map(|id| (id, p.pane_is_plugin)),
                anchor_line: p.anchor_line.map(|l| l as usize),
            }
        }
    }

    impl From<SavedSessionPreview> for pb::SavedSessionPreviewPayload {
        fn from(p: SavedSessionPreview) -> Self {
            pb::SavedSessionPreviewPayload {
                session_name: p.session_name,
                folder: p.folder,
                tabs: p
                    .tabs
                    .into_iter()
                    .map(|t| pb::SavedTabPreview {
                        name: t.name,
                        focused: t.focused,
                        panes: t
                            .panes
                            .into_iter()
                            .map(|pane| pb::SavedPanePreview {
                                title: pane.title,
                                command: pane.command,
                                cwd: pane.cwd,
                                contents: pane.contents,
                                focused: pane.focused,
                            })
                            .collect(),
                    })
                    .collect(),
                error: p.error,
            }
        }
    }

    impl From<pb::SavedSessionPreviewPayload> for SavedSessionPreview {
        fn from(p: pb::SavedSessionPreviewPayload) -> Self {
            SavedSessionPreview {
                session_name: p.session_name,
                folder: p.folder,
                tabs: p
                    .tabs
                    .into_iter()
                    .map(|t| SavedTabPreview {
                        name: t.name,
                        focused: t.focused,
                        panes: t
                            .panes
                            .into_iter()
                            .map(|pane| SavedPanePreview {
                                title: pane.title,
                                command: pane.command,
                                cwd: pane.cwd,
                                contents: pane.contents,
                                focused: pane.focused,
                            })
                            .collect(),
                    })
                    .collect(),
                error: p.error,
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::data::Event;
        use crate::plugin_api::event::ProtobufEvent;
        use std::convert::TryFrom;

        fn round_trip(event: Event) {
            let protobuf = ProtobufEvent::try_from(event.clone()).unwrap();
            assert_eq!(Event::try_from(protobuf).unwrap(), event);
        }

        #[test]
        fn session_suggestion_events_round_trip() {
            let mut facts = std::collections::BTreeMap::new();
            facts.insert("project".to_owned(), "zellij".to_owned());
            round_trip(Event::SessionSuggestions(SessionSuggestions {
                folder: Some("/a/".to_owned()),
                branch: Some("main".to_owned()),
                columns: vec![SessionSuggestionColumn {
                    fact: "directory".to_owned(),
                    title: "folder".to_owned(),
                }],
                suggestions: vec![SessionSuggestion {
                    name: "s".to_owned(),
                    is_running: true,
                    last_used_secs_ago: 3,
                    created_secs_ago: 9,
                    folder: Some("/a/b/".to_owned()),
                    folder_relation: FolderRelation::Subfolder,
                    repo: None,
                    branch: Some("main".to_owned()),
                    facts,
                    tier: Some(1),
                    matching_columns: vec!["directory".to_owned()],
                    script_label: Some("x".to_owned()),
                    tabs: vec![crate::data::SessionPreviewTab {
                        name: "editor".to_owned(),
                        active: true,
                        panes: vec![crate::data::SessionPreviewPane {
                            id: 4,
                            is_plugin: true,
                            title: "session-manager".to_owned(),
                            focused: true,
                            contents: None,
                        }],
                    }],
                    connected_clients: 2,
                }],
                command_submitted: true,
                from_script: false,
                desktop_app_running: true,
                desktop_window_sessions: vec!["api".to_owned()],
            }));
            round_trip(Event::SessionCountsUpdate(SessionCounts {
                running: 2,
                resumable_matching: 1,
                enabled: true,
            }));
            round_trip(Event::SessionCountsUpdate(SessionCounts::disabled()));
            let legacy_payload = pb::SessionCountsUpdatePayload {
                running: 2,
                resumable_matching: 1,
                enabled: None,
            };
            assert_eq!(
                SessionCounts::from(legacy_payload),
                SessionCounts {
                    running: 2,
                    resumable_matching: 1,
                    enabled: true,
                }
            );
            round_trip(Event::FolderSessionsUpdate(FolderSessions {
                folder: "/a/".to_owned(),
                running: vec!["r".to_owned()],
                resumable: vec!["s".to_owned()],
                full_match_running: vec!["r".to_owned()],
            }));
            round_trip(Event::TerminalCommandSubmitted);
            round_trip(Event::SessionPreview(SessionPreview {
                session_name: "s".to_owned(),
                tab_index: Some(1),
                active_tab_index: Some(0),
                tab_names: vec!["a".to_owned(), "b".to_owned()],
                contents: "\u{1b}[31mred".to_owned(),
                pane_count: 3,
                connected_clients: 1,
                error: None,
                tabs: vec![crate::data::SessionPreviewTab {
                    name: "a".to_owned(),
                    active: false,
                    panes: vec![crate::data::SessionPreviewPane {
                        id: 1,
                        is_plugin: false,
                        title: "shell".to_owned(),
                        focused: true,
                        contents: Some("$ ls".to_owned()),
                    }],
                }],
                pane_id: Some((1, false)),
                anchor_line: Some(4),
            }));
            round_trip(Event::SavedSessionPreview(SavedSessionPreview {
                session_name: "s".to_owned(),
                folder: Some("/a".to_owned()),
                tabs: vec![SavedTabPreview {
                    name: "Tab #1".to_owned(),
                    focused: true,
                    panes: vec![SavedPanePreview {
                        title: None,
                        command: Some("htop".to_owned()),
                        cwd: Some("/a".to_owned()),
                        contents: Some("hello".to_owned()),
                        focused: true,
                    }],
                }],
                error: None,
            }));
        }
    }
}

pub(crate) fn pane_address_to_protobuf(
    address: PaneAddress,
) -> Result<ProtobufPaneAddress, &'static str> {
    Ok(ProtobufPaneAddress {
        host: address.host.map(|host| host.0),
        session: address.session,
        pane_id: Some(address.pane_id.try_into()?),
    })
}

pub(crate) fn pane_address_from_protobuf(
    address: ProtobufPaneAddress,
) -> Result<PaneAddress, &'static str> {
    Ok(PaneAddress {
        host: address.host.map(HostId),
        session: address.session,
        pane_id: address
            .pane_id
            .ok_or("PaneAddress without a pane id")?
            .try_into()?,
    })
}

fn mirror_closed_reason_to_protobuf(reason: MirrorClosedReason) -> ProtobufMirrorClosedReason {
    match reason {
        MirrorClosedReason::PaneClosed => ProtobufMirrorClosedReason::MirrorPaneClosed,
        MirrorClosedReason::PaneNotFound => ProtobufMirrorClosedReason::MirrorPaneNotFound,
        MirrorClosedReason::SessionEnding => ProtobufMirrorClosedReason::MirrorSessionEnding,
        MirrorClosedReason::Rejected => ProtobufMirrorClosedReason::MirrorRejected,
        MirrorClosedReason::VersionMismatch => ProtobufMirrorClosedReason::MirrorVersionMismatch,
        MirrorClosedReason::UnsupportedHost => ProtobufMirrorClosedReason::MirrorUnsupportedHost,
        MirrorClosedReason::ConnectionFailed => ProtobufMirrorClosedReason::MirrorConnectionFailed,
        MirrorClosedReason::ConnectionLost => ProtobufMirrorClosedReason::MirrorConnectionLost,
        MirrorClosedReason::ProtocolError => ProtobufMirrorClosedReason::MirrorProtocolError,
        MirrorClosedReason::ContainsViewer => ProtobufMirrorClosedReason::MirrorContainsViewer,
        MirrorClosedReason::NotShared => ProtobufMirrorClosedReason::MirrorNotShared,
    }
}

fn mirror_closed_reason_from_protobuf(value: Option<i32>) -> MirrorClosedReason {
    match value.and_then(|value| ProtobufMirrorClosedReason::try_from(value).ok()) {
        Some(ProtobufMirrorClosedReason::MirrorPaneClosed) => MirrorClosedReason::PaneClosed,
        Some(ProtobufMirrorClosedReason::MirrorPaneNotFound) => MirrorClosedReason::PaneNotFound,
        Some(ProtobufMirrorClosedReason::MirrorSessionEnding) => MirrorClosedReason::SessionEnding,
        Some(ProtobufMirrorClosedReason::MirrorVersionMismatch) => {
            MirrorClosedReason::VersionMismatch
        },
        Some(ProtobufMirrorClosedReason::MirrorUnsupportedHost) => {
            MirrorClosedReason::UnsupportedHost
        },
        Some(ProtobufMirrorClosedReason::MirrorConnectionFailed) => {
            MirrorClosedReason::ConnectionFailed
        },
        Some(ProtobufMirrorClosedReason::MirrorConnectionLost) => {
            MirrorClosedReason::ConnectionLost
        },
        Some(ProtobufMirrorClosedReason::MirrorProtocolError) => MirrorClosedReason::ProtocolError,
        Some(ProtobufMirrorClosedReason::MirrorContainsViewer) => {
            MirrorClosedReason::ContainsViewer
        },
        Some(ProtobufMirrorClosedReason::MirrorNotShared) => MirrorClosedReason::NotShared,
        Some(ProtobufMirrorClosedReason::MirrorRejected) | None => MirrorClosedReason::Rejected,
    }
}

fn mirror_state_to_protobuf(state: MirrorState) -> ProtobufMirrorState {
    match state {
        MirrorState::NoTarget => ProtobufMirrorState {
            kind: ProtobufMirrorStateKind::MirrorNoTarget as i32,
            closed_reason: None,
        },
        MirrorState::Connecting => ProtobufMirrorState {
            kind: ProtobufMirrorStateKind::MirrorConnecting as i32,
            closed_reason: None,
        },
        MirrorState::Live => ProtobufMirrorState {
            kind: ProtobufMirrorStateKind::MirrorLive as i32,
            closed_reason: None,
        },
        MirrorState::Closed(reason) => ProtobufMirrorState {
            kind: ProtobufMirrorStateKind::MirrorClosed as i32,
            closed_reason: Some(mirror_closed_reason_to_protobuf(reason) as i32),
        },
    }
}

fn mirror_state_from_protobuf(state: Option<ProtobufMirrorState>) -> MirrorState {
    let Some(state) = state else {
        return MirrorState::NoTarget;
    };
    match ProtobufMirrorStateKind::try_from(state.kind).ok() {
        Some(ProtobufMirrorStateKind::MirrorConnecting) => MirrorState::Connecting,
        Some(ProtobufMirrorStateKind::MirrorLive) => MirrorState::Live,
        Some(ProtobufMirrorStateKind::MirrorClosed) => {
            MirrorState::Closed(mirror_closed_reason_from_protobuf(state.closed_reason))
        },
        Some(ProtobufMirrorStateKind::MirrorNoTarget) | None => MirrorState::NoTarget,
    }
}

fn live_view_release_to_protobuf(release: LiveViewRelease) -> ProtobufLiveViewRelease {
    match release {
        LiveViewRelease::Key => ProtobufLiveViewRelease::Key,
        LiveViewRelease::ClickOutside => ProtobufLiveViewRelease::ClickOutside,
        LiveViewRelease::FocusLost => ProtobufLiveViewRelease::FocusLost,
        LiveViewRelease::Plugin => ProtobufLiveViewRelease::Plugin,
        LiveViewRelease::Cleared => ProtobufLiveViewRelease::Cleared,
        LiveViewRelease::NotAllowed => ProtobufLiveViewRelease::NotAllowed,
    }
}

fn live_view_release_from_protobuf(value: i32) -> Result<LiveViewRelease, &'static str> {
    match ProtobufLiveViewRelease::try_from(value) {
        Ok(ProtobufLiveViewRelease::Key) => Ok(LiveViewRelease::Key),
        Ok(ProtobufLiveViewRelease::ClickOutside) => Ok(LiveViewRelease::ClickOutside),
        Ok(ProtobufLiveViewRelease::FocusLost) => Ok(LiveViewRelease::FocusLost),
        Ok(ProtobufLiveViewRelease::Plugin) => Ok(LiveViewRelease::Plugin),
        Ok(ProtobufLiveViewRelease::Cleared) => Ok(LiveViewRelease::Cleared),
        Ok(ProtobufLiveViewRelease::NotAllowed) => Ok(LiveViewRelease::NotAllowed),
        Err(_) => Err("Unknown live view release reason"),
    }
}

#[cfg(test)]
mod live_view_event_tests {
    use super::*;

    #[test]
    fn live_view_state_changes_survive_the_plugin_boundary() {
        let states = vec![
            MirrorState::NoTarget,
            MirrorState::Connecting,
            MirrorState::Live,
            MirrorState::Closed(MirrorClosedReason::PaneClosed),
            MirrorState::Closed(MirrorClosedReason::PaneNotFound),
            MirrorState::Closed(MirrorClosedReason::SessionEnding),
            MirrorState::Closed(MirrorClosedReason::Rejected),
            MirrorState::Closed(MirrorClosedReason::VersionMismatch),
            MirrorState::Closed(MirrorClosedReason::UnsupportedHost),
            MirrorState::Closed(MirrorClosedReason::ConnectionFailed),
            MirrorState::Closed(MirrorClosedReason::ConnectionLost),
            MirrorState::Closed(MirrorClosedReason::ProtocolError),
        ];
        let releases = [
            None,
            Some(LiveViewRelease::Key),
            Some(LiveViewRelease::ClickOutside),
            Some(LiveViewRelease::FocusLost),
            Some(LiveViewRelease::Plugin),
            Some(LiveViewRelease::Cleared),
            Some(LiveViewRelease::NotAllowed),
        ];
        for state in states {
            for target in [
                None,
                Some(PaneAddress::local("api", PaneId::Terminal(3))),
                Some(PaneAddress {
                    host: Some(HostId("laptop".to_owned())),
                    session: "remote".to_owned(),
                    pane_id: PaneId::Terminal(1),
                }),
            ] {
                for input_released_by in releases {
                    for (input_captured, resize_allowed, view_only, pinned, source_size) in [
                        (false, false, false, false, None),
                        (
                            true,
                            true,
                            false,
                            true,
                            Some(crate::pane_size::Size { cols: 80, rows: 24 }),
                        ),
                        (
                            false,
                            false,
                            true,
                            false,
                            Some(crate::pane_size::Size { cols: 1, rows: 1 }),
                        ),
                    ] {
                        let event = Event::LiveViewStateChanged {
                            target: target.clone(),
                            state,
                            input_captured,
                            input_released_by,
                            resize_allowed,
                            view_only,
                            pinned,
                            source_size,
                            release_key: String::from("Ctrl Alt Home"),
                        };
                        let protobuf: ProtobufEvent = event.clone().try_into().unwrap();
                        let decoded: Event = protobuf.try_into().unwrap();
                        assert_eq!(decoded, event);
                    }
                }
            }
        }
    }

    #[test]
    fn the_event_type_of_live_view_changes_survives_the_plugin_boundary() {
        let protobuf: ProtobufEventType = EventType::LiveViewStateChanged.try_into().unwrap();
        let decoded: EventType = protobuf.try_into().unwrap();
        assert_eq!(decoded, EventType::LiveViewStateChanged);
    }

    #[test]
    fn the_numbers_of_the_removed_mirror_event_stay_reserved() {
        let proto = include_str!("event.proto");
        assert!(proto.contains("reserved 43, 70;"));
        assert!(proto.contains("reserved 37, 62;"));
        assert!(proto.contains("reserved 31;"));
        assert!(!proto.contains("MirrorStateChanged"));
        assert!(!proto.contains("MirrorPaneInfo"));
        assert_ne!(ProtobufEventType::LiveViewStateChanged as i32, 70);
    }
}

#[cfg(test)]
mod plugin_settings_entries_tests {
    use super::*;
    use prost::Message;

    #[test]
    fn plugin_settings_entries_round_trip() {
        for event in [
            Event::PluginSettingsEntries(vec![]),
            Event::PluginSettingsEntries(vec![
                PluginSettingsEntry {
                    plugin_id: 3,
                    title: "Status bar".to_owned(),
                },
                PluginSettingsEntry {
                    plugin_id: 7,
                    title: "Clock".to_owned(),
                },
            ]),
        ] {
            let protobuf = ProtobufEvent::try_from(event.clone()).unwrap();
            let decoded: ProtobufEvent =
                Message::decode(protobuf.encode_to_vec().as_slice()).unwrap();
            assert_eq!(Event::try_from(decoded).unwrap(), event);
        }
        let protobuf: ProtobufEventType = EventType::PluginSettingsEntries.try_into().unwrap();
        assert_eq!(
            EventType::try_from(protobuf).unwrap(),
            EventType::PluginSettingsEntries
        );
    }
}

#[cfg(test)]
mod diagnostics_event_tests {
    use super::*;
    use crate::diagnostics::{
        DiagnosticsReport, DiagnosticsSection, GridDiagnostics, PaneDiagnostics,
    };
    use prost::Message;

    #[test]
    fn diagnostics_round_trip() {
        let event = Event::Diagnostics(DiagnosticsReport {
            sections: vec![DiagnosticsSection::Panes],
            unsupported_sections: vec![],
            memory: None,
            panes: vec![PaneDiagnostics {
                pane_id: PaneId::Terminal(1),
                tab_position: 0,
                grid_count: 1,
                grid: Some(GridDiagnostics {
                    viewport_rows: 24,
                    viewport_cols: 80,
                    scrollback_lines: 120,
                    scrollback_limit: 10_000,
                    scrollback_cells: 3_000,
                    scrollback_bytes_estimate: 53_760,
                    lines_discarded: 0,
                    in_alternate_screen: false,
                }),
            }],
            ..Default::default()
        });
        let protobuf = ProtobufEvent::try_from(event.clone()).unwrap();
        let decoded: ProtobufEvent = Message::decode(protobuf.encode_to_vec().as_slice()).unwrap();
        assert_eq!(Event::try_from(decoded).unwrap(), event);
        let protobuf: ProtobufEventType = EventType::Diagnostics.try_into().unwrap();
        assert_eq!(
            EventType::try_from(protobuf).unwrap(),
            EventType::Diagnostics
        );
    }
}

#[cfg(test)]
mod unreadable_event_tests {
    use super::*;
    use crate::data::{InputMode, ModeInfo, Mouse};
    use prost::Message;

    #[test]
    fn a_plugin_skips_an_event_it_cannot_read_instead_of_failing() {
        let mut protobuf_event = ProtobufEvent::try_from(Event::ModeUpdate(ModeInfo {
            mode: InputMode::Locked,
            ..Default::default()
        }))
        .unwrap();
        if let Some(event::Payload::ModeUpdatePayload(payload)) = protobuf_event.payload.as_mut() {
            payload.current_mode = 999;
        }
        assert!(plugin_event_from_protobuf_bytes(&protobuf_event.encode_to_vec()).is_none());
        let unknown_event = ProtobufEvent {
            name: 999,
            payload: None,
        };
        assert!(plugin_event_from_protobuf_bytes(&unknown_event.encode_to_vec()).is_none());
        assert!(plugin_event_from_protobuf_bytes(b"\xff\xff\xff").is_none());
    }

    #[test]
    fn a_plugin_still_reads_events_it_knows_with_their_mouse_modifiers() {
        let protobuf_event = ProtobufEvent::try_from(Event::MouseWithModifiers(
            Mouse::LeftClick(1, 2),
            std::collections::BTreeSet::from([KeyModifier::Ctrl]),
        ))
        .unwrap();
        let (event, modifiers) =
            plugin_event_from_protobuf_bytes(&protobuf_event.encode_to_vec()).unwrap();
        assert_eq!(event, Event::Mouse(Mouse::LeftClick(1, 2)));
        assert_eq!(
            modifiers,
            std::collections::BTreeSet::from([KeyModifier::Ctrl])
        );
    }
}
