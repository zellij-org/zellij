use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[allow(unused_imports)]
use std::io::prelude::*;
#[allow(unused_imports)] // Action is used in non-test code paths (run_action call)
use zellij_tile::prelude::actions::Action;
use zellij_tile::prelude::*;

// This is a fixture plugin used only for tests in Zellij
// it is not (and should not!) be included in the mainline executable
// it's included here for convenience so that it will be built by the CI

#[allow(dead_code)]
#[derive(Default)]
struct State {
    received_events: Vec<Event>,
    received_payload: Option<String>,
    configuration: BTreeMap<String, String>,
    message_to_plugin_payload: Option<String>,
    explicit_string_to_render: Option<String>,
    prompt_result: Option<String>,
    live_view: Option<LiveView>,
    live_view_status: Option<String>,
    live_view_connects: usize,
    live_view_last_state: Option<MirrorState>,
    live_view_input: Option<String>,
}

#[cfg(target_family = "wasm")]
fn session_pane_command_for_key(character: char) -> &'static str {
    match character {
        'j' => "mark_seen",
        'k' => "mark_all_seen",
        'l' => "open_window",
        'm' => "write",
        'n' => "send_key",
        'o' => "mute",
        'p' => "ignore_output",
        'q' => "watch",
        _ => "focus",
    }
}

#[cfg(target_family = "wasm")]
fn run_session_pane_command(command: &str, session: &str, pane: PaneId) {
    match command {
        "mark_seen" => mark_session_pane_seen(session, pane),
        "mark_all_seen" => mark_all_seen(Some(session)),
        "open_window" => open_session_terminal(session, true),
        "write" => write_to_session_pane(session, pane, b"typed by the fixture".to_vec()),
        "send_key" => send_key_to_session_pane(session, pane, KeyWithModifier::new(BareKey::Enter)),
        "mute" => toggle_session_pane_mute(session, pane),
        "ignore_output" => toggle_session_pane_ignore_output(session, pane),
        "watch" => toggle_session_pane_watch(session, pane),
        "focus" => focus_session_pane(session, pane),
        _ => {},
    }
}

#[cfg(target_family = "wasm")]
impl State {
    fn target_session(&self) -> String {
        self.configuration
            .get("target_session")
            .cloned()
            .unwrap_or_else(|| "other-session".to_owned())
    }

    fn target_pane(&self) -> PaneId {
        PaneId::Terminal(
            self.configuration
                .get("target_pane")
                .and_then(|pane| pane.parse().ok())
                .unwrap_or(1),
        )
    }

    fn handle_prompt_message(&mut self, name: &str, args: &BTreeMap<String, String>) {
        let request = match name {
            "prompt_confirm" => {
                PromptRequest::confirm(Text::from("Delete branch?").color_range(3, 7..13))
                    .yes("Delete")
                    .no("Keep")
            },
            "prompt_choose_multi" => PromptRequest::choose(vec!["alpha", "beta", "gamma"])
                .multi()
                .title("Pick branches"),
            "prompt_form" => PromptRequest::form(vec![
                FormField::input("name", "Name").default_value("demo"),
                FormField::toggle("ci", "Use CI").default_value(true),
                FormField::number("port", "Port").default_value(8080),
            ]),
            "prompt_input_timeout" => {
                let request =
                    PromptRequest::input("Name").timeout(std::time::Duration::from_secs(1));
                match args.get("default") {
                    Some(default) => request.default(default.clone()),
                    None => request,
                }
            },
            "prompt_invalid" => PromptRequest::number("Port").min(5).max(1),
            "close_self" => {
                close_self();
                return;
            },
            _ => return,
        };
        let request_id = prompt(request);
        self.prompt_result = Some(format!("Prompt {} sent", request_id));
    }
}

#[cfg(target_family = "wasm")]
fn live_view_target_from_args(args: &BTreeMap<String, String>) -> PaneAddress {
    let session = args.get("session").cloned().unwrap_or_default();
    let pane = args
        .get("pane")
        .and_then(|pane| pane.parse::<u32>().ok())
        .unwrap_or(0);
    let pane_id = if args.get("plugin").map(|p| p == "true").unwrap_or(false) {
        PaneId::Plugin(pane)
    } else {
        PaneId::Terminal(pane)
    };
    PaneAddress {
        host: args.get("host").cloned().map(HostId),
        session,
        pane_id,
    }
}

#[cfg(target_family = "wasm")]
fn number_arg(args: &BTreeMap<String, String>, name: &str, default: usize) -> usize {
    args.get(name)
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(default)
}

#[cfg(target_family = "wasm")]
impl State {
    fn live_view_fixture(&self) -> bool {
        self.configuration
            .get("live_view_fixture")
            .map(|v| v == "true")
            .unwrap_or(false)
    }

    fn handle_live_view_message(&mut self, name: &str, args: &BTreeMap<String, String>) {
        match name {
            "live_view_set" => {
                let view = LiveView {
                    target: live_view_target_from_args(args),
                    x: number_arg(args, "x", 2),
                    y: number_arg(args, "y", 3),
                    cols: number_arg(args, "cols", 40),
                    rows: number_arg(args, "rows", 10),
                    resize_allowed: args.get("resize").map(|resize| resize == "true"),
                    view_only: args.get("view_only").map(|v| v == "true").unwrap_or(false),
                };
                set_live_view(Some(view.clone()));
                self.live_view = Some(view);
                if args.get("capture").map(|c| c == "true").unwrap_or(false) {
                    set_live_view_input(true);
                }
            },
            "live_view_clear" => {
                set_live_view(None);
                self.live_view = None;
            },
            "live_view_input" => {
                let capture = args.get("capture").map(|c| c == "true").unwrap_or(true);
                set_live_view_input(capture);
            },
            _ => {},
        }
    }

