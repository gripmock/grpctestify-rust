#![allow(clippy::unwrap_used, clippy::expect_used)] // test/bench code
use grpctestify::grpc::client::{CompressionMode, GrpcClient, GrpcClientConfig, ProtoConfig};
use std::path::PathBuf;

#[tokio::test]
async fn local_proto_files_descriptors_loaded() {
    let address = "http://localhost:59123";
    let proto_path = PathBuf::from("tests/e2e/examples/helloworld/helloworld.proto");
    let import_path = PathBuf::from("tests/e2e/examples/helloworld");

    assert!(
        proto_path.exists(),
        "proto file not found at {:?}",
        proto_path
    );

    let config = GrpcClientConfig {
        address: address.to_string(),
        authority: None,
        timeout_seconds: 5,
        tls_config: None,
        proto_config: Some(std::sync::Arc::new(ProtoConfig {
            files: vec![proto_path.to_string_lossy().to_string()],
            import_paths: vec![import_path.to_string_lossy().to_string()],
            descriptor: None,
            descriptor_set_bytes: None,
        })),
        metadata: None,
        target_service: None,
        compression: CompressionMode::None,
        connection_id: 0,
        protocol: Default::default(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        resolved_addresses: None,
    };

    // Proto files should NOT be rejected — protox compiles them successfully.
    // Initialization may succeed (lazy channel) or fail with a connection error.
    let result = GrpcClient::new(config).await;
    if let Err(err) = result {
        let err_str = err.to_string();
        assert!(
            !err_str.contains("PROTO files are not supported"),
            "Proto files should not be rejected: {}",
            err_str
        );
    }
    // If it succeeded, proto compilation works correctly.
}
