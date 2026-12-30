#[cfg(feature = "regenerate_web_assets")]
#[path = "codegen/web_assets.rs"]
mod web_assets;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(feature = "regenerate_web_assets")]
    regenerate_web_assets();
}

#[cfg(feature = "regenerate_web_assets")]
fn regenerate_web_assets() {
    use std::path::PathBuf;
    println!("cargo:rerun-if-changed=codegen/web_assets.rs");
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let assets_dir = manifest_dir.join("assets");
    println!("cargo:rerun-if-changed={}", assets_dir.display());
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("web_assets");
    std::fs::create_dir_all(&out_dir).unwrap();
    let generated = web_assets::generate(&assets_dir)
        .unwrap_or_else(|e| panic!("failed to generate the web client assets: {:?}", e));
    for (name, contents) in generated {
        std::fs::write(out_dir.join(&name), contents)
            .unwrap_or_else(|e| panic!("failed to write the web client asset {}: {}", name, e));
    }
}
