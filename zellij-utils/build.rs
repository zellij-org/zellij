#[cfg(feature = "regenerate_protobuf")]
#[path = "codegen/protobuf.rs"]
mod protobuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(feature = "regenerate_protobuf")]
    regenerate_protobuf();
}

#[cfg(feature = "regenerate_protobuf")]
fn regenerate_protobuf() {
    use std::path::PathBuf;
    println!("cargo:rerun-if-changed=codegen/protobuf.rs");
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for (generated_dir, source_dir, include_file) in protobuf::PROTOBUF_SETS {
        let source = manifest_dir.join(source_dir);
        println!("cargo:rerun-if-changed={}", source.display());
        if let Err(e) = protobuf::generate(&source, &out_dir.join(generated_dir), include_file) {
            panic!(
                "failed to generate the protobuf code from {}: {}",
                source.display(),
                e
            );
        }
    }
}