    fn handle_live_view_event(&mut self, event: &Event) -> bool {
        match event {
            Event::LiveViewStateChanged {
                target,
                state,
                input_captured,
                input_released_by,
                resize_allowed,
                view_only,
                pinned,
                source_size,
                ..
            } => {
                if *state == MirrorState::Connecting
                    && self.live_view_last_state != Some(MirrorState::Connecting)
                {
                    self.live_view_connects += 1;
                }
                self.live_view_last_state = Some(*state);
                let source = source_size
                    .map(|size| format!("{}x{}", size.cols, size.rows))
                    .unwrap_or_else(|| "none".to_owned());
                let target = target
                    .as_ref()
                    .map(|target| format!("{}/{:?}", target.session, target.pane_id))
                    .unwrap_or_else(|| "none".to_owned());
                self.live_view_status = Some(format!(
                    "LV {:?} captured={} released={:?}\nresize={} view_only={} pinned={} source={} connects={} target={}",
                    state,
                    input_captured,
                    input_released_by,
                    resize_allowed,
                    view_only,
                    pinned,
                    source,
                    self.live_view_connects,
                    target
                ));
                true
            },
            Event::Key(key) => {
                if key.bare_key == BareKey::Char('C') {
                    set_live_view_input(true);
                }
                self.live_view_input = Some(format!("key={}", key));
                true
            },
            Event::Mouse(mouse) => {
                self.live_view_input = Some(format!("mouse={:?}", mouse));
                true
            },
            Event::PastedText(text) => {
                self.live_view_input = Some(format!("paste={}", text));
                true
            },
            _ => false,
        }
    }

    fn render_live_view_fixture(&self, rows: usize, cols: usize) {
        let mut grid = vec![vec![' '; cols]; rows];
        let put = |grid: &mut Vec<Vec<char>>, x: usize, y: usize, text: &str| {
            if y >= rows {
                return;
            }
            for (offset, character) in text.chars().enumerate() {
                if x + offset >= cols {
                    break;
                }
                grid[y][x + offset] = character;
            }
        };
        let status = self
            .live_view_status
            .clone()
            .unwrap_or_else(|| "LV none".to_owned());
        for (index, line) in status.lines().enumerate() {
            put(&mut grid, 0, index, line);
        }
        if let Some(view) = self.live_view.as_ref() {
            let left = view.x.saturating_sub(1);
            let top = view.y.saturating_sub(1);
            let right = view.x + view.cols;
            let bottom = view.y + view.rows;
            for y in top..=bottom {
                for x in left..=right {
                    if y >= rows || x >= cols {
                        continue;
                    }
                    let on_edge_row = y == top || y == bottom;
                    let on_edge_column = x == left || x == right;
                    grid[y][x] = match (on_edge_row, on_edge_column) {
                        (true, true) => '+',
                        (true, false) => '-',
                        (false, true) => '|',
                        (false, false) => '.',
                    };
                }
            }
        }
        let input = self
            .live_view_input
            .clone()
            .unwrap_or_else(|| "none".to_owned());
        put(
            &mut grid,
            0,
            rows.saturating_sub(1),
            &format!("client={} input {}", get_plugin_ids().client_id, input),
        );
        let lines: Vec<String> = grid
            .into_iter()
            .map(|row| row.into_iter().collect())
            .collect();
        print!("{}", lines.join("\n"));
    }
}

#[allow(dead_code)] // used when compiled as wasm plugin, not in native test target
#[derive(Default, Serialize, Deserialize)]
struct TestWorker {
    number_of_messages_received: usize,
}

impl<'de> ZellijWorker<'de> for TestWorker {
    fn on_message(&mut self, message: String, payload: String) {
        if message == "ping" {
            self.number_of_messages_received += 1;
            post_message_to_plugin(PluginMessage {
                worker_name: None,
                name: "pong".into(),
                payload: format!(
                    "{}, received {} messages",
                    payload, self.number_of_messages_received
                ),
            });
        }
    }
}

#[cfg(target_family = "wasm")]
register_plugin!(State);
#[cfg(target_family = "wasm")]
register_worker!(TestWorker, test_worker, TEST_WORKER);

#[cfg(not(target_family = "wasm"))]
fn main() {
    eprintln!("fixture-plugin-for-tests runs as a wasm plugin, not as a host binary");
}

#[cfg(target_family = "wasm")]
impl ZellijPlugin for State {
    fn load(&mut self, configuration: BTreeMap<String, String>) {
        let attention_fixture = configuration
            .get("attention_fixture")
            .map(|v| v == "true")
            .unwrap_or(false);
        let mut permissions = vec![
            PermissionType::ChangeApplicationState,
            PermissionType::ReadApplicationState,
            PermissionType::ReadApplicationState,
            PermissionType::ChangeApplicationState,
            PermissionType::OpenFiles,
            PermissionType::RunCommands,
            PermissionType::OpenTerminalsOrPlugins,
            PermissionType::WriteToStdin,
            PermissionType::WebAccess,
            PermissionType::ReadCliPipes,
            PermissionType::MessageAndLaunchOtherPlugins,
            PermissionType::Reconfigure,
            PermissionType::WriteToClipboard,
            PermissionType::RunActionsAsUser,
            PermissionType::ReadSessionEnvironmentVariables,
        ];
        let live_view_fixture = configuration
            .get("live_view_fixture")
            .map(|v| v == "true")
            .unwrap_or(false);
        if attention_fixture || live_view_fixture {
            permissions.push(PermissionType::ReadPaneContents);
        }
        let diagnostics_fixture = configuration
            .get("diagnostics_fixture")
            .map(|v| v == "true")
            .unwrap_or(false);
        if diagnostics_fixture {
            permissions.push(PermissionType::ReadDiagnostics);
        }
        let trace_fixture = configuration
            .get("trace_fixture")
            .map(|v| v == "true")
            .unwrap_or(false);
        request_permission(&permissions);
        let should_subscribe_initial_keybinds = configuration
            .get("subscribe_initial_keybinds")
            .map(|v| v == "true")
            .unwrap_or(false);
        let should_subscribe_mode_update = configuration
            .get("subscribe_mode_update")
            .map(|v| v == "true")
            .unwrap_or(false);
        let should_subscribe_nested_session_events = configuration
            .get("subscribe_nested_session_events")
            .map(|v| v == "true")
            .unwrap_or(false);
        let should_subscribe_settings_entries = configuration
            .get("subscribe_settings_entries")
            .map(|v| v == "true")
            .unwrap_or(false);
        self.configuration = configuration;
        subscribe(&[
            EventType::InputReceived,
            EventType::Key,
            EventType::SystemClipboardFailure,
            EventType::CustomMessage,
            EventType::FileSystemCreate,
            EventType::FileSystemUpdate,
            EventType::FileSystemDelete,
            EventType::BeforeClose,
            EventType::PluginConfigurationChanged,
            EventType::HighlightClicked,
            EventType::PromptResult,
        ]);
        if should_subscribe_initial_keybinds {
            subscribe(&[EventType::InitialKeybinds, EventType::ModeUpdate]);
        }
        if should_subscribe_mode_update {
            subscribe(&[EventType::ModeUpdate]);
        }
        if attention_fixture {
            subscribe(&[
                EventType::PaneAttentionChanged,
                EventType::PromptShown,
                EventType::CommandStarted,
                EventType::CommandFinished,
                EventType::GlobalAttentionUpdate,
                EventType::SessionHistoryUpdate,
                EventType::SessionUpdate,
                EventType::SessionPreview,
            ]);
        }
        if live_view_fixture {
            subscribe(&[
                EventType::LiveViewStateChanged,
                EventType::Mouse,
                EventType::PastedText,
            ]);
        }
        if should_subscribe_nested_session_events {
            subscribe(&[
                EventType::NestedSessionModeUpdate,
                EventType::NestedSessionEnded,
            ]);
        }
        if should_subscribe_settings_entries {
            subscribe(&[EventType::PluginSettingsEntries]);
        }
        if diagnostics_fixture {
            subscribe(&[EventType::Diagnostics]);
        }
        if trace_fixture {
            subscribe(&[EventType::PluginApiTrace]);
        }
        watch_filesystem();
    }

