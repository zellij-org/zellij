// false positive: thiserror's derive macro triggers unused_assignments on struct-style enum variant fields
#![allow(unused_assignments)]
//! Error context system based on a thread-local representation of the call stack, itself based on
//! the instructions that are sent between threads.
//!
//! # Help wanted
//!
//! There is an ongoing endeavor to improve the state of error handling in zellij. Currently, many
//! functions rely on [`unwrap`]ing [`Result`]s rather than returning and hence propagating
//! potential errors. If you're interested in helping to add error handling to zellij, don't
//! hesitate to get in touch with us. Additional information can be found in [the docs about error
//! handling](https://github.com/zellij-org/zellij/tree/main/docs/ERROR_HANDLING.md).

use anyhow::Context;
use colored::*;
#[allow(unused_imports)] // used in set_panic_handler; may appear unused under wasm target
use log::error;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::fmt::{Display, Error, Formatter};
use std::path::PathBuf;

/// Re-exports of common error-handling code.
pub mod prelude {
    pub use super::FatalError;
    pub use super::LoggableError;
    #[cfg(not(target_family = "wasm"))]
    pub use super::ToAnyhow;
    pub use super::ZellijError;
    pub use anyhow::anyhow;
    pub use anyhow::bail;
    pub use anyhow::Context;
    pub use anyhow::Error as anyError;
    pub use anyhow::Result;
}

pub trait ErrorInstruction {
    fn error(err: String) -> Self;
}

/// Helper trait to easily log error types.
///
/// The `print_error` function takes a closure which takes a `&str` and fares with it as necessary
/// to log the error to some usable location. For convenience, logging to stdout, stderr and
/// `log::error!` is already implemented.
///
/// Note that the trait functions pass the error through unmodified, so they can be chained with
/// the usual handling of [`std::result::Result`] types.
pub trait LoggableError<T>: Sized {
    /// Gives a formatted error message derived from `self` to the closure `fun` for
    /// printing/logging as appropriate.
    ///
    /// # Examples
    ///
    /// ```should_panic
    /// use anyhow;
    /// use zellij_utils::errors::LoggableError;
    ///
    /// let my_err: anyhow::Result<&str> = Err(anyhow::anyhow!("Test error"));
    /// my_err
    ///     .print_error(|msg| println!("{msg}"))
    ///     .unwrap();
    /// ```
    #[track_caller]
    fn print_error<F: Fn(&str)>(self, fun: F) -> Self;

    /// Convenienve function, calls `print_error` and logs the result as error.
    ///
    /// This is not a wrapper around `log::error!`, because the `log` crate uses a lot of compile
    /// time macros from `std` to determine caller locations/module names etc. Since these are
    /// resolved at compile time in the location they are written, they would always resolve to the
    /// location in this function where `log::error!` is called, masking the real caller location.
    /// Hence, we build the log message ourselves. This means that we lose the information about
    /// the calling module (Because it can only be resolved at compile time), however the callers
    /// file and line number are preserved.
    #[track_caller]
    fn to_log(self) -> Self {
        let caller = std::panic::Location::caller();
        self.print_error(|msg| {
            // Build the log entry manually
            // NOTE: The log entry has no module path associated with it. This is because `log`
            // gets the module path from the `std::module_path!()` macro, which is replaced at
            // compile time in the location it is written!
            log::logger().log(
                &log::Record::builder()
                    .level(log::Level::Error)
                    .args(format_args!("{}", msg))
                    .file(Some(caller.file()))
                    .line(Some(caller.line()))
                    .module_path(None)
                    .build(),
            );
        })
    }

    /// Convenienve function, calls `print_error` with the closure `|msg| eprintln!("{}", msg)`.
    fn to_stderr(self) -> Self {
        self.print_error(|msg| eprintln!("{}", msg))
    }

    /// Convenienve function, calls `print_error` with the closure `|msg| println!("{}", msg)`.
    fn to_stdout(self) -> Self {
        self.print_error(|msg| println!("{}", msg))
    }
}

impl<T> LoggableError<T> for anyhow::Result<T> {
    fn print_error<F: Fn(&str)>(self, fun: F) -> Self {
        if let Err(ref err) = self {
            fun(&format!("{:?}", err));
        }
        self
    }
}

/// Special trait to mark fatal/non-fatal errors.
///
/// This works in tandem with `LoggableError` above and is meant to make reading code easier with
/// regard to whether an error is fatal or not (i.e. can be ignored, or at least doesn't make the
/// application crash).
///
/// This essentially degrades any `std::result::Result<(), _>` to a simple `()`.
pub trait FatalError<T> {
    /// Mark results as being non-fatal.
    ///
    /// If the result is an `Err` variant, this will [print the error to the log][`to_log`].
    /// Discards the result type afterwards.
    ///
    /// [`to_log`]: LoggableError::to_log
    #[track_caller]
    fn non_fatal(self);

    /// Mark results as being fatal.
    ///
    /// If the result is an `Err` variant, this will unwrap the error and panic the application.
    /// If the result is an `Ok` variant, the inner value is unwrapped and returned instead.
    ///
    /// # Panics
    ///
    /// If the given result is an `Err` variant.
    #[track_caller]
    fn fatal(self) -> T;
}

/// Helper function to silence `#[warn(unused_must_use)]` cargo warnings. Used exclusively in
/// `FatalError::non_fatal`!
fn discard_result<T>(_arg: anyhow::Result<T>) {}

