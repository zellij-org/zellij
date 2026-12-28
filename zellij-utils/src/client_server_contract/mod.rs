#[cfg(not(feature = "regenerate_protobuf"))]
include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/prost_ipc/generated_client_server_api.rs"
));
#[cfg(feature = "regenerate_protobuf")]
include!(concat!(
    env!("OUT_DIR"),
    "/assets/prost_ipc/generated_client_server_api.rs"
));
