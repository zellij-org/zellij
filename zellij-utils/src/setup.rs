use crate::input::theme::Themes;
#[allow(unused_imports)]
use crate::{
    cli::{CliArgs, Command, SessionCommand, Sessions},
    consts::{FEATURES, VERSION, ZELLIJ_CACHE_DIR, ZELLIJ_DEFAULT_THEMES},
    data::LayoutInfo,
    errors::prelude::*,
    home::*,
    input::{
        config::{Config, ConfigError},
        layout::Layout,
        options::Options,
    },
};
use clap::Args;
use clap_complete::Shell;
use log::info;
use serde::{Deserialize, Serialize};
use std::{convert::TryFrom, fmt::Write as FmtWrite, fs, io::Write, path::PathBuf, process};

const CONFIG_NAME: &str = "config.kdl";
static ARROW_SEPARATOR: &str = "";

#[cfg(not(test))]
pub fn get_default_themes() -> Themes {
    let mut themes = Themes::default();
    for file in ZELLIJ_DEFAULT_THEMES.files() {
        if let Some(content) = file.contents_utf8() {
            let sourced_from_external_file = true;
            match Themes::from_string(&content.to_string(), sourced_from_external_file) {
                Ok(theme) => themes = themes.merge(theme),
                Err(_) => {},
            }
        }
    }
    themes
}

#[cfg(test)]
pub fn get_default_themes() -> Themes {
    Themes::default()
}

pub fn dump_asset(asset: &[u8]) -> std::io::Result<()> {
    std::io::stdout().write_all(asset)?;
    Ok(())
}

pub const DEFAULT_CONFIG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/config/default.kdl"
));

pub const DEFAULT_LAYOUT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/layouts/default.kdl"
));

pub const DEFAULT_SWAP_LAYOUT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/layouts/default.swap.kdl"
));

pub const STRIDER_LAYOUT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/layouts/strider.kdl"
));

pub const STRIDER_SWAP_LAYOUT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/layouts/strider.swap.kdl"
));

pub const NO_STATUS_LAYOUT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/layouts/disable-status-bar.kdl"
));

pub const COMPACT_BAR_LAYOUT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/layouts/compact.kdl"
));

pub const COMPACT_BAR_SWAP_LAYOUT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/layouts/compact.swap.kdl"
));

pub const CLASSIC_LAYOUT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/layouts/classic.kdl"
));

pub const CLASSIC_SWAP_LAYOUT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/layouts/classic.swap.kdl"
));

pub const WELCOME_LAYOUT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/layouts/welcome.kdl"
));

pub const FISH_EXTRA_COMPLETION: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/completions/comp.fish"
));

pub const BASH_EXTRA_COMPLETION: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/completions/comp.bash"
));

pub const ZSH_EXTRA_COMPLETION: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/completions/comp.zsh"
));

pub const BASH_AUTO_START_SCRIPT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/shell/auto-start.bash"
));

pub const FISH_AUTO_START_SCRIPT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/shell/auto-start.fish"
));

pub const ZSH_AUTO_START_SCRIPT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/shell/auto-start.zsh"
));

pub fn add_layout_ext(s: &str) -> String {
    match s {
        c if s.ends_with(".kdl") => c.to_owned(),
        _ => {
            let mut s = s.to_owned();
            s.push_str(".kdl");
            s
        },
    }
}

pub fn dump_default_config() -> std::io::Result<()> {
    dump_asset(DEFAULT_CONFIG)
}

pub fn dump_specified_layout(layout: &str) -> std::io::Result<()> {
    if let Some(bundled_layout) = crate::distribution::builtin_layout(layout) {
        return dump_asset(bundled_layout.layout.as_bytes());
    }
    match layout {
        "strider" => dump_asset(STRIDER_LAYOUT),
        "default" => dump_asset(DEFAULT_LAYOUT),
        "compact" => dump_asset(COMPACT_BAR_LAYOUT),
        "disable-status" => dump_asset(NO_STATUS_LAYOUT),
        "classic" => dump_asset(CLASSIC_LAYOUT),
        custom => {
            info!("Dump {custom} layout");
            let custom = add_layout_ext(custom);
            let home = default_layout_dir();
            let path = home.map(|h| h.join(&custom));
            let layout_exists = path.as_ref().map(|p| p.exists()).unwrap_or_default();

            match (path, layout_exists) {
                (Some(path), true) => {
                    let content = fs::read_to_string(path)?;
                    std::io::stdout().write_all(content.as_bytes())
                },
                _ => {
                    log::error!("No layout named {custom} found");
                    return Ok(());
                },
            }
        },
    }
}

pub fn specified_keybinds_text(name: &str) -> Option<String> {
    crate::input::keybind_presets::builtin_keybind_preset_text(name)
        .map(|text| text.to_owned())
        .or_else(|| {
            default_keybinds_dir()
                .map(|dir| dir.join(add_layout_ext(name)))
                .and_then(|path| fs::read_to_string(path).ok())
        })
}

pub fn dump_specified_keybinds(name: &str) -> std::io::Result<()> {
    match specified_keybinds_text(name) {
        Some(text) => dump_asset(text.as_bytes()),
        None => Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("Keybinding preset not found: {}", name),
        )),
    }
}

pub fn dump_specified_swap_layout(swap_layout: &str) -> std::io::Result<()> {
    if let Some(bundled_layout) = crate::distribution::builtin_layout(swap_layout) {
        return match bundled_layout.swap_layout {
            Some(swap_layout) => dump_asset(swap_layout.as_bytes()),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("Swap Layout not found for: {}", bundled_layout.name),
            )),
        };
    }
    match swap_layout {
        "strider" => dump_asset(STRIDER_SWAP_LAYOUT),
        "default" => dump_asset(DEFAULT_SWAP_LAYOUT),
        "compact" => dump_asset(COMPACT_BAR_SWAP_LAYOUT),
        "classic" => dump_asset(CLASSIC_SWAP_LAYOUT),
        not_found => Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("Swap Layout not found for: {}", not_found),
        )),
    }
}

