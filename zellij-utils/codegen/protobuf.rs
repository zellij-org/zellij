use std::path::{Path, PathBuf};

pub const PROTOBUF_SETS: &[(&str, &str, &str)] = &[
    ("assets/prost", "src/plugin_api", "generated_plugin_api.rs"),
    (
        "assets/prost_ipc",
        "src/client_server_contract",
        "generated_client_server_api.rs",
    ),
    (
        "assets/prost_web_server",
        "src/web_server_contract",
        "generated_web_server_api.rs",
    ),
    (
        "assets/prost_nested_session",
        "src/nested_session_contract",
        "generated_nested_session_api.rs",
    ),
];

pub fn proto_files(source_dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(source_dir)? {
        let path = entry?.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension == "proto")
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

pub fn generate(source_dir: &Path, out_dir: &Path, include_file: &str) -> std::io::Result<()> {
    let files = proto_files(source_dir)?;
    std::fs::create_dir_all(out_dir)?;
    prost_build::Config::new()
        .out_dir(out_dir)
        .include_file(include_file)
        .compile_protos(&files, &[source_dir])
}
