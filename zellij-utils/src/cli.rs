use crate::data::{Direction, InputMode, Resize, UnblockCondition};
use crate::session_events::CliEventType;
use crate::setup::Setup;
use crate::{
    consts::{ZELLIJ_CONFIG_DIR_ENV, ZELLIJ_CONFIG_FILE_ENV},
    input::{
        layout::PluginUserConfiguration,
        options::{Options, PaneFrameStyle},
    },
};
use clap::builder::styling::{AnsiColor, Color, Style, Styles};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::path::PathBuf;

const fn ansi(color: AnsiColor) -> Style {
    Style::new().fg_color(Some(Color::Ansi(color)))
}

const CLI_STYLES: Styles = Styles::styled()
    .header(ansi(AnsiColor::Yellow))
    .usage(ansi(AnsiColor::Yellow))
    .literal(ansi(AnsiColor::Green))
    .placeholder(Style::new())
    .error(ansi(AnsiColor::Red))
    .valid(ansi(AnsiColor::Green))
    .invalid(ansi(AnsiColor::Yellow));

fn parse_diagnostics_section(name: &str) -> Result<crate::diagnostics::DiagnosticsSection, String> {
    use crate::diagnostics::DiagnosticsSection;
    DiagnosticsSection::from_name(name).ok_or_else(|| {
        let known: Vec<String> = DiagnosticsSection::ALL
            .iter()
            .map(|section| section.name())
            .collect();
        format!(
            "unknown section '{name}', expected one of: {}",
            known.join(", ")
        )
    })
}

fn validate_session(name: &str) -> Result<String, String> {
    // Socket paths are named by a fixed-length session id, not the session name,
    // so the name no longer contributes to the socket-path length limit. The
    // client validates the socket directory's length at startup.
    Ok(name.to_owned())
}

#[derive(Parser, Default, Debug, Clone, Serialize, Deserialize)]
#[clap(
    version,
    name = "zellij",
    about = "A terminal workspace with batteries included",
    styles = CLI_STYLES,
    args_override_self = true
)]
pub struct CliArgs {
    /// Maximum panes on screen, caution: opening more panes will close old ones
    #[clap(long, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..))]
    pub max_panes: Option<usize>,

    /// Change where zellij looks for plugins
    #[clap(long, value_parser, overrides_with = "data_dir")]
    pub data_dir: Option<PathBuf>,

    /// Run server listening at the specified socket path
    #[clap(long, value_parser, hide = true, overrides_with = "server")]
    pub server: Option<PathBuf>,

    /// Specify name of a new session
    #[clap(long, short, overrides_with = "session", value_parser = validate_session)]
    pub session: Option<String>,

    /// Name of a predefined layout inside the layout directory or the path to a layout file
    /// if inside a session (or using the --session flag) will be added to the session as a new tab
    /// or tabs, otherwise will start a new session
    #[clap(short, long, value_parser, overrides_with = "layout")]
    pub layout: Option<PathBuf>,

    /// Raw KDL layout string to use directly (instead of a file path)
    /// if inside a session (or using the --session flag) will be added to the session as a new tab
    /// or tabs, otherwise will start a new session
    #[clap(long, value_parser, conflicts_with_all = &["layout", "new_session_with_layout"])]
    pub layout_string: Option<String>,

    /// Name of a predefined layout inside the layout directory or the path to a layout file
    /// Will always start a new session, even if inside an existing session
    #[clap(short, long, value_parser, overrides_with = "new_session_with_layout")]
    pub new_session_with_layout: Option<PathBuf>,

    /// Change where zellij looks for the configuration file
    #[clap(short, long, overrides_with = "config", env = ZELLIJ_CONFIG_FILE_ENV, value_parser)]
    pub config: Option<PathBuf>,

    /// Change where zellij looks for the configuration directory
    #[clap(long, overrides_with = "config_dir", env = ZELLIJ_CONFIG_DIR_ENV, value_parser)]
    pub config_dir: Option<PathBuf>,

    #[clap(subcommand)]
    pub command: Option<Command>,

    /// Specify emitting additional debug information
    #[clap(short, long, value_parser)]
    pub debug: bool,
}

impl CliArgs {
    pub fn is_setup_clean(&self) -> bool {
        if let Some(Command::Setup(ref setup)) = &self.command {
            if setup.clean {
                return true;
            }
        }
        false
    }
    /// `zellij options` without a single option used to start a session that
    /// changed nothing, which reads as a typo rather than a request.
    pub fn options_without_any_option(&self) -> bool {
        matches!(&self.command, Some(Command::Options(options)) if options == &Options::default())
    }
    /// The clap command, named after the running distribution rather than after Zellij
    pub fn command_for_distribution() -> clap::Command {
        use clap::CommandFactory;
        let distribution = crate::distribution::distribution();
        let command = CliArgs::command()
            .name(distribution.name)
            .bin_name(distribution.name);
        if distribution.is_stock_zellij() {
            command
        } else {
            static VERSION_STRING: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            let version = VERSION_STRING.get_or_init(|| {
                format!(
                    "{} (zellij {})",
                    distribution.version,
                    crate::consts::VERSION
                )
            });
            command.version(version.as_str())
        }
    }
    pub fn parse_for_distribution() -> Self {
        use clap::FromArgMatches;
        let matches = CliArgs::command_for_distribution().get_matches();
        match CliArgs::from_arg_matches(&matches) {
            Ok(cli_args) => cli_args,
            Err(e) => e.exit(),
        }
    }
}

#[derive(Debug, Subcommand, Clone, Serialize, Deserialize)]
pub enum Command {
    /// Change the behaviour of zellij
    #[clap(name = "options", value_parser)]
    Options(Options),

    /// Setup zellij and check its configuration
    #[clap(name = "setup", value_parser)]
    Setup(Setup),

    /// Run a web server to serve terminal sessions
    #[clap(name = "web", value_parser)]
    Web(WebCli),

    /// Send actions to a specific session
    #[clap(visible_alias = "ac")]
    #[clap(subcommand)]
    Action(Box<CliAction>),

    /// Explore existing zellij sessions
    #[clap(flatten)]
    Sessions(Sessions),

    /// Subscribe to pane render updates (viewport and scrollback)
    #[clap(override_usage(
        "zellij [--session <OTHER SESSION NAME>] subscribe [OPTIONS] --pane-id..."
    ))]
    Subscribe(SubscribeCli),

    #[clap(
        about = "Stream structured session events (pane, tab, focus, mode, client and session changes) as JSON lines",
        override_usage("zellij [--session <OTHER SESSION NAME>] events [OPTIONS]")
    )]
    Events(EventsCli),

    #[clap(
        about = "Show a UI element to the person at the terminal and print their answer (e.g. zellij prompt confirm \"Deploy?\")",
        long_about = "Show a UI element to the person at the terminal and print their answer.\n\nExit codes: 0 answered, 1 cancelled or closed, 2 error, 124 timed out without a default."
    )]
    #[clap(arg_required_else_help = true)]
    Prompt(PromptCli),
    /// Open a session in the Zellij terminal, without another terminal emulator
    #[clap(name = "terminal")]
    Terminal(TerminalArgs),

    #[clap(
        name = "remote",
        about = "Manage the remote Zellij servers whose sessions and inbox appear in the session manager"
    )]
    #[clap(subcommand)]
    Remote(RemoteCli),
}

#[derive(Debug, Subcommand, Clone, Serialize, Deserialize)]
pub enum RemoteCli {
    #[clap(about = "Add a remote server (started with `zellij web`) and log in to it")]
    Add {
        #[clap(help = "Address of the server, e.g. https://box.lan:8082")]
        url: String,
        #[clap(long, help = "Name shown in the session manager")]
        name: Option<String>,
        #[clap(
            long,
            help = "Login token created on the server with `zellij web --create-token`"
        )]
        token: Option<String>,
        #[clap(long, value_parser, help = "Trust certificates signed by this CA file")]
        ca_cert: Option<PathBuf>,
        #[clap(
            long,
            help = "Accept any certificate, or plain http to another machine (not secure)"
        )]
        insecure: bool,
        #[clap(
            long,
            help = "Expected certificate fingerprint, instead of confirming it interactively"
        )]
        fingerprint: Option<String>,
    },
    #[clap(about = "List the remote servers")]
    List,
    #[clap(about = "Forget a remote server and its login")]
    Remove { url: String },
    #[clap(about = "Log in to a remote server again, e.g. after its login expired")]
    Login {
        url: String,
        #[clap(long)]
        token: Option<String>,
        #[clap(
            long,
            help = "Expected certificate fingerprint, instead of confirming it interactively"
        )]
        fingerprint: Option<String>,
    },
    #[clap(about = "Change the name shown for a remote server")]
    Rename { url: String, name: String },
}

#[derive(Debug, Parser, Clone, Serialize, Deserialize)]
pub struct PromptCli {
    #[clap(subcommand)]
    pub element: PromptElementCli,

    #[clap(
        long,
        global = true,
        help = "Title shown at the top of the popup (e.g. --title \"Git\")"
    )]
    pub title: Option<String>,

    #[clap(
        long,
        global = true,
        help = "How long the popup stays open; an unanswered prompt then exits 124 and a notice just closes (e.g. --timeout 30s)"
    )]
    pub timeout: Option<String>,
}

#[derive(Debug, Args, Clone, Default, Serialize, Deserialize)]
pub struct PromptAnswerArgs {
    #[clap(
        long,
        allow_hyphen_values = true,
        help = "Initial value, and the answer used when --timeout runs out (e.g. --default 8080)"
    )]
    pub default: Option<String>,

    #[clap(
        long,
        help = "Print JSON with the result and why the prompt ended (e.g. {\"result\":\"cancelled\"})"
    )]
    pub json: bool,

    #[clap(
        long,
        conflicts_with_all(&["at_cursor", "at_center"]),
        help = "Open the popup where the mouse pointer last was, or at your cursor if the mouse has not moved yet (e.g. --at-mouse)"
    )]
    pub at_mouse: bool,

    #[clap(
        long,
        conflicts_with_all(&["at_mouse", "at_center"]),
        help = "Open the popup just below your cursor, in the pane you are focused on (e.g. --at-cursor)"
    )]
    pub at_cursor: bool,

    #[clap(
        long,
        conflicts_with_all(&["at_mouse", "at_cursor"]),
        help = "Open the popup in the middle of the screen instead of over the calling pane (e.g. --at-center)"
    )]
    pub at_center: bool,

    #[clap(
        long,
        help = "Send every key to the prompt, including the ones bound to Zellij actions (e.g. --capture-all-keys)"
    )]
    pub capture_all_keys: bool,

    #[clap(
        long,
        value_parser,
        help = "What a click outside the popup does: block (ignore it) or close (cancel the prompt) (e.g. --outside-click close)"
    )]
    pub outside_click: Option<crate::data::OutsideClick>,
}

impl PromptCli {
    pub fn answer_args(&self) -> PromptAnswerArgs {
        self.element.answer_args().cloned().unwrap_or_default()
    }
    pub fn takes_focus(&self) -> bool {
        !matches!(self.element, PromptElementCli::Notify { .. })
    }
    pub fn placement(&self) -> crate::data::PipePopupPlacement {
        if let PromptElementCli::Notify { at, .. } = &self.element {
            return at.unwrap_or(crate::data::PipePopupPlacement::TopRight);
        }
        let answer_args = self.answer_args();
        if answer_args.at_mouse {
            crate::data::PipePopupPlacement::Mouse
        } else if answer_args.at_cursor {
            crate::data::PipePopupPlacement::Cursor
        } else if answer_args.at_center {
            crate::data::PipePopupPlacement::Center
        } else {
            crate::data::PipePopupPlacement::Pane
        }
    }
}