#[cfg(not(target_family = "wasm"))]
pub fn dump_builtin_plugins(path: &PathBuf) -> Result<()> {
    for (name, bytes) in crate::distribution::embedded_plugins() {
        let asset_path = PathBuf::from("plugins").join(format!("{}.wasm", name));
        let plugin_path = path.join(&asset_path);
        plugin_path
            .parent()
            .with_context(|| {
                format!(
                    "failed to acquire parent path of '{}'",
                    plugin_path.display()
                )
            })
            .and_then(|parent_path| {
                std::fs::create_dir_all(parent_path).context("failed to create parent path")
            })
            .with_context(|| {
                format!(
                    "failed to create folder '{}' to dump plugin '{}' to",
                    path.display(),
                    plugin_path.display()
                )
            })?;

        std::fs::write(plugin_path, bytes)
            .with_context(|| format!("failed to dump builtin plugin '{}'", asset_path.display()))?;
    }

    Ok(())
}

#[cfg(target_family = "wasm")]
pub fn dump_builtin_plugins(_path: &PathBuf) -> Result<()> {
    Ok(())
}

#[derive(Debug, Default, Clone, Args, Serialize, Deserialize)]
pub struct Setup {
    /// Dump the default configuration file to stdout
    #[clap(long, value_parser)]
    pub dump_config: bool,

    /// Disables loading of configuration file at default location,
    /// loads the defaults that zellij ships with
    #[clap(long, value_parser)]
    pub clean: bool,

    /// Checks the configuration of zellij and displays
    /// currently used directories
    #[clap(long, value_parser)]
    pub check: bool,

    /// Dump specified layout to stdout
    #[clap(long, value_parser)]
    pub dump_layout: Option<String>,

    /// Dump the specified swap layout file to stdout
    #[clap(long, value_parser)]
    pub dump_swap_layout: Option<String>,

    #[clap(
        long,
        value_name = "PRESET",
        value_parser,
        help = "Dump the specified keybinding preset to stdout"
    )]
    #[serde(default)]
    pub dump_keybinds: Option<String>,

    /// Dump the builtin plugins to DIR or "DATA DIR" if unspecified
    #[clap(
        long,
        value_name = "DIR",
        value_parser,
        exclusive = true,
        num_args(0..=1)
    )]
    pub dump_plugins: Option<Option<PathBuf>>,

    /// Generates completion for the specified shell
    #[clap(long, value_name = "SHELL", value_parser)]
    pub generate_completion: Option<String>,

    /// Generates auto-start script for the specified shell
    #[clap(long, value_name = "SHELL", value_parser)]
    pub generate_auto_start: Option<String>,

    #[clap(
        long,
        value_name = "DIR",
        value_parser,
        help = "Write man pages for zellij and each of its subcommands to DIR"
    )]
    #[serde(default)]
    pub generate_man_pages: Option<PathBuf>,

    /// Install the desktop entry, as the setup screen does: a launcher and icons on Linux, a
    /// Start menu shortcut and an "Open Zellij here" Explorer item on Windows
    #[clap(long, value_parser, conflicts_with_all = SETUP_ONLY_FLAGS)]
    #[serde(default)]
    pub install_desktop_entry: bool,

    /// Remove the desktop entry Zellij installed, as the setup screen's Uninstall button does
    #[clap(long, value_parser, conflicts_with_all = SETUP_ONLY_FLAGS)]
    #[serde(default)]
    pub uninstall_desktop_entry: bool,

    /// Copy this Zellij to a permanent folder, or update an older Zellij that is already
    /// installed, as the setup screen does
    #[clap(long, value_parser, conflicts_with_all = SETUP_ONLY_FLAGS)]
    #[serde(default)]
    pub copy_to_permanent_folder: bool,

    /// Replace a different file that is in the way of --copy-to-permanent-folder
    #[clap(long, value_parser, requires = "copy_to_permanent_folder")]
    #[serde(default)]
    pub replace_existing: bool,

    /// Make Zellij the default terminal, installing the desktop entry if it is missing, as the
    /// setup screen does
    #[clap(long, value_parser, conflicts_with_all = SETUP_ONLY_FLAGS)]
    #[serde(default)]
    pub make_default_terminal: bool,

    /// Choose the keybinding preset (for example "unlock-first") and save it to the config file
    #[clap(long, value_name = "PRESET", value_parser, conflicts_with_all = SETUP_ONLY_FLAGS)]
    #[serde(default)]
    pub keybinding_preset: Option<String>,
}

const SETUP_ONLY_FLAGS: [&str; 10] = [
    "dump_config",
    "clean",
    "check",
    "dump_layout",
    "dump_swap_layout",
    "dump_keybinds",
    "dump_plugins",
    "generate_completion",
    "generate_auto_start",
    "generate_man_pages",
];

impl Setup {
    pub fn desktop_actions(&self) -> crate::desktop_integration::SetupActions {
        crate::desktop_integration::SetupActions {
            copy_to_permanent_folder: self.copy_to_permanent_folder,
            install_desktop_entry: self.install_desktop_entry,
            uninstall_desktop_entry: self.uninstall_desktop_entry,
            make_default_terminal: self.make_default_terminal,
        }
    }
    pub fn runs_setup_actions(&self) -> bool {
        let actions = self.desktop_actions();
        actions != crate::desktop_integration::SetupActions::default()
            || self.keybinding_preset.is_some()
    }
}

