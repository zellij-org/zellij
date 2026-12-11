#[cfg(not(feature = "regenerate_protobuf"))]
include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/prost_nested_session/generated_nested_session_api.rs"
));
#[cfg(feature = "regenerate_protobuf")]
include!(concat!(
    env!("OUT_DIR"),
    "/assets/prost_nested_session/generated_nested_session_api.rs"
));