thread_local! {
    /// While a [`SwallowedErrors`] guard is alive on this thread, `non_fatal`
    /// also keeps the errors it swallows here.
    static SWALLOWED: RefCell<Option<Vec<SwallowedError>>> = const { RefCell::new(None) };
}

/// The most errors one collection keeps.
const SWALLOWED_MAX: usize = 8;

/// Collects the errors swallowed on this thread while it lives: those
/// [`FatalError::non_fatal`] logs, and those code logs itself and passes to
/// [`note_swallowed_error`]. For code that wants to know about them: the
/// plugin command handler reports them as that plugin's errors. Errors in
/// work handed to another thread aren't seen. Collections nest: dropping one
/// restores the one before.
#[must_use]
pub struct SwallowedErrors {
    previous: Option<Option<Vec<SwallowedError>>>,
}

/// An error a command swallowed, as diagnostics may show it: `reason` while
/// they redact, which holds nothing the plugin passed in, and `message`
/// otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwallowedError {
    pub reason: String,
    pub message: String,
}

/// What diagnostics say of an error's details while they redact.
pub const DETAILS_IN_LOG: &str = "details in Zellij's log (redact_diagnostics is on)";

/// An error's reason without its message, which carries the arguments it
/// failed on: the I/O error kind and OS code when its chain has one.
pub fn redacted_reason(error: &anyhow::Error) -> String {
    for cause in error.chain() {
        if let Some(io_error) = cause.downcast_ref::<std::io::Error>() {
            let code = io_error
                .raw_os_error()
                .map(|code| format!(" (os error {code})"))
                .unwrap_or_default();
            return format!("{:?}{code}; {DETAILS_IN_LOG}", io_error.kind());
        }
    }
    DETAILS_IN_LOG.to_string()
}

/// Starts collecting the errors `non_fatal` swallows on this thread.
pub fn collect_swallowed_errors() -> SwallowedErrors {
    let previous = SWALLOWED.with(|cell| cell.replace(Some(Vec::new())));
    SwallowedErrors {
        previous: Some(previous),
    }
}

impl SwallowedErrors {
    /// The errors swallowed so far, oldest first, each on one line; stops
    /// collecting.
    pub fn take(mut self) -> Vec<SwallowedError> {
        self.restore()
    }

    fn restore(&mut self) -> Vec<SwallowedError> {
        match self.previous.take() {
            Some(previous) => SWALLOWED
                .with(|cell| cell.replace(previous))
                .unwrap_or_default(),
            None => Vec::new(),
        }
    }
}

impl Drop for SwallowedErrors {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Keeps an error that was logged and not returned, if this thread is
/// collecting them (see [`collect_swallowed_errors`]); otherwise does nothing.
/// `reason` is what diagnostics show while they redact: it holds nothing the
/// plugin passed in.
pub fn note_swallowed_error(reason: &str, message: &str) {
    keep_swallowed(|| SwallowedError {
        reason: reason.to_string(),
        message: message.to_string(),
    });
}

/// Only formats the error while a collection wants it.
fn keep_swallowed(error: impl FnOnce() -> SwallowedError) {
    SWALLOWED.with(|cell| {
        if let Ok(mut swallowed) = cell.try_borrow_mut() {
            if let Some(swallowed) = swallowed.as_mut() {
                if swallowed.len() < SWALLOWED_MAX {
                    swallowed.push(error());
                }
            }
        }
    });
}

impl<T> FatalError<T> for anyhow::Result<T> {
    fn non_fatal(self) {
        if let Err(error) = &self {
            keep_swallowed(|| SwallowedError {
                reason: redacted_reason(error),
                message: format!("{error:#}"),
            });
            discard_result(self.context("a non-fatal error occurred").to_log());
        }
    }