impl Setup {
    /// Entrypoint from main
    /// Merges options from the config file and the command line options
    /// into `[Options]`, the command line options superseding the layout
    /// file options, superseding the config file options:
    /// 1. command line options (`zellij options`)
    /// 2. layout options
    ///    (`layout.kdl` / `zellij --layout`)
    /// 3. config options (`config.kdl`)
    pub fn from_cli_args(
        cli_args: &CliArgs,
    ) -> Result<(Config, Option<LayoutInfo>, Options, Config, Options), ConfigError> {
        // note that this can potentially exit the process
        Setup::handle_setup_commands(cli_args);
        let config = Config::try_from(cli_args)?;
        let cli_config_options = command_line_options(cli_args);

        let mut config_without_layout = config.clone();
        let (layout_info, mut config) =
            Setup::parse_layout_and_override_config(cli_config_options.as_ref(), config, cli_args)?;
        if let Some(keybinds_dir) = cli_config_options
            .as_ref()
            .and_then(|options| options.keybinds_dir.clone())
        {
            for config in [&mut config, &mut config_without_layout] {
                config.keybinds_layers.keybinds_dir_override = Some(keybinds_dir.clone());
                config.resolve_keybinds();
            }
        }

        let config_options =
            apply_themes_to_config(&mut config, cli_config_options.clone(), cli_args)?;
        let config_options_without_layout = apply_themes_to_config(
            &mut config_without_layout,
            cli_config_options.clone(),
            cli_args,
        )?;
        if let Some(cli_config_options) = cli_config_options.as_ref() {
            for config in [&mut config, &mut config_without_layout] {
                config.apply_command_line_keybinds(cli_config_options);
            }
        }
        fn apply_themes_to_config(
            config: &mut Config,
            cli_config_options: Option<Options>,
            cli_args: &CliArgs,
        ) -> Result<Options, ConfigError> {
            let config_options = match cli_config_options {
                Some(cli_config_options) => config.options.merge(cli_config_options),
                None => config.options.clone(),
            };

            config.themes = config.themes.merge(get_default_themes());

            let user_theme_dir = config_options.theme_dir.clone().or_else(|| {
                get_theme_dir(cli_args.config_dir.clone().or_else(find_default_config_dir))
                    .filter(|dir| dir.exists())
            });
            if let Some(user_theme_dir) = user_theme_dir {
                config.themes = config.themes.merge(Themes::from_dir(user_theme_dir)?);
            }
            Ok(config_options)
        }

        if let Some(Command::Setup(ref setup)) = &cli_args.command {
            setup
                .from_cli_with_options(cli_args, &config_options)
                .map_or_else(
                    |e| {
                        eprintln!("{:?}", e);
                        process::exit(1);
                    },
                    |_| {},
                );
        };
        Ok((
            config,
            layout_info,
            config_options,
            config_without_layout,
            config_options_without_layout,
        ))
    }

    /// General setup helpers
    pub fn from_cli(&self) -> Result<()> {
        if self.clean {
            return Ok(());
        }

        if self.dump_config {
            dump_default_config()?;
            std::process::exit(0);
        }

        if let Some(shell) = &self.generate_completion {
            Self::generate_completion(shell);
            std::process::exit(0);
        }

        if let Some(shell) = &self.generate_auto_start {
            Self::generate_auto_start(shell);
            std::process::exit(0);
        }

        if let Some(dir) = &self.generate_man_pages {
            Self::generate_man_pages(dir)?;
            std::process::exit(0);
        }

        if let Some(layout) = &self.dump_layout {
            dump_specified_layout(&layout)?;
            std::process::exit(0);
        }

        if let Some(swap_layout) = &self.dump_swap_layout {
            dump_specified_swap_layout(swap_layout)?;
            std::process::exit(0);
        }

        if let Some(keybinds) = &self.dump_keybinds {
            dump_specified_keybinds(keybinds)?;
            std::process::exit(0);
        }

        Ok(())
    }

    /// Checks the merged configuration
    pub fn from_cli_with_options(&self, opts: &CliArgs, config_options: &Options) -> Result<()> {
        if self.check {
            Setup::check_defaults_config(opts, config_options)?;
            std::process::exit(0);
        }

        if let Some(maybe_path) = &self.dump_plugins {
            if crate::distribution::embedded_plugins().is_empty() {
                return Err(anyhow!(
                    "This zellij was built without bundled plugins (feature \
                     'disable_automatic_asset_installation'). Builtin plugins are provided by the \
                     distributor of this build and must be placed in the plugin directory, \
                     visible in the output of `zellij setup --check`."
                ))
                .context("failed to dump plugins");
            }
            let data_dir = &opts.data_dir.clone().unwrap_or_else(get_default_data_dir);
            let dir = match maybe_path {
                Some(path) => path,
                None => data_dir,
            };

            println!("Dumping plugins to '{}'", dir.display());
            dump_builtin_plugins(&dir)?;
            std::process::exit(0);
        }

        Ok(())
    }

