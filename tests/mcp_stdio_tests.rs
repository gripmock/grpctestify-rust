#[path = "support/mod.rs"]
mod support;

use rmcp::{ServiceExt, model::CallToolRequestParams, transport::child_process::TokioChildProcess};
use serde_json::{Value, json};
use std::fs;
use std::time::Duration;
use tokio::process::Command;

fn structured(response: rmcp::model::CallToolResponse) -> Value {
    match response {
        rmcp::model::CallToolResponse::Complete(result) => {
            result.into_typed().expect("structured MCP response")
        }
        response => panic!("unexpected MCP response: {response:?}"),
    }
}

#[test]
fn mcp_rejects_removed_startup_flags() {
    for args in [
        vec!["mcp", "--workspace", "."],
        vec!["mcp", "--allow-target", "example.com:443"],
    ] {
        let output = support::run_cli(&args);

        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("unexpected argument"),
            "args: {args:?}, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[tokio::test]
async fn mcp_client_discovers_typed_test_tools_without_playground() {
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());

    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let tools = client
        .peer()
        .list_tools(None)
        .await
        .expect("list MCP tools");
    let names: Vec<_> = tools.tools.iter().map(|tool| tool.name.clone()).collect();

    for name in [
        "write_test",
        "validate_test",
        "format_test",
        "check_test",
        "run_test",
        "inspect_test",
        "explain_test",
        "http_call",
        "grpc_call",
    ] {
        assert!(
            names.iter().any(|found| found == name),
            "missing {name} in {names:?}"
        );
    }
    for tool in &tools.tools {
        if [
            "write_test",
            "validate_test",
            "format_test",
            "check_test",
            "run_test",
            "inspect_test",
            "explain_test",
            "http_call",
            "grpc_call",
        ]
        .contains(&tool.name.as_ref())
        {
            assert!(!tool.input_schema.is_empty(), "{} has no schema", tool.name);
        }
    }

    let arguments = serde_json::from_value(json!({
        "path": "tests/sample.gctf",
        "content": "--- ENDPOINT ---\ndemo.Service/Call\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n"
    }))
    .expect("write arguments");
    let written = client
        .peer()
        .call_tool_once(CallToolRequestParams::new("write_test").with_arguments(arguments))
        .await
        .expect("write test through MCP");
    let written = structured(written);
    assert_eq!(written["ok"], true);
    assert_eq!(written["result"]["path"], "tests/sample.gctf");
    assert_eq!(
        fs::read_to_string(workspace.path().join("tests/sample.gctf")).expect("created file"),
        "--- ENDPOINT ---\ndemo.Service/Call\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n"
    );

    for name in [
        "validate_test",
        "format_test",
        "check_test",
        "inspect_test",
        "explain_test",
    ] {
        let arguments = serde_json::from_value(json!({ "path": "tests/sample.gctf" }))
            .expect("test-file arguments");
        let result = client
            .peer()
            .call_tool_once(CallToolRequestParams::new(name).with_arguments(arguments))
            .await
            .expect("call test workflow through MCP");
        let result = structured(result);
        assert_eq!(result["ok"], true, "{name}: {result}");
        assert!(result["result"].is_object(), "{name}: {result}");
    }

    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_write_test_accepts_all_supported_file_families() {
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");

    for (path, content) in [
        ("tests/sample.gctf", "--- ENDPOINT ---\ndemo.Service/Call\n"),
        ("tests/sample.httf", "--- ENDPOINT ---\nGET /health\n"),
        ("tests/sample.apif", "--- ENDPOINT ---\nGET /health\n"),
    ] {
        let arguments = serde_json::from_value(json!({ "path": path, "content": content }))
            .expect("write arguments");
        let response = client
            .peer()
            .call_tool_once(CallToolRequestParams::new("write_test").with_arguments(arguments))
            .await
            .expect("write test through MCP");
        let response = structured(response);

        assert_eq!(response["ok"], true, "{path}: {response}");
        assert_eq!(response["result"]["path"], path);
        assert_eq!(
            fs::read_to_string(workspace.path().join(path)).expect("created test file"),
            content
        );
    }

    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_write_test_rejects_workspace_escape_and_default_overwrite() {
    let workspace = tempfile::tempdir().expect("temporary workspace");
    fs::write(workspace.path().join("existing.gctf"), "original").expect("existing test");
    let outside = workspace
        .path()
        .parent()
        .expect("workspace parent")
        .join("outside.gctf");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");

    for (path, content, expected_error) in [
        ("../outside.gctf", "outside", "traversal"),
        ("existing.gctf", "replacement", "already exists"),
    ] {
        let arguments = serde_json::from_value(json!({ "path": path, "content": content }))
            .expect("write arguments");
        let response = client
            .peer()
            .call_tool_once(CallToolRequestParams::new("write_test").with_arguments(arguments))
            .await
            .expect("write test through MCP");
        let response = structured(response);

        assert_eq!(response["ok"], false, "{path}: {response}");
        assert!(
            response["error"]
                .as_str()
                .unwrap_or_default()
                .contains(expected_error),
            "{path}: {response}"
        );
    }

    assert!(!outside.exists());
    assert_eq!(
        fs::read_to_string(workspace.path().join("existing.gctf")).expect("existing content"),
        "original"
    );
    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_run_test_rejects_unallowlisted_targets_before_dialing() {
    let workspace = tempfile::tempdir().expect("temporary workspace");
    fs::write(
        workspace.path().join("blocked.httf"),
        "--- ADDRESS ---\n192.0.2.1:8080\n\n--- ENDPOINT ---\nGET /\n",
    )
    .expect("test file");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());

    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let arguments =
        serde_json::from_value(json!({ "path": "blocked.httf" })).expect("run-test arguments");
    let response = client
        .peer()
        .call_tool_once(CallToolRequestParams::new("run_test").with_arguments(arguments))
        .await
        .expect("run test through MCP");
    let response = structured(response);

    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["result"]["status"]["passed"], false, "{response}");
    assert!(
        response["result"]["status"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("target is not allowlisted"),
        "{response}"
    );

    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_http_call_returns_structured_response() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("HTTP listener");
    let address = listener.local_addr().expect("HTTP address");
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route(
                "/health",
                axum::routing::get(|| async { axum::Json(json!({ "status": "ok" })) }),
            ),
        )
        .await
        .expect("serve HTTP");
    });
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let arguments = serde_json::from_value(json!({
        "url": format!("http://{address}/health"),
        "method": "GET",
    }))
    .expect("HTTP call arguments");

    let response = client
        .peer()
        .call_tool_once(CallToolRequestParams::new("http_call").with_arguments(arguments))
        .await
        .expect("call HTTP tool");
    let response = structured(response);

    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["result"]["status"], 200, "{response}");
    assert_eq!(response["result"]["body"]["status"], "ok", "{response}");

    client.close().await.expect("close MCP client");
    server.abort();
}