    fn fatal(self) -> T {
        if let Ok(val) = self {
            val
        } else {
            self.context("a fatal error occurred")
                .expect("Program terminates")
        }
    }
}

/// Different types of calls that form an [`ErrorContext`] call stack.
///
/// Complex variants store a variant of a related enum, whose variants can be built from
/// the corresponding Zellij MSPC instruction enum variants ([`ScreenInstruction`],
/// [`PtyInstruction`], [`ClientInstruction`], etc).
#[derive(Copy, Clone, PartialEq, Serialize, Deserialize, Debug)]
pub enum ContextType {
    /// A screen-related call.
    Screen(ScreenContext),
    /// A PTY-related call.
    Pty(PtyContext),
    /// A plugin-related call.
    Plugin(PluginContext),
    /// An app-related call.
    Client(ClientContext),
    /// A server-related call.
    IPCServer(ServerContext),
    StdinHandler,
    AsyncTask,
    PtyWrite(PtyWriteContext),
    BackgroundJob(BackgroundJobContext),
    /// An empty, placeholder call. This should be thought of as representing no call at all.
    /// A call stack representation filled with these is the representation of an empty call stack.
    Empty,
}

impl Display for ContextType {
    fn fmt(&self, f: &mut Formatter) -> Result<(), Error> {
        if let Some((left, right)) = match *self {
            ContextType::Screen(c) => Some(("screen_thread:", format!("{:?}", c))),
            ContextType::Pty(c) => Some(("pty_thread:", format!("{:?}", c))),
            ContextType::Plugin(c) => Some(("plugin_thread:", format!("{:?}", c))),
            ContextType::Client(c) => Some(("main_thread:", format!("{:?}", c))),
            ContextType::IPCServer(c) => Some(("ipc_server:", format!("{:?}", c))),
            ContextType::StdinHandler => Some(("stdin_handler_thread:", "AcceptInput".to_string())),
            ContextType::AsyncTask => Some(("stream_terminal_bytes:", "AsyncTask".to_string())),
            ContextType::PtyWrite(c) => Some(("pty_writer_thread:", format!("{:?}", c))),
            ContextType::BackgroundJob(c) => Some(("background_jobs_thread:", format!("{:?}", c))),
            ContextType::Empty => None,
        } {
            write!(f, "{} {}", left.purple(), right.green())
        } else {
            write!(f, "")
        }
    }
}

// FIXME: Just deriving EnumDiscriminants from strum will remove the need for any of this!!!
/// Stack call representations corresponding to the different types of [`ScreenInstruction`]s.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ScreenContext {
    HandlePtyBytes,
    PluginBytes,
    Render,
    RenderToClients,
    SendVteInstructionToClients,
    NewPane,
    OpenInPlaceEditor,
    ToggleFloatingPanes,
    ShowFloatingPanes,
    HideFloatingPanes,
    AreFloatingPanesVisible,
    TogglePaneEmbedOrFloating,
    HorizontalSplit,
    VerticalSplit,
    WriteCharacter,
    KeyToPopup,
    ResizeIncreaseAll,
    ResizeIncreaseLeft,
    ResizeIncreaseDown,
    ResizeIncreaseUp,
    ResizeIncreaseRight,
    ResizeDecreaseAll,
    ResizeDecreaseLeft,
    ResizeDecreaseDown,
    ResizeDecreaseUp,
    ResizeDecreaseRight,
    ResizeLeft,
    ResizeRight,
    ResizeDown,
    ResizeUp,
    ResizeIncrease,
    ResizeDecrease,
    SwitchFocus,
    FocusNextPane,
    FocusPreviousPane,
    FocusLastPane,
    FocusPaneAt,
    MoveFocusLeft,
    MoveFocusLeftOrPreviousTab,
    MoveFocusDown,
    MoveFocusUp,
    MoveFocusRight,
    MoveFocusRightOrNextTab,
    MovePane,
    MovePaneBackwards,
    MovePaneDown,
    MovePaneUp,
    MovePaneRight,
    MovePaneLeft,
    Exit,
    SessionEnding,
    ClearScreen,
    DumpScreen,
    DumpLayout,
    SaveSession,
    EditScrollback,
    GetPaneScrollback,
    ScrollUp,
    ScrollUpAt,
    ScrollDown,
    ScrollDownAt,
    ScrollToBottom,
    ScrollToTop,
    ScrollToPreviousPrompt,
    ScrollToNextPrompt,
    SelectCommandAtScrollPosition,
    CopyLastCommandOutput,
    ClearCommandOutputFlash,
    PageScrollUp,
    PageScrollDown,
    HalfPageScrollUp,
    HalfPageScrollDown,
    ClearScroll,
    CloseFocusedPane,
    ToggleActiveSyncTab,
    ToggleActiveTerminalFullscreen,
    ToggleActiveTerminalNoUiFullscreen,
    TogglePaneFrames,
    ToggleStackListOrientation,
    ToggleStackListOrientationWithPaneId,
    SetPaneFrameStyle,
    SetSelectable,
    ShowPluginCursor,
    SetInvisibleBorders,
    SetFixedHeight,
    SetFixedWidth,
    ClosePane,
    HoldPane,
    UpdatePaneName,
    UndoRenamePane,
    NewTab,
    ApplyLayout,
    SwitchTabNext,
    SwitchTabPrev,
    CloseTab,
    GoToTab,
    GoToTabName,
    UpdateTabName,
    UndoRenameTab,
    MoveTabLeft,
    MoveTabRight,
    GoToTabWithId,
    CloseTabWithId,
    RenameTabWithId,
    BreakPanesToTabWithId,
    RecomputeTabSize,
    TerminalPixelDimensions,
    TerminalBackgroundColor,
    TerminalForegroundColor,
    TerminalColorRegisters,
    SetKittyGraphicsSupport,
    SetKittyZlibSupport,
    SetSixelSupport,
    SetStructuredRenderSupport,
    SetClipboardPasteSupport,
    PasteFromClipboard,
    RenderFrameAck,
    ForwardHostQuery,
    NestedSessionMessageFromPane,
    PromptReturnedInPane,
    NestedGuestPingTick,
    NestedSessionMessageFromHost,
    GetNestedSessionKeybinds,
    GuestModalChoice,
    ConfirmQuit,
    SetOnQuit,
    CloseDialogueAnswer,
    ForwardedReplyFromHost,
    ResumePaneAfterForward,
    HostTerminalThemeChanged,
    SetDarkTheme,
    SetLightTheme,
    ToggleTheme,
    ChangeMode,
    ChangeModeForAllClients,
    LeftClick,
    RightClick,
    MiddleClick,
    LeftMouseRelease,
    RightMouseRelease,
    MiddleMouseRelease,
    MouseEvent,
    Copy,
    ToggleTab,
    AddClient,
    RemoveClient,
    UpdateSearch,
    SearchDown,
    SearchUp,
    SearchToggleCaseSensitivity,
    SearchToggleWholeWord,
    SearchToggleWrap,
    AddRedPaneFrameColorOverride,
    ClearPaneFrameColorOverride,
    SetTabBellFlash,
    HostTerminalFocusChanged,
    SetClientHostTerminalEnv,
    ForwardDesktopNotifications,
    PreviousSwapLayout,
    NextSwapLayout,
    ApplyTiledSwapLayout,
    ApplyFloatingSwapLayout,
    OverrideLayout,
    OverrideLayoutComplete,
    QueryTabNames,
    NewTiledPluginPane,
    StartOrReloadPluginPane,
    NewFloatingPluginPane,
    AddPlugin,
    UpdatePluginLoadingStage,
    ProgressPluginLoadingOffset,
    StartPluginLoadingIndication,
    RequestStateUpdateForPlugins,
    LaunchOrFocusPlugin,
    LaunchPlugin,
    SuppressPane,
    UnsuppressPane,
    UnsuppressOrExpandPane,
    FocusPaneWithId,
    RenamePane,
    RenameActivePane,
    RenameTab,
    RequestPluginPermissions,
    BreakPane,
    BreakPaneRight,
    BreakPaneLeft,
    UpdateSessionInfos,
    UpdateAvailableLayouts,
    ReplacePane,
    NewInPlacePluginPane,
    SerializeLayoutForResurrection,
    RenameSession,
    UpdateSessionNameDraft,
    UndoRenameSession,
    DumpLayoutToPlugin,
    GetFocusedPaneInfo,
    GetPaneInfo,
    GetTabInfo,
    ListClientsMetadata,
    ListPanes,
    ListTabs,
    GetCurrentTabInfo,
    Reconfigure,
    RerunCommandPane,
    ResizePaneWithId,
    EditScrollbackForPaneWithId,
    WriteToPaneId,
    Paste,
    SetPaneColor,
    WriteKeyToPaneId,
    CopyTextToClipboard,
    MovePaneWithPaneId,
    MovePaneWithPaneIdInDirection,
    ClearScreenForPaneId,
    ScrollUpInPaneId,
    ScrollDownInPaneId,
    ScrollToTopInPaneId,
    ScrollToBottomInPaneId,
    PageScrollUpInPaneId,
    PageScrollDownInPaneId,
    TogglePaneIdFullscreen,
    SetMobileRenderPreferences,
    TogglePaneEmbedOrEjectForPaneId,
    CloseTabWithIndex,
    BreakPanesToNewTab,
    BreakPanesToTabWithIndex,
    ListClientsToPlugin,
    RequestDiagnostics,
    TogglePanePinned,
    SetFloatingPanePinned,
    StackPanes,
    ChangeFloatingPanesCoordinates,
    TogglePaneBorderless,
    SetPaneBorderless,
    SetPaneBorderStyle,
    AddHighlightPaneFrameColorOverride,
    GroupAndUngroupPanes,
    HighlightAndUnhighlightPanes,
    FloatMultiplePanes,
    EmbedMultiplePanes,
    TogglePaneInGroup,
    TogglePaneIdInGroup,
    StartRenamePaneWithPaneId,
    StartRenameTabWithTabId,
    OpenContextMenu,
    OpenContextMenuFromPlugin,
    OpenPluginPopup,
    OpenSessionCard,
    TerminalInputSubmitted,
    TerminalEscapePressed,
    ToggleSessionCard,
    WaitForPaneExit,
    SetPopupFocused,
    PopupToFloatingPane,
    ShowSwapLayoutNotification,
    SetSwapLayoutNotification,
    ToggleBars,
    HideBars,
    ShowBars,
    HideBarByPaneId,
    SetHiddenBarsNotification,
    SetModeHintsWhenBarsHidden,
    SetGraphemeClusters,
    GetSessionPreview,
    GetSessionAttention,
    GlobalAttentionUpdate,
    RemoteAttentionUpdate,
    ClientSessionHistory,
    GoToNextAttention,
    MarkPaneSeen,
    MarkAllSeen,
    SessionPaneCommand,
    OpenPipePopup,
    OpenPromptPopup,
    AddPopup,
    SetPopupSize,
    RevealPopup,
    CloseTopPopup,
    ScrollPopup,
    DismissInfoPopups,
    UpdateContextMenuConfig,
    UpdateMousebinds,
    GetContextMenuItemActions,
    ToggleGroupMarking,
    SessionSharingStatusChange,
    SetMouseSelectionSupport,
    SetPaneCollapsed,
    InterceptKeyPresses,
    ClearKeyPressesIntercepts,
    ReplacePaneWithExistingPane,
    AddWatcherClient,
    RemoveWatcherClient,
    SetFollowedClient,
    WatcherTerminalResize,
    ClearMouseHelpText,
    SetPluginRegexHighlights,
    ClearPluginHighlights,
    DesktopNotificationResponse,
    SubscribeToPaneRenders,
    NotifyPaneClosedToSubscribers,
    SubscribeToEvents,
    NotifyEventSubscribers,
    PaneMirror,
    // Pane-targeting CLI variants
    ScrollUpWithPaneId,
    ScrollDownWithPaneId,
    ScrollToTopWithPaneId,
    ScrollToBottomWithPaneId,
    PageScrollUpWithPaneId,
    PageScrollDownWithPaneId,
    HalfPageScrollUpWithPaneId,
    HalfPageScrollDownWithPaneId,
    ResizeWithPaneId,
    MovePaneWithPaneIdCli,
    MovePaneBackwardsWithPaneId,
    ClearScreenWithPaneId,
    EditScrollbackWithPaneId,
    ToggleFullscreenWithPaneId,
    ToggleNoUiFullscreenWithPaneId,
    TogglePaneEmbedOrFloatingWithPaneId,
    CloseFocusWithPaneId,
    RenamePaneWithPaneId,
    UndoRenamePaneWithPaneId,
    TogglePanePinnedWithPaneId,
    // Tab-targeting CLI variants
    UndoRenameTabWithTabId,
    ToggleActiveSyncTabWithTabId,
    ToggleFloatingPanesWithTabId,
    PreviousSwapLayoutWithTabId,
    NextSwapLayoutWithTabId,
    ApplyTiledSwapLayoutWithTabId,
    ApplyFloatingSwapLayoutWithTabId,
    MoveTabWithTabId,
    MoveTabToPosition,
    PluginSubscribedToPaneContents,
    SetClientVisibility,
    UpdateBackgroundPluginSubscriptions,
    ClearHintTextCache,
    BroadcastModeUpdate,
    SetSoftKeyboard,
    FocusHostSession,
    FocusGuestSession,
    ToggleHostFullscreen,
    AttentionIdleCheck,
    AttentionForegroundChanged,
    MutePane,
    IgnorePaneOutput,
    WatchPane,
    MuteTab,
    MuteSession,
    AttentionCommandPaneStarted,
    SetAttentionConfig,
}

