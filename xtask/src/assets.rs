//! Deterministic bundling of the web client frontend assets.
use crate::flags;
use crate::web_assets::generate;
use anyhow::{anyhow, Context};
use std::path::PathBuf;
use xshell::Shell;

pub fn assets(_sh: &Shell, flags: flags::Assets) -> anyhow::Result<()> {
    let msg = if flags.check {
        ">> Checking bundled web client assets"
    } else {
        ">> Bundling web client assets"
    };
    crate::status(msg);
    println!("{}", msg);

    let assets_dir = web_assets_dir();
    let generated = generate(&assets_dir)?;

    if flags.check {
        for (name, contents) in &generated {
            let path = assets_dir.join(name);
            let on_disk = std::fs::read_to_string(&path)
                .with_context(|| format!("failed to read '{}'", path.display()))?;
            if &on_disk != contents {
                return Err(anyhow!(
                    "'{}' is out of date, run `cargo xtask assets`",
                    path.display()
                ));
            }
        }
        return Ok(());
    }

    for (name, contents) in &generated {
        let path = assets_dir.join(name);
        std::fs::write(&path, contents)
            .with_context(|| format!("failed to write '{}'", path.display()))?;
    }
    Ok(())
}

fn web_assets_dir() -> PathBuf {
    crate::project_root().join("zellij-client").join("assets")
}