#[derive(Debug, Subcommand, Clone, Serialize, Deserialize)]
pub enum PromptElementCli {
    #[clap(
        about = "Ask a yes/no question; the exit code is the answer (e.g. zellij prompt confirm \"Force push?\" --yes Push --no Cancel)",
        after_help = "Examples:\n  zellij prompt confirm \"Force push?\"
  zellij prompt confirm \"Force push?\" --yes Push --no Cancel && git push --force
  zellij prompt confirm \"Deploy?\" --title Production --timeout 10s --default no"
    )]
    Confirm {
        #[clap(help = "The question (e.g. \"Force push?\")")]
        message: Option<String>,
        #[clap(long, help = "Label of the confirming button (e.g. --yes Push)")]
        yes: Option<String>,
        #[clap(long, help = "Label of the refusing button (e.g. --no Cancel)")]
        no: Option<String>,
        #[clap(flatten)]
        answer: PromptAnswerArgs,
    },
    #[clap(
        about = "Choose one or more items from the arguments or from stdin, one per line (e.g. git branch | zellij prompt choose)",
        after_help = "Examples:\n  git branch --format='%(refname:short)' | zellij prompt choose
  zellij prompt choose main develop feature/login --title Branch
  zellij prompt choose --multi --selected b a b c d
  printf 'main\\tMain branch\\ndev\\tDevelopment\\n' | zellij prompt choose --labels
  zellij prompt choose --item \"rm=Delete file\" --item \"mv=Rename file\"
  ls | zellij prompt choose --json"
    )]
    Choose {
        #[clap(help = "The items; read from stdin when none are given (e.g. main dev)")]
        items: Vec<String>,
        #[clap(
            long = "item",
            allow_hyphen_values = true,
            help = "An item written as value=Label (e.g. --item \"rm=Delete file\")"
        )]
        item: Vec<String>,
        #[clap(
            long,
            help = "Allow ticking several items (e.g. zellij prompt choose --multi a b c)"
        )]
        multi: bool,
        #[clap(
            long,
            help = "Each stdin line is value<TAB>label (e.g. printf 'main\\tMain branch\\n' | zellij prompt choose --labels)"
        )]
        labels: bool,
        #[clap(
            short = '0',
            long = "null",
            help = "Input and output are NUL-separated (e.g. find . -print0 | zellij prompt choose -0)"
        )]
        null: bool,
        #[clap(
            long,
            allow_hyphen_values = true,
            help = "An item ticked in advance (e.g. --selected b)"
        )]
        selected: Vec<String>,
        #[clap(flatten)]
        answer: PromptAnswerArgs,
    },
    #[clap(
        about = "Ask for a line of text (e.g. zellij prompt input \"Commit message\" --required)",
        after_help = "Examples:\n  zellij prompt input \"Commit message\" --placeholder \"what changed\" --required
  zellij prompt input Branch --validate '^[a-z-]+$' --default my-branch
  zellij prompt input Name --timeout 10s --default anonymous"
    )]
    Input {
        #[clap(help = "The label (e.g. \"Commit message\")")]
        message: Option<String>,
        #[clap(
            long,
            help = "Text shown while the field is empty (e.g. --placeholder \"what changed\")"
        )]
        placeholder: Option<String>,
        #[clap(
            long,
            allow_hyphen_values = true,
            help = "A regular expression the answer must match (e.g. --validate '^[a-z-]+$')"
        )]
        validate: Option<String>,
        #[clap(long, help = "Refuse an empty answer (e.g. --required)")]
        required: bool,
        #[clap(flatten)]
        answer: PromptAnswerArgs,
    },
    #[clap(
        about = "Ask for a whole number (e.g. zellij prompt number Port --min 1 --max 65535 --default 8080)",
        after_help = "Examples:\n  zellij prompt number Port --min 1 --max 65535 --default 8080
  zellij prompt number Workers --min 1 --max 64 --step 4 --default 8"
    )]
    Number {
        #[clap(help = "The label (e.g. Port)")]
        message: Option<String>,
        #[clap(
            long,
            allow_hyphen_values = true,
            help = "Smallest allowed value (e.g. --min 1)"
        )]
        min: Option<i64>,
        #[clap(
            long,
            allow_hyphen_values = true,
            help = "Largest allowed value (e.g. --max 65535)"
        )]
        max: Option<i64>,
        #[clap(long, help = "Step used by the arrow keys (e.g. --step 10)")]
        step: Option<i64>,
        #[clap(flatten)]
        answer: PromptAnswerArgs,
    },
    #[clap(
        about = "Ask for on or off; prints true or false (e.g. zellij prompt toggle \"Enable CI\" --default on)",
        after_help = "Examples:\n  zellij prompt toggle \"Enable CI\" --default on
  zellij prompt toggle Verbose --json"
    )]
    Toggle {
        #[clap(help = "The label (e.g. \"Enable CI\")")]
        message: Option<String>,
        #[clap(flatten)]
        answer: PromptAnswerArgs,
    },
    #[clap(
        about = "Choose one value from a dropdown (e.g. zellij prompt select License MIT Apache-2.0)",
        after_help = "Examples:\n  zellij prompt select License MIT Apache-2.0 GPL-3.0
  zellij prompt select License MIT Apache-2.0 --default Apache-2.0"
    )]
    Select {
        #[clap(help = "The label (e.g. License)")]
        message: Option<String>,
        #[clap(help = "The options (e.g. MIT Apache-2.0)")]
        options: Vec<String>,
        #[clap(flatten)]
        answer: PromptAnswerArgs,
    },
    #[clap(
        about = "Show a menu and print the chosen item (e.g. zellij prompt menu Open Rename Delete)",
        after_help = "Examples:\n  zellij prompt menu Open Rename Delete
  zellij prompt menu --item \"o=Open\" --item \"r=Rename\" --item \"d=Delete\" --at-mouse\n  zellij prompt menu Copy Paste --at-cursor\n  zellij prompt menu Open Close --at-center"
    )]
    Menu {
        #[clap(help = "The menu items (e.g. Open Rename Delete)")]
        items: Vec<String>,
        #[clap(
            long = "item",
            allow_hyphen_values = true,
            help = "An item written as value=Label (e.g. --item \"rm=Delete\")"
        )]
        item: Vec<String>,
        #[clap(flatten)]
        answer: PromptAnswerArgs,
    },
    #[clap(
        about = "Show several fields described in JSON and print one JSON object (e.g. zellij prompt form --spec form.json)",
        after_help = "Examples:\n  echo '{\"title\":\"New project\",\"fields\":[{\"id\":\"name\",\"type\":\"input\",\"label\":\"Name\",\"required\":true},{\"id\":\"ci\",\"type\":\"toggle\",\"label\":\"Use CI\",\"default\":true}]}' | zellij prompt form
  zellij prompt form --spec form.json"
    )]
    Form {
        #[clap(
            long,
            help = "File with the form description; read from stdin when not given (e.g. --spec form.json)"
        )]
        spec: Option<PathBuf>,
        #[clap(flatten)]
        answer: PromptAnswerArgs,
    },
    #[clap(
        about = "Show a notice that does not take the keyboard and return at once with exit 0 (e.g. zellij prompt notify \"Build finished\" --timeout 5s)",
        after_help = "Examples:\n  zellij prompt notify \"Build finished\"
  make && zellij prompt notify \"Build finished\" --title make --timeout 5s
  zellij prompt notify \"Tests failed\" --at bottom-left
  zellij prompt notify \"Saved\" --no-tab-name --timeout 3s
  zellij prompt notify \"Saved\" --no-pane-name --no-tab-name"
    )]
    Notify {
        #[clap(help = "The text to show; long text is wrapped (e.g. \"Build finished\")")]
        message: Option<String>,
        #[clap(
            long,
            value_parser,
            help = "Where to show it: top-right, top-left, bottom-right, bottom-left, pane, center, mouse or cursor (e.g. --at bottom-right)"
        )]
        at: Option<crate::data::PipePopupPlacement>,
        #[clap(
            long,
            help = "Leave out the line with the name of the pane that sent the notice (e.g. --no-pane-name)"
        )]
        no_pane_name: bool,
        #[clap(
            long,
            help = "Leave out the line with the tab name, shown when the pane that sent the notice is in another tab (e.g. --no-tab-name)"
        )]
        no_tab_name: bool,
    },
}

impl PromptElementCli {
    pub fn answer_args(&self) -> Option<&PromptAnswerArgs> {
        match self {
            PromptElementCli::Confirm { answer, .. }
            | PromptElementCli::Choose { answer, .. }
            | PromptElementCli::Input { answer, .. }
            | PromptElementCli::Number { answer, .. }
            | PromptElementCli::Toggle { answer, .. }
            | PromptElementCli::Select { answer, .. }
            | PromptElementCli::Menu { answer, .. }
            | PromptElementCli::Form { answer, .. } => Some(answer),
            PromptElementCli::Notify { .. } => None,
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            PromptElementCli::Confirm { .. } => "confirm",
            PromptElementCli::Choose { .. } => "choose",
            PromptElementCli::Input { .. } => "input",
            PromptElementCli::Number { .. } => "number",
            PromptElementCli::Toggle { .. } => "toggle",
            PromptElementCli::Select { .. } => "select",
            PromptElementCli::Menu { .. } => "menu",
            PromptElementCli::Form { .. } => "form",
            PromptElementCli::Notify { .. } => "notify",
        }
    }
}

pub fn prompt_element_help(element: &str, color: bool) -> String {
    use clap::CommandFactory;
    let mut command = PromptCli::command()
        .name("prompt")
        .bin_name("zellij prompt")
        .styles(CLI_STYLES);
    command.build();
    let help = match command.find_subcommand_mut(element) {
        Some(subcommand) => subcommand.render_help(),
        None => command.render_help(),
    };
    if color {
        help.ansi().to_string()
    } else {
        help.to_string()
    }
}

#[derive(Debug, Args, Default, Clone, Serialize, Deserialize)]
pub struct AttachArgs {
    /// Name of the session to attach to.
    #[clap(value_parser)]
    pub session_name: Option<String>,

    /// Create a session if one does not exist.
    #[clap(short, long, value_parser)]
    pub create: bool,

    /// Number of the session index in the active sessions ordered creation date.
    #[clap(long, value_parser)]
    pub index: Option<usize>,

    /// Change the behaviour of zellij
    #[clap(subcommand, name = "options")]
    pub options: Option<Box<SessionCommand>>,

    /// If resurrecting a dead session, immediately run all its commands on startup
    #[clap(short, long)]
    pub force_run_commands: bool,

    /// Authentication token for remote sessions
    #[clap(short('t'), long, value_parser)]
    pub token: Option<String>,

    /// Save session for automatic re-authentication (4 weeks)
    #[clap(short('r'), long, value_parser)]
    pub remember: bool,

    /// Delete saved session before connecting
    #[clap(long, value_parser)]
    pub forget: bool,

    /// Path to a custom CA certificate (PEM format) for verifying the remote server
    #[clap(long, value_name = "FILE", value_parser)]
    pub ca_cert: Option<PathBuf>,

    /// Skip TLS certificate validation (DANGEROUS — development only)
    #[clap(long, value_parser)]
    pub insecure: bool,

    /// Command to run in the first pane of the session, if it is created
    #[clap(value_parser, last(true))]
    pub initial_command: Vec<String>,

    /// Close the initial command's pane immediately when it exits
    #[clap(long, requires("initial_command"))]
    pub close_on_exit: bool,

    /// Start the initial command suspended, only running it after you first press ENTER
    #[clap(long, requires("initial_command"))]
    pub start_suspended: bool,
}

impl AttachArgs {
    pub fn remote_url(&self) -> Option<&str> {
        self.session_name
            .as_deref()
            .filter(|name| name.starts_with("http://") || name.starts_with("https://"))
    }
}