/// Stack call representations corresponding to the different types of [`PtyInstruction`]s.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PtyContext {
    SpawnTerminal,
    OpenInPlaceEditor,
    SpawnTerminalVertically,
    SpawnTerminalHorizontally,
    UpdateActivePane,
    GoToTab,
    NewTab,
    OverrideLayout,
    ClosePane,
    ClosePaneThatWasNotCreated,
    CloseTab,
    ReRunCommandInPane,
    DropToShellInPane,
    SpawnInPlaceTerminal,
    DumpLayout,
    LogLayoutToHd,
    SaveSessionToDisk,
    FillPluginCwd,
    DumpLayoutToPlugin,
    ListClientsMetadata,
    Reconfigure,
    ListClientsToPlugin,
    ReportPluginCwd,
    SendSigintToPaneId,
    SendSigkillToPaneId,
    GetPanePid,
    GetPaneRunningCommand,
    GetPaneCwd,
    UpdateAndReportCwds,
    NotifyCwdFromOsc7,
    RunInBackground,
    SetResurrectCommand,
    PromptReturned,
    Exit,
}

/// Stack call representations corresponding to the different types of [`PluginInstruction`]s.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PluginContext {
    Load,
    LoadBackgroundPlugin,
    Update,
    Render,
    Unload,
    LoadPopup,
    Reload,
    ReloadPluginWithId,
    Resize,
    Exit,
    AddClient,
    RemoveClient,
    UpdatePluginTabIndices,
    UpdateClientVisiblePlugins,
    NewTab,
    OverrideLayout,
    ApplyCachedEvents,
    ApplyCachedWorkerMessages,
    PostMessageToPluginWorker,
    PostMessageToPlugin,
    PluginSubscribedToEvents,
    PermissionRequestResult,
    DumpLayout,
    LogLayoutToHd,
    CliPipe,
    SetCliPipeExitCode,
    PipePopupFailed,
    PromptRequest,
    PromptReplied,
    PromptPopupFailed,
    WithdrawPrompt,
    Message,
    CachePluginEvents,
    MessageFromPlugin,
    UnblockCliPipes,
    WatchFilesystem,
    KeybindPipe,
    DumpLayoutToPlugin,
    ListClientsMetadata,
    Reconfigure,
    FailedToWriteConfigToDisk,
    ConfigWasWrittenToDisk,
    ConfigChangesDropped,
    ConfigFileChangedSinceRead,
    ListClientsToPlugin,
    DeliverDiagnostics,
    RecordPluginError,
    ApiTraceSubscriptionsChanged,
    RedactDiagnostics,
    FlushApiTrace,
    ChangePluginHostDir,
    WebServerStarted,
    FailedToStartWebServer,
    PaneRenderReport,
    UserInput,
    LayoutListUpdate,
    KeybindPresetListUpdate,
    GlobalAttentionUpdate,
    SessionHistoryUpdate,
    RequestStateUpdateForPlugin,
    RegisterSettingsEntry,
    UnregisterSettingsEntry,
    UpdateSessionSaveTime,
    GetLastSessionSaveTime,
    DetectPluginConfigChanges,
    HighlightClicked,
    PopupBecamePane,
}