    pub fn check_defaults_config(opts: &CliArgs, config_options: &Options) -> std::io::Result<()> {
        let data_dir = opts.data_dir.clone().unwrap_or_else(get_default_data_dir);
        let config_dir = opts.config_dir.clone().or_else(find_default_config_dir);
        let plugin_dir = data_dir.join("plugins");
        let layout_dir = config_options
            .layout_dir
            .clone()
            .or_else(|| get_layout_dir(config_dir.clone()));
        let system_data_dir = system_data_dir();
        let config_file = opts
            .config
            .clone()
            .or_else(|| config_dir.clone().map(|p| p.join(CONFIG_NAME)));

        // according to
        // https://gist.github.com/egmontkob/eb114294efbcd5adb1944c9f3cb5feda
        let hyperlink_start = "\u{1b}]8;;";
        let hyperlink_mid = "\u{1b}\\";
        let hyperlink_end = "\u{1b}]8;;\u{1b}\\";

        let mut message = String::new();

        writeln!(&mut message, "[Version]: {:?}", VERSION).unwrap();
        let distribution = crate::distribution::distribution();
        if !distribution.is_stock_zellij() {
            writeln!(
                &mut message,
                "[DISTRIBUTION]: {} {} (paths and command name: '{}')",
                distribution.display_name, distribution.version, distribution.name
            )
            .unwrap();
            let bundled_plugins = crate::distribution::own_plugin_names();
            if !bundled_plugins.is_empty() {
                writeln!(
                    &mut message,
                    "[DISTRIBUTION PLUGINS]: {}",
                    bundled_plugins.join(", ")
                )
                .unwrap();
            }
            let removed_plugins = crate::distribution::removed_builtin_plugin_names();
            if !removed_plugins.is_empty() {
                writeln!(
                    &mut message,
                    "[REMOVED BUILTIN PLUGINS]: {}",
                    removed_plugins.join(", ")
                )
                .unwrap();
            }
            let bundled_layouts: Vec<&str> = distribution
                .layouts
                .iter()
                .map(|layout| layout.name)
                .collect();
            if !bundled_layouts.is_empty() {
                writeln!(
                    &mut message,
                    "[DISTRIBUTION LAYOUTS]: {}",
                    bundled_layouts.join(", ")
                )
                .unwrap();
            }
        }
        if let Some(config_dir) = config_dir.clone() {
            writeln!(&mut message, "[CONFIG DIR]: \"{}\"", config_dir.display()).unwrap();
        } else {
            message.push_str("[CONFIG DIR]: Not Found\n");
            let mut default_config_dirs = default_config_dirs()
                .iter()
                .filter_map(|p| p.clone())
                .collect::<Vec<PathBuf>>();
            default_config_dirs.dedup();
            message.push_str(
                " On your system zellij looks in the following config directories by default:\n",
            );
            for dir in default_config_dirs {
                writeln!(&mut message, " \"{}\"", dir.display()).unwrap();
            }
        }
        if let Some(config_file) = config_file {
            writeln!(
                &mut message,
                "[LOOKING FOR CONFIG FILE FROM]: \"{}\"",
                config_file.display()
            )
            .unwrap();
            match Config::from_path(&config_file, None) {
                Ok(_) => message.push_str("[CONFIG FILE]: Well defined.\n"),
                Err(e) => writeln!(
                    &mut message,
                    "[CONFIG ERROR]: {}. \n By default, zellij loads default configuration",
                    e
                )
                .unwrap(),
            }
        } else {
            message.push_str("[CONFIG FILE]: Not Found\n");
            writeln!(
                &mut message,
                " By default zellij looks for a file called [{}] in the configuration directory",
                CONFIG_NAME
            )
            .unwrap();
        }
        writeln!(&mut message, "[CACHE DIR]: {}", ZELLIJ_CACHE_DIR.display()).unwrap();
        writeln!(&mut message, "[DATA DIR]: \"{}\"", data_dir.display()).unwrap();
        writeln!(&mut message, "[PLUGIN DIR]: \"{}\"", plugin_dir.display()).unwrap();
        if !crate::distribution::embedded_plugins().is_empty() {
            writeln!(
                &mut message,
                " Builtin, default plugins will not be loaded from disk."
            )
            .unwrap();
            writeln!(
                &mut message,
                " Create a custom layout if you require this behavior."
            )
            .unwrap();
        } else {
            writeln!(
                &mut message,
                " This zellij was built without bundled plugins."
            )
            .unwrap();
            writeln!(
                &mut message,
                " Builtin plugins are loaded from the 'PLUGIN DIR' above, or from '{}'.",
                system_data_dir.join("plugins").display()
            )
            .unwrap();
        }
        let keybinds_dir = config_options
            .keybinds_dir
            .clone()
            .or_else(|| get_keybinds_dir(config_dir.clone()));
        if let Some(keybinds_dir) = keybinds_dir {
            writeln!(
                &mut message,
                "[KEYBINDS DIR]: \"{}\"",
                keybinds_dir.display()
            )
            .unwrap();
        } else {
            message.push_str("[KEYBINDS DIR]: Not Found\n");
        }
        if let Some(layout_dir) = layout_dir {
            writeln!(&mut message, "[LAYOUT DIR]: \"{}\"", layout_dir.display()).unwrap();
        } else {
            message.push_str("[LAYOUT DIR]: Not Found\n");
        }
        writeln!(
            &mut message,
            "[SYSTEM DATA DIR]: \"{}\"",
            system_data_dir.display()
        )
        .unwrap();

        writeln!(&mut message, "[ARROW SEPARATOR]: {}", ARROW_SEPARATOR).unwrap();
        message.push_str(" Is the [ARROW_SEPARATOR] displayed correctly?\n");
        message.push_str(" If not you may want to either start zellij with a compatible mode: 'zellij options --simplified-ui true'\n");
        let mut hyperlink_compat = String::new();
        hyperlink_compat.push_str(hyperlink_start);
        hyperlink_compat.push_str("https://zellij.dev/documentation/compatibility.html#the-status-bar-fonts-dont-render-correctly");
        hyperlink_compat.push_str(hyperlink_mid);
        hyperlink_compat.push_str("https://zellij.dev/documentation/compatibility.html#the-status-bar-fonts-dont-render-correctly");
        hyperlink_compat.push_str(hyperlink_end);
        write!(
            &mut message,
            " Or check the font that is in use:\n {}\n",
            hyperlink_compat
        )
        .unwrap();
        message.push_str("[MOUSE INTERACTION]: \n");
        message.push_str(" Can be temporarily disabled through pressing the [SHIFT] key.\n");
        message.push_str(" If that doesn't fix any issues consider to disable the mouse handling of zellij: 'zellij options --mouse-mode false'\n");

        let default_editor = std::env::var("EDITOR")
            .or_else(|_| std::env::var("VISUAL"))
            .unwrap_or_else(|_| String::from("Not set, checked $EDITOR and $VISUAL"));
        writeln!(&mut message, "[DEFAULT EDITOR]: {}", default_editor).unwrap();
        writeln!(&mut message, "[FEATURES]: {:?}", FEATURES).unwrap();
        let mut hyperlink = String::new();
        hyperlink.push_str(hyperlink_start);
        hyperlink.push_str("https://www.zellij.dev/documentation/");
        hyperlink.push_str(hyperlink_mid);
        hyperlink.push_str("zellij.dev/documentation");
        hyperlink.push_str(hyperlink_end);
        writeln!(&mut message, "[DOCUMENTATION]: {}", hyperlink).unwrap();
        //printf '\e]8;;http://example.com\e\\This is a link\e]8;;\e\\\n'

        std::io::stdout().write_all(message.as_bytes())?;

        Ok(())
    }
    fn generate_completion(shell: &str) {
        let shell: Shell = match shell.to_lowercase().parse() {
            Ok(shell) => shell,
            _ => {
                eprintln!("Unsupported shell: {}", shell);
                std::process::exit(1);
            },
        };
        let mut out = std::io::stdout();
        let _ = Self::write_completion(
            shell,
            &mut CliArgs::command_for_distribution(),
            crate::distribution::name(),
            &mut out,
        );
    }