#[derive(Debug, Args, Default, Clone, Serialize, Deserialize)]
pub struct TerminalArgs {
    #[clap(flatten)]
    pub attach: AttachArgs,

    /// Follow the screen of the session's first client, read-only
    #[clap(long, conflicts_with_all = &["create", "force_run_commands", "index", "initial_command"])]
    pub watch: bool,

    /// Render nothing and open no window; for fixture capture and debugging
    #[clap(long, hide = true)]
    pub headless: bool,

    /// Record the received message stream to a fixture file
    #[clap(long, value_name = "PATH", hide = true)]
    pub record: Option<PathBuf>,

    /// Rows to advertise while headless
    #[clap(long, hide = true)]
    pub rows: Option<usize>,

    /// Columns to advertise while headless
    #[clap(long, hide = true)]
    pub cols: Option<usize>,

    /// Character cell width in pixels to advertise while headless
    #[clap(long, default_value_t = 10, hide = true)]
    pub cell_width: usize,

    /// Character cell height in pixels to advertise while headless
    #[clap(long, default_value_t = 20, hide = true)]
    pub cell_height: usize,

    /// Detach after this many seconds
    #[clap(long, value_name = "SECONDS", hide = true)]
    pub duration_secs: Option<u64>,

    #[clap(
        long,
        value_enum,
        value_name = "MODE",
        help = "Open the window windowed, maximized, fullscreen, or the way the last one was closed (remember), overriding startup_mode in the terminal section of the configuration"
    )]
    pub startup_mode: Option<crate::input::terminal::StartupMode>,

    #[clap(
        long,
        help = "Open this window on its own instead of handing it to the running desktop app (no tray, no notifications from this process)"
    )]
    pub standalone: bool,

    #[clap(
        long,
        value_name = "PATH",
        help = "Use this folder for session sockets instead of the default, so this window, its desktop app and its sessions are separate from every other Zellij (same as setting ZELLIJ_SOCKET_DIR)"
    )]
    pub socket_dir: Option<PathBuf>,

    #[clap(
        long,
        conflicts_with_all = &["sessions", "standalone", "watch", "headless"],
        help = "Show or hide the inbox panel of the running desktop app (starting it if needed), for a desktop keyboard shortcut"
    )]
    pub inbox: bool,

    #[clap(
        long,
        conflicts_with_all = &["standalone", "watch", "headless"],
        help = "Show or hide the sessions panel of the running desktop app (starting it if needed), for a desktop keyboard shortcut"
    )]
    pub sessions: bool,

    #[clap(
        short = 'e',
        value_name = "COMMAND",
        num_args = 1..,
        allow_hyphen_values = true,
        conflicts_with_all = &["watch", "inbox", "sessions", "headless", "initial_command", "background"],
        help = "Run this command (and every argument after it) as the first pane, close the pane when it exits, and wait for it, exiting with its exit code (as terminal emulators do)"
    )]
    pub execute: Vec<String>,

    #[clap(
        short = 'T',
        long,
        value_name = "TITLE",
        conflicts_with_all = &["watch", "inbox", "sessions", "headless", "background"],
        help = "Give the window this title, and keep it instead of the session name or the titles programs set"
    )]
    pub title: Option<String>,

    #[clap(
        long,
        value_name = "DIR",
        help = "Start in this folder instead of the current one"
    )]
    pub working_directory: Option<PathBuf>,

    #[clap(
        long,
        help = "Keep the command's pane open after the command exits, showing its output (requires a command)"
    )]
    pub hold: bool,

    #[clap(
        long,
        hide = true,
        conflicts_with_all = &["inbox", "sessions", "standalone", "watch", "headless"],
        help = "Start the desktop app without opening a window"
    )]
    pub background: bool,

    #[clap(
        long,
        conflicts_with_all = &["session_name", "index", "watch"],
        help = "Open a new session even if the configuration names one with session_name"
    )]
    pub new_session: bool,

    #[clap(skip)]
    #[serde(skip)]
    pub from_double_click: bool,
}

impl TerminalArgs {
    pub const DEFAULT_ROWS: usize = 40;
    pub const DEFAULT_COLS: usize = 120;

    pub fn command(&self) -> &[String] {
        if self.execute.is_empty() {
            &self.attach.initial_command
        } else {
            &self.execute
        }
    }

    pub fn waits_for_command(&self) -> bool {
        !self.execute.is_empty()
    }

    pub fn closes_command_on_exit(&self) -> bool {
        if self.hold {
            false
        } else {
            self.waits_for_command() || self.attach.close_on_exit
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.hold && self.command().is_empty() {
            return Err("--hold needs a command to keep open: give one with -e".to_owned());
        }
        Ok(())
    }
}

#[derive(Debug, Parser, Clone, Serialize, Deserialize)]
pub struct SubscribeCli {
    /// Pane ID(s) to subscribe to (e.g. terminal_1, plugin_2, or bare number like 1)
    #[clap(
        short,
        long,
        required = true,
        num_args(1..)
    )]
    pub pane_id: Vec<String>,

    /// Include scrollback lines in initial delivery.
    /// Bare --scrollback = all scrollback, --scrollback N = last N lines.
    #[clap(
        short,
        long,
        default_missing_value = "0",
        num_args(0..=1)
    )]
    pub scrollback: Option<usize>,

    /// Output format
    #[clap(short, long, default_value = "raw", value_enum)]
    pub format: SubscribeFormat,

    /// Preserve ANSI styling in the output
    #[clap(long)]
    pub ansi: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ValueEnum)]
pub enum SubscribeFormat {
    Raw,
    Json,
}

#[derive(Debug, Parser, Clone, Serialize, Deserialize)]
pub struct EventsCli {
    #[clap(
        short = 't',
        long = "type",
        value_enum,
        num_args(1..),
        help = "Only emit events of these types (e.g. --type pane_focused tab_created)"
    )]
    pub event_types: Vec<CliEventType>,

    #[clap(
        short,
        long,
        num_args(1..),
        help = "Only emit events about these panes (e.g. terminal_1, plugin_2, or a bare number like 1)"
    )]
    pub pane_id: Vec<String>,

    #[clap(
        long,
        num_args(1..),
        help = "Only emit events about these tabs or panes in them (stable tab ids, as shown by list-tabs)"
    )]
    pub tab_id: Vec<usize>,

    #[clap(
        long,
        help = "Do not emit the initial_state event describing the session when listening starts"
    )]
    pub no_initial_state: bool,
}

#[derive(Debug, Clone, Args, Serialize, Deserialize)]
pub struct WebCli {
    /// Start the server (default unless other arguments are specified)
    #[clap(long, value_parser, display_order = 1)]
    pub start: bool,

    /// Stop the server
    #[clap(long, value_parser, exclusive(true), display_order = 2)]
    pub stop: bool,

    /// Get the server status
    #[clap(long, value_parser, conflicts_with("start"), display_order = 3)]
    pub status: bool,

    /// Timeout in seconds for the status check (default: 30)
    #[clap(long, value_parser, requires = "status", display_order = 4)]
    pub timeout: Option<u64>,

    /// Run the server in the background
    #[clap(
        short,
        long,
        value_parser,
        conflicts_with_all(&["stop", "status", "create_token", "revoke_token", "revoke_all_tokens"]),
        display_order = 5
    )]
    pub daemonize: bool,
    /// Timeout in seconds waiting for the server to start (default: 10).
    /// Only used on Windows where the daemonized server is polled via TCP.
    /// On Unix, startup signaling uses pipes and this option is ignored.
    #[clap(long, value_parser, display_order = 6)]
    pub server_startup_timeout: Option<u64>,
    /// Create a login token for the web interface, will only be displayed once and cannot later be
    /// retrieved. Returns the token name and the token.
    #[clap(long, value_parser, exclusive(true), display_order = 7)]
    pub create_token: bool,
    /// Optional name for the token
    #[clap(long, value_parser, value_name = "TOKEN_NAME", display_order = 8)]
    pub token_name: Option<String>,
    /// Create a read-only login token (can only attach to existing sessions as watcher)
    #[clap(long, value_parser, exclusive(true), display_order = 9)]
    pub create_read_only_token: bool,
    /// Revoke a login token by its name
    #[clap(
        long,
        value_parser,
        exclusive(true),
        value_name = "TOKEN NAME",
        display_order = 10
    )]
    pub revoke_token: Option<String>,
    /// Revoke all login tokens
    #[clap(long, value_parser, exclusive(true), display_order = 11)]
    pub revoke_all_tokens: bool,
    /// List token names and their creation dates (cannot show actual tokens)
    #[clap(long, value_parser, exclusive(true), display_order = 12)]
    pub list_tokens: bool,
    /// The ip address to listen on locally for connections (defaults to 127.0.0.1)
    #[clap(
        long,
        value_parser,
        conflicts_with_all(&["stop", "create_token", "revoke_token", "revoke_all_tokens"]),
        display_order = 13
    )]
    pub ip: Option<IpAddr>,
    /// The port to listen on locally for connections (defaults to 8082)
    #[clap(
        long,
        value_parser,
        conflicts_with_all(&["stop", "create_token", "revoke_token", "revoke_all_tokens"]),
        display_order = 14
    )]
    pub port: Option<u16>,
    /// The path to the SSL certificate (required if not listening on 127.0.0.1)
    #[clap(
        long,
        value_parser,
        conflicts_with_all(&["stop", "status", "create_token", "revoke_token", "revoke_all_tokens"]),
        display_order = 15
    )]
    pub cert: Option<PathBuf>,
    /// The path to the SSL key (required if not listening on 127.0.0.1)
    #[clap(
        long,
        value_parser,
        conflicts_with_all(&["stop", "status", "create_token", "revoke_token", "revoke_all_tokens"]),
        display_order = 16
    )]
    pub key: Option<PathBuf>,
}

impl WebCli {
    pub fn get_start(&self) -> bool {
        self.start
            || !(self.stop
                || self.status
                || self.create_token
                || self.create_read_only_token
                || self.revoke_token.is_some()
                || self.revoke_all_tokens
                || self.list_tokens)
    }
}

#[derive(Debug, Subcommand, Clone, Serialize, Deserialize)]
pub enum SessionCommand {
    /// Change the behaviour of zellij
    #[clap(name = "options")]
    Options(Options),
}

#[derive(Debug, Subcommand, Clone, Serialize, Deserialize)]
pub enum Sessions {
    /// List active sessions
    #[clap(visible_alias = "ls")]
    ListSessions {
        /// Do not add colors and formatting to the list (useful for parsing)
        #[clap(short, long)]
        no_formatting: bool,

        /// Print just the session name
        #[clap(short, long)]
        short: bool,

        /// List the sessions in reverse order (default is ascending order)
        #[clap(short, long)]
        reverse: bool,
    },
    /// List existing plugin aliases
    #[clap(visible_alias = "la")]
    ListAliases,
    /// Attach to a session
    #[clap(visible_alias = "a")]
    Attach {
        #[clap(flatten)]
        args: AttachArgs,

        /// Create a detached session in the background if one does not exist
        #[clap(short('b'), long, value_parser)]
        create_background: bool,
    },

    /// Watch a session (read-only)
    #[clap(visible_alias = "w")]
    Watch {
        /// Name of the session to watch
        #[clap(value_parser)]
        session_name: Option<String>,
    },

    /// Kill a specific session
    #[clap(visible_alias = "k")]
    KillSession {
        /// Name of target session
        #[clap(value_parser)]
        target_session: Option<String>,
    },

    /// Delete a specific session
    #[clap(visible_alias = "d")]
    DeleteSession {
        /// Name of target session
        #[clap(value_parser)]
        target_session: Option<String>,
        /// Kill the session if it's running before deleting it
        #[clap(short, long)]
        force: bool,
    },