/// Stack call representations corresponding to the different types of [`ClientInstruction`]s.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ClientContext {
    Exit,
    Error,
    UnblockInputThread,
    Render,
    ServerError,
    SwitchToMode,
    Connected,
    Log,
    LogError,
    OwnClientId,
    SwitchSession,
    SetSynchronisedOutput,
    OuterGraphemeClusterMode,
    UnblockCliPipeInput,
    CliPipeOutput,
    QueryTerminalSize,
    WriteConfigToDisk,
    RenamedSession,
    ConfigFileUpdated,
    ForwardQueryToHost,
    EmitNestedSessionFrame,
    HostProgramStatus,
    HostProgramStatusSupported,
}

/// Stack call representations corresponding to the different types of [`ServerInstruction`]s.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ServerContext {
    NewClient,
    Render,
    UnblockInputThread,
    ClientExit,
    RemoveClient,
    Error,
    KillSession,
    DetachSession,
    AttachClient,
    ConnStatus,
    Log,
    LogError,
    SwitchSession,
    SwitchSessionAndCloseCurrent,
    HistoryMove,
    TerminalCommandSubmitted,
    SessionRenamed,
    UnblockCliPipeInput,
    CliPipeOutput,
    AssociatePipeWithClient,
    DisconnectAllClientsExcept,
    ChangeMode,
    ChangeModeForAllClients,
    Reconfigure,
    ConfigWrittenToDisk,
    TerminalSettingsChanged,
    FontFamilies,
    AdoptSessionHistory,
    FailedToWriteConfigToDisk,
    RebindKeys,
    ReplaceConfigBlocks,
    ResetKeys,
    ResetMousebinds,
    ReadConfig,
    RevertConfig,
    UnsetConfigSetting,
    SaveConfig,
    OverwriteConfigFile,
    ReloadConfigFile,
    CopyKeybindPreset,
    SaveKeybindsAsPreset,
    WriteThemeFile,
    DeleteThemeFile,
    StartWebServer,
    ShareCurrentSession,
    StopSharingCurrentSession,
    WebServerStarted,
    FailedToStartWebServer,
    SendWebClientsForbidden,
    ClearMouseHelpText,
    ClearCommandOutputFlash,
    ForwardQueryToHost,
    KeyPassthroughChanged,
    EmitNestedSessionFrameToClient,
    HostProgramStatus,
    PopupStateChanged,
    HostTerminalThemeModeChanged,
    UpdateWindowVisibility,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PtyWriteContext {
    Write,
    ResizePty,
    StartCachingResizes,
    ApplyCachedResizes,
    Exit,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum BackgroundJobContext {
    DisplayPaneError,
    AnimatePluginLoading,
    StopPluginLoadingAnimation,
    ReportSessionInfo,
    ReportLayoutInfo,
    RunCommand,
    RunInBackground,
    WebRequest,
    ReportPluginList,
    ListWebSessions,
    RenderToClients,
    HighlightPanesWithMessage,
    QueryZellijWebServerStatus,
    ClearHelpText,
    RevealPopup,
    MirrorTick,
    ClearCommandOutputFlash,
    FlashPaneBell,
    StopFlashPaneBell,
    FlashTabBell,
    StopFlashTabBell,
    StartNestedGuestPing,
    StopNestedGuestPing,
    TrimAllocator,
    SessionSuggestions,
    SessionPreview,
    SavedSessionPreview,
    PeerAttention,
    RemoteServers,
    AttentionIdleCheck,
    ReportHostProgramStatus,
    Exit,
}

use thiserror::Error;
#[derive(Debug, Error)]
pub enum ZellijError {
    #[error("could not find command '{command}' for terminal {terminal_id}")]
    CommandNotFound { terminal_id: u32, command: String },

    #[error("could not determine default editor")]
    NoEditorFound,

    #[error("failed to allocate another terminal id")]
    NoMoreTerminalIds,

    #[error("failed to start PTY")]
    FailedToStartPty,

    #[error(
        "This version of zellij was built to load the core plugins from
the globally configured plugin directory. However, a plugin wasn't found:

    Plugin name: '{plugin_path}'
    Plugin directory: '{plugin_dir}'

If you're a user:
    Please report this error to the distributor of your current zellij version

If you're a developer:
    Either make sure to include the plugins with the application (See feature
    'disable_automatic_asset_installation'), or make them available in the
    plugin directory.

Possible fix for your problem:
    Place the builtin plugin '.wasm' files in the plugin directory shown above,
    or in the 'plugins' folder of the system data directory. Both are visible in
    the output of `zellij setup --check`. This build carries no bundled plugins,
    so `zellij setup --dump-plugins` cannot provide them.
"
    )]
    BuiltinPluginMissing {
        plugin_path: PathBuf,
        plugin_dir: PathBuf,
        #[source]
        source: anyhow::Error,
    },

    #[error(
        "It seems you tried to load the following builtin plugin:

    Plugin name: '{plugin_path}'