#[tokio::test]
async fn mcp_grpc_call_rejects_unallowlisted_target_before_dialing() {
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let arguments = serde_json::from_value(json!({
        "address": "192.0.2.1:50051",
        "service": "demo.Service",
        "method": "Call",
        "requests": [{}],
    }))
    .expect("gRPC call arguments");

    let response = client
        .peer()
        .call_tool_once(CallToolRequestParams::new("grpc_call").with_arguments(arguments))
        .await
        .expect("call gRPC tool");
    let response = structured(response);

    assert_eq!(response["ok"], true, "{response}");
    assert!(
        response["result"]["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("target is not allowlisted"),
        "{response}"
    );

    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_grpc_call_returns_messages_and_metadata() {
    let address = support::spawn_health_server().await;
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let arguments = serde_json::from_value(json!({
        "address": address,
        "service": "grpc.health.v1.Health",
        "method": "Check",
        "requests": [{ "service": "" }],
    }))
    .expect("gRPC call arguments");

    let response = client
        .peer()
        .call_tool_once(CallToolRequestParams::new("grpc_call").with_arguments(arguments))
        .await
        .expect("call gRPC tool");
    let response = structured(response);

    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(
        response["result"]["messages"][0]["status"], "SERVING",
        "{response}"
    );
    assert_eq!(
        response["result"]["trailers"]["grpc-status"], "0",
        "{response}"
    );

    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_grpc_call_uses_an_inline_descriptor_set() {
    use base64::Engine;

    let address = support::spawn_health_server().await;
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let arguments = serde_json::from_value(json!({
        "address": address,
        "service": "grpc.health.v1.Health",
        "method": "Check",
        "requests": [{ "service": "" }],
        "descriptor_set_base64": base64::engine::general_purpose::STANDARD
            .encode(tonic_health::pb::FILE_DESCRIPTOR_SET),
    }))
    .expect("gRPC call arguments");

    let response = client
        .peer()
        .call_tool_once(CallToolRequestParams::new("grpc_call").with_arguments(arguments))
        .await
        .expect("call gRPC tool");
    let response = structured(response);

    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(
        response["result"]["messages"][0]["status"], "SERVING",
        "{response}"
    );

    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_grpc_call_rejects_proto_paths_outside_the_workspace() {
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let arguments = serde_json::from_value(json!({
        "address": "127.0.0.1:50051",
        "service": "demo.Service",
        "method": "Call",
        "requests": [{}],
        "proto_files": ["../secret.proto"],
    }))
    .expect("gRPC call arguments");

    let response = client
        .peer()
        .call_tool_once(CallToolRequestParams::new("grpc_call").with_arguments(arguments))
        .await
        .expect("call gRPC tool");
    let response = structured(response);

    assert_eq!(response["ok"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap_or_default()
            .contains("workspace-relative"),
        "{response}"
    );

    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_grpc_call_rejects_invalid_inline_descriptor_before_dialing() {
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let arguments = serde_json::from_value(json!({
        "address": "127.0.0.1:1",
        "service": "demo.Service",
        "method": "Call",
        "requests": [{}],
        "descriptor_set_base64": "not base64!",
    }))
    .expect("gRPC call arguments");

    let response = client
        .peer()
        .call_tool_once(CallToolRequestParams::new("grpc_call").with_arguments(arguments))
        .await
        .expect("call gRPC tool");
    let response = structured(response);

    assert_eq!(response["ok"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap_or_default()
            .contains("base64"),
        "{response}"
    );

    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_grpc_call_rejects_invalid_schema_before_dialing() {
    let workspace = tempfile::tempdir().expect("temporary workspace");
    fs::write(workspace.path().join("bad.proto"), "not a protobuf schema")
        .expect("write malformed schema");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    for protocol in ["grpc", "grpc-web", "connectrpc"] {
        let arguments = serde_json::from_value(json!({
            "address": "127.0.0.1:1",
            "service": "demo.Service",
            "method": "Call",
            "protocol": protocol,
            "requests": [{}],
            "proto_files": ["bad.proto"],
        }))
        .expect("gRPC call arguments");

        let response = client
            .peer()
            .call_tool_once(CallToolRequestParams::new("grpc_call").with_arguments(arguments))
            .await
            .expect("call gRPC tool");
        let response = structured(response);

        assert_eq!(response["ok"], true, "{protocol}: {response}");
        assert!(
            response["result"]["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("Failed to compile proto files"),
            "{protocol}: {response}"
        );
    }

    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_grpc_protocols_reject_invalid_request_before_dialing() {
    let workspace = tempfile::tempdir().expect("temporary workspace");
    fs::write(
        workspace.path().join("call.proto"),
        "syntax = \"proto3\";\npackage demo;\nmessage Request { string name = 1; }\nmessage Reply {}\nservice Service { rpc Call(stream Request) returns (Reply); }\n",
    )
    .expect("write schema");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    for protocol in ["grpc", "grpc-web", "connectrpc"] {
        let arguments = serde_json::from_value(json!({
            "address": "127.0.0.1:1",
            "service": "demo.Service",
            "method": "Call",
            "protocol": protocol,
            "requests": [{ "name": "valid" }, { "unknown": "field" }],
            "proto_files": ["call.proto"],
        }))
        .expect("gRPC call arguments");

        let response = client
            .peer()
            .call_tool_once(CallToolRequestParams::new("grpc_call").with_arguments(arguments))
            .await
            .expect("call gRPC tool");
        let response = structured(response);

        assert_eq!(response["ok"], true, "{protocol}: {response}");
        assert!(
            response["result"]["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("unknown"),
            "{protocol}: {response}"
        );
    }

    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_http_call_returns_a_structured_deadline_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("HTTP listener");
    let address = listener.local_addr().expect("HTTP address");
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route(
                "/slow",
                axum::routing::get(|| async { std::future::pending::<axum::Json<Value>>().await }),
            ),
        )
        .await
        .expect("serve HTTP");
    });
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let arguments = serde_json::from_value(json!({
        "url": format!("http://{address}/slow"),
        "method": "GET",
        "timeout_seconds": 1,
    }))
    .expect("HTTP call arguments");

    let response = client
        .peer()
        .call_tool_once(CallToolRequestParams::new("http_call").with_arguments(arguments))
        .await
        .expect("call HTTP tool");
    let response = structured(response);

    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["result"]["error"]["kind"], "timeout", "{response}");

    client.close().await.expect("close MCP client");
    server.abort();
}

#[tokio::test]
async fn mcp_http_call_rejects_unallowlisted_targets() {
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let arguments = serde_json::from_value(json!({
        "url": "http://203.0.113.8:443/",
        "method": "GET",
    }))
    .expect("HTTP call arguments");

    let response = client
        .peer()
        .call_tool_once(CallToolRequestParams::new("http_call").with_arguments(arguments))
        .await
        .expect("call HTTP tool");
    let response = structured(response);

    assert_eq!(response["ok"], true, "{response}");
    assert!(
        response["result"]["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("target is not allowlisted"),
        "{response}"
    );

    client.close().await.expect("close MCP client");
}

#[tokio::test]
async fn mcp_http_call_does_not_return_request_credentials() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("HTTP listener");
    let address = listener.local_addr().expect("HTTP address");
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route(
                "/echo",
                axum::routing::get(|headers: axum::http::HeaderMap| async move {
                    headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_string()
                }),
            ),
        )
        .await
        .expect("serve HTTP");
    });
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let arguments = serde_json::from_value(json!({
        "url": format!("http://{address}/echo"),
        "method": "GET",
        "headers": { "authorization": "Bearer private-token" },
    }))
    .expect("HTTP call arguments");

    let response = client
        .peer()
        .call_tool_once(CallToolRequestParams::new("http_call").with_arguments(arguments))
        .await
        .expect("call HTTP tool");
    let response = structured(response);

    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["result"]["body"], "[REDACTED]", "{response}");
    assert!(
        !response.to_string().contains("private-token"),
        "{response}"
    );

    client.close().await.expect("close MCP client");
    server.abort();
}

#[tokio::test]
async fn mcp_client_can_cancel_an_in_flight_http_call() {
    use std::sync::Arc;
    use tokio::sync::Notify;

    struct NotifyOnDrop(Arc<Notify>);

    impl Drop for NotifyOnDrop {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }

    let started = Arc::new(Notify::new());
    let dropped = Arc::new(Notify::new());
    let handler_started = started.clone();
    let handler_dropped = dropped.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("HTTP listener");
    let address = listener.local_addr().expect("HTTP address");
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route(
                "/slow",
                axum::routing::get(move || {
                    let started = handler_started.clone();
                    let dropped = handler_dropped.clone();
                    async move {
                        let _guard = NotifyOnDrop(dropped);
                        started.notify_one();
                        std::future::pending::<axum::Json<Value>>().await
                    }
                }),
            ),
        )
        .await
        .expect("serve HTTP");
    });
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let started = started.notified();
    let dropped = dropped.notified();
    let arguments = serde_json::from_value(json!({
        "url": format!("http://{address}/slow"),
        "method": "GET",
    }))
    .expect("HTTP call arguments");
    let request = rmcp::model::CallToolRequest::new(
        CallToolRequestParams::new("http_call").with_arguments(arguments),
    );
    let request = client
        .peer()
        .send_cancellable_request(
            rmcp::model::ClientRequest::CallToolRequest(request),
            Default::default(),
        )
        .await
        .expect("start cancellable call");

    tokio::time::timeout(Duration::from_secs(3), started)
        .await
        .expect("HTTP request reached the test server");
    request
        .cancel(Some("test cancellation".to_string()))
        .await
        .expect("send cancellation notification");
    tokio::time::timeout(Duration::from_secs(3), dropped)
        .await
        .expect("cancellation dropped the active HTTP operation");

    client.close().await.expect("close MCP client");
    server.abort();
}

