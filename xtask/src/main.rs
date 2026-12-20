//! See <https://github.com/matklad/cargo-xtask/>.
//!
//! This binary defines various auxiliary build commands, which are not expressible with just
//! `cargo`. Notably, it provides tests via `cargo test -p xtask` for code generation and `cargo
//! xtask install` for installation of rust-analyzer server and client.
//!
//! This binary is integrated into the `cargo` command line by using an alias in `.cargo/config`.

mod assets;
mod build;
mod ci;
mod flags;
mod format;
mod integration_test;
mod metadata;
mod pipelines;
#[path = "../../zellij-utils/codegen/protobuf.rs"]
mod protobuf_codegen;
mod test;
#[path = "../../zellij-client/codegen/web_assets.rs"]
mod web_assets;

use anyhow::Context;
use std::{
    env,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Instant,
};
use xshell::Shell;

pub struct WorkspaceMember {
    crate_name: &'static str,
    build: bool,
    extra_artifacts: &'static [&'static str],
}

fn workspace_members() -> &'static Vec<WorkspaceMember> {
    static WORKSPACE_MEMBERS: OnceLock<Vec<WorkspaceMember>> = OnceLock::new();
    WORKSPACE_MEMBERS.get_or_init(|| {
        vec![
            WorkspaceMember {
                crate_name: "default-plugins/bars",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "default-plugins/strider",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "default-plugins/fixture-plugin-for-tests",
                build: true,
                extra_artifacts: &[
                    "fixture-shared-plugin-for-tests",
                    "fixture_library_plugin_for_tests",
                ],
            },
            WorkspaceMember {
                crate_name: "default-plugins/session-manager",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "default-plugins/configuration",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "default-plugins/plugin-manager",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "default-plugins/about",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "default-plugins/multiple-select",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "default-plugins/share",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "default-plugins/layout-manager",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "default-plugins/prompt",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "default-plugins/context-menu",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "default-plugins/devtools",
                build: true,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "zellij-utils",
                build: false,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "zellij-tile",
                build: false,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "zellij-client",
                build: false,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "zellij-server",
                build: false,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: "zellij-terminal",
                build: false,
                extra_artifacts: &[],
            },
            WorkspaceMember {
                crate_name: ".",
                build: true,
                extra_artifacts: &[],
            },
        ]
    })
}

fn main() -> anyhow::Result<()> {
    let shell = &Shell::new()?;

    let flags = flags::Xtask::from_env()?;
    let now = Instant::now();

    match flags.subcommand {
        flags::XtaskCmd::Deprecated(_flags) => deprecation_notice(),
        flags::XtaskCmd::Build(flags) => build::build(shell, flags),
        flags::XtaskCmd::Format(flags) => format::format(shell, flags),
        flags::XtaskCmd::Test(flags) => test::test(shell, flags),
        flags::XtaskCmd::IntegrationTest(flags) => integration_test::integration_test(shell, flags),
        flags::XtaskCmd::Proto(_flags) => build::proto(shell),
        flags::XtaskCmd::Manpage(_flags) => build::manpage(shell),
        flags::XtaskCmd::Assets(flags) => assets::assets(shell, flags),
        // Pipelines
        // These are composite commands, made up of multiple "stages" defined above.
        flags::XtaskCmd::Make(flags) => pipelines::make(shell, flags),
        flags::XtaskCmd::Install(flags) => pipelines::install(shell, flags),
        flags::XtaskCmd::Run(flags) => pipelines::run(shell, flags),
        flags::XtaskCmd::Ci(flags) => ci::main(shell, flags),
        flags::XtaskCmd::Publish(flags) => pipelines::publish(shell, flags),
    }?;

    let elapsed = now.elapsed().as_secs();
    status(&format!("xtask (done after {} s)", elapsed));
    eprintln!("\n\n>> Command took {} s", elapsed);
    Ok(())
}

fn project_root() -> PathBuf {
    Path::new(
        &env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").to_owned()),
    )
    .ancestors()
    .nth(1)
    .unwrap()
    .to_path_buf()
}

fn asset_dir() -> PathBuf {
    crate::project_root().join("zellij-utils").join("assets")
}

pub fn target_dir() -> PathBuf {
    match env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => crate::project_root().join("target"),
    }
}

pub fn cargo() -> anyhow::Result<PathBuf> {
    std::env::var_os("CARGO")
        .map_or_else(|| which::which("cargo"), |exe| Ok(PathBuf::from(exe)))
        .context("Couldn't find 'cargo' executable")
}

// Set terminal title to 'msg'
pub fn status(msg: &str) {
    eprint!("\u{1b}]0;{}\u{07}", msg);
}

fn deprecation_notice() -> anyhow::Result<()> {
    Err(anyhow::anyhow!(
        " !!! cargo make has been deprecated by zellij !!!

Our build system is now `cargo xtask`. Don't worry, you won't have to install
anything!

- To get an overview of the new build tasks, run `cargo xtask --help`
- Quick compatibility table:

| cargo make task                 | cargo xtask equivalent        |
| ------------------------------- | ----------------------------- |
| make                            | xtask                         |
| make format                     | xtask format                  |
| make build                      | xtask build                   |
| make test                       | xtask test                    |
| make run                        | xtask run                     |
| make run -l strider             | xtask run -- -l strider       |
| make install /path/to/binary    | xtask install /path/to/binary |
| make publish                    | xtask publish                 |


In order to disable xtask during the transitioning period: Delete/comment the
`[alias]` section in `.cargo/config.toml` and use `cargo make` as before.
If you're unhappy with `xtask` and decide to disable it, please tell us why so
we can discuss this before making it final for the next release. Thank you!
"
    ))
}