This is not a builtin plugin known to this version of zellij. If you were using
a custom layout, please refer to the layout documentation at:

    https://zellij.dev/documentation/creating-a-layout.html#plugin

If you think this is a bug and the plugin is indeed an internal plugin, please
open an issue on GitHub:

    https://github.com/zellij-org/zellij/issues
"
    )]
    BuiltinPluginNonexistent {
        plugin_path: PathBuf,
        #[source]
        source: anyhow::Error,
    },

    // this is a temporary hack until we're able to merge custom errors from within the various
    // crates themselves without having to move their payload types here
    #[error("Cannot resize fixed panes")]
    CantResizeFixedPanes { pane_ids: Vec<(u32, bool)> }, // bool: 0 => terminal_pane, 1 =>
    // plugin_pane
    #[error("Pane size remains unchanged")]
    PaneSizeUnchanged,

    #[error("an error occurred")]
    GenericError { source: anyhow::Error },

    #[error("Client {client_id} is too slow to handle incoming messages")]
    ClientTooSlow { client_id: u16 },

    #[error("The plugin does not exist")]
    PluginDoesNotExist,

    #[error("Ran out of room for spans")]
    RanOutOfRoomForSpans,
}

#[cfg(not(target_family = "wasm"))]
pub use not_wasm::*;

#[cfg(not(target_family = "wasm"))]
mod not_wasm {
    use super::*;
    use crate::channels::{SenderWithContext, ASYNCOPENCALLS, OPENCALLS};
    use miette::{Diagnostic, GraphicalReportHandler, GraphicalTheme, Report};
    use std::panic::PanicHookInfo;
    use thiserror::Error as ThisError;

