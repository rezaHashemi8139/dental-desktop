use std::path::PathBuf;

/// The API contract lives in the server repository. Override with DENTAL_PROTO_DIR
/// if it is not checked out next to this one (../dental-server).
const DEFAULT_PROTO_DIR: &str = "../../dental-server/proto";
/// Protos the server's protos import from buf dependencies (see proto-vendor/protovalidate/README.md).
const VENDOR_PROTO_DIR: &str = "proto-vendor/protovalidate";

const PROTO_FILES: &[&str] = &[
    "dental/v1/assistant.proto",
    "dental/v1/auth.proto",
    "dental/v1/billing.proto",
    "dental/v1/crypto.proto",
    "dental/v1/health.proto",
    "dental/v1/installation.proto",
    "dental/v1/language.proto",
    "dental/v1/member.proto",
    "dental/v1/patient.proto",
    "dental/v1/person.proto",
    "dental/v1/subscription.proto",
    "dental/v1/supplier.proto",
    "dental/v1/sync.proto",
];

/// Messages the assistant's test server reads from its script and writes to its log as JSON (assistant_server.rs).
const ASSISTANT_MESSAGES: &[&str] = &[
    "StartTurnRequest",
    "SubmitToolResultsRequest",
    "CancelTurnRequest",
    "AssistantAttachment",
    "AssistantContextMessage",
    "AssistantRoleSnapshot",
    "AssistantClientContext",
    "AssistantToolCall",
    "AssistantToolResult",
];

fn main() {
    compile_protos();
    tauri_build::build()
}

fn compile_protos() {
    println!("cargo:rerun-if-env-changed=DENTAL_PROTO_DIR");
    let proto_dir = PathBuf::from(std::env::var("DENTAL_PROTO_DIR").unwrap_or_else(|_| DEFAULT_PROTO_DIR.into()));
    println!("cargo:rerun-if-changed={}", proto_dir.display());
    println!("cargo:rerun-if-changed={VENDOR_PROTO_DIR}");

    // protox is a pure-Rust protobuf compiler, so no protoc install is needed.
    let descriptors = protox::compile(PROTO_FILES, [proto_dir.as_path(), VENDOR_PROTO_DIR.as_ref()]).unwrap_or_else(|e| {
        panic!("compiling protos from {} failed (set DENTAL_PROTO_DIR?): {e:?}", proto_dir.display())
    });
    let mut config = prost_build::Config::new();
    for message in ASSISTANT_MESSAGES {
        config.type_attribute(
            format!("dental.v1.{message}"),
            "#[derive(serde::Serialize, serde::Deserialize)] #[serde(rename_all = \"camelCase\")]",
        );
    }
    config
        .compile_fds(descriptors)
        .expect("generating Rust code from protos failed");
}