#[tokio::test]
async fn mcp_client_can_cancel_an_in_flight_test_run() {
    use std::sync::Arc;
    use tokio::sync::Notify;

    struct NotifyOnDrop(Arc<Notify>);

    impl Drop for NotifyOnDrop {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }

    let started = Arc::new(Notify::new());
    let dropped = Arc::new(Notify::new());
    let handler_started = started.clone();
    let handler_dropped = dropped.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("HTTP listener");
    let address = listener.local_addr().expect("HTTP address");
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route(
                "/slow",
                axum::routing::get(move || {
                    let started = handler_started.clone();
                    let dropped = handler_dropped.clone();
                    async move {
                        let _guard = NotifyOnDrop(dropped);
                        started.notify_one();
                        std::future::pending::<axum::Json<Value>>().await
                    }
                }),
            ),
        )
        .await
        .expect("serve HTTP");
    });
    let workspace = tempfile::tempdir().expect("temporary workspace");
    fs::write(
        workspace.path().join("slow.httf"),
        format!("--- ADDRESS ---\nhttp://{address}\n\n--- ENDPOINT ---\nGET /slow\n"),
    )
    .expect("test file");
    let mut command = Command::new(support::get_binary());
    command.arg("mcp").current_dir(workspace.path());
    let transport = TokioChildProcess::new(command).expect("MCP server process");
    let mut client = ().serve(transport).await.expect("initialize MCP client");
    let started = started.notified();
    let dropped = dropped.notified();
    let arguments =
        serde_json::from_value(json!({ "path": "slow.httf" })).expect("run-test arguments");
    let request = rmcp::model::CallToolRequest::new(
        CallToolRequestParams::new("run_test").with_arguments(arguments),
    );
    let request = client
        .peer()
        .send_cancellable_request(
            rmcp::model::ClientRequest::CallToolRequest(request),
            Default::default(),
        )
        .await
        .expect("start cancellable test run");

    tokio::time::timeout(Duration::from_secs(3), started)
        .await
        .expect("test reached the HTTP server");
    request
        .cancel(Some("test cancellation".to_string()))
        .await
        .expect("send cancellation notification");
    tokio::time::timeout(Duration::from_secs(3), dropped)
        .await
        .expect("cancellation dropped the active test run");

    client.close().await.expect("close MCP client");
    server.abort();
}