    fn write_completion<W: Write>(
        shell: Shell,
        cmd: &mut clap::Command,
        bin_name: &str,
        out: &mut W,
    ) -> std::io::Result<()> {
        if shell == Shell::Zsh {
            let mut buf = Vec::new();
            clap_complete::generate(shell, cmd, bin_name, &mut buf);
            let script =
                Self::patch_zsh_completion(String::from_utf8_lossy(&buf).into_owned(), bin_name);
            out.write_all(script.as_bytes())?;
            out.write_all(ZSH_EXTRA_COMPLETION)?;
            return Ok(());
        }
        clap_complete::generate(shell, cmd, bin_name, out);
        // add shell dependent extra completion
        match shell {
            Shell::Bash => {
                out.write_all(BASH_EXTRA_COMPLETION)?;
            },
            Shell::Elvish => {},
            Shell::Fish => {
                out.write_all(FISH_EXTRA_COMPLETION)?;
            },
            Shell::PowerShell => {},
            _ => {},
        };
        Ok(())
    }

    fn patch_zsh_completion(script: String, bin_name: &str) -> String {
        let sessions_fn = format!("_{}_sessions", bin_name);
        let sessions_helper = format!(
            concat!(
                "(( $+functions[{sessions_fn}] )) ||\n",
                "{sessions_fn}() {{\n",
                "    local -a sessions\n",
                "    sessions=(${{(f)\"$({bin_name} list-sessions --short --no-formatting 2>/dev/null)\"}})\n",
                "    (( ${{#sessions[@]}} )) || return 1\n",
                "    sessions=(\"${{(@)sessions//:/\\\\:}}\")\n",
                "    _describe -t sessions '{bin_name} sessions' sessions \"$@\"\n",
                "}}\n\n",
            ),
            sessions_fn = sessions_fn,
            bin_name = bin_name,
        );

        let default_suffix = ":_default' \\";
        let patched_suffix = format!(":{}' \\", sessions_fn);
        let entry_marker = format!("if [ \"$funcstack[1]\" = \"_{}\" ]; then", bin_name);
        let mut output = String::with_capacity(script.len() + sessions_helper.len() + 256);
        let mut inserted_helper = false;

        for line in script.lines() {
            if !inserted_helper && line == entry_marker {
                output.push_str(&sessions_helper);
                inserted_helper = true;
            }
            if Self::is_zsh_session_arg_spec(line) && line.ends_with(default_suffix) {
                let prefix = &line[..line.len() - default_suffix.len()];
                output.push_str(prefix);
                output.push_str(&patched_suffix);
            } else if line.starts_with("'::initial_command ") && line.ends_with(default_suffix) {
                // `initial_command` is a `last(true)` argument (only valid after `--`),
                // so leaving `_default` on this optional positional causes zsh to mix
                // current-directory filenames into `zellij attach <TAB>` session names.
                // Use an empty candidate list `()` (not an empty action, which would call
                // `_message` and inhibit flag auto-insertion).
                let prefix = &line[..line.len() - default_suffix.len()];
                output.push_str(prefix);
                output.push_str(":()' \\");
            } else {
                output.push_str(line);
            }
            output.push('\n');
        }
        if !inserted_helper {
            output.push_str(&sessions_helper);
        }
        output
    }

    fn is_zsh_session_arg_spec(line: &str) -> bool {
        line.starts_with("'::session_name ")
            || line.starts_with("'::session_name:")
            || line.starts_with("'::target_session ")
            || line.starts_with("'::target_session:")
            || line.starts_with("':name -- Name of the session to switch to:")
    }

    fn generate_man_pages(dir: &PathBuf) -> Result<()> {
        fs::create_dir_all(dir)
            .with_context(|| format!("failed to create man page folder {}", dir.display()))?;
        let mut command = CliArgs::command_for_distribution().disable_help_subcommand(true);
        command.build();
        Self::write_man_page(&command, dir, false)?;
        for subcommand in command.get_subcommands().filter(|s| !s.is_hide_set()) {
            Self::write_man_page(subcommand, dir, true)?;
        }
        Ok(())
    }

    fn write_man_page(command: &clap::Command, dir: &PathBuf, with_nested: bool) -> Result<()> {
        let man = clap_mangen::Man::new(command.clone());
        let mut page = Vec::new();
        man.render(&mut page)?;
        if with_nested {
            page = Self::name_subcommands_in_place(command, &page).into_bytes();
            Self::append_nested_commands(command, &mut page)?;
        }
        let path = dir.join(man.get_filename());
        fs::write(&path, page)
            .with_context(|| format!("failed to write man page {}", path.display()))?;
        Ok(())
    }