    fn update(&mut self, event: Event) -> bool {
        if let Event::PromptResult(request_id, result) = &event {
            self.prompt_result = Some(format!("Prompt result {}: {:?}", request_id, result));
            return true;
        }
        if self.live_view_fixture() && self.handle_live_view_event(&event) {
            return true;
        }
        match &event {
            Event::Key(key) => match key.bare_key {
                BareKey::Char('a') if key.has_no_modifiers() => {
                    switch_to_input_mode(&InputMode::Tab);
                },
                BareKey::Char('b') if key.has_no_modifiers() => {
                    new_tabs_with_layout(
                        "layout {
                        tab {
                            pane
                            pane
                        }
                        tab split_direction=\"vertical\" {
                            pane
                            pane
                        }
                    }",
                    );
                },
                BareKey::Char('c') if key.has_no_modifiers() => {
                    new_tab(Some("new_tab_name"), Some("/path/to/my/cwd"));
                },
                BareKey::Char('d') if key.has_no_modifiers() => go_to_next_tab(),
                BareKey::Char('e') if key.has_no_modifiers() => go_to_previous_tab(),
                BareKey::Char('f') if key.has_no_modifiers() => {
                    let resize = Resize::Increase;
                    resize_focused_pane(resize)
                },
                BareKey::Char('g') if key.has_no_modifiers() => {
                    let resize = Resize::Increase;
                    let direction = Direction::Left;
                    resize_focused_pane_with_direction(resize, direction);
                },
                BareKey::Char('h') if key.has_no_modifiers() => focus_next_pane(),
                BareKey::Char('i') if key.has_no_modifiers() => focus_previous_pane(),
                BareKey::Char('j') if key.has_no_modifiers() => {
                    let direction = Direction::Left;
                    move_focus(direction)
                },
                BareKey::Char('k') if key.has_no_modifiers() => {
                    let direction = Direction::Left;
                    move_focus_or_tab(direction)
                },
                BareKey::Char('l') if key.has_no_modifiers() => detach(),
                BareKey::Char('m') if key.has_no_modifiers() => edit_scrollback(),
                BareKey::Char('n') if key.has_no_modifiers() => {
                    let bytes = vec![102, 111, 111];
                    write(bytes)
                },
                BareKey::Char('o') if key.has_no_modifiers() => {
                    let chars = "foo";
                    write_chars(chars);
                },
                BareKey::Char('p') if key.has_no_modifiers() => toggle_tab(),
                BareKey::Char('q') if key.has_no_modifiers() => move_pane(),
                BareKey::Char('r') if key.has_no_modifiers() => {
                    let direction = Direction::Left;
                    move_pane_with_direction(direction)
                },
                BareKey::Char('s') if key.has_no_modifiers() => clear_screen(),
                BareKey::Char('t') if key.has_no_modifiers() => scroll_up(),
                BareKey::Char('u') if key.has_no_modifiers() => scroll_down(),
                BareKey::Char('v') if key.has_no_modifiers() => scroll_to_top(),
                BareKey::Char('w') if key.has_no_modifiers() => scroll_to_bottom(),
                BareKey::Char('x') if key.has_no_modifiers() => page_scroll_up(),
                BareKey::Char('y') if key.has_no_modifiers() => page_scroll_down(),
                BareKey::Char('z') if key.has_no_modifiers() => toggle_focus_fullscreen(),
                BareKey::Char('1') if key.has_no_modifiers() => toggle_pane_frames(),
                BareKey::Char('2') if key.has_no_modifiers() => toggle_pane_embed_or_eject(),
                BareKey::Char('3') if key.has_no_modifiers() => undo_rename_pane(),
                BareKey::Char('4') if key.has_no_modifiers() => close_focus(),
                BareKey::Char('5') if key.has_no_modifiers() => toggle_active_tab_sync(),
                BareKey::Char('6') if key.has_no_modifiers() => close_focused_tab(),
                BareKey::Char('7') if key.has_no_modifiers() => undo_rename_tab(),
                BareKey::Char('8') if key.has_no_modifiers() => quit_zellij(),
                BareKey::Char('9') if key.has_no_modifiers() => new_pane(),
                BareKey::Char('0') if key.has_no_modifiers() => toggle_floating_panes(None),
                BareKey::Char('a') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    previous_swap_layout()
                },
                BareKey::Char('b') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    next_swap_layout()
                },
                BareKey::Char('c') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let tab_name = "my tab name";
                    go_to_tab_name(tab_name)
                },
                BareKey::Char('d') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let tab_name = "my tab name";
                    focus_or_create_tab(tab_name);
                },
                BareKey::Char('e') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let tab_index = 2;
                    go_to_tab(tab_index)
                },
                BareKey::Char('f') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let plugin_url = "file:/path/to/my/plugin.wasm";
                    start_or_reload_plugin(plugin_url)
                },
                BareKey::Char('g') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    open_file(
                        FileToOpen {
                            path: std::path::PathBuf::from("/path/to/my/file.rs"),
                            ..Default::default()
                        },
                        BTreeMap::new(),
                    );
                },
                BareKey::Char('h') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    open_file_floating(
                        FileToOpen {
                            path: std::path::PathBuf::from("/path/to/my/file.rs"),
                            ..Default::default()
                        },
                        None,
                        BTreeMap::new(),
                    );
                },
                BareKey::Char('i') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    open_file(
                        FileToOpen {
                            path: std::path::PathBuf::from("/path/to/my/file.rs"),
                            line_number: Some(42),
                            ..Default::default()
                        },
                        BTreeMap::new(),
                    );
                },
                BareKey::Char('j') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    open_file_floating(
                        FileToOpen {
                            path: std::path::PathBuf::from("/path/to/my/file.rs"),
                            line_number: Some(42),
                            ..Default::default()
                        },
                        None,
                        BTreeMap::new(),
                    );
                },
                BareKey::Char('k') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    open_terminal(std::path::PathBuf::from("/path/to/my/file.rs").as_path());
                },
                BareKey::Char('l') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    open_terminal_floating(
                        std::path::PathBuf::from("/path/to/my/file.rs").as_path(),
                        None,
                    );
                },
                BareKey::Char('m') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    open_command_pane(
                        CommandToRun {
                            path: std::path::PathBuf::from("/path/to/my/file.rs"),
                            args: vec!["arg1".to_owned(), "arg2".to_owned()],
                            ..Default::default()
                        },
                        BTreeMap::new(),
                    );
                },
                BareKey::Char('n') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    open_command_pane_floating(
                        CommandToRun {
                            path: std::path::PathBuf::from("/path/to/my/file.rs"),
                            args: vec!["arg1".to_owned(), "arg2".to_owned()],
                            ..Default::default()
                        },
                        None,
                        BTreeMap::new(),
                    );
                },
                BareKey::Char('o') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    switch_tab_to(1);
                },
                BareKey::Char('p') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    hide_self();
                },
                BareKey::Char('q') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let should_float_if_hidden = false;
                    show_self(should_float_if_hidden);
                },
                BareKey::Char('r') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    close_terminal_pane(1);
                },
                BareKey::Char('s') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    close_plugin_pane(1);
                },
                BareKey::Char('t') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let should_float_if_hidden = false;
                    let should_be_in_place_if_hidden = false;
                    focus_terminal_pane(1, should_float_if_hidden, should_be_in_place_if_hidden);
                },
                BareKey::Char('u') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let should_float_if_hidden = false;
                    let should_be_in_place_if_hidden = false;
                    focus_plugin_pane(1, should_float_if_hidden, should_be_in_place_if_hidden);
                },
                BareKey::Char('v') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    rename_terminal_pane(1, "new terminal_pane_name");
                },
                BareKey::Char('w') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    rename_plugin_pane(1, "new plugin_pane_name");
                },
                BareKey::Char('x') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    rename_tab(1, "new tab name");
                },
                BareKey::Char('z') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    go_to_tab_name(&format!("{:?}", self.configuration));
                },
                BareKey::Char('1') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    request_permission(&[PermissionType::ReadApplicationState]);
                },
                BareKey::Char('2') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let mut context = BTreeMap::new();
                    context.insert("user_key_1".to_owned(), "user_value_1".to_owned());
                    run_command(&["ls", "-l"], context);
                },
                BareKey::Char('3') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let mut context = BTreeMap::new();
                    context.insert("user_key_2".to_owned(), "user_value_2".to_owned());
                    let mut env_vars = BTreeMap::new();
                    env_vars.insert("VAR1".to_owned(), "some_value".to_owned());
                    run_command_with_env_variables_and_cwd(
                        &["ls", "-l"],
                        env_vars,
                        std::path::PathBuf::from("/some/custom/folder"),
                        context,
                    );
                },
                BareKey::Char('4') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let mut headers = BTreeMap::new();
                    let mut context = BTreeMap::new();
                    let body = vec![1, 2, 3];
                    headers.insert("header1".to_owned(), "value1".to_owned());
                    headers.insert("header2".to_owned(), "value2".to_owned());
                    context.insert("user_key_1".to_owned(), "user_value1".to_owned());
                    context.insert("user_key_2".to_owned(), "user_value2".to_owned());
                    web_request(
                        "https://example.com/foo?arg1=val1&arg2=val2",
                        HttpVerb::Post,
                        headers,
                        body,
                        context,
                    );
                },
                BareKey::Char('5') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    switch_session(Some("my_new_session"));
                },
                BareKey::Char('6') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    disconnect_other_clients()
                },
                BareKey::Char('7') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    switch_session_with_layout(
                        Some("my_other_new_session"),
                        LayoutInfo::BuiltIn("compact".to_owned()),
                        None,
                    );
                },
                BareKey::Char('8') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let mut file = std::fs::File::create("/host/hi-from-plugin.txt").unwrap();
                    file.write_all(b"Hi there!").unwrap();
                },
                BareKey::Char('9') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    switch_session_with_layout(
                        Some("my_other_new_session_with_cwd"),
                        LayoutInfo::BuiltIn("compact".to_owned()),
                        Some(std::path::PathBuf::from("/foo/bar")),
                    );
                },
                BareKey::Char('0') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                    let write_to_disk = true;
                    reconfigure(
                        "
                        keybinds {
                            locked {
                                bind \"a\" { NewTab; }
                            }
                        }
                    "
                        .to_owned(),
                        write_to_disk,
                    );
                },
                BareKey::Char('a') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    hide_pane_with_id(PaneId::Terminal(1));
                },
                BareKey::Char('b') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    show_pane_with_id(PaneId::Terminal(1), true, true);
                },
                BareKey::Char('c') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    open_command_pane_background(
                        CommandToRun {
                            path: std::path::PathBuf::from("/path/to/my/file.rs"),
                            args: vec!["arg1".to_owned(), "arg2".to_owned()],
                            ..Default::default()
                        },
                        BTreeMap::new(),
                    );
                },
                BareKey::Char('d') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    rerun_command_pane(1);
                },
                BareKey::Char('e') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    resize_pane_with_id(
                        ResizeStrategy::new(Resize::Increase, Some(Direction::Left)),
                        PaneId::Terminal(2),
                    );
                },
                BareKey::Char('f') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    edit_scrollback_for_pane_with_id(PaneId::Terminal(2));
                },
                BareKey::Char('g') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    write_to_pane_id(vec![102, 111, 111], PaneId::Terminal(2));
                },
                BareKey::Char('h') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    write_chars_to_pane_id("foo\n", PaneId::Terminal(2));
                },
                BareKey::Char('i') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    move_pane_with_pane_id(PaneId::Terminal(2));
                },
                BareKey::Char('j') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    move_pane_with_pane_id_in_direction(PaneId::Terminal(2), Direction::Left);
                },
                BareKey::Char('k') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    clear_screen_for_pane_id(PaneId::Terminal(2));
                },
                BareKey::Char('l') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    scroll_up_in_pane_id(PaneId::Terminal(2));
                },
                BareKey::Char('m') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    scroll_down_in_pane_id(PaneId::Terminal(2));
                },
                BareKey::Char('n') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    scroll_to_top_in_pane_id(PaneId::Terminal(2));
                },
                BareKey::Char('o') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    scroll_to_bottom_in_pane_id(PaneId::Terminal(2));
                },
                BareKey::Char('p') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    page_scroll_up_in_pane_id(PaneId::Terminal(2));
                },
                BareKey::Char('q') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    page_scroll_down_in_pane_id(PaneId::Terminal(2));
                },
                BareKey::Char('r') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    toggle_pane_id_fullscreen(PaneId::Terminal(2));
                },
                BareKey::Char('s') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    toggle_pane_embed_or_eject_for_pane_id(PaneId::Terminal(2));
                },
                BareKey::Char('t') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    close_tab_with_index(2);
                },
                BareKey::Char('u') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    let should_change_focus_to_new_tab = true;
                    break_panes_to_new_tab(
                        &[PaneId::Terminal(1), PaneId::Plugin(2)],
                        Some("new_tab_name".to_owned()),
                        should_change_focus_to_new_tab,
                    );
                },
                BareKey::Char('v') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    let should_change_focus_to_target_tab = true;
                    break_panes_to_tab_with_index(
                        &[PaneId::Terminal(1), PaneId::Plugin(2)],
                        2,
                        should_change_focus_to_target_tab,
                    );
                },
                BareKey::Char('w') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    reload_plugin_with_id(0);
                },
                BareKey::Char('x') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    let config = BTreeMap::new();
                    let load_in_background = true;
                    let skip_plugin_cache = true;
                    load_new_plugin(
                        "zellij:OWN_URL",
                        config,
                        load_in_background,
                        skip_plugin_cache,
                    )
                },
                BareKey::Char('y') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    let write_to_disk = true;
                    let keys_to_unbind = vec![
                        (
                            InputMode::Locked,
                            KeyWithModifier::new(BareKey::Char('g')).with_ctrl_modifier(),
                        ),
                        (
                            InputMode::Normal,
                            KeyWithModifier::new(BareKey::Char('g')).with_ctrl_modifier(),
                        ),
                        (
                            InputMode::Pane,
                            KeyWithModifier::new(BareKey::Char('g')).with_ctrl_modifier(),
                        ),
                        (
                            InputMode::Tab,
                            KeyWithModifier::new(BareKey::Char('g')).with_ctrl_modifier(),
                        ),
                        (
                            InputMode::Resize,
                            KeyWithModifier::new(BareKey::Char('g')).with_ctrl_modifier(),
                        ),
                        (
                            InputMode::Move,
                            KeyWithModifier::new(BareKey::Char('g')).with_ctrl_modifier(),
                        ),
                        (
                            InputMode::Search,
                            KeyWithModifier::new(BareKey::Char('g')).with_ctrl_modifier(),
                        ),
                        (
                            InputMode::Session,
                            KeyWithModifier::new(BareKey::Char('g')).with_ctrl_modifier(),
                        ),
                    ];
                    let keys_to_rebind = vec![
                        (
                            InputMode::Locked,
                            KeyWithModifier::new(BareKey::Char('a')).with_ctrl_modifier(),
                            vec![actions::Action::SwitchToMode {
                                input_mode: InputMode::Normal,
                            }],
                        ),
                        (
                            InputMode::Normal,
                            KeyWithModifier::new(BareKey::Char('a')).with_ctrl_modifier(),
                            vec![actions::Action::SwitchToMode {
                                input_mode: InputMode::Locked,
                            }],
                        ),
                        (
                            InputMode::Pane,
                            KeyWithModifier::new(BareKey::Char('a')).with_ctrl_modifier(),
                            vec![actions::Action::SwitchToMode {
                                input_mode: InputMode::Locked,
                            }],
                        ),
                        (
                            InputMode::Tab,
                            KeyWithModifier::new(BareKey::Char('a')).with_ctrl_modifier(),
                            vec![actions::Action::SwitchToMode {
                                input_mode: InputMode::Locked,
                            }],
                        ),
                        (
                            InputMode::Resize,
                            KeyWithModifier::new(BareKey::Char('a')).with_ctrl_modifier(),
                            vec![actions::Action::SwitchToMode {
                                input_mode: InputMode::Locked,
                            }],
                        ),
                        (
                            InputMode::Move,
                            KeyWithModifier::new(BareKey::Char('a')).with_ctrl_modifier(),
                            vec![actions::Action::SwitchToMode {
                                input_mode: InputMode::Locked,
                            }],
                        ),
                        (
                            InputMode::Search,
                            KeyWithModifier::new(BareKey::Char('a')).with_ctrl_modifier(),
                            vec![actions::Action::SwitchToMode {
                                input_mode: InputMode::Locked,
                            }],
                        ),
                        (
                            InputMode::Session,
                            KeyWithModifier::new(BareKey::Char('a')).with_ctrl_modifier(),
                            vec![actions::Action::SwitchToMode {
                                input_mode: InputMode::Locked,
                            }],
                        ),
                    ];
                    rebind_keys(keys_to_unbind, keys_to_rebind, write_to_disk);
                },
                BareKey::Char('z') if key.has_only_modifiers(&[KeyModifier::Alt]) => {
                    list_clients();
                },
                BareKey::Char('a') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    // Test show_cursor with coordinates
                    show_cursor(Some((5, 10)));
                },
                BareKey::Char('b') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    // Test hide_cursor
                    show_cursor(None);
                },
                BareKey::Char('c') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    // Test copy_to_clipboard
                    copy_to_clipboard("test clipboard text");
                },
                BareKey::Char('d') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    // Test run_action with MoveFocus
                    let mut context = BTreeMap::new();
                    context.insert("test_key".to_string(), "test_value".to_string());
                    run_action(
                        Action::MoveFocus {
                            direction: Direction::Left,
                        },
                        context,
                    )
                    .unwrap();
                },
                BareKey::Char('e') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    // Test send_sigint_to_pane_id
                    send_sigint_to_pane_id(PaneId::Terminal(1));
                },
                BareKey::Char('f') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    // Test send_sigkill_to_pane_id
                    send_sigkill_to_pane_id(PaneId::Terminal(1));
                },
                BareKey::Char('g') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    // Test set_pane_regex_highlights
                    let highlights = vec![RegexHighlight {
                        pattern: "test_pattern".to_string(),
                        style: HighlightStyle::Emphasis0,
                        layer: HighlightLayer::Hint,
                        context: BTreeMap::new(),
                        on_hover: false,
                        bold: false,
                        italic: true,
                        underline: true,
                        tooltip_text: None,
                    }];
                    set_pane_regex_highlights(PaneId::Terminal(1), highlights);
                },
                BareKey::Char('h') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    // Test clear_pane_highlights
                    clear_pane_highlights(PaneId::Terminal(1));
                },
                BareKey::Char('i') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    toggle_floating_panes(Some(2));
                },
                BareKey::Char(character @ 'j'..='r')
                    if key.has_only_modifiers(&[KeyModifier::Super]) =>
                {
                    let session = self.target_session();
                    let pane = self.target_pane();
                    run_session_pane_command(
                        session_pane_command_for_key(character),
                        &session,
                        pane,
                    );
                },
                BareKey::Char('s') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    self.explicit_string_to_render = Some(format!(
                        "Pane info: {:?}",
                        get_pane_info(self.target_pane())
                    ));
                },
                BareKey::Char('u') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    request_diagnostics(&[]);
                },
                BareKey::Char('v') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    // This fixture never asks for StartWebServer, so the
                    // diagnostics tests expect this to be denied and logged.
                    start_web_server();
                },
                BareKey::Char('w') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    // There's no such program, and the host swallows the
                    // failure: the diagnostics tests expect it logged.
                    exec_cmd(&["zellij-fixture-no-such-program"]);
                },
                BareKey::Char('t') if key.has_only_modifiers(&[KeyModifier::Super]) => {
                    let session = self.target_session();
                    get_session_pane_preview(
                        &session,
                        self.target_pane(),
                        PreviewAnchor::LastCommandOutput,
                    );
                },
                BareKey::Char('a')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Shift]) =>
                {
                    let name = generate_random_name();
                    if !name.is_empty() {
                        self.explicit_string_to_render = Some(format!("Generated name"));
                    } else {
                        self.explicit_string_to_render = Some(format!("Error: got empty name"));
                    }
                },
                BareKey::Char('b')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Shift]) =>
                {
                    match dump_layout("default") {
                        Ok(kdl) => {
                            self.explicit_string_to_render =
                                Some(format!("Layout dump success: {}", kdl))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Layout dump error: {}", e))
                        },
                    }
                },
                BareKey::Char('c')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Shift]) =>
                {
                    // Test dump_layout() - not found case
                    match dump_layout("nonexistent_layout_xyz") {
                        Ok(kdl) => {
                            self.explicit_string_to_render =
                                Some(format!("Layout dump success: {}", kdl))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Layout dump error: {}", e))
                        },
                    }
                },
                BareKey::Char('d')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Shift]) =>
                {
                    // Test get_layout_dir()
                    let dir = get_layout_dir();
                    if !dir.is_empty() {
                        self.explicit_string_to_render = Some(format!("Got layout folder"));
                    } else {
                        self.explicit_string_to_render =
                            Some(format!("Error: Got empty layout folder!"));
                    }
                },
                BareKey::Char('e')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Shift]) =>
                {
                    // Test get_focused_pane_info()
                    match get_focused_pane_info() {
                        Ok((tab_index, pane_id)) => {
                            println!("Focused pane: tab={}, pane={:?}", tab_index, pane_id)
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Focused pane error: {}", e))
                        },
                    }
                },
                BareKey::Char('f')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Shift]) =>
                {
                    // Test dump_session_layout()
                    match dump_session_layout() {
                        Ok((kdl, metadata)) => {
                            self.explicit_string_to_render = Some(format!(
                                "Session layout: {} tabs, metadata: {:?}",
                                kdl.len(),
                                metadata
                            ))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Session layout error: {}", e))
                        },
                    }
                },
                BareKey::Char('g')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Shift]) =>
                {
                    // Test dump_session_layout_for_tab()
                    match dump_session_layout_for_tab(0) {
                        Ok((kdl, metadata)) => {
                            self.explicit_string_to_render = Some(format!(
                                "Tab 0 layout: {} bytes, metadata: {:?}",
                                kdl.len(),
                                metadata
                            ))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Tab layout error: {}", e))
                        },
                    }
                },
                BareKey::Char('h')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Shift]) =>
                {
                    // Test parse_layout() - valid KDL
                    let valid_kdl = "layout { tab { pane; }; }";
                    match parse_layout(valid_kdl) {
                        Ok(metadata) => {
                            if metadata.tabs.len() == 1 {
                                self.explicit_string_to_render = Some(format!("Parse success"));
                            } else {
                                self.explicit_string_to_render =
                                    Some(format!("Parse failure: got wrong metadata"));
                            }
                        },
                        Err(e) => {
                            self.explicit_string_to_render = Some(format!("Parse error: {:?}", e))
                        },
                    }
                },
                BareKey::Char('i')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Shift]) =>
                {
                    // Test parse_layout() - invalid KDL
                    let invalid_kdl = "layout { this is not valid kdl }";
                    match parse_layout(invalid_kdl) {
                        Ok(metadata) => {
                            self.explicit_string_to_render =
                                Some(format!("Parse success: {:?}", metadata))
                        },
                        Err(e) => {
                            self.explicit_string_to_render = Some(format!("Parse error: {:?}", e))
                        },
                    }
                },
                BareKey::Char('j')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Shift]) =>
                {
                    let env_vars = get_session_environment_variables();
                    if !env_vars.is_empty() {
                        self.explicit_string_to_render =
                            Some(format!("Got environment variables: {:#?}", env_vars,));
                    } else {
                        self.explicit_string_to_render = Some(format!("Error: Got empty env vars"));
                    }
                },
                BareKey::Char('a')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    let test_kdl = "layout { tab { pane; }; }";
                    match save_layout("test_layout", test_kdl, false) {
                        Ok(_) => {
                            self.explicit_string_to_render = Some(format!("Save layout success"))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Save layout error: {}", e))
                        },
                    }
                },
                BareKey::Char('b')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    let test_kdl = "layout { tab { pane; }; }";
                    match save_layout("test_layout", test_kdl, false) {
                        Ok(_) => {
                            self.explicit_string_to_render = Some(format!("Save layout success"))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Save layout error: {}", e))
                        },
                    }
                },
                BareKey::Char('c')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    let test_kdl = "layout { tab { pane; pane; }; }";
                    match save_layout("test_layout2", test_kdl, true) {
                        Ok(_) => {
                            self.explicit_string_to_render =
                                Some(format!("Save layout with overwrite success"))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Save layout with overwrite error: {}", e))
                        },
                    }
                },
                BareKey::Char('d')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    // Test save_layout() - invalid KDL
                    let invalid_kdl = "not valid kdl at all";
                    match save_layout("invalid_layout", invalid_kdl, false) {
                        Ok(_) => {
                            self.explicit_string_to_render =
                                Some(format!("Save invalid layout success"))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Save invalid layout error: {}", e))
                        },
                    }
                },
                BareKey::Char('e')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    match rename_layout("test_layout", "renamed_layout") {
                        Ok(_) => {
                            self.explicit_string_to_render = Some(format!("Rename layout success"))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Rename layout error: {}", e))
                        },
                    }
                },
                BareKey::Char('f')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    // Test rename_layout() - not found case
                    match rename_layout("nonexistent_layout", "new_name") {
                        Ok(_) => {
                            self.explicit_string_to_render =
                                Some(format!("Rename nonexistent layout success"))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Rename nonexistent layout error: {}", e))
                        },
                    }
                },
                BareKey::Char('g')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    // Test delete_layout() - success case
                    match delete_layout("renamed_layout") {
                        Ok(_) => {
                            self.explicit_string_to_render = Some(format!("Delete layout success"))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Delete layout error: {}", e))
                        },
                    }
                },
                BareKey::Char('h')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    // Test delete_layout() - not found case
                    match delete_layout("nonexistent_layout") {
                        Ok(_) => {
                            self.explicit_string_to_render =
                                Some(format!("Delete nonexistent layout success"))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Delete nonexistent layout error: {}", e))
                        },
                    }
                },
                BareKey::Char('i')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    let test_kdl = "layout { tab { pane; } }";
                    match save_layout("../evil_layout", test_kdl, false) {
                        Ok(_) => {
                            self.explicit_string_to_render =
                                Some(format!("Path traversal save success"))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Path traversal save error: {}", e))
                        },
                    }
                },
                BareKey::Char('j')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    // Test edit_layout()
                    let mut context = BTreeMap::new();
                    context.insert("test_key".to_owned(), "test_value".to_owned());
                    match edit_layout("test_layout2", context) {
                        Ok(_) => {
                            self.explicit_string_to_render =
                                Some(format!("Edit layout command sent"))
                        },
                        Err(e) => {
                            self.explicit_string_to_render =
                                Some(format!("Edit layout error: {}", e))
                        },
                    }
                },
                BareKey::Char('k')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    // Test override_layout()
                    let mut context = BTreeMap::new();
                    context.insert("override_test".to_owned(), "value".to_owned());
                    override_layout(
                        &LayoutInfo::BuiltIn("compact".to_owned()),
                        false, // retain_existing_terminal_panes
                        false, // retain_existing_plugin_panes
                        false, // apply_only_to_active_tab
                        context,
                    );
                    self.explicit_string_to_render = Some(format!("Override layout command sent"));
                },
                BareKey::Char('l')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    focus_last_pane()
                },
                BareKey::Char('m')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    let skip_nested_keybinds = self
                        .configuration
                        .get("skip_nested_keybinds_request")
                        .map(|v| v == "true")
                        .unwrap_or(false);
                    if !skip_nested_keybinds {
                        self.explicit_string_to_render =
                            Some(match get_nested_session_keybinds(PaneId::Terminal(1)) {
                                Ok(nested_session_keybinds) => format!(
                                    "Nested keybinds ok: path={:?}, mode={:?}, base_mode={:?}, generation={}, bindings={}",
                                    nested_session_keybinds.session_path,
                                    nested_session_keybinds.mode,
                                    nested_session_keybinds.base_mode,
                                    nested_session_keybinds.keybinds_generation,
                                    nested_session_keybinds
                                        .keybinds
                                        .iter()
                                        .map(|(_mode, bindings)| bindings.len())
                                        .sum::<usize>()
                                ),
                                Err(e) => format!("Nested keybinds error: {:?}", e),
                            });
                    }
                },
                BareKey::Char('n')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    register_settings_entry("Fixture settings");
                },
                BareKey::Char('o')
                    if key.has_only_modifiers(&[KeyModifier::Ctrl, KeyModifier::Alt]) =>
                {
                    unregister_settings_entry();
                },
                _ => {},
            },
            Event::NestedSessionModeUpdate {
                pane_id,
                session_path,
                mode,
                keybinds_generation,
                ..
            } => {
                self.explicit_string_to_render = Some(format!(
                    "Nested mode update: pane={:?}, path={:?}, mode={:?}, generation={}",
                    pane_id, session_path, mode, keybinds_generation
                ));
            },
            Event::NestedSessionEnded { pane_id, reason } => {
                self.explicit_string_to_render = Some(format!(
                    "Nested session ended: pane={:?}, reason={:?}",
                    pane_id, reason
                ));
            },
            Event::CustomMessage(message, payload) => {
                if message == "pong" {
                    self.received_payload = Some(payload.clone());
                }
            },
            Event::BeforeClose => {
                // this is just to assert something to make sure this event was triggered
                highlight_and_unhighlight_panes(vec![PaneId::Terminal(1)], vec![PaneId::Plugin(1)]);
            },
            Event::PluginConfigurationChanged(new_config) => {
                self.configuration = new_config.clone();
            },
            Event::SystemClipboardFailure => {
                // this is just to trigger the worker message
                post_message_to(PluginMessage {
                    worker_name: Some("test".into()),
                    name: "ping".into(),
                    payload: "gimme_back_my_payload".into(),
                });
            },
            _ => {},
        }
        let should_render = true;
        self.received_events.push(event);
        should_render
    }
    fn pipe(&mut self, pipe_message: PipeMessage) -> bool {
        let input_pipe_id = match &pipe_message.source {
            PipeSource::Cli(id) => id.clone(),
            PipeSource::Plugin(id) => format!("{}", id),
            PipeSource::Keybind => format!("keybind"),
            PipeSource::PromptRequest { request_id, .. } => format!("prompt_{}", request_id),
        };
        let name = pipe_message.name;
        let payload = pipe_message.payload;
        if name.starts_with("live_view_") {
            if let PipeSource::Cli(pipe_id) = &pipe_message.source {
                unblock_cli_pipe_input(pipe_id);
            }
            let is_for_this_user = pipe_message
                .args
                .get("only_client")
                .map(|client_id| *client_id == get_plugin_ids().client_id.to_string())
                .unwrap_or(true);
            if is_for_this_user {
                self.handle_live_view_message(&name, &pipe_message.args);
            }
            return true;
        }
        if name.starts_with("prompt_") || name == "close_self" {
            if let PipeSource::Cli(pipe_id) = &pipe_message.source {
                unblock_cli_pipe_input(pipe_id);
            }
            let is_for_this_user = pipe_message
                .args
                .get("only_client")
                .map(|client_id| *client_id == get_plugin_ids().client_id.to_string())
                .unwrap_or(true);
            if is_for_this_user {
                self.handle_prompt_message(&name, &pipe_message.args);
            }
            return true;
        }
        if name == "message_name" && payload == Some("message_payload".to_owned()) {
            unblock_cli_pipe_input(&input_pipe_id);
        } else if name == "message_name_block" {
            block_cli_pipe_input(&input_pipe_id);
        } else if name == "pipe_output" {
            cli_pipe_output(&name, "this_is_my_output");
        } else if name == "pipe_message_to_plugin" {
            pipe_message_to_plugin(
                MessageToPlugin::new("message_to_plugin").with_payload("my_cool_payload"),
            );
        } else if name == "message_to_plugin" {
            self.message_to_plugin_payload = payload.clone();
        } else if name == "session_pane_command" {
            let args = &pipe_message.args;
            let session = args
                .get("session")
                .cloned()
                .unwrap_or_else(|| self.target_session());
            let pane = args
                .get("pane")
                .and_then(|pane| pane.parse::<u32>().ok())
                .map(PaneId::Terminal)
                .unwrap_or_else(|| self.target_pane());
            if let Some(command) = args.get("command") {
                run_session_pane_command(command, &session, pane);
            }
            unblock_cli_pipe_input(&input_pipe_id);
        } else if name == "panic_while_handling_pipe" {
            panic!("intentional panic for the pipe-release-on-crash test");
        }
        let should_render = true;
        should_render
    }

    fn render(&mut self, rows: usize, cols: usize) {
        if self.live_view_fixture() {
            self.render_live_view_fixture(rows, cols);
        } else if let Some(prompt_result) = self.prompt_result.as_ref() {
            println!("{}", prompt_result);
        } else if let Some(payload) = self.received_payload.as_ref() {
            println!("Payload from worker: {:?}", payload);
        } else if let Some(payload) = self.message_to_plugin_payload.take() {
            println!("Payload from self: {:?}", payload);
        } else if let Some(explicit_string_to_render) = self.explicit_string_to_render.take() {
            println!("{}", explicit_string_to_render.trim());
        } else {
            println!(
                "Rows: {:?}, Cols: {:?}, Received events: {:?}",
                rows, cols, self.received_events
            );
        }
    }
}