    /// Kill all sessions
    #[clap(visible_alias = "ka")]
    KillAllSessions {
        /// Automatic yes to prompts
        #[clap(short, long, value_parser)]
        yes: bool,
    },

    /// Delete all sessions
    #[clap(visible_alias = "da")]
    DeleteAllSessions {
        /// Automatic yes to prompts
        #[clap(short, long, value_parser)]
        yes: bool,
        /// Kill the sessions if they're running before deleting them
        #[clap(short, long)]
        force: bool,
    },

    /// Run a command in a new pane
    /// Returns: Created pane ID (format: terminal_<id>)
    #[clap(visible_alias = "r")]
    Run {
        /// Command to run
        #[clap(last(true), required(true))]
        command: Vec<String>,

        /// Direction to open the new pane in
        #[clap(short, long, value_parser, conflicts_with("floating"))]
        direction: Option<Direction>,

        /// Change the working directory of the new pane
        #[clap(long, value_parser)]
        cwd: Option<PathBuf>,

        /// Open the new pane in floating mode
        #[clap(short, long)]
        floating: bool,

        /// Open the new pane in place of the current pane, temporarily suspending it
        #[clap(short, long, conflicts_with("floating"), conflicts_with("direction"))]
        in_place: bool,

        /// Close the replaced pane instead of suspending it (only effective with --in-place)
        #[clap(long, requires("in_place"))]
        close_replaced_pane: bool,

        /// Name of the new pane
        #[clap(short, long, value_parser)]
        name: Option<String>,

        /// Close the pane immediately when its command exits
        #[clap(short, long)]
        close_on_exit: bool,

        /// Start the command suspended, only running after you first presses ENTER
        #[clap(short, long)]
        start_suspended: bool,

        #[clap(
            long,
            help = "Watch the pane: notify each time its command finishes or its output goes quiet, until the watch is turned off"
        )]
        notify: bool,

        /// The x coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long, requires("floating"))]
        x: Option<String>,
        /// The y coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long, requires("floating"))]
        y: Option<String>,
        /// The width if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long, requires("floating"))]
        width: Option<String>,
        /// The height if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long, requires("floating"))]
        height: Option<String>,
        /// Whether to pin a floating pane so that it is always on top
        #[clap(long, requires("floating"))]
        pinned: Option<bool>,
        #[clap(long, conflicts_with("floating"), conflicts_with("direction"))]
        stacked: bool,
        /// Block until the command has finished and its pane has been closed
        #[clap(long)]
        blocking: bool,

        /// Block until the command exits successfully (exit status 0) OR its pane has been closed
        #[clap(
            long,
            conflicts_with("blocking"),
            conflicts_with("block_until_exit_failure"),
            conflicts_with("block_until_exit")
        )]
        block_until_exit_success: bool,

        /// Block until the command exits with failure (non-zero exit status) OR its pane has been
        /// closed
        #[clap(
            long,
            conflicts_with("blocking"),
            conflicts_with("block_until_exit_success"),
            conflicts_with("block_until_exit")
        )]
        block_until_exit_failure: bool,

        /// Block until the command exits (regardless of exit status) OR its pane has been closed
        #[clap(
            long,
            conflicts_with("blocking"),
            conflicts_with("block_until_exit_success"),
            conflicts_with("block_until_exit_failure")
        )]
        block_until_exit: bool,
        /// if set, will open the pane near the current one rather than following the user's focus
        #[clap(long)]
        near_current_pane: bool,
        #[clap(
            long,
            help = "if set, will open the pane without changing the focus of any client, placing it relative to the pane the command was issued from"
        )]
        no_focus: bool,
        /// start this pane without a border (warning: will make it impossible to move with the
        /// mouse)
        #[clap(short, long, value_parser)]
        borderless: Option<bool>,
        /// Target a specific tab by ID
        #[clap(
            long,
            value_parser,
            conflicts_with("near_current_pane"),
            conflicts_with("in_place")
        )]
        tab_id: Option<usize>,
        /// Border line style, eg. "double" or "top:double,left:single,rounded"
        #[clap(long, value_parser)]
        border_style: Option<String>,
    },
    /// Load a plugin
    /// Returns: Created pane ID (format: plugin_<id>)
    #[clap(visible_alias = "p")]
    Plugin {
        /// Plugin URL, can either start with http(s), file: or zellij:
        #[clap(last(true), required(true))]
        url: String,

        /// Plugin configuration
        #[clap(short, long, value_parser)]
        configuration: Option<PluginUserConfiguration>,

        /// Open the new pane in floating mode
        #[clap(short, long)]
        floating: bool,

        /// Open the new pane in place of the current pane, temporarily suspending it
        #[clap(short, long, conflicts_with("floating"))]
        in_place: bool,

        /// Close the replaced pane instead of suspending it (only effective with --in-place)
        #[clap(long, requires("in_place"))]
        close_replaced_pane: bool,

        /// Skip the memory and HD cache and force recompile of the plugin (good for development)
        #[clap(short, long)]
        skip_plugin_cache: bool,
        /// The x coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long, requires("floating"))]
        x: Option<String>,
        /// The y coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long, requires("floating"))]
        y: Option<String>,
        /// The width if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long, requires("floating"))]
        width: Option<String>,
        /// The height if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long, requires("floating"))]
        height: Option<String>,
        /// Whether to pin a floating pane so that it is always on top
        #[clap(long, requires("floating"))]
        pinned: Option<bool>,
        #[clap(
            long,
            help = "if set, will open the plugin pane without changing the focus of any client, placing it relative to the pane the command was issued from"
        )]
        no_focus: bool,
        /// start this pane without a border (warning: will make it impossible to move with the
        /// mouse)
        #[clap(short, long, value_parser)]
        borderless: Option<bool>,
        /// Target a specific tab by ID
        #[clap(long, value_parser, conflicts_with("in_place"))]
        tab_id: Option<usize>,
        /// Border line style, eg. "double" or "top:double,left:single,rounded"
        #[clap(long, value_parser)]
        border_style: Option<String>,
    },
    /// Edit file with default $EDITOR / $VISUAL
    /// Returns: Created pane ID (format: terminal_<id>)
    #[clap(visible_alias = "e")]
    Edit {
        file: PathBuf,

        /// Open the file in the specified line number
        #[clap(short, long, value_parser)]
        line_number: Option<usize>,

        /// Direction to open the new pane in
        #[clap(short, long, value_parser, conflicts_with("floating"))]
        direction: Option<Direction>,

        /// Open the new pane in place of the current pane, temporarily suspending it
        #[clap(short, long, conflicts_with("floating"), conflicts_with("direction"))]
        in_place: bool,

        /// Close the replaced pane instead of suspending it (only effective with --in-place)
        #[clap(long, requires("in_place"))]
        close_replaced_pane: bool,

        /// Open the new pane in floating mode
        #[clap(short, long)]
        floating: bool,

        /// Change the working directory of the editor
        #[clap(long, value_parser)]
        cwd: Option<PathBuf>,
        /// The x coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long, requires("floating"))]
        x: Option<String>,
        /// The y coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long, requires("floating"))]
        y: Option<String>,
        /// The width if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long, requires("floating"))]
        width: Option<String>,
        /// The height if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long, requires("floating"))]
        height: Option<String>,
        /// Whether to pin a floating pane so that it is always on top
        #[clap(long, requires("floating"))]
        pinned: Option<bool>,
        /// if set, will open the pane near the current one rather than following the user's focus
        #[clap(long)]
        near_current_pane: bool,
        #[clap(
            long,
            help = "if set, will open the pane without changing the focus of any client, placing it relative to the pane the command was issued from"
        )]
        no_focus: bool,
        /// start this pane without a border (warning: will make it impossible to move with the
        /// mouse)
        #[clap(short, long, value_parser)]
        borderless: Option<bool>,
        /// Target a specific tab by ID
        #[clap(
            long,
            value_parser,
            conflicts_with("near_current_pane"),
            conflicts_with("in_place")
        )]
        tab_id: Option<usize>,
        /// Border line style, eg. "double" or "top:double,left:single,rounded"
        #[clap(long, value_parser)]
        border_style: Option<String>,
    },
    /// Send data to one or more plugins, launch them if they are not running.
    #[clap(override_usage(
r#"
zellij pipe [OPTIONS] [--] <PAYLOAD>

* Send data to a specific plugin:

zellij pipe --plugin file:/path/to/my/plugin.wasm --name my_pipe_name -- my_arbitrary_data

* To all running plugins (that are listening):

zellij pipe --name my_pipe_name -- my_arbitrary_data

* Pipe data into this command's STDIN and get output from the plugin on this command's STDOUT

tail -f /tmp/my-live-logfile | zellij pipe --name logs --plugin https://example.com/my-plugin.wasm | wc -l
"#))]
    Pipe {
        /// The name of the pipe
        #[clap(short, long, value_parser, display_order(1))]
        name: Option<String>,
        /// The data to send down this pipe (if blank, will listen to STDIN)
        payload: Option<String>,

        #[clap(short, long, value_parser, display_order(2))]
        /// The args of the pipe
        args: Option<PluginUserConfiguration>, // TODO: we might want to not re-use
        // PluginUserConfiguration
        /// The plugin url (eg. file:/tmp/my-plugin.wasm) to direct this pipe to, if not specified,
        /// will be sent to all plugins, if specified and is not running, the plugin will be launched
        #[clap(short, long, value_parser, display_order(3))]
        plugin: Option<String>,
        /// The plugin configuration (note: the same plugin with different configuration is
        /// considered a different plugin for the purposes of determining the pipe destination)
        #[clap(short('c'), long, value_parser, display_order(4))]
        plugin_configuration: Option<PluginUserConfiguration>,
    },
}