    /// The maximum amount of calls an [`ErrorContext`] will keep track
    /// of in its stack representation. This is a per-thread maximum.
    const MAX_THREAD_CALL_STACK: usize = 6;

    #[derive(Debug, ThisError, Diagnostic)]
    #[error("{0}{backtrace}", backtrace = self.show_backtrace())]
    #[diagnostic(help("{}", self.show_help()))]
    struct Panic(String);

    impl Panic {
        // We already capture a backtrace with `anyhow` using the `backtrace` crate in the background.
        // The advantage is that this is the backtrace of the real errors source (i.e. where we first
        // encountered the error and turned it into an `anyhow::Error`), whereas the backtrace recorded
        // here is the backtrace leading to the call to any `panic`ing function. Since now we propagate
        // errors up before `unwrap`ing them (e.g. in `zellij_server::screen::screen_thread_main`), the
        // former is what we really want to diagnose.
        // We still keep the second one around just in case the first backtrace isn't meaningful or
        // non-existent in the first place (Which really shouldn't happen, but you never know).
        fn show_backtrace(&self) -> String {
            if let Ok(var) = std::env::var("RUST_BACKTRACE") {
                if !var.is_empty() && var != "0" {
                    return format!("\n\nPanic backtrace:\n{:?}", backtrace::Backtrace::new());
                }
            }
            "".into()
        }

        fn show_help(&self) -> String {
            format!(
                "If you are seeing this message, it means that something went wrong.

-> To get additional information, check the log at: {}
-> To see a backtrace next time, reproduce the error with: RUST_BACKTRACE=1 zellij [...]
-> To help us fix this, please open an issue: https://github.com/zellij-org/zellij/issues

",
                crate::consts::ZELLIJ_TMP_LOG_FILE.display().to_string()
            )
        }
    }