    fn name_subcommands_in_place(command: &clap::Command, page: &[u8]) -> String {
        let parent = command
            .get_display_name()
            .unwrap_or_else(|| command.get_name())
            .to_owned();
        let mut page = String::from_utf8_lossy(page).into_owned();
        for subcommand in command.get_subcommands().filter(|s| !s.is_hide_set()) {
            let reference = format!("{}-{}(1)", parent, subcommand.get_name()).replace('-', "\\-");
            let name = format!("\\fB{}\\fR", subcommand.get_name().replace('-', "\\-"));
            page = page
                .lines()
                .map(|line| {
                    if line == reference {
                        name.as_str()
                    } else {
                        line
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
        }
        page
    }

    fn append_nested_commands(command: &clap::Command, page: &mut Vec<u8>) -> Result<()> {
        for subcommand in command.get_subcommands().filter(|s| !s.is_hide_set()) {
            let man = clap_mangen::Man::new(subcommand.clone());
            let mut section = Vec::new();
            man.render_description_section(&mut section)?;
            man.render_synopsis_section(&mut section)?;
            man.render_options_section(&mut section)?;
            let name = subcommand
                .get_bin_name()
                .unwrap_or_else(|| subcommand.get_name())
                .to_uppercase();
            writeln!(page, ".SH \"{}\"", name)?;
            for line in String::from_utf8_lossy(&section).lines() {
                if line.starts_with(".ie ") || line.starts_with(".el ") || line == ".SH DESCRIPTION"
                {
                    continue;
                }
                match line.strip_prefix(".SH ") {
                    Some(heading) => writeln!(page, ".SS {}", heading)?,
                    None => writeln!(page, "{}", line)?,
                }
            }
            Self::append_nested_commands(subcommand, page)?;
        }
        Ok(())
    }

    fn generate_auto_start(shell: &str) {
        let shell: Shell = match shell.to_lowercase().parse() {
            Ok(shell) => shell,
            _ => {
                eprintln!("Unsupported shell: {}", shell);
                std::process::exit(1);
            },
        };

        let mut out = std::io::stdout();
        match shell {
            Shell::Bash => {
                let _ = out.write_all(BASH_AUTO_START_SCRIPT);
            },
            Shell::Fish => {
                let _ = out.write_all(FISH_AUTO_START_SCRIPT);
            },
            Shell::Zsh => {
                let _ = out.write_all(ZSH_AUTO_START_SCRIPT);
            },
            _ => {},
        }
    }
    fn parse_layout_and_override_config(
        cli_config_options: Option<&Options>,
        config: Config,
        cli_args: &CliArgs,
    ) -> Result<(Option<LayoutInfo>, Config), ConfigError> {
        // find the layout folder relative to which we'll look for our layout
        let layout_dir = cli_config_options
            .as_ref()
            .and_then(|cli_options| cli_options.layout_dir.clone())
            .or_else(|| config.options.layout_dir.clone())
            .or_else(|| get_layout_dir(cli_args.config_dir.clone()))
            .or_else(|| get_layout_dir(find_default_config_dir()))
            // Try to get an absolute path, else let the resolution code figure this out.
            .map(|d| d.canonicalize().unwrap_or(d));
        // the chosen layout can either be a path relative to the layout_dir or a name of one
        // of our assets, this distinction is made when parsing the layout - TODO: ideally, this
        // logic should not be split up and all the decisions should happen here
        let (layout_info, chosen_layout) = if let Some(ref layout_string) = cli_args.layout_string {
            (Some(LayoutInfo::Stringified(layout_string.clone())), None)
        } else if let Some(chosen_layout) = cli_args.layout.clone() {
            let layout_info = LayoutInfo::from_cli(
                &layout_dir,
                &Some(chosen_layout.clone()),
                std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            );
            (layout_info, Some(chosen_layout))
        } else {
            let chosen_layout = cli_config_options
                .as_ref()
                .and_then(|cli_options| cli_options.default_layout.clone())
                .or_else(|| config.options.default_layout.clone());
            let layout_info = LayoutInfo::from_config(&layout_dir, &chosen_layout);
            (layout_info, chosen_layout)
        };
        match layout_info {
            Some(LayoutInfo::Url(ref layout_url)) => {
                Layout::from_url(layout_url, config).map(|(_layout, config)| (layout_info, config))
            },
            Some(LayoutInfo::Stringified(ref raw_layout)) => {
                Layout::from_stringified_layout(raw_layout, config)
                    .map(|(_layout, config)| (layout_info, config))
            },
            _ => Layout::from_path_or_default(chosen_layout.as_ref(), layout_dir.clone(), config)
                .map(|(_layout, config)| (layout_info, config)),
        }
    }
    fn handle_setup_commands(cli_args: &CliArgs) {
        if let Some(Command::Setup(ref setup)) = &cli_args.command {
            setup.from_cli().map_or_else(
                |e| {
                    eprintln!("{:?}", e);
                    process::exit(1);
                },
                |_| {},
            );
        };
    }
}

/// The options given on the command line: by `zellij options`, or by `attach` or `terminal`
/// followed by `options`. A relative keybinds preset path is made absolute against the current
/// directory.
pub fn command_line_options(cli_args: &CliArgs) -> Option<Options> {
    let attach_options = match &cli_args.command {
        Some(Command::Sessions(Sessions::Attach { args, .. })) => args.options.as_deref(),
        Some(Command::Terminal(terminal_args)) => terminal_args.attach.options.as_deref(),
        _ => None,
    };
    let mut options = match (&cli_args.command, attach_options) {
        (Some(Command::Options(options)), _) => options.clone(),
        (_, Some(SessionCommand::Options(options))) => options.clone(),
        _ => return None,
    };
    if let Ok(cwd) = std::env::current_dir() {
        crate::input::keybind_presets::command_line_preset_relative_to(&mut options, &cwd);
    }
    Some(options)
}

#[cfg(test)]
mod setup_test {
    use super::Setup;
    use crate::cli::{CliArgs, Command};
    use crate::data::LayoutInfo;
    use crate::input::options::Options;
    use clap_complete::Shell;
    use insta::assert_snapshot;
    use std::path::PathBuf;

    fn attach_options_from_the_command_line(config: &str, args: &[&str]) -> Options {
        use clap::Parser;

        let config_dir = tempfile::tempdir().unwrap();
        let config_file = config_dir.path().join("config.kdl");
        std::fs::write(&config_file, config).unwrap();
        let mut command_line = vec![
            "zellij".to_owned(),
            "--config".to_owned(),
            config_file.display().to_string(),
            "--config-dir".to_owned(),
            config_dir.path().display().to_string(),
            "attach".to_owned(),
            "--create".to_owned(),
            "a-session".to_owned(),
            "options".to_owned(),
        ];
        command_line.extend(args.iter().map(|arg| arg.to_string()));
        // Parsing the config needs more stack than a test thread has.
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                let cli_args = CliArgs::try_parse_from(command_line).unwrap();
                Setup::from_cli_args(&cli_args).unwrap().2
            })
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn explicit_boolean_attach_options_win_over_the_config() {
        let options = attach_options_from_the_command_line(
            "mouse_mode true\npane_frames true\n",
            &["--mouse-mode", "true", "--pane-frames", "false"],
        );
        assert_eq!(options.mouse_mode, Some(true));
        assert_eq!(options.pane_frames, Some(false));
    }

    #[test]
    fn a_relative_keybinds_preset_attach_option_is_resolved_against_the_current_directory() {
        let options = attach_options_from_the_command_line("", &["--keybinds-preset", "./vim.kdl"]);
        assert_eq!(
            options.keybinds_preset.map(PathBuf::from),
            Some(std::env::current_dir().unwrap().join("./vim.kdl"))
        );
    }

    #[test]
    fn default_config_with_no_cli_arguments() {
        let cli_args = CliArgs::default();
        let (config, layout_info, options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", config));
        assert_snapshot!(format!("{:#?}", layout_info));
        assert_snapshot!(format!("{:#?}", options));
    }
    #[test]
    fn cli_arguments_override_config_options() {
        let mut cli_args = CliArgs::default();
        cli_args.command = Some(Command::Options(Options {
            simplified_ui: Some(true),
            ..Default::default()
        }));
        let (_config, _layout_info, options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", options));
    }
    #[test]
    fn layout_options_override_config_options() {
        let mut cli_args = CliArgs::default();
        cli_args.layout = Some(PathBuf::from(format!(
            "{}/src/test-fixtures/layout-with-options.kdl",
            env!("CARGO_MANIFEST_DIR")
        )));
        let (_config, layout_info, options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", options));
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info doesn't have expected format");
        };
        assert_eq!(
            layout_path,
            format!(
                "{}/src/test-fixtures/layout-with-options.kdl",
                env!("CARGO_MANIFEST_DIR")
            )
        );
    }
    #[test]
    fn cli_arguments_override_layout_options() {
        let mut cli_args = CliArgs::default();
        cli_args.layout = Some(PathBuf::from(format!(
            "{}/src/test-fixtures/layout-with-options.kdl",
            env!("CARGO_MANIFEST_DIR")
        )));
        cli_args.command = Some(Command::Options(Options {
            pane_frames: Some(true),
            ..Default::default()
        }));
        let (_config, layout_info, options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", options));
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info doesn't have expected format");
        };
        assert_eq!(
            layout_path,
            format!(
                "{}/src/test-fixtures/layout-with-options.kdl",
                env!("CARGO_MANIFEST_DIR")
            )
        );
    }
    #[test]
    fn layout_env_vars_override_config_env_vars() {
        let mut cli_args = CliArgs::default();
        cli_args.config = Some(PathBuf::from(format!(
            "{}/src/test-fixtures/config-with-env-vars.kdl",
            env!("CARGO_MANIFEST_DIR")
        )));
        cli_args.layout = Some(PathBuf::from(format!(
            "{}/src/test-fixtures/layout-with-env-vars.kdl",
            env!("CARGO_MANIFEST_DIR")
        )));
        let (config, _layout_info, _options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", config));
    }
    #[test]
    fn layout_ui_config_overrides_config_ui_config() {
        let mut cli_args = CliArgs::default();
        cli_args.config = Some(PathBuf::from(format!(
            "{}/src/test-fixtures/config-with-ui-config.kdl",
            env!("CARGO_MANIFEST_DIR")
        )));
        cli_args.layout = Some(PathBuf::from(format!(
            "{}/src/test-fixtures/layout-with-ui-config.kdl",
            env!("CARGO_MANIFEST_DIR")
        )));
        let (config, _layout_info, _options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", config));
    }
    #[test]
    fn layout_themes_override_config_themes() {
        let mut cli_args = CliArgs::default();
        cli_args.config = Some(PathBuf::from(format!(
            "{}/src/test-fixtures/config-with-themes-config.kdl",
            env!("CARGO_MANIFEST_DIR")
        )));
        cli_args.layout = Some(PathBuf::from(format!(
            "{}/src/test-fixtures/layout-with-themes-config.kdl",
            env!("CARGO_MANIFEST_DIR")
        )));
        let (config, _layout_info, _options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", config));
    }
    #[test]
    fn layout_keybinds_override_config_keybinds() {
        let mut cli_args = CliArgs::default();
        cli_args.config = Some(PathBuf::from(format!(
            "{}/src/test-fixtures/config-with-keybindings-config.kdl",
            env!("CARGO_MANIFEST_DIR")
        )));
        cli_args.layout = Some(PathBuf::from(format!(
            "{}/src/test-fixtures/layout-with-keybindings-config.kdl",
            env!("CARGO_MANIFEST_DIR")
        )));
        let (config, _layout_info, _options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", config));
    }
    #[test]
    fn cli_config_dir_overrides_defaults() {
        let config_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("test-fixtures")
            .join("config-dirs")
            .join("layout-upside-down");
        let cli_args = CliArgs {
            config_dir: Some(config_dir.clone()),
            ..Default::default()
        };
        let (_, layout_info, _, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info has unexpected format");
        };
        let expected = config_dir
            .join("layouts")
            .join("upside-down.kdl")
            .canonicalize()
            .unwrap();
        assert_eq!(layout_path, expected.display().to_string());
    }
    #[test]
    fn cli_config_dir_finds_custom_default() {
        let config_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("test-fixtures")
            .join("config-dirs")
            .join("custom-default-layout");
        let cli_args = CliArgs {
            config_dir: Some(config_dir.clone()),
            ..Default::default()
        };
        let (_, layout_info, _, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info has unexpected format");
        };
        let expected = config_dir
            .join("layouts")
            .join("default.kdl")
            .canonicalize()
            .unwrap();
        assert_eq!(layout_path, expected.display().to_string());
    }

    #[test]
    fn cli_with_relative_layout_and_extension() {
        // NOTE: We assume to be in `zellij-utils` root directory. If this doesn't hold, path
        // resolution cannot work (as it actually reads path to ensure they exist).
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(cwd, PathBuf::from(env!("CARGO_MANIFEST_DIR")));

        let cli_args = CliArgs {
            layout: Some(PathBuf::from("assets/layouts/compact.kdl")),
            ..Default::default()
        };
        let (_, layout_info, _, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info has unexpected format: {:?}", &layout_info);
        };
        let expected = cwd.join("assets/layouts/compact.kdl");
        assert_eq!(layout_path, expected.display().to_string());
    }

    #[test]
    fn cli_with_relative_layout_and_separator() {
        // NOTE: We assume to be in `zellij-utils` root directory. If this doesn't hold, path
        // resolution cannot work (as it actually reads path to ensure they exist).
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(cwd, PathBuf::from(env!("CARGO_MANIFEST_DIR")));

        let cli_args = CliArgs {
            layout: Some(PathBuf::from("assets/layouts/compact")),
            ..Default::default()
        };
        let (_, layout_info, _, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info has unexpected format");
        };
        let expected = cwd.join("assets/layouts/compact");
        assert_eq!(layout_path, expected.display().to_string());
    }

    #[test]
    fn layout_string_cli_argument() {
        let layout_kdl = "layout {\n    pane\n    pane\n}\n".to_string();
        let cli_args = CliArgs {
            layout_string: Some(layout_kdl.clone()),
            ..Default::default()
        };
        let (_, layout_info, _, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        let Some(LayoutInfo::Stringified(content)) = layout_info else {
            panic!(
                "layout info should be Stringified variant, got: {:#?}",
                layout_info
            );
        };
        assert_eq!(content, layout_kdl);
    }

    fn generate_zsh_completion_script(
        build_cmd: fn() -> clap::Command,
        bin_name: &'static str,
    ) -> String {
        // Building CliArgs::command() in debug mode exceeds the default 2 MiB test thread stack.
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                let mut cmd = build_cmd();
                let mut out = Vec::new();
                Setup::write_completion(Shell::Zsh, &mut cmd, bin_name, &mut out).unwrap();
                String::from_utf8(out).unwrap()
            })
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn zsh_completion_includes_dynamic_session_names() {
        let script = generate_zsh_completion_script(CliArgs::command_for_distribution, "zellij");

        let helper_pos = script
            .find("_zellij_sessions() {")
            .expect("zsh completion should define _zellij_sessions");
        let entry_pos = script
            .find("if [ \"$funcstack[1]\" = \"_zellij\" ]; then")
            .expect("zsh completion should contain autoload entrypoint");
        assert!(
            helper_pos < entry_pos,
            "_zellij_sessions must be defined before autoload entrypoint"
        );

        assert!(
            script.contains("zellij list-sessions --short --no-formatting 2>/dev/null"),
            "session helper should query zellij list-sessions"
        );
        assert_eq!(
            script
                .matches("'::session_name -- Name of the session to attach to:_zellij_sessions'")
                .count(),
            3, // attach, a, terminal
        );
        assert_eq!(
            script
                .matches("'::session_name -- Name of the session to watch:_zellij_sessions'")
                .count(),
            2, // watch, w
        );
        assert_eq!(
            script
                .matches("'::target_session -- Name of target session:_zellij_sessions'")
                .count(),
            4, // kill-session, k, delete-session, d
        );
        assert_eq!(
            script
                .matches("':name -- Name of the session to switch to:_zellij_sessions'")
                .count(),
            2, // action switch-session, ac switch-session
        );
        assert!(
            !script.contains("'::session_name -- Name of the session to attach to:_default'"),
            "attach session_name should no longer fall back to _default"
        );
        assert!(
            !script.contains("'::target_session -- Name of target session:_default'"),
            "target_session should no longer fall back to _default"
        );
        assert!(
            !script.contains(
                "'::initial_command -- Command to run in the first pane of the session, if it is created:_default'"
            ),
            "attach initial_command should not fall back to _default filenames"
        );
        assert!(
            script.contains("function zr ()"),
            "extra zsh helper functions should still be appended"
        );
    }

    #[test]
    fn zsh_completion_uses_distribution_binary_name() {
        fn custom_command() -> clap::Command {
            use clap::CommandFactory;
            CliArgs::command()
                .name("custom-dist")
                .bin_name("custom-dist")
        }

        let script = generate_zsh_completion_script(custom_command, "custom-dist");

        let helper_pos = script
            .find("_custom-dist_sessions() {")
            .expect("zsh completion should name helper after distribution");
        let entry_pos = script
            .find("if [ \"$funcstack[1]\" = \"_custom-dist\" ]; then")
            .expect("zsh completion should contain distribution autoload entrypoint");
        assert!(helper_pos < entry_pos);
        assert!(script.contains("custom-dist list-sessions --short --no-formatting 2>/dev/null"));
        assert!(script.contains(
            "'::session_name -- Name of the session to attach to:_custom-dist_sessions'"
        ));
    }
}