#[derive(Debug, Subcommand, Clone, Serialize, Deserialize)]
pub enum CliAction {
    /// Write bytes to the terminal.
    Write {
        /// Bytes to write, as decimal numbers from 0 to 255, eg. 97 98 99 for "abc", or 3 for
        /// Ctrl c
        bytes: Vec<u8>,
        /// The pane_id of the pane, eg. terminal_1, plugin_2 or 3 (equivalent to terminal_3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Write characters to the terminal.
    WriteChars {
        chars: String,
        /// The pane_id of the pane, eg. terminal_1, plugin_2 or 3 (equivalent to terminal_3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Paste text to the terminal (using bracketed paste mode).
    Paste {
        chars: String,
        /// The pane_id of the pane, eg. terminal_1, plugin_2 or 3 (equivalent to terminal_3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Send one or more keys to the terminal (e.g., "Ctrl a", "F1", "Alt Shift b")
    ///
    /// Each key is one argument: optional modifiers (Ctrl, Alt, Shift, Super), then a character
    /// or a key name, eg. send-keys "Ctrl a" Enter. The key names are Enter, Esc, Tab, Space,
    /// Backspace, Delete (or Del), Insert, Home, End, PageUp, PageDown, Left, Right, Up, Down, F1
    /// to F12, CapsLock, ScrollLock, NumLock, PrintScreen, Pause and Menu. Case is ignored. A key
    /// is a character, not a place on the keyboard: "Shift é" sends É, whatever the keyboard
    /// layout.
    SendKeys {
        /// Keys to send, one per argument, each with its modifiers (eg. "Ctrl a" Enter)
        #[clap(value_parser, required = true)]
        keys: Vec<String>,

        /// The pane_id of the pane, eg. terminal_1, plugin_2 or 3 (equivalent to terminal_3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// [increase|decrease] the focused panes area at the [left|down|up|right] border.
    Resize {
        resize: Resize,
        direction: Option<Direction>,
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Change focus to the next pane
    FocusNextPane,
    /// Change focus to the previous pane
    FocusPreviousPane,
    /// Focus a specific pane by its ID
    FocusPaneId {
        /// The pane_id of the pane, eg. terminal_1, plugin_2 or 3
        pane_id: String,
    },
    /// Change focus to the last focused frame
    FocusLastPane,
    /// Move the focused pane in the specified direction. [right|left|up|down]
    MoveFocus { direction: Direction },
    /// Move focus to the pane or tab (if on screen edge) in the specified direction
    /// [right|left|up|down]
    MoveFocusOrTab { direction: Direction },
    /// Change the location of the focused pane in the specified direction or rotate forwrads
    /// [right|left|up|down]
    MovePane {
        direction: Option<Direction>,
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Rotate the location of the previous pane backwards
    MovePaneBackwards {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Clear all buffers for a focused pane
    Clear {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Dumps the viewport and optionally scrollback of a pane to a file or STDOUT
    DumpScreen {
        /// File path to dump the pane content to. If omitted, prints to STDOUT.
        #[clap(long, value_parser)]
        path: Option<PathBuf>,

        /// Dump the pane with full scrollback
        #[clap(short, long)]
        full: bool,

        /// The pane_id of the pane, eg. terminal_1, plugin_2 or 3 (equivalent to terminal_3). If not specified, dumps the focused pane.
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,

        /// Preserve ANSI styling in the dump output
        #[clap(short, long)]
        ansi: bool,
    },
    /// Dump current layout to stdout
    DumpLayout,
    /// Save the current session state to disk immediately
    SaveSession,
    /// Open a copy of the pane scrollback in your default editor (changes don't go back to the
    /// pane)
    EditScrollback {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,

        /// Preserve ANSI styling in the scrollback dump
        #[clap(short, long)]
        ansi: bool,
    },
    /// Scroll up in the focused pane
    ScrollUp {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Scroll down in focus pane.
    ScrollDown {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Scroll down to bottom in focus pane.
    ScrollToBottom {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Scroll up to top in focus pane.
    ScrollToTop {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Scroll up one page in focus pane.
    PageScrollUp {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Scroll down one page in focus pane.
    PageScrollDown {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Scroll up half page in focus pane.
    HalfPageScrollUp {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Scroll down half page in focus pane.
    HalfPageScrollDown {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Toggle between fullscreen focus pane and normal layout.
    ToggleFullscreen {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    #[clap(
        about = "Toggle between fullscreen over the entire display (including the UI bars) and normal layout"
    )]
    ToggleNoUiFullscreen {
        #[clap(
            short,
            long,
            value_parser,
            help = "Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)"
        )]
        pane_id: Option<String>,
    },
    /// Switch every tab to the next pane frame style: full, then titles, then none
    TogglePaneFrames,
    /// Switch the focused stack between showing its titles in a column (vertical) and in a row
    /// (horizontal)
    ToggleStackListOrientation {
        #[clap(
            short,
            long,
            value_parser,
            help = "Target the stack holding a specific pane by ID (eg. terminal_1, plugin_2, or 3)"
        )]
        pane_id: Option<String>,
    },
    /// Set the pane frame style of every tab: full (a frame around each pane), titles (a title
    /// above each pane) or none
    SetPaneFrameStyle {
        #[clap(value_enum, value_parser)]
        style: PaneFrameStyle,
    },
    #[clap(
        about = "Show all bars if any are hidden, otherwise hide the named bars (all bars if none are named)"
    )]
    ToggleBars {
        #[clap(
            value_parser,
            help = "Bars to hide: tab-bar, status-bar, compact-bar, a plugin alias or location, or all"
        )]
        bars: Vec<String>,
    },
    #[clap(about = "Hide the named bars (all bars if none are named) in every tab")]
    HideBars {
        #[clap(
            value_parser,
            help = "Bars to hide: tab-bar, status-bar, compact-bar, a plugin alias or location, or all"
        )]
        bars: Vec<String>,
    },
    #[clap(about = "Show all hidden bars")]
    ShowBars,
    /// Toggle between sending text commands to all panes on the current tab and normal mode.
    ToggleActiveSyncTab {
        /// Target a specific tab by ID
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Open a new pane in the specified direction [right|down]
    /// If no direction is specified, will try to use the biggest available space.
    /// Returns: Created pane ID (format: terminal_<id> or plugin_<id>)
    NewPane {
        /// Direction to open the new pane in
        #[clap(short, long, value_parser, conflicts_with("floating"))]
        direction: Option<Direction>,

        #[clap(last(true))]
        command: Vec<String>,

        #[clap(short, long, conflicts_with("command"), conflicts_with("direction"))]
        plugin: Option<String>,

        /// Change the working directory of the new pane
        #[clap(long, value_parser)]
        cwd: Option<PathBuf>,

        /// Open the new pane in floating mode
        #[clap(short, long)]
        floating: bool,

        /// Open the new pane in place of the current pane, temporarily suspending it
        #[clap(short, long, conflicts_with("floating"), conflicts_with("direction"))]
        in_place: bool,

        /// Close the replaced pane instead of suspending it (only effective with --in-place)
        #[clap(long, requires("in_place"))]
        close_replaced_pane: bool,

        /// The pane to replace when opening in place, eg. terminal_1, plugin_2 or 3 (only
        /// effective with --in-place; defaults to the focused pane)
        #[clap(
            long,
            value_parser,
            requires("in_place"),
            conflicts_with("near_current_pane")
        )]
        pane_id: Option<String>,

        /// Name of the new pane
        #[clap(short, long, value_parser)]
        name: Option<String>,

        /// Close the pane immediately when its command exits
        #[clap(short, long, requires("command"))]
        close_on_exit: bool,
        /// Start the command suspended, only running it after the you first press ENTER
        #[clap(short, long, requires("command"))]
        start_suspended: bool,
        #[clap(
            long,
            requires("command"),
            help = "Watch the pane: notify each time its command finishes or its output goes quiet, until the watch is turned off"
        )]
        notify: bool,
        /// Plugin configuration, as key=value pairs separated by commas (eg. size=10,theme=dark)
        #[clap(long, value_parser)]
        configuration: Option<PluginUserConfiguration>,
        #[clap(long, value_parser)]
        skip_plugin_cache: bool,
        /// The x coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long, requires("floating"))]
        x: Option<String>,
        /// The y coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long, requires("floating"))]
        y: Option<String>,
        /// The width if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long, requires("floating"))]
        width: Option<String>,
        /// The height if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long, requires("floating"))]
        height: Option<String>,
        /// Whether to pin a floating pane so that it is always on top
        #[clap(long, requires("floating"))]
        pinned: Option<bool>,
        #[clap(long, conflicts_with("floating"), conflicts_with("direction"))]
        stacked: bool,
        /// Block until the command has finished and its pane has been closed
        #[clap(short, long)]
        blocking: bool,

        /// Block until the command exits successfully (exit status 0) OR its pane has been closed
        #[clap(
            long,
            conflicts_with("blocking"),
            conflicts_with("block_until_exit_failure"),
            conflicts_with("block_until_exit")
        )]
        block_until_exit_success: bool,

        /// Block until the command exits with failure (non-zero exit status) OR its pane has been
        /// closed
        #[clap(
            long,
            conflicts_with("blocking"),
            conflicts_with("block_until_exit_success"),
            conflicts_with("block_until_exit")
        )]
        block_until_exit_failure: bool,

        /// Block until the command exits (regardless of exit status) OR its pane has been closed
        #[clap(
            long,
            conflicts_with("blocking"),
            conflicts_with("block_until_exit_success"),
            conflicts_with("block_until_exit_failure")
        )]
        block_until_exit: bool,

        #[clap(skip)]
        unblock_condition: Option<UnblockCondition>,

        /// if set, will open the pane near the current one rather than following the user's focus
        #[clap(long)]
        near_current_pane: bool,
        #[clap(
            long,
            help = "if set, will open the pane without changing the focus of any client, placing it relative to the pane the command was issued from"
        )]
        no_focus: bool,
        /// start this pane without a border (warning: will make it impossible to move with the
        /// mouse)
        #[clap(long, value_parser)]
        borderless: Option<bool>,
        /// Target a specific tab by ID
        #[clap(
            long,
            value_parser,
            conflicts_with("near_current_pane"),
            conflicts_with("in_place")
        )]
        tab_id: Option<usize>,
        /// Border line style, eg. "double" or "top:double,left:single,rounded"
        #[clap(long, value_parser)]
        border_style: Option<String>,
    },
    /// Open the specified file in a new zellij pane with your default EDITOR
    /// Returns: Created pane ID (format: terminal_<id>)
    Edit {
        file: PathBuf,

        /// Direction to open the new pane in
        #[clap(short, long, value_parser, conflicts_with("floating"))]
        direction: Option<Direction>,

        /// Open the file in the specified line number
        #[clap(short, long, value_parser)]
        line_number: Option<usize>,

        /// Open the new pane in floating mode
        #[clap(short, long)]
        floating: bool,

        /// Open the new pane in place of the current pane, temporarily suspending it
        #[clap(short, long, conflicts_with("floating"), conflicts_with("direction"))]
        in_place: bool,

        /// Close the replaced pane instead of suspending it (only effective with --in-place)
        #[clap(long, requires("in_place"))]
        close_replaced_pane: bool,

        /// Change the working directory of the editor
        #[clap(long, value_parser)]
        cwd: Option<PathBuf>,
        /// The x coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long, requires("floating"))]
        x: Option<String>,
        /// The y coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long, requires("floating"))]
        y: Option<String>,
        /// The width if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long, requires("floating"))]
        width: Option<String>,
        /// The height if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long, requires("floating"))]
        height: Option<String>,
        /// Whether to pin a floating pane so that it is always on top
        #[clap(long, requires("floating"))]
        pinned: Option<bool>,
        /// if set, will open the pane near the current one rather than following the user's focus
        #[clap(long)]
        near_current_pane: bool,
        #[clap(
            long,
            help = "if set, will open the pane without changing the focus of any client, placing it relative to the pane the command was issued from"
        )]
        no_focus: bool,
        /// start this pane without a border (warning: will make it impossible to move with the
        /// mouse)
        #[clap(short, long, value_parser)]
        borderless: Option<bool>,
        /// Target a specific tab by ID
        #[clap(
            long,
            value_parser,
            conflicts_with("near_current_pane"),
            conflicts_with("in_place")
        )]
        tab_id: Option<usize>,
        /// Border line style, eg. "double" or "top:double,left:single,rounded"
        #[clap(long, value_parser)]
        border_style: Option<String>,
    },
    /// Switch the input mode of one client: the one running the action, or from the CLI the last
    /// one to press a key [normal, locked, resize, pane, tab, scroll, enter-search, search,
    /// rename-tab, rename-pane, session, move, prompt, tmux, rename-session]
    SwitchMode { input_mode: InputMode },
    /// Embed focused pane if floating or float focused pane if embedded
    TogglePaneEmbedOrFloating {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Toggle the visibility of all floating panes in the current Tab, open one if none exist
    ToggleFloatingPanes {
        /// Target a specific tab by ID
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Show all floating panes in the specified tab (or active tab if tab_id is not provided).
    ///
    /// Returns exit code 0 if state was changed, 2 if already visible, 1 if tab not found.
    ShowFloatingPanes {
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Hide all floating panes in the specified tab (or active tab if tab_id is not provided).
    ///
    /// Returns exit code 0 if state was changed, 2 if already hidden, 1 if tab not found.
    HideFloatingPanes {
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Check if floating panes are visible in the specified tab (or active tab).
    ///
    /// Prints "true" to stdout and exits 0 if visible.
    /// Prints "false" to stdout and exits 1 if not visible.
    AreFloatingPanesVisible {
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Close the focused pane.
    ClosePane {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Renames the focused pane
    RenamePane {
        name: String,
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Remove a previously set pane name
    UndoRenamePane {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    /// Go to the next tab.
    GoToNextTab,
    /// Go to the previous tab.
    GoToPreviousTab,
    /// Close the current tab.
    CloseTab {
        /// Target a specific tab by ID
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Go to the tab at this position, counting from 1
    GoToTab { index: u32 },
    /// Go to tab with name [name]
    ///
    /// Returns: When --create is used and tab is created, outputs the tab ID as a single number
    GoToTabName {
        name: String,
        /// Create a tab if one does not exist.
        #[clap(short, long, value_parser)]
        create: bool,
    },
    /// Renames the focused tab
    RenameTab {
        name: String,
        /// Target a specific tab by ID
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Remove a previously set tab name
    UndoRenameTab {
        /// Target a specific tab by ID
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Go to tab with stable ID
    GoToTabById { id: u64 },
    /// Close tab with stable ID
    CloseTabById { id: u64 },
    /// Rename tab by stable ID
    RenameTabById { id: u64, name: String },
    /// Create a new tab, optionally with a specified tab layout and name
    ///
    /// Returns: The created tab's ID as a single number on stdout
    NewTab {
        /// Layout to use for the new tab
        #[clap(short, long, value_parser, conflicts_with = "layout_string")]
        layout: Option<PathBuf>,

        /// Raw KDL layout string to use directly (instead of a layout file path)
        #[clap(long, value_parser, conflicts_with = "layout")]
        layout_string: Option<String>,

        /// Default folder to look for layouts
        #[clap(long, value_parser, requires("layout"))]
        layout_dir: Option<PathBuf>,

        /// Name of the new tab
        #[clap(short, long, value_parser)]
        name: Option<String>,

        /// Change the working directory of the new tab
        #[clap(short, long, value_parser)]
        cwd: Option<PathBuf>,

        /// Optional initial command to run in the new tab
        #[clap(value_parser, conflicts_with("initial_plugin"), last(true))]
        initial_command: Vec<String>,

        /// Initial plugin to load in the new tab
        #[clap(long, value_parser, conflicts_with("initial_command"))]
        initial_plugin: Option<String>,

        /// Close the pane immediately when its command exits
        #[clap(long, requires("initial_command"))]
        close_on_exit: bool,

        /// Start the command suspended, only running it after you first press ENTER
        #[clap(long, requires("initial_command"))]
        start_suspended: bool,

        /// Block until the command exits successfully (exit status 0) OR its pane has been closed
        #[clap(
            long,
            requires("initial_command"),
            conflicts_with("block_until_exit_failure"),
            conflicts_with("block_until_exit")
        )]
        block_until_exit_success: bool,

        /// Block until the command exits with failure (non-zero exit status) OR its pane has been closed
        #[clap(
            long,
            requires("initial_command"),
            conflicts_with("block_until_exit_success"),
            conflicts_with("block_until_exit")
        )]
        block_until_exit_failure: bool,

        /// Block until the command exits (regardless of exit status) OR its pane has been closed
        #[clap(
            long,
            requires("initial_command"),
            conflicts_with("block_until_exit_success"),
            conflicts_with("block_until_exit_failure")
        )]
        block_until_exit: bool,

        #[clap(
            long,
            help = "if set, will create the tab without changing the focus of any client"
        )]
        no_focus: bool,
    },
    /// Move the focused tab in the specified direction. [right|left]
    MoveTab {
        direction: Direction,
        /// Target a specific tab by ID
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Switch the tab to its previous swap layout
    PreviousSwapLayout {
        /// Target a specific tab by ID
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Switch the tab to its next swap layout
    NextSwapLayout {
        /// Target a specific tab by ID
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Apply the tiled swap layout with the given name, leaving floating pane visibility and focus
    /// untouched
    ///
    /// Exits with status 1 if no tiled swap layout with that name fits the current pane count
    ApplyTiledSwapLayout {
        /// The name of the tiled swap layout, as declared in the layout file
        #[clap(value_parser)]
        name: String,
        /// Target a specific tab by ID
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Apply the floating swap layout with the given name, leaving floating pane visibility and
    /// focus untouched
    ///
    /// Exits with status 1 if no floating swap layout with that name fits the current pane count
    ApplyFloatingSwapLayout {
        /// The name of the floating swap layout, as declared in the layout file
        #[clap(value_parser)]
        name: String,
        /// Target a specific tab by ID
        #[clap(short, long, value_parser)]
        tab_id: Option<usize>,
    },
    /// Override the layout of the active tab
    OverrideLayout {
        /// Path to the layout file
        #[clap(
            value_parser,
            required_unless_present = "layout_string",
            conflicts_with = "layout_string"
        )]
        layout: Option<PathBuf>,

        /// Raw KDL layout string to use directly (instead of a layout file path)
        #[clap(long, value_parser, conflicts_with = "layout")]
        layout_string: Option<String>,

        /// Default folder to look for layouts
        #[clap(long, value_parser)]
        layout_dir: Option<PathBuf>,

        /// Retain existing terminal panes that do not fit in the layout (default: false)
        #[clap(long)]
        retain_existing_terminal_panes: bool,

        /// Retain existing plugin panes that do not fit with the layout (default: false)
        #[clap(long)]
        retain_existing_plugin_panes: bool,

        /// Only apply the layout to the active tab (uses just the first layout tab if it has
        /// multiple)
        #[clap(long)]
        apply_only_to_active_tab: bool,
    },
    /// Query all tab names
    QueryTabNames,
    /// Reload a running plugin from its file, or start it in a new pane if it isn't running
    StartOrReloadPlugin {
        url: String,
        /// Plugin configuration, as key=value pairs separated by commas (eg. size=10,theme=dark)
        #[clap(short, long, value_parser)]
        configuration: Option<PluginUserConfiguration>,
    },
    /// Returns: Plugin pane ID (format: plugin_<id>) when creating or focusing plugin
    LaunchOrFocusPlugin {
        #[clap(short, long, value_parser)]
        floating: bool,
        #[clap(short, long, value_parser)]
        in_place: bool,
        /// Close the replaced pane instead of suspending it (only effective with --in-place)
        #[clap(long, requires("in_place"))]
        close_replaced_pane: bool,
        #[clap(short, long, value_parser)]
        move_to_focused_tab: bool,
        url: String,
        /// Plugin configuration, as key=value pairs separated by commas (eg. size=10,theme=dark)
        #[clap(short, long, value_parser)]
        configuration: Option<PluginUserConfiguration>,
        #[clap(short, long, value_parser)]
        skip_plugin_cache: bool,
        /// Target a specific tab by ID
        #[clap(long, value_parser, conflicts_with("in_place"))]
        tab_id: Option<usize>,
    },
    /// Returns: Plugin pane ID (format: plugin_<id>)
    LaunchPlugin {
        #[clap(short, long, value_parser)]
        floating: bool,
        #[clap(short, long, value_parser)]
        in_place: bool,
        /// Close the replaced pane instead of suspending it (only effective with --in-place)
        #[clap(long, requires("in_place"))]
        close_replaced_pane: bool,
        url: String,
        /// Plugin configuration, as key=value pairs separated by commas (eg. size=10,theme=dark)
        #[clap(short, long, value_parser)]
        configuration: Option<PluginUserConfiguration>,
        #[clap(short, long, value_parser)]
        skip_plugin_cache: bool,
        #[clap(
            long,
            help = "if set, will open the plugin pane without changing the focus of any client"
        )]
        no_focus: bool,
        /// Target a specific tab by ID
        #[clap(long, value_parser, conflicts_with("in_place"))]
        tab_id: Option<usize>,
    },
    /// Rename the current session
    RenameSession { name: String },
    /// Send data to one or more plugins, launch them if they are not running.
    #[clap(override_usage(
r#"
zellij action pipe [OPTIONS] [--] <PAYLOAD>

* Send data to a specific plugin:

zellij action pipe --plugin file:/path/to/my/plugin.wasm --name my_pipe_name -- my_arbitrary_data

* To all running plugins (that are listening):

zellij action pipe --name my_pipe_name -- my_arbitrary_data

* Pipe data into this command's STDIN and get output from the plugin on this command's STDOUT

tail -f /tmp/my-live-logfile | zellij action pipe --name logs --plugin https://example.com/my-plugin.wasm | wc -l
"#))]
    Pipe {
        /// The name of the pipe
        #[clap(short, long, value_parser, display_order(1))]
        name: Option<String>,
        /// The data to send down this pipe (if blank, will listen to STDIN)
        payload: Option<String>,

        #[clap(short, long, value_parser, display_order(2))]
        /// The args of the pipe
        args: Option<PluginUserConfiguration>, // TODO: we might want to not re-use
        // PluginUserConfiguration
        /// The plugin url (eg. file:/tmp/my-plugin.wasm) to direct this pipe to, if not specified,
        /// will be sent to all plugins, if specified and is not running, the plugin will be launched
        #[clap(short, long, value_parser, display_order(3))]
        plugin: Option<String>,
        /// The plugin configuration (note: the same plugin with different configuration is
        /// considered a different plugin for the purposes of determining the pipe destination)
        #[clap(short('c'), long, value_parser, display_order(4))]
        plugin_configuration: Option<PluginUserConfiguration>,
        /// Launch a new plugin even if one is already running
        #[clap(short('l'), long, display_order(5))]
        force_launch_plugin: bool,
        /// If launching a new plugin, skip cache and force-compile the plugin
        #[clap(short('s'), long, display_order(6))]
        skip_plugin_cache: bool,
        /// If launching a plugin, should it be floating or not, defaults to floating
        #[clap(short('f'), long, value_parser, display_order(7))]
        floating_plugin: Option<bool>,
        /// If launching a plugin, launch it in-place (on top of the current pane)
        #[clap(
            short('i'),
            long,
            value_parser,
            conflicts_with("floating_plugin"),
            display_order(8)
        )]
        in_place_plugin: Option<bool>,
        /// If launching a plugin, specify its working directory
        #[clap(short('w'), long, value_parser, display_order(9))]
        plugin_cwd: Option<PathBuf>,
        /// If launching a plugin, specify its pane title
        #[clap(short('t'), long, value_parser, display_order(10))]
        plugin_title: Option<String>,
        #[clap(
            long,
            value_parser,
            display_order(11),
            conflicts_with_all(&["floating_plugin", "in_place_plugin"]),
            help = "If launching a plugin, open it as a popup for the user looking at the calling pane (pane, center, mouse, cursor, top-left, top-right, bottom-left or bottom-right)"
        )]
        popup: Option<crate::data::PipePopupPlacement>,
        #[clap(
            long,
            value_parser,
            display_order(12),
            requires("popup"),
            help = "Open the --popup as an information popup that does not take key focus (e.g. --popup top-right --popup-no-focus)"
        )]
        popup_no_focus: bool,
        #[clap(
            long,
            value_parser,
            display_order(13),
            requires("popup"),
            conflicts_with("popup_no_focus"),
            help = "Send every key to the --popup, including the ones bound to Zellij actions (e.g. --popup center --popup-capture-all-keys)"
        )]
        popup_capture_all_keys: bool,
        #[clap(
            long,
            value_parser,
            display_order(14),
            requires("popup"),
            conflicts_with("popup_no_focus"),
            help = "What a click outside the --popup does: block (ignore it) or close (close the popup) (e.g. --popup mouse --popup-outside-click close)"
        )]
        popup_outside_click: Option<crate::data::OutsideClick>,
    },
    /// List the clients attached to the session, with each one's focused pane and its command
    ListClients,
    /// Report the session's diagnostics: panes and scrollback, memory,
    /// plugins, queues, clients and plugin errors
    ///
    /// Returns: A text summary, or the full report as JSON, to stdout. The
    /// text is the compact one: columns are two or more spaces apart, and `-`
    /// marks an empty cell. JSON has exact numbers; attach it to bug reports.
    /// Plugins' arguments, paths, URLs and error details are left out while
    /// the session's `redact_diagnostics` is on, as it is by default,
    /// whichever client asks: the text says when they aren't, and the JSON
    /// report's `redacted` field says which. Plugins' own file names and
    /// aliases remain: check them before sharing a report publicly.
    DumpDiagnostics {
        /// Only these sections, comma-separated: panes, memory, plugins,
        /// queues, clients, plugin_errors. All of them by default. Ask only
        /// for what you need to keep the output short
        #[clap(
            long,
            value_delimiter = ',',
            value_parser = parse_diagnostics_section
        )]
        sections: Vec<crate::diagnostics::DiagnosticsSection>,

        /// Output the full report as JSON
        #[clap(short, long, value_parser)]
        json: bool,
    },
    /// List all panes in the current session
    ///
    /// Returns: Formatted list of panes (table or JSON) to stdout
    ListPanes {
        /// Include tab information (name, position, ID)
        #[clap(short, long, value_parser)]
        tab: bool,

        /// Include running command information
        #[clap(short, long, value_parser)]
        command: bool,

        /// Include pane state (focused, floating, exited, etc.)
        #[clap(short, long, value_parser)]
        state: bool,

        /// Include geometry (position, size)
        #[clap(short, long, value_parser)]
        geometry: bool,

        /// Include all available fields, and the panes that can't be focused, such as the bars
        #[clap(short, long, value_parser)]
        all: bool,

        /// Output as JSON, with every field (--tab, --command, --state and --geometry only pick
        /// the table's columns)
        #[clap(short, long, value_parser)]
        json: bool,
    },
    /// List all tabs with their information
    ///
    /// Returns: Tab information in table or JSON format
    ListTabs {
        /// Include state information (active, fullscreen, sync, floating visibility)
        #[clap(short, long, value_parser)]
        state: bool,

        /// Include dimension information (viewport, display area)
        #[clap(short, long, value_parser)]
        dimensions: bool,

        /// Include pane counts
        #[clap(short, long, value_parser)]
        panes: bool,

        /// Include layout information (swap layout name and dirty state)
        #[clap(short, long, value_parser)]
        layout: bool,

        /// Include all available fields
        #[clap(short, long, value_parser)]
        all: bool,

        /// Output as JSON, with every field (--state, --dimensions, --panes and --layout only
        /// pick the table's columns)
        #[clap(short, long, value_parser)]
        json: bool,
    },
    /// Get information about the currently active tab
    ///
    /// Returns: Tab name and ID by default, or full info in JSON
    CurrentTabInfo {
        /// Output as JSON with full TabInfo
        #[clap(short, long, value_parser)]
        json: bool,
    },
    /// Pin or unpin a floating pane: a pinned pane stays on top, even while floating panes are
    /// hidden
    TogglePanePinned {
        /// Target a specific pane by ID (eg. terminal_1, plugin_2, or 3)
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
    },
    #[clap(
        about = "Toggle whether the live view in the focused plugin pane resizes the program of the pane it shows"
    )]
    ToggleMirrorResize,
    #[clap(about = "Mute or unmute the attention status of a pane (the focused pane by default)")]
    MutePane {
        #[clap(
            short,
            long,
            value_parser,
            help = "Target a specific pane by ID (eg. terminal_1 or 3)"
        )]
        pane_id: Option<String>,
    },
    #[clap(about = "Stop or start reporting new output of a pane (the focused pane by default)")]
    IgnorePaneOutput {
        #[clap(
            short,
            long,
            value_parser,
            help = "Target a specific pane by ID (eg. terminal_1 or 3)"
        )]
        pane_id: Option<String>,
    },
    #[clap(
        about = "Watch a pane: notify each time its command finishes or its output goes quiet, until turned off again (toggles; the focused pane by default)"
    )]
    WatchPane {
        #[clap(
            short,
            long,
            value_parser,
            help = "Target a specific pane by ID (eg. terminal_1 or 3)"
        )]
        pane_id: Option<String>,
    },
    #[clap(
        about = "Mute or unmute the attention status of all panes in a tab (the active tab by default)"
    )]
    MuteTab {
        #[clap(short, long, value_parser, help = "Target a specific tab by its ID")]
        tab_id: Option<u64>,
    },
    #[clap(about = "Mute or unmute the attention status of the whole session")]
    MuteSession,
    #[clap(
        about = "Switch to the session this client was in before (run again to return), or to the next running session if there is none"
    )]
    ToggleSession,
    #[clap(about = "Go back to the previous session in this client's history")]
    GoToPreviousSession,
    #[clap(about = "Go forward in this client's session history")]
    GoToNextSession,
    #[clap(
        about = "Jump to the next pane that needs attention in any session, switching session if needed"
    )]
    GoToNextAttention,
    #[clap(
        about = "Show or hide the desktop app's tray / menu-bar icon until the app restarts (sessions and notifications continue)"
    )]
    ToggleTrayIcon,
    #[clap(about = "Mark a pane as seen, clearing past events (the focused pane by default)")]
    MarkPaneSeen {
        #[clap(
            short,
            long,
            value_parser,
            help = "Target a specific pane by ID (eg. terminal_1 or 3)"
        )]
        pane_id: Option<String>,
    },
    #[clap(about = "Mark every pane of every running session as seen")]
    MarkAllSeen {
        #[clap(long, help = "Only mark the panes of the current session")]
        this_session: bool,
    },
    /// Stack pane ids
    /// Ids are a space separated list of pane ids.
    /// They should either be in the form of `terminal_<int>` (eg. terminal_1), `plugin_<int>` (eg.
    /// plugin_1) or bare integers in which case they'll be considered terminals (eg. 1 is
    /// the equivalent of terminal_1)
    ///
    /// Example: zellij action stack-panes -- terminal_1 plugin_2 3
    StackPanes {
        #[clap(last(true), required(true))]
        pane_ids: Vec<String>,
    },
    /// Change the position, size, pinning or border of a floating pane
    ChangeFloatingPaneCoordinates {
        /// The pane_id of the floating pane, eg.  terminal_1, plugin_2 or 3 (equivalent to
        /// terminal_3)
        #[clap(short, long, value_parser)]
        pane_id: String,
        /// The x coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long)]
        x: Option<String>,
        /// The y coordinates if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(short, long)]
        y: Option<String>,
        /// The width if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long)]
        width: Option<String>,
        /// The height if the pane is floating as a bare integer (eg. 1) or percent (eg. 10%)
        #[clap(long)]
        height: Option<String>,
        /// Whether to pin a floating pane so that it is always on top
        #[clap(long)]
        pinned: Option<bool>,
        /// change this pane to be with/without a border (warning: will make it impossible to move with the
        /// mouse if without a border)
        #[clap(short, long, value_parser)]
        borderless: Option<bool>,
        /// Border line style, eg. "double" or "top:double,left:single,rounded"
        #[clap(long, value_parser)]
        border_style: Option<String>,
    },
    /// Toggle whether a pane is drawn without a border
    TogglePaneBorderless {
        /// The pane_id of the pane, eg. terminal_1, plugin_2 or 3 (equivalent to terminal_3)
        #[clap(short, long, value_parser)]
        pane_id: String,
    },
    /// Set whether a pane is drawn without a border
    SetPaneBorderless {
        /// The pane_id of the pane, eg. terminal_1, plugin_2 or 3 (equivalent to terminal_3)
        #[clap(short, long, value_parser)]
        pane_id: String,
        /// Whether the pane should be borderless (flag present) or bordered (flag absent)
        #[clap(short, long, value_parser)]
        borderless: bool,
    },
    /// Change the border line style of an existing pane
    ///
    /// Without full pane frames (set-pane-frame-style full), panes share the lines between them,
    /// and a shared line shows a style only when the panes on both sides have it.
    SetPaneBorderStyle {
        /// The pane_id of the pane, eg. terminal_1, plugin_2 or 3 (equivalent to terminal_3)
        #[clap(short, long, value_parser)]
        pane_id: String,
        /// Border line style, eg. "double" or "top:double,left:single,rounded"
        #[clap(long, value_parser)]
        border_style: Option<String>,
    },
    /// Detach from the current session
    Detach,
    /// Switch the theme to dark (uses configured `theme_dark`).
    SetDarkTheme,
    /// Switch the theme to light (uses configured `theme_light`).
    SetLightTheme,
    /// Toggle between dark and light themes (used configured `theme_dark` and `theme_light`)
    ToggleTheme,
    #[clap(about = "Close the information popups (such as `zellij prompt notify`) shown to you")]
    DismissInfoPopups,
    #[clap(about = "Open the right-click menu for the focused pane, at that pane's position")]
    OpenContextMenu,
    /// Switch to a different session
    SwitchSession {
        /// Name of the session to switch to
        name: String,
        /// Optional tab position to focus, counting from 1 (list-tabs counts from 0)
        #[clap(long)]
        tab_position: Option<usize>,
        /// Optional pane ID to focus (eg. "terminal_1" for terminal pane with id 1, or "plugin_2" for plugin pane with id 2)
        #[clap(long)]
        pane_id: Option<String>,
        /// Layout to apply when switching to the session (relative paths start at layout-dir)
        #[clap(short, long, value_parser, conflicts_with = "layout_string")]
        layout: Option<PathBuf>,
        /// Raw KDL layout string to use directly
        #[clap(long, value_parser, conflicts_with = "layout")]
        layout_string: Option<String>,
        /// Default folder to look for layouts
        #[clap(long, value_parser, requires("layout"))]
        layout_dir: Option<PathBuf>,
        /// Change the working directory when switching
        #[clap(short, long, value_parser)]
        cwd: Option<PathBuf>,
        #[clap(
            long,
            help = "Close the current session after switching, if no command has been run in it and no other client is attached"
        )]
        close_current: bool,
    },
    /// Set the default foreground/background color of a pane
    SetPaneColor {
        /// The pane_id of the pane, eg. terminal_1, plugin_2 or 3 (equivalent to terminal_3).
        /// Defaults to $ZELLIJ_PANE_ID if not provided.
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
        /// Foreground color (e.g. "#00e000", "rgb:00/e0/00")
        #[clap(long, value_parser)]
        fg: Option<String>,
        /// Background color (e.g. "#001a3a", "rgb:00/1a/3a")
        #[clap(long, value_parser)]
        bg: Option<String>,
        /// Reset pane colors to terminal defaults
        #[clap(long, value_parser, conflicts_with_all(&["fg", "bg"]))]
        reset: bool,
    },
    /// Set the command a terminal pane will be resurrected with, instead of the detected one.
    /// The command stays in effect until cleared with --clear or until the pane is closed.
    SetResurrectCommand {
        /// The pane_id of the terminal pane, eg. terminal_1 or 3 (equivalent to terminal_3).
        /// Defaults to $ZELLIJ_PANE_ID if not provided.
        #[clap(short, long, value_parser)]
        pane_id: Option<String>,
        /// Working directory to resurrect the pane in
        #[clap(long, value_parser, conflicts_with("clear"))]
        cwd: Option<PathBuf>,
        /// Remove a previously set resurrect command
        #[clap(long, value_parser, conflicts_with("command"))]
        clear: bool,
        /// The command and its arguments
        #[clap(last(true), required_unless_present("clear"))]
        command: Vec<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    const CLI_PARSE_TEST_STACK_SIZE: usize = 16 * 1024 * 1024;

    fn on_large_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new()
            .stack_size(CLI_PARSE_TEST_STACK_SIZE)
            .spawn(f)
            .expect("failed to spawn cli parse test thread")
            .join()
            .expect("cli parse test thread panicked")
    }

    fn try_parse(args: &[&str]) -> Result<CliArgs, clap::Error> {
        let mut full_args = vec!["zellij".to_owned()];
        full_args.extend(args.iter().map(|arg| arg.to_string()));
        on_large_stack(move || CliArgs::try_parse_from(full_args))
    }

    fn parse_subscribe(args: &[&str]) -> SubscribeCli {
        let cli = try_parse(args).unwrap();
        match cli.command {
            Some(Command::Subscribe(s)) => s,
            other => panic!("Expected Subscribe, got {:?}", other),
        }
    }

    fn parse_dump_diagnostics(args: &[&str]) -> Result<CliAction, clap::Error> {
        let mut full_args = vec!["action", "dump-diagnostics"];
        full_args.extend(args);
        match try_parse(&full_args)?.command {
            Some(Command::Action(action)) => Ok(*action),
            other => panic!("Expected an action, got {:?}", other),
        }
    }

    #[test]
    fn dump_diagnostics_takes_section_names() {
        use crate::diagnostics::DiagnosticsSection;
        match parse_dump_diagnostics(&["--sections", "Panes,clients", "--json"]).unwrap() {
            CliAction::DumpDiagnostics { sections, json } => {
                assert_eq!(
                    sections,
                    vec![DiagnosticsSection::Panes, DiagnosticsSection::Clients]
                );
                assert!(json);
            },
            other => panic!("Expected DumpDiagnostics, got {:?}", other),
        }
        match parse_dump_diagnostics(&[]).unwrap() {
            CliAction::DumpDiagnostics { sections, json } => {
                assert!(sections.is_empty(), "all sections by default");
                assert!(!json);
            },
            other => panic!("Expected DumpDiagnostics, got {:?}", other),
        }
        let error = parse_dump_diagnostics(&["--sections", "threads"])
            .unwrap_err()
            .to_string();
        assert!(error.contains("expected one of: panes, memory"), "{error}");
        match parse_dump_diagnostics(&["--sections", "plugin_errors,plugin-errors"]).unwrap() {
            CliAction::DumpDiagnostics { sections, .. } => assert_eq!(
                sections,
                vec![DiagnosticsSection::PluginErrors; 2],
                "snake_case, as in JSON, or with dashes"
            ),
            other => panic!("Expected DumpDiagnostics, got {:?}", other),
        }
    }

    #[test]
    fn dump_diagnostics_help_names_every_section() {
        use crate::diagnostics::DiagnosticsSection;
        use clap::CommandFactory;
        let help = on_large_stack(|| {
            let mut command = CliArgs::command();
            command
                .find_subcommand_mut("action")
                .and_then(|action| action.find_subcommand_mut("dump-diagnostics"))
                .expect("zellij action dump-diagnostics")
                .render_long_help()
                .to_string()
        });
        for section in DiagnosticsSection::ALL {
            assert!(help.contains(&section.name()), "{section:?} in {help}");
        }
    }

    #[test]
    fn options_without_an_option_is_detected() {
        let cli = try_parse(&["options"]).expect("`options` still parses");
        assert!(cli.options_without_any_option());
    }

    #[test]
    fn options_with_an_option_is_not_flagged() {
        let cli = try_parse(&["options", "--theme", "dark"]).expect("one option must parse");
        assert!(!cli.options_without_any_option());
    }

    #[test]
    fn other_commands_are_not_flagged_as_empty_options() {
        let cli = try_parse(&["list-sessions"]).expect("list-sessions must parse");
        assert!(!cli.options_without_any_option());
    }

    #[test]
    fn options_accepts_one_option() {
        let cli = try_parse(&["options", "--theme", "dark"]).expect("one option must parse");
        let Some(Command::Options(options)) = cli.command else {
            panic!("`options --theme dark` must parse into Command::Options");
        };
        assert_eq!(options.theme, Some("dark".to_string()));
    }

    #[test]
    fn options_accepts_multiple_options() {
        let cli = try_parse(&["options", "--theme", "dark", "--pane-frames", "true"])
            .expect("several options must parse");
        let Some(Command::Options(options)) = cli.command else {
            panic!("several options must parse into Command::Options");
        };
        assert_eq!(options.theme, Some("dark".to_string()));
        assert_eq!(options.pane_frames, Some(true));
    }

    #[test]
    fn max_panes_must_be_at_least_one() {
        assert!(try_parse(&["--max-panes", "0"]).is_err());
        assert_eq!(try_parse(&["--max-panes", "1"]).unwrap().max_panes, Some(1));
    }

    #[test]
    fn subscribe_scrollback_bare_flag() {
        let s = parse_subscribe(&["subscribe", "--pane-id", "terminal_1", "--scrollback"]);
        assert_eq!(s.scrollback, Some(0));
    }

    #[test]
    fn subscribe_scrollback_with_value() {
        let s = parse_subscribe(&[
            "subscribe",
            "--pane-id",
            "terminal_1",
            "--scrollback",
            "100",
        ]);
        assert_eq!(s.scrollback, Some(100));
    }

    #[test]
    fn subscribe_scrollback_absent() {
        let s = parse_subscribe(&["subscribe", "--pane-id", "terminal_1"]);
        assert_eq!(s.scrollback, None);
    }

    #[test]
    fn subscribe_format_json() {
        let s = parse_subscribe(&["subscribe", "--pane-id", "terminal_1", "--format", "json"]);
        assert!(matches!(s.format, SubscribeFormat::Json));
    }

    #[test]
    fn subscribe_format_default_raw() {
        let s = parse_subscribe(&["subscribe", "--pane-id", "terminal_1"]);
        assert!(matches!(s.format, SubscribeFormat::Raw));
    }

    #[test]
    fn subscribe_multiple_pane_ids() {
        let s = parse_subscribe(&[
            "subscribe",
            "--pane-id",
            "terminal_1",
            "--pane-id",
            "plugin_2",
        ]);
        assert_eq!(
            s.pane_id,
            vec!["terminal_1".to_string(), "plugin_2".to_string()]
        );
    }

    #[test]
    fn subscribe_requires_pane_id() {
        let result = try_parse(&["subscribe"]);
        assert!(result.is_err());
    }

    fn parse_events(args: &[&str]) -> EventsCli {
        let cli = try_parse(args).unwrap();
        match cli.command {
            Some(Command::Events(e)) => e,
            other => panic!("Expected Events, got {:?}", other),
        }
    }

    #[test]
    fn events_defaults() {
        let e = parse_events(&["events"]);
        assert!(e.event_types.is_empty());
        assert!(e.pane_id.is_empty());
        assert!(e.tab_id.is_empty());
        assert!(!e.no_initial_state);
    }

    #[test]
    fn events_with_filters() {
        let e = parse_events(&[
            "events",
            "--type",
            "pane_focused",
            "tab_created",
            "-t",
            "mode_changed",
            "--pane-id",
            "terminal_1",
            "--tab-id",
            "2",
            "--no-initial-state",
        ]);
        assert_eq!(
            e.event_types,
            vec![
                CliEventType::PaneFocused,
                CliEventType::TabCreated,
                CliEventType::ModeChanged
            ]
        );
        assert_eq!(e.pane_id, vec!["terminal_1".to_string()]);
        assert_eq!(e.tab_id, vec![2]);
        assert!(e.no_initial_state);
    }

    #[test]
    fn events_rejects_unknown_type() {
        assert!(try_parse(&["events", "--type", "not_an_event"]).is_err());
    }

    fn parse_set_resurrect_command(args: &[&str]) -> Result<CliAction, clap::Error> {
        let mut full_args = vec!["action", "set-resurrect-command"];
        full_args.extend_from_slice(args);
        let cli = try_parse(&full_args)?;
        match cli.command {
            Some(Command::Action(action)) => Ok(*action),
            other => panic!("Expected Action, got {:?}", other),
        }
    }

    #[test]
    fn set_resurrect_command_parses_command() {
        let action = parse_set_resurrect_command(&[
            "--pane-id",
            "terminal_1",
            "--cwd",
            "/tmp",
            "--",
            "opencode",
            "-s",
            "ses_abc",
        ])
        .unwrap();
        match action {
            CliAction::SetResurrectCommand {
                pane_id,
                cwd,
                clear,
                command,
            } => {
                assert_eq!(pane_id, Some("terminal_1".to_string()));
                assert_eq!(cwd, Some(PathBuf::from("/tmp")));
                assert!(!clear);
                assert_eq!(command, vec!["opencode", "-s", "ses_abc"]);
            },
            other => panic!("Expected SetResurrectCommand, got {:?}", other),
        }
    }

    #[test]
    fn set_resurrect_command_parses_clear() {
        let action = parse_set_resurrect_command(&["--clear"]).unwrap();
        assert!(matches!(
            action,
            CliAction::SetResurrectCommand { clear: true, ref command, .. } if command.is_empty()
        ));
    }

    #[test]
    fn set_resurrect_command_rejects_clear_with_command() {
        assert!(parse_set_resurrect_command(&["--clear", "--", "opencode"]).is_err());
    }

    #[test]
    fn set_resurrect_command_rejects_clear_with_cwd() {
        assert!(parse_set_resurrect_command(&["--clear", "--cwd", "/tmp"]).is_err());
    }

    #[test]
    fn set_resurrect_command_requires_command_or_clear() {
        assert!(parse_set_resurrect_command(&[]).is_err());
    }

    fn plugin_launched_by(url: &str, cwd: &str) -> crate::input::layout::RunPluginOrAlias {
        let cli = try_parse(&["action", "launch-plugin", url]).unwrap();
        let Some(Command::Action(cli_action)) = cli.command else {
            panic!("Expected an action, got {:?}", cli.command);
        };
        let cwd = PathBuf::from(cwd);
        let actions = crate::input::actions::Action::actions_from_cli(
            *cli_action,
            Box::new(move || cwd.clone()),
            None,
        )
        .unwrap();
        match actions.as_slice() {
            [crate::input::actions::Action::LaunchPlugin { plugin, .. }] => plugin.clone(),
            other => panic!("Expected one LaunchPlugin, got {:?}", other),
        }
    }

    fn file_launched_by(url: &str, cwd: &str) -> PathBuf {
        use crate::input::layout::{RunPluginLocation, RunPluginOrAlias};
        match plugin_launched_by(url, cwd) {
            RunPluginOrAlias::RunPlugin(run_plugin) => match run_plugin.location {
                RunPluginLocation::File(path) => path,
                other => panic!("Expected a file, got {:?}", other),
            },
            other => panic!("Expected a plugin, got {:?}", other),
        }
    }

    #[test]
    fn launch_plugin_takes_an_alias() {
        use crate::input::layout::RunPluginOrAlias;
        match plugin_launched_by("my-alias", "/home/me") {
            RunPluginOrAlias::Alias(alias) => assert_eq!(alias.name, "my-alias"),
            other => panic!("Expected an alias, got {:?}", other),
        }
    }

    #[test]
    fn launch_plugin_finds_a_relative_file_in_the_current_folder() {
        assert_eq!(
            file_launched_by("file:my.wasm", "/home/me"),
            PathBuf::from("/home/me").join("my.wasm")
        );
        assert_eq!(
            file_launched_by("file:/plugins/my.wasm", "/home/me"),
            PathBuf::from("/plugins/my.wasm")
        );
    }

    #[cfg(windows)]
    #[test]
    fn launch_plugin_takes_a_windows_path() {
        assert_eq!(
            file_launched_by("file:C:/plugins/my.wasm", r"C:\Users\me"),
            PathBuf::from("C:/plugins/my.wasm")
        );
    }
}