    /// Custom panic handler/hook. Prints the [`ErrorContext`].
    pub fn handle_panic<T>(info: &PanicHookInfo<'_>, sender: Option<&SenderWithContext<T>>)
    where
        T: ErrorInstruction + Clone,
    {
        use std::{process, thread};
        let thread = thread::current();
        let thread = thread.name().unwrap_or("unnamed");

        let msg = match info.payload().downcast_ref::<&'static str>() {
            Some(s) => Some(*s),
            None => info.payload().downcast_ref::<String>().map(|s| &**s),
        }
        .unwrap_or("An unexpected error occurred!");

        let err_ctx = OPENCALLS.with(|ctx| *ctx.borrow());

        let mut report: Report = Panic(format!("\u{1b}[0;31m{}\u{1b}[0;0m", msg)).into();

        let mut location_string = String::new();
        if let Some(location) = info.location() {
            location_string = format!(
                "At {}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            );
            report = report.wrap_err(location_string.clone());
        }

        if !err_ctx.is_empty() {
            report = report.wrap_err(format!("{}", err_ctx));
        }

        report = report.wrap_err(format!(
            "Thread '\u{1b}[0;31m{}\u{1b}[0;0m' panicked.",
            thread
        ));

        error!(
            "{}",
            format!(
                "Panic occurred:
             thread: {}
             location: {}
             message: {}",
                thread, location_string, msg
            )
        );

        if thread == "main" || sender.is_none() {
            // here we only show the first line because the backtrace is not readable otherwise
            // a better solution would be to escape raw mode before we do this, but it's not trivial
            // to get os_input here
            println!("\u{1b}[2J{}", fmt_report(report));
            process::exit(1);
        } else {
            let _ = sender.unwrap().send(T::error(fmt_report(report)));
        }
    }

    pub fn get_current_ctx() -> ErrorContext {
        ASYNCOPENCALLS
            .try_with(|ctx| *ctx.borrow())
            .unwrap_or_else(|_| OPENCALLS.with(|ctx| *ctx.borrow()))
    }

    fn fmt_report(diag: Report) -> String {
        let mut out = String::new();
        GraphicalReportHandler::new_themed(GraphicalTheme::unicode())
            .render_report(&mut out, diag.as_ref())
            .unwrap();
        out
    }

    /// A representation of the call stack.
    #[derive(Clone, Copy, Serialize, Deserialize, Debug)]
    pub struct ErrorContext {
        calls: [ContextType; MAX_THREAD_CALL_STACK],
    }

    impl ErrorContext {
        /// Returns a new, blank [`ErrorContext`] containing only [`Empty`](ContextType::Empty)
        /// calls.
        pub fn new() -> Self {
            Self {
                calls: [ContextType::Empty; MAX_THREAD_CALL_STACK],
            }
        }

        /// Returns `true` if the calls has all [`Empty`](ContextType::Empty) calls.
        pub fn is_empty(&self) -> bool {
            self.calls.iter().all(|c| c == &ContextType::Empty)
        }

        /// Adds a call to this [`ErrorContext`]'s call stack representation.
        pub fn add_call(&mut self, call: ContextType) {
            for ctx in &mut self.calls {
                if let ContextType::Empty = ctx {
                    *ctx = call;
                    break;
                }
            }
            self.update_thread_ctx()
        }

        /// Updates the thread local [`ErrorContext`].
        pub fn update_thread_ctx(&self) {
            ASYNCOPENCALLS
                .try_with(|ctx| *ctx.borrow_mut() = *self)
                .unwrap_or_else(|_| OPENCALLS.with(|ctx| *ctx.borrow_mut() = *self));
        }
    }

    impl Default for ErrorContext {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Display for ErrorContext {
        fn fmt(&self, f: &mut Formatter) -> Result<(), Error> {
            writeln!(f, "Originating Thread(s)")?;
            for (index, ctx) in self.calls.iter().enumerate() {
                if *ctx == ContextType::Empty {
                    break;
                }
                writeln!(f, "\t\u{1b}[0;0m{}. {}", index + 1, ctx)?;
            }
            Ok(())
        }
    }

    /// Helper trait to convert error types that don't satisfy `anyhow`s trait requirements to
    /// anyhow errors.
    pub trait ToAnyhow<U> {
        fn to_anyhow(self) -> anyhow::Result<U>;
    }

    /// `SendError` doesn't satisfy `anyhow`s trait requirements due to `T` possibly being a
    /// `PluginInstruction` type, which wraps an `mpsc::Send` and isn't `Sync`. Due to this, in turn,
    /// the whole error type isn't `Sync` and doesn't work with `anyhow` (or pretty much any other
    /// error handling crate).
    ///
    /// Takes the `SendError` and creates an `anyhow` error type with the message that was sent
    /// (formatted as string), attaching the [`ErrorContext`] as anyhow context to it.
    impl<T: std::fmt::Debug, U> ToAnyhow<U>
        for Result<U, crate::channels::SendError<(T, ErrorContext)>>
    {
        fn to_anyhow(self) -> anyhow::Result<U> {
            match self {
                Ok(val) => anyhow::Ok(val),
                Err(e) => {
                    let (msg, context) = e.into_inner();
                    if *crate::consts::DEBUG_MODE.get().unwrap_or(&true) {
                        Err(anyhow::anyhow!(
                            "failed to send message to channel: {:#?}",
                            msg
                        ))
                        .with_context(|| context.to_string())
                    } else {
                        Err(anyhow::anyhow!("failed to send message to channel"))
                            .with_context(|| context.to_string())
                    }
                },
            }
        }
    }

    impl<U> ToAnyhow<U> for Result<U, std::sync::PoisonError<U>> {
        fn to_anyhow(self) -> anyhow::Result<U> {
            match self {
                Ok(val) => anyhow::Ok(val),
                Err(e) => {
                    if *crate::consts::DEBUG_MODE.get().unwrap_or(&true) {
                        Err(anyhow::anyhow!("cannot acquire poisoned lock for {e:#?}"))
                    } else {
                        Err(anyhow::anyhow!("cannot acquire poisoned lock"))
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod swallowed_errors_tests {
    use super::{
        collect_swallowed_errors, note_swallowed_error, redacted_reason, FatalError,
        SwallowedError, DETAILS_IN_LOG, SWALLOWED_MAX,
    };
    use anyhow::{anyhow, Context};

    fn swallow(message: &str) {
        Err::<(), _>(anyhow!(message.to_string()))
            .context("while testing")
            .non_fatal();
    }

    fn messages(errors: Vec<SwallowedError>) -> Vec<String> {
        errors.into_iter().map(|error| error.message).collect()
    }

    #[test]
    fn swallowed_errors_are_collected_while_asked_for() {
        swallow("before anyone asked");
        let collecting = collect_swallowed_errors();
        swallow("first");
        Ok::<(), anyhow::Error>(()).non_fatal();
        swallow("second");
        assert_eq!(
            messages(collecting.take()),
            vec!["while testing: first", "while testing: second"]
        );
        swallow("after");
        assert!(collect_swallowed_errors().take().is_empty());
    }

    #[test]
    fn collections_nest_and_are_bounded() {
        let outer = collect_swallowed_errors();
        swallow("outer");
        {
            let inner = collect_swallowed_errors();
            for n in 0..SWALLOWED_MAX + 3 {
                swallow(&format!("inner {n}"));
            }
            assert_eq!(inner.take().len(), SWALLOWED_MAX);
        }
        let dropped = collect_swallowed_errors();
        swallow("never taken");
        drop(dropped);
        assert_eq!(messages(outer.take()), vec!["while testing: outer"]);
    }

    #[test]
    fn errors_logged_by_hand_are_collected_too() {
        note_swallowed_error("nobody", "nobody is collecting");
        let collecting = collect_swallowed_errors();
        swallow("through non_fatal");
        note_swallowed_error("logged by …", "logged by hand");
        let collected = collecting.take();
        assert_eq!(
            messages(collected.clone()),
            vec!["while testing: through non_fatal", "logged by hand"]
        );
        assert_eq!(collected[1].reason, "logged by …");
    }

    #[test]
    fn a_redacted_reason_keeps_the_error_kind_not_its_message() {
        let not_found = anyhow::Error::from(std::io::Error::from_raw_os_error(2))
            .context("failed to read /home/me/secret");
        let reason = redacted_reason(&not_found);
        assert!(reason.starts_with("NotFound (os error 2); "), "{reason}");
        assert!(!reason.contains("secret"), "{reason}");
        let plain = anyhow!("worker \"x\" y should not be named").context("post message");
        assert_eq!(redacted_reason(&plain), DETAILS_IN_LOG);
    }

    #[test]
    fn other_threads_errors_are_not_collected() {
        let collecting = collect_swallowed_errors();
        std::thread::spawn(|| swallow("elsewhere")).join().unwrap();
        assert!(collecting.take().is_empty());
    }
}
