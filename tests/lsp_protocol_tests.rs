#![allow(clippy::unwrap_used, clippy::expect_used)] // test/bench code
#![cfg(not(miri))]

//! Real protocol-level LSP tests — closes `lsp-ide` §6.1. Every other "LSP
//! test" in this repo (`lsp_server_tests.rs`, `lsp_variable_*_tests.rs`,
//! `src/lsp/handlers.rs`'s own unit tests) calls the underlying pure
//! functions directly, bypassing `tower_lsp`'s request dispatch entirely —
//! that's exactly the class of bug the `lsp-ide` audit found once
//! (`SectionType::Bench` completions existed and had a passing unit test,
//! but the `completion()` match arm never listed `Bench`, so real editor
//! completion silently returned nothing for BENCH). A unit test on
//! `get_section_key_completions` could never have caught that; only driving
//! the actual `textDocument/completion` request through the real
//! `LanguageServer` impl can.
//!
//! This spins up a real `tower_lsp::LspService`/`Server` pair connected by
//! an in-memory duplex pipe (the standard `tower-lsp` test pattern — no
//! stdio, no subprocess) and speaks real LSP JSON-RPC (`Content-Length`
//! framed) over it, acting as the client.

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tower_lsp::{LspService, Server};

use grpctestify::lsp::GrpctestifyLsp;

/// One end of the duplex pipe pair, framed as an LSP client would write to
/// the server and read its responses.
struct LspClient {
    write: DuplexStream,
    read: BufReader<DuplexStream>,
    next_id: i64,
    initialize_result: Value,
    notifications: Vec<Value>,
}

impl LspClient {
    async fn write_message(&mut self, msg: &Value) {
        let body = serde_json::to_vec(msg).unwrap();
        self.write
            .write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
            .await
            .unwrap();
        self.write.write_all(&body).await.unwrap();
    }

    async fn read_message(&mut self) -> Value {
        let mut content_length: usize = 0;
        loop {
            let mut line = String::new();
            loop {
                let mut byte = [0u8; 1];
                self.read.read_exact(&mut byte).await.unwrap();
                line.push(byte[0] as char);
                if line.ends_with("\r\n") {
                    break;
                }
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some(len) = trimmed.strip_prefix("Content-Length: ") {
                content_length = len.parse().unwrap();
            }
        }
        let mut body = vec![0u8; content_length];
        self.read.read_exact(&mut body).await.unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    /// Send a request and read messages until the response with a matching
    /// `id` arrives, discarding any server->client notifications
    /// (`window/logMessage`, `textDocument/publishDiagnostics`, ...) along
    /// the way — a real client would route those elsewhere, not block on
    /// them.
    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.request_message(method, params).await["result"].clone()
    }

    async fn request_message(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await;
        loop {
            let msg = self.read_message().await;
            if msg.get("id") == Some(&json!(id)) {
                return msg;
            }
            if msg.get("method").is_some() {
                self.notifications.push(msg);
            }
        }
    }

    /// Read messages until a notification with a matching `method` arrives,
    /// discarding anything else (e.g. an unrelated `window/logMessage`).
    async fn wait_for_notification(&mut self, method: &str) -> Value {
        loop {
            let msg = self.read_message().await;
            if msg.get("method") == Some(&json!(method)) {
                return msg["params"].clone();
            }
        }
    }

    async fn wait_for_progress_end(&mut self, token: Value) {
        if has_progress_end(&self.notifications, &token) {
            return;
        }
        loop {
            let message = self.read_message().await;
            let finished = has_progress_end(std::slice::from_ref(&message), &token);
            self.notifications.push(message);
            if finished {
                return;
            }
        }
    }

    async fn notify(&mut self, method: &str, params: Value) {
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await;
    }
}

fn has_progress_end(messages: &[Value], token: &Value) -> bool {
    messages.iter().any(|message| {
        message["method"] == "$/progress"
            && &message["params"]["token"] == token
            && message["params"]["value"]["kind"] == "end"
    })
}

/// Spin up a real server task wired to one end of the pipe, hand back a
/// client already past `initialize`/`initialized` with `content` open as
/// `file:///test.gctf`.
async fn start_and_open(content: &str) -> LspClient {
    start_and_open_with_options(content, Value::Null).await
}

async fn start_and_open_with_options(content: &str, initialization_options: Value) -> LspClient {
    start_and_open_document(content, "file:///test.gctf", "gctf", initialization_options).await
}

async fn start_and_open_document(
    content: &str,
    uri: &str,
    language_id: &str,
    initialization_options: Value,
) -> LspClient {
    let (client_write, server_read) = tokio::io::duplex(64 * 1024);
    let (server_write, client_read) = tokio::io::duplex(64 * 1024);

    let (service, socket) = LspService::new(GrpctestifyLsp::new);
    tokio::spawn(async move {
        Server::new(server_read, server_write, socket)
            .serve(service)
            .await;
    });

    let mut client = LspClient {
        write: client_write,
        read: BufReader::new(client_read),
        next_id: 1,
        initialize_result: Value::Null,
        notifications: Vec::new(),
    };

    client.initialize_result = client
        .request(
            "initialize",
            json!({
                "processId": null,
                "rootUri": null,
                "capabilities": {},
                "initializationOptions": initialization_options,
            }),
        )
        .await;
    client.notify("initialized", json!({})).await;

    client
        .notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": 1,
                    "text": content,
                }
            }),
        )
        .await;

    client
}

#[tokio::test]
async fn request_file_diagnostics_use_parser_ranges_and_clear_after_a_valid_change() {
    let uri = "file:///test.http";
    let mut client =
        start_and_open_document("GET /users\n: value\n", uri, "http", Value::Null).await;
    let initial = client
        .wait_for_notification("textDocument/publishDiagnostics")
        .await;

    assert_eq!(initial["uri"], uri);
    let diagnostic = &initial["diagnostics"][0];
    assert_eq!(diagnostic["range"]["start"]["line"], 1);
    assert!(diagnostic["message"].as_str().unwrap().contains("header"));
    assert_eq!(initial["diagnostics"].as_array().unwrap().len(), 1);

    client
        .notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": uri, "version": 2},
                "contentChanges": [{"text": "GET /users\nAccept: application/json\n"}],
            }),
        )
        .await;
    let corrected = client
        .wait_for_notification("textDocument/publishDiagnostics")
        .await;
    assert_eq!(corrected["uri"], uri);
    assert_eq!(corrected["diagnostics"], json!([]));

    client
        .notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": uri, "version": 3},
                "contentChanges": [{"text": "😀 /users\n"}],
            }),
        )
        .await;
    let unicode_error = client
        .wait_for_notification("textDocument/publishDiagnostics")
        .await;
    assert_eq!(
        unicode_error["diagnostics"][0]["range"]["start"]["character"],
        0
    );
    assert_eq!(
        unicode_error["diagnostics"][0]["range"]["end"]["character"],
        2
    );
}

#[tokio::test]
async fn rest_files_use_request_file_diagnostics() {
    let mut client = start_and_open_document(
        "WEBSOCKETS ws://example.test/events\n",
        "file:///test.rest",
        "http",
        Value::Null,
    )
    .await;
    let diagnostics = client
        .wait_for_notification("textDocument/publishDiagnostics")
        .await;

    assert_eq!(diagnostics["diagnostics"].as_array().unwrap().len(), 1);
    assert!(
        diagnostics["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("Unsupported")
    );
    let completion = client
        .request(
            "textDocument/completion",
            json!({
                "textDocument": {"uri": "file:///test.rest"},
                "position": {"line": 0, "character": 0},
            }),
        )
        .await;
    assert_eq!(completion, Value::Null);
}

/// Position on the (empty) line right after a section header — landing on
/// the header line itself would trigger section-header completions instead
/// of the section-body completions each test actually wants to exercise.
fn completion_position_in_body(content: &str, header_needle: &str) -> Value {
    completion_position_in_body_occurrence(content, header_needle, 0)
}

fn completion_position_in_body_occurrence(
    content: &str,
    header_needle: &str,
    occurrence: usize,
) -> Value {
    let header_line = content
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(header_needle))
        .nth(occurrence)
        .map(|(line, _)| line)
        .unwrap_or_else(|| {
            panic!("no occurrence {occurrence} of {header_needle:?} in:\n{content}")
        });
    json!({
        "textDocument": {"uri": "file:///test.gctf"},
        "position": {"line": (header_line + 1) as u32, "character": 0},
    })
}

fn completion_labels(result: &Value) -> Vec<String> {
    let items = result
        .as_array()
        .cloned()
        .or_else(|| result.get("items").and_then(|i| i.as_array()).cloned())
        .unwrap_or_default();
    items
        .iter()
        .filter_map(|i| i.get("label").and_then(|l| l.as_str()))
        .map(str::to_string)
        .collect()
}

#[tokio::test]
async fn asserts_completion_offers_a_builtin_plugin_over_real_dispatch() {
    let content = "--- ENDPOINT ---\ntest.Service/Method\n\n--- ASSERTS ---\n\n";
    let mut client = start_and_open(content).await;

    let result = client
        .request(
            "textDocument/completion",
            completion_position_in_body(content, "--- ASSERTS ---"),
        )
        .await;
    let labels = completion_labels(&result);
    assert!(
        labels.iter().any(|l| l == "@is_uuid(...)"),
        "expected @is_uuid(...) in ASSERTS completions, got: {labels:?}"
    );
}

/// Regression anchor for the exact bug class `lsp-ide` §4.1 found: the
/// underlying `get_section_key_completions(&SectionType::Bench)` function
/// had a passing unit test the whole time — only the `completion()`
/// dispatch's match arm was missing `SectionType::Bench`. This test would
/// have caught it; the unit test on the pure function could not.
#[tokio::test]
async fn bench_completion_offers_canonical_keys_over_real_dispatch() {
    let content = "--- BENCH ---\n\n--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n";
    let mut client = start_and_open(content).await;

    let result = client
        .request(
            "textDocument/completion",
            completion_position_in_body(content, "--- BENCH ---"),
        )
        .await;
    let labels = completion_labels(&result);
    assert!(
        labels.iter().any(|l| l.starts_with("concurrency")),
        "expected a 'concurrency' BENCH key completion over real dispatch, got: {labels:?}"
    );
}

#[tokio::test]
async fn json_key_completions_follow_section_type_and_logical_test() {
    let workspace = tempfile::tempdir().unwrap();
    let proto = workspace.path().join("service.proto");
    std::fs::write(
        &proto,
        r#"
syntax = "proto3";
package test;
message FirstRequest { string first_schema_key = 1; }
message FirstResponse { string first_schema_response_key = 1; }
message SecondRequest { string second_schema_key = 1; }
message SecondResponse { string second_schema_response_key = 1; }
service FirstService {
  rpc Call(FirstRequest) returns (FirstResponse);
}
service SecondService {
  rpc Call(SecondRequest) returns (SecondResponse);
}
"#,
    )
    .unwrap();
    let second_request = serde_json::json!({
        "second_request_key": 1,
        "odd\"$1}": 2,
    });
    let content = format!(
        "--- PROTO ---\nfiles: {}\n\n\
         --- OPTIONS ---\nprotocol: connectrpc\n\n\
         --- ENDPOINT ---\ntest.FirstService/Call\n\n\
         --- REQUEST ---\n{{\"first_request_key\": 1}}\n\n\
         --- RESPONSE ---\n{{\"first_response_key\": 1}}\n\n\
         --- REQUEST ---\n\n\n\
         --- PROTO ---\nfiles: {}\n\n\
         --- OPTIONS ---\nprotocol: connectrpc\n\n\
         --- ENDPOINT ---\ntest.SecondService/Call\n\n\
         --- REQUEST ---\n{}\n\n\
         --- RESPONSE ---\n{{\"second_response_key\": 1}}\n\n\
         --- REQUEST ---\n{{}}\n\n\
         --- RESPONSE ---\n{{}}\n",
        proto.display(),
        proto.display(),
        second_request
    );
    let mut client = start_and_open(&content).await;

    let mut request_position =
        completion_position_in_body_occurrence(&content, "--- REQUEST ---", 3);
    assert_eq!(
        content
            .lines()
            .nth(request_position["position"]["line"].as_u64().unwrap() as usize),
        Some("{}")
    );
    request_position["position"]["character"] = json!(1);
    let request = client
        .request("textDocument/completion", request_position)
        .await;
    let request_labels = completion_labels(&request);
    assert!(
        request_labels
            .iter()
            .any(|label| label == "\"second_request_key\":"),
        "expected request key from the same logical test, got: {request_labels:?}"
    );
    assert!(
        request_labels
            .iter()
            .any(|label| label == "second_schema_key"),
        "expected schema field from the endpoint under the cursor, got: {request_labels:?}"
    );
    assert!(
        !request_labels.iter().any(|label| {
            label == "\"first_request_key\":"
                || label == "\"second_response_key\":"
                || label == "first_schema_key"
        }),
        "request completion leaked another section or logical test: {request_labels:?}"
    );
    let dangerous_key = request
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == r#""odd\"$1}":"#)
        .unwrap_or_else(|| panic!("JSON key should be a completion item: {request_labels:?}"));
    assert_eq!(dangerous_key["insertText"], r#""odd\\"\$1\}": $1"#);

    let mut response_position =
        completion_position_in_body_occurrence(&content, "--- RESPONSE ---", 2);
    response_position["position"]["character"] = json!(1);
    let response = client
        .request("textDocument/completion", response_position)
        .await;
    let response_labels = completion_labels(&response);
    assert!(
        response_labels
            .iter()
            .any(|label| label == "\"second_response_key\":"),
        "expected response key from the same logical test, got: {response_labels:?}"
    );
    assert!(
        response_labels
            .iter()
            .any(|label| label == "second_schema_response_key"),
        "expected response schema field from the endpoint under the cursor, got: {response_labels:?}"
    );
    assert!(
        !response_labels.iter().any(|label| {
            label == "\"first_response_key\":"
                || label == "\"second_request_key\":"
                || label == "first_schema_response_key"
        }),
        "response completion leaked another section or logical test: {response_labels:?}"
    );
}

#[tokio::test]
async fn hover_resolves_a_plugin_call_over_real_dispatch() {
    let content = "--- ENDPOINT ---\ntest.Service/Method\n\n--- ASSERTS ---\n@is_uuid(.id)\n";
    let mut client = start_and_open(content).await;

    let line = content
        .lines()
        .position(|l| l.contains("@is_uuid"))
        .unwrap() as u32;
    let result = client
        .request(
            "textDocument/hover",
            json!({
                "textDocument": {"uri": "file:///test.gctf"},
                "position": {"line": line, "character": 2},
            }),
        )
        .await;
    assert!(!result.is_null(), "expected hover content for @is_uuid");
    let text = result.to_string();
    assert!(
        text.to_lowercase().contains("uuid"),
        "hover content should mention uuid: {text}"
    );
}

#[tokio::test]
async fn code_action_offers_a_quick_fix_for_deprecated_retry_delay_spelling_over_real_dispatch() {
    let content = "--- OPTIONS ---\nretry-delay: 0.3\n\n--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n";
    let mut client = start_and_open(content).await;

    let diagnostics = client
        .wait_for_notification("textDocument/publishDiagnostics")
        .await;
    let diag = diagnostics["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == json!("DEPRECATED_KEY_SPELLING"))
        .unwrap_or_else(|| panic!("no DEPRECATED_KEY_SPELLING diagnostic in {diagnostics}"))
        .clone();

    let result = client
        .request(
            "textDocument/codeAction",
            json!({
                "textDocument": {"uri": "file:///test.gctf"},
                "range": diag["range"],
                "context": {"diagnostics": [diag]},
            }),
        )
        .await;
    let actions = result.as_array().cloned().unwrap_or_default();
    assert!(
        actions
            .iter()
            .any(|a| a["title"].as_str().unwrap_or("").contains("retry_delay")),
        "expected a retry_delay quick-fix action over real dispatch, got: {actions:?}"
    );
}

#[tokio::test]
async fn initialize_advertises_ide_commands() {
    let client = start_and_open("--- ENDPOINT ---\ntest.Service/Method\n").await;
    let commands = client.initialize_result["capabilities"]["executeCommandProvider"]["commands"]
        .as_array()
        .expect("LSP should advertise executable IDE commands");
    assert!(
        client.initialize_result["capabilities"]["codeActionProvider"].is_object()
            || client.initialize_result["capabilities"]["codeActionProvider"] == json!(true),
        "LSP should advertise Code Actions"
    );

    for command in [
        "grpctestify.run",
        "grpctestify.check",
        "grpctestify.inspect",
    ] {
        assert!(
            commands.iter().any(|value| value == command),
            "expected advertised command {command}"
        );
    }
}

#[tokio::test]
async fn code_actions_expose_current_file_operations_over_the_lsp_command_contract() {
    let mut client = start_and_open("--- ENDPOINT ---\ntest.Service/Method\n").await;
    let dir = tempfile::tempdir().unwrap();
    for extension in ["gctf", "httf", "apif"] {
        let path = dir.path().join(format!("test.{extension}"));
        let uri = url::Url::from_file_path(&path).unwrap();
        let actions = client
            .request(
                "textDocument/codeAction",
                json!({
                    "textDocument": {"uri": uri.as_str()},
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 1, "character": 0}},
                    "context": {"diagnostics": []},
                }),
            )
            .await;
        let actions = actions.as_array().expect("Code Actions should be returned");

        for (command, title) in [
            ("grpctestify.run", "Run"),
            ("grpctestify.check", "Check"),
            ("grpctestify.fmt", "Format"),
            ("grpctestify.inspect", "Inspect"),
            ("grpctestify.explain", "Explain"),
        ] {
            let action = actions
                .iter()
                .find(|action| action["command"] == command)
                .unwrap_or_else(|| panic!("missing {command} Code Action: {actions:?}"));
            assert!(action["title"].as_str().unwrap_or_default().contains(title));
            assert_eq!(
                action["arguments"],
                json!([path.to_string_lossy().as_ref()])
            );
        }
    }

    for uri in ["untitled:test.gctf", "file:///test.txt"] {
        let unsupported = client
            .request(
                "textDocument/codeAction",
                json!({
                    "textDocument": {"uri": uri},
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 1, "character": 0}},
                    "context": {"diagnostics": []},
                }),
            )
            .await;
        assert!(
            unsupported.as_array().is_none_or(Vec::is_empty),
            "unsupported document URI should not expose file operations: {unsupported:?}"
        );
    }
}

#[tokio::test]
async fn execute_command_rejects_unknown_ide_commands() {
    let mut client = start_and_open("--- ENDPOINT ---\ntest.Service/Method\n").await;
    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({"command": "grpctestify.unknown", "arguments": []}),
        )
        .await;

    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Unsupported gRPCTestify command"),
        "unexpected executeCommand response: {response}"
    );
}

#[tokio::test]
async fn check_command_returns_structured_result_and_progress() {
    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": env!("CARGO_BIN_EXE_grpctestify")}),
    )
    .await;
    let fixture = format!(
        "{}/tests/data/gctf/valid_simple.gctf",
        env!("CARGO_MANIFEST_DIR")
    );
    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({
                "command": "grpctestify.check",
                "arguments": [fixture, "--format", "json"],
            }),
        )
        .await;

    if !client.notifications.iter().any(|message| {
        message["method"] == "$/progress" && message["params"]["value"]["kind"] == "end"
    }) {
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                let message = client.read_message().await;
                let ended = message["method"] == "$/progress"
                    && message["params"]["value"]["kind"] == "end";
                client.notifications.push(message);
                if ended {
                    break;
                }
            }
        })
        .await
        .expect("expected progress end notification");
    }

    assert!(
        response.get("error").is_none(),
        "unexpected error: {response}"
    );
    assert_eq!(response["result"]["status"], "ok", "{response}");
    assert_eq!(response["result"]["exitCode"], 0);
    assert!(
        client.notifications.iter().any(|message| {
            message["method"] == "$/progress" && message["params"]["value"]["kind"] == "begin"
        }),
        "expected progress begin notification"
    );
    assert!(
        client.notifications.iter().any(|message| {
            message["method"] == "$/progress" && message["params"]["value"]["kind"] == "end"
        }),
        "expected progress end notification"
    );
    let progress_tokens: Vec<_> = client
        .notifications
        .iter()
        .filter(|message| message["method"] == "$/progress")
        .map(|message| message["params"]["token"].clone())
        .collect();
    assert_eq!(progress_tokens.len(), 2);
    assert_eq!(progress_tokens[0], progress_tokens[1]);
}

#[tokio::test]
async fn file_commands_use_application_workflows_without_a_cli_binary() {
    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": "/missing/grpctestify"}),
    )
    .await;
    let fixture = format!(
        "{}/tests/data/gctf/valid_simple.gctf",
        env!("CARGO_MANIFEST_DIR")
    );
    for (command, arguments) in [
        (
            "grpctestify.check",
            vec![fixture.clone(), "--format".to_string(), "json".to_string()],
        ),
        ("grpctestify.fmt", vec![fixture.clone()]),
        ("grpctestify.inspect", vec![fixture.clone()]),
        ("grpctestify.explain", vec![fixture.clone()]),
    ] {
        let response = client
            .request_message(
                "workspace/executeCommand",
                json!({"command": command, "arguments": arguments}),
            )
            .await;
        assert!(response.get("error").is_none(), "{command}: {response}");
        let result = &response["result"];
        assert_eq!(result["status"], "ok", "{command}: {result}");
        assert_eq!(result["exitCode"], 0, "{command}: {result}");
        assert!(result["stderr"].as_str().is_some_and(str::is_empty));
        assert!(result["durationMs"].is_number());
        if command == "grpctestify.fmt" {
            assert!(
                result["stdout"]
                    .as_str()
                    .is_some_and(|text| text.contains("--- ENDPOINT ---"))
            );
        } else {
            assert!(
                serde_json::from_str::<Value>(result["stdout"].as_str().unwrap()).is_ok(),
                "{command} should return its structured application result: {result}"
            );
        }
    }
}

#[tokio::test]
async fn reflect_command_uses_the_grpc_client_without_a_cli_binary() {
    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": "/missing/grpctestify"}),
    )
    .await;
    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({
                "command": "grpctestify.reflect",
                "arguments": ["--address", "127.0.0.1:1", "--plaintext"],
            }),
        )
        .await;

    assert!(response.get("error").is_none(), "{response}");
    assert_eq!(response["result"]["status"], "error", "{response}");
    assert!(
        response["result"]["stderr"]
            .as_str()
            .is_some_and(|stderr| stderr.contains("127.0.0.1:1")),
        "{response}"
    );
}

#[tokio::test]
async fn execute_command_uses_client_integer_token_for_progress() {
    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": env!("CARGO_BIN_EXE_grpctestify")}),
    )
    .await;
    let fixture = format!(
        "{}/tests/data/gctf/valid_simple.gctf",
        env!("CARGO_MANIFEST_DIR")
    );
    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({
                "command": "grpctestify.check",
                "arguments": [fixture, "--format", "json"],
                "workDoneToken": 42,
            }),
        )
        .await;

    assert!(response.get("error").is_none(), "{response}");
    client.wait_for_progress_end(json!(42)).await;
    let progress_tokens: Vec<_> = client
        .notifications
        .iter()
        .filter(|message| message["method"] == "$/progress")
        .map(|message| message["params"]["token"].clone())
        .collect();
    assert_eq!(progress_tokens, vec![json!(42), json!(42)]);
}

#[tokio::test]
async fn run_without_work_done_token_correlates_progress_and_events() {
    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": env!("CARGO_BIN_EXE_grpctestify")}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("single.gctf");
    std::fs::write(
        &fixture,
        "--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n",
    )
    .unwrap();

    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({
                "command": "grpctestify.run",
                "arguments": [fixture.to_string_lossy(), "--dry-run"],
            }),
        )
        .await;

    assert!(
        response.get("error").is_none(),
        "unexpected error: {response}"
    );
    assert_eq!(response["result"]["status"], "ok", "{response}");
    assert_eq!(
        response["result"]["testResults"]["total"], 1,
        "the generated run ID must not become an extra CLI path"
    );
    let progress_tokens: Vec<_> = client
        .notifications
        .iter()
        .filter(|message| message["method"] == "$/progress")
        .map(|message| message["params"]["token"].clone())
        .collect();
    assert!(
        progress_tokens.len() >= 3,
        "expected begin/report/end progress"
    );
    let run_id = &progress_tokens[0];
    assert!(
        run_id
            .as_str()
            .is_some_and(|id| id.starts_with("grpctestify-")),
        "expected server-generated string token, got {run_id}"
    );
    assert!(
        progress_tokens.iter().all(|token| token == run_id),
        "all work-done progress must share the fallback token: {progress_tokens:?}"
    );
    let progress_kinds: Vec<_> = client
        .notifications
        .iter()
        .filter(|message| message["method"] == "$/progress")
        .map(|message| message["params"]["value"]["kind"].as_str().unwrap())
        .collect();
    assert!(progress_kinds.len() >= 3);
    assert_eq!(progress_kinds.first(), Some(&"begin"));
    assert_eq!(progress_kinds.last(), Some(&"end"));
    assert!(
        progress_kinds[1..progress_kinds.len() - 1]
            .iter()
            .all(|kind| *kind == "report")
    );
    assert!(client.notifications.iter().any(|message| {
        message["method"] == "$/progress" && message["params"]["value"]["kind"] == "begin"
    }));
    assert!(client.notifications.iter().any(|message| {
        message["method"] == "$/progress" && message["params"]["value"]["kind"] == "end"
    }));
    let events: Vec<_> = client
        .notifications
        .iter()
        .filter(|message| message["method"] == "grpctestify/testRunEvent")
        .collect();
    assert_eq!(events.len(), 2, "expected one start and finish event");
    assert!(
        events
            .iter()
            .all(|message| &message["params"]["runId"] == run_id),
        "lifecycle notifications must share the fallback token: {events:?}"
    );
}

#[tokio::test]
async fn run_rejects_cli_options_outside_the_ide_mode_allowlist() {
    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": env!("CARGO_BIN_EXE_grpctestify")}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("without-endpoint.httf");
    std::fs::write(&fixture, "--- REQUEST ---\n{}\n").unwrap();

    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({
                "command": "grpctestify.run",
                "arguments": [fixture.to_string_lossy(), "--timeout", "1"],
            }),
        )
        .await;

    assert!(
        response.get("error").is_none(),
        "unsupported IDE mode should use the command's structured error result: {response}"
    );
    assert_eq!(
        response["result"]["status"], "error",
        "LSP must reject general CLI options rather than forwarding argv: {response}"
    );
    assert!(
        response["result"]["stderr"]
            .as_str()
            .is_some_and(|stderr| stderr.contains("--timeout")),
        "rejection should identify the unsupported option: {response}"
    );
}

#[tokio::test]
async fn run_preserves_httf_missing_endpoint_errors() {
    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": env!("CARGO_BIN_EXE_grpctestify")}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("without-endpoint.httf");
    std::fs::write(&fixture, "--- REQUEST ---\n{}\n").unwrap();

    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({
                "command": "grpctestify.run",
                "arguments": [fixture.to_string_lossy(), "--dry-run"],
            }),
        )
        .await;

    assert!(response.get("error").is_none(), "{response}");
    let result = &response["result"];
    assert_eq!(result["status"], "failed", "{result}");
    assert_eq!(result["exitCode"], 1, "{result}");
    assert!(
        result["stderr"].as_str().is_some_and(str::is_empty),
        "{result}"
    );
    let results: Value = serde_json::from_str(result["stdout"].as_str().unwrap()).unwrap();
    assert_eq!(results["total"], 1, "{results}");
    assert_eq!(response["result"]["testResults"], results);
    assert!(
        serde_json::to_string(&results)
            .unwrap()
            .contains("ENDPOINT"),
        "{results}"
    );
}

#[tokio::test]
async fn run_preserves_selected_paths_and_supported_ide_modes() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.gctf");
    let second = dir.path().join("second.gctf");
    let fixture =
        "--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n";
    std::fs::write(&first, fixture).unwrap();
    std::fs::write(&second, fixture).unwrap();

    let modes = vec![
        vec!["--stream"],
        vec!["--verbose"],
        vec!["--coverage", "--coverage-format", "json"],
    ];
    for mode in modes {
        let mut client = start_and_open_with_options(
            "--- ENDPOINT ---\ntest.Service/Method\n",
            json!({"grpctestifyPath": env!("CARGO_BIN_EXE_grpctestify")}),
        )
        .await;
        let mut arguments = vec![
            first.to_string_lossy().into_owned(),
            second.to_string_lossy().into_owned(),
            "--dry-run".to_string(),
        ];
        arguments.extend(mode.into_iter().map(str::to_string));

        let response = client
            .request_message(
                "workspace/executeCommand",
                json!({
                    "command": "grpctestify.run",
                    "arguments": arguments,
                }),
            )
            .await;

        assert!(
            response.get("error").is_none(),
            "supported IDE mode should run: {response}"
        );
        assert_eq!(
            response["result"]["status"], "ok",
            "selected paths and supported mode should be preserved: {response}"
        );
        let results: Value =
            serde_json::from_str(response["result"]["stdout"].as_str().unwrap()).unwrap();
        assert_eq!(
            results["total"], 2,
            "both selected files must run: {results}"
        );
        assert_eq!(response["result"]["testResults"], results);
        if arguments.iter().any(|arg| arg == "--coverage") {
            assert!(response["result"]["coverage"]["files"].is_array());
            assert!(response["result"]["coverage"]["summary"]["total"].is_number());
        } else {
            assert!(response["result"].get("coverage").is_none());
        }
    }
}

#[tokio::test]
async fn run_streams_dataset_rows_and_directory_fixtures_with_coverage_and_debug() {
    let dir = tempfile::tempdir().unwrap();
    let fixture =
        "--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n";
    std::fs::write(dir.path().join("_setup.gctf"), fixture).unwrap();
    std::fs::write(dir.path().join("_teardown.gctf"), fixture).unwrap();
    std::fs::write(
        dir.path().join("dataset.gctf"),
        "--- ENDPOINT ---\ntest.Service/Method\n\n--- DATASET ---\n- id: secret-one\n- id: secret-two\n\n--- REQUEST ---\n{\"id\":\"{{dataset.id}}\"}\n\n--- RESPONSE ---\n{}\n",
    )
    .unwrap();
    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": env!("CARGO_BIN_EXE_grpctestify")}),
    )
    .await;
    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({
                "command": "grpctestify.run",
                "arguments": [
                    dir.path().to_string_lossy(), "--dry-run", "--stream", "--verbose",
                    "--coverage", "--coverage-format", "json"
                ],
                "workDoneToken": 42,
            }),
        )
        .await;
    assert!(response.get("error").is_none(), "{response}");
    assert_eq!(response["result"]["status"], "ok", "{response}");
    let results: Value =
        serde_json::from_str(response["result"]["stdout"].as_str().unwrap()).unwrap();
    assert_eq!(results["total"], 4, "{results}");
    assert_eq!(results["passed"], 4, "{results}");
    assert_eq!(response["result"]["testResults"], results);
    assert!(response["result"]["coverage"]["files"].is_array());
    assert!(response["result"]["coverage"]["summary"]["total"].is_number());
    let events: Vec<_> = client
        .notifications
        .iter()
        .filter(|message| message["method"] == "grpctestify/testRunEvent")
        .map(|message| &message["params"])
        .collect();
    assert_eq!(
        events.len(),
        4,
        "only dataset rows need lifecycle events: {events:?}"
    );
    let starts: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "started")
        .collect();
    assert_eq!(starts.len(), 2);
    assert!(starts.iter().all(|event| {
        event["testId"].is_string()
            && event["sourceUri"].is_string()
            && event["label"].is_string()
            && event["index"].is_number()
            && event["total"].is_number()
            && event.get("test").is_none()
    }));
    assert_eq!(
        starts
            .iter()
            .map(|event| event["index"].as_u64())
            .collect::<Vec<_>>(),
        vec![Some(1), Some(2)]
    );
    assert!(starts.iter().all(|event| event["total"] == 2));
    assert_eq!(
        events
            .iter()
            .filter(|event| event["event"] == "finished")
            .count(),
        2
    );
    assert!(
        events
            .iter()
            .filter(|event| event["event"] == "finished")
            .all(|event| {
                event["testId"].is_string()
                    && event["sourceUri"].is_string()
                    && event["label"].is_string()
                    && event["status"].is_string()
                    && event["durationMs"].is_number()
                    && event.get("test").is_none()
            })
    );
    assert!(events.iter().all(|event| event["runId"] == 42));
    for name in ["_setup.gctf", "_teardown.gctf"] {
        assert!(events.iter().all(|event| event["label"] != name));
        assert!(
            results["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["name"].as_str().unwrap().ends_with(name))
        );
    }
    let serialized = serde_json::to_string(&events).unwrap();
    assert!(!serialized.contains("secret-one") && !serialized.contains("secret-two"));
}

#[tokio::test]
async fn run_keeps_stdio_json_rpc_framed_for_each_ide_mode() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("single.gctf");
    std::fs::write(
        &fixture,
        "--- ENDPOINT ---\ntest.Service/Method\n\n--- REQUEST ---\n{}\n\n--- RESPONSE ---\n{}\n",
    )
    .unwrap();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_grpctestify"))
        .arg("lsp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let run = async {
        let mut requests = vec![(
            1,
            "initialize",
            json!({"processId": null, "rootUri": null, "capabilities": {}}),
        )];
        for (id, mode) in [
            (2, vec!["--stream"]),
            (3, vec!["--verbose"]),
            (4, vec!["--coverage", "--coverage-format", "json"]),
        ] {
            let mut arguments = vec![
                fixture.to_string_lossy().into_owned(),
                "--dry-run".to_string(),
            ];
            arguments.extend(mode.into_iter().map(str::to_string));
            requests.push((
                id,
                "workspace/executeCommand",
                json!({
                    "command": "grpctestify.run",
                    "arguments": arguments
                }),
            ));
        }
        for (id, method, params) in requests {
            let body = serde_json::to_vec(&json!({
                "jsonrpc": "2.0", "id": id, "method": method, "params": params
            }))
            .unwrap();
            stdin
                .write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
                .await
                .unwrap();
            stdin.write_all(&body).await.unwrap();
            loop {
                let mut header = Vec::new();
                loop {
                    let mut byte = [0];
                    stdout.read_exact(&mut byte).await.unwrap();
                    header.push(byte[0]);
                    if header.ends_with(b"\r\n\r\n") {
                        break;
                    }
                    assert!(header.len() < 256, "unframed LSP stdout: {header:?}");
                }
                let header = String::from_utf8(header).unwrap();
                let length = header
                    .lines()
                    .find_map(|line| line.strip_prefix("Content-Length: "))
                    .and_then(|length| length.trim().parse::<usize>().ok())
                    .unwrap_or_else(|| panic!("unframed LSP stdout: {header:?}"));
                let mut payload = vec![0; length];
                stdout.read_exact(&mut payload).await.unwrap();
                let message: Value = serde_json::from_slice(&payload).unwrap();
                if message["id"] == id {
                    assert!(message.get("error").is_none(), "{message}");
                    if id != 1 {
                        let results: Value =
                            serde_json::from_str(message["result"]["stdout"].as_str().unwrap())
                                .unwrap();
                        assert_eq!(message["result"]["testResults"], results);
                        if id == 4 {
                            assert!(message["result"]["coverage"]["files"].is_array());
                            assert!(message["result"]["coverage"]["summary"]["total"].is_number());
                        } else {
                            assert!(message["result"].get("coverage").is_none());
                        }
                    }
                    break;
                }
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), run)
        .await
        .unwrap();
}

#[tokio::test]
async fn run_notifications_use_client_token_and_hide_dataset_values() {
    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": env!("CARGO_BIN_EXE_grpctestify")}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("dataset.gctf");
    std::fs::write(
        &fixture,
        "--- ENDPOINT ---\ntest.Service/Method\n\n--- DATASET ---\n- id: secret-one\n- id: secret-two\n\n--- REQUEST ---\n{\"id\":\"{{dataset.id}}\"}\n\n--- RESPONSE ---\n{}\n",
    )
    .unwrap();

    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({
                "command": "grpctestify.run",
                "arguments": [fixture.to_string_lossy(), "--dry-run"],
                "workDoneToken": "ide-run-42",
            }),
        )
        .await;

    assert!(
        response.get("error").is_none(),
        "unexpected executeCommand error: {response}"
    );
    let events: Vec<_> = client
        .notifications
        .iter()
        .filter(|message| message["method"] == "grpctestify/testRunEvent")
        .collect();
    assert_eq!(
        events.len(),
        4,
        "expected start and finish for each row: {:?}",
        client.notifications
    );
    assert_eq!(
        events
            .iter()
            .filter(|message| message["params"]["event"] == "started")
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|message| message["params"]["event"] == "finished")
            .count(),
        2
    );
    assert!(events.iter().any(|message| {
        message["params"]["testId"]
            .as_str()
            .is_some_and(|id| id.ends_with("#row=0"))
            && message["params"]["label"] == "row 1"
    }));
    assert!(events.iter().any(|message| {
        message["params"]["testId"]
            .as_str()
            .is_some_and(|id| id.ends_with("#row=1"))
            && message["params"]["label"] == "row 2"
    }));
    assert!(client.notifications.iter().any(|message| {
        message["method"] == "$/progress"
            && message["params"]["token"] == "ide-run-42"
            && message["params"]["value"]["kind"] == "begin"
    }));
    assert!(client.notifications.iter().any(|message| {
        message["method"] == "$/progress"
            && message["params"]["token"] == "ide-run-42"
            && message["params"]["value"]["kind"] == "report"
    }));
    assert!(
        events
            .iter()
            .all(|message| message["params"]["runId"] == "ide-run-42")
    );
    assert!(events.iter().all(|message| {
        let params = &message["params"];
        params.is_object()
            && params["event"].is_string()
            && params["runId"] == "ide-run-42"
            && params["testId"].is_string()
            && params["sourceUri"].is_string()
            && params.get("payload").is_none()
    }));
    let serialized = serde_json::to_string(&events).unwrap();
    assert!(!serialized.contains("secret-one"));
    assert!(!serialized.contains("secret-two"));

    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({
                "command": "grpctestify.run",
                "arguments": [fixture.to_string_lossy(), "--dry-run"],
                "workDoneToken": 42,
            }),
        )
        .await;
    assert!(response.get("error").is_none(), "{response}");
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client.wait_for_progress_end(json!(42)),
    )
    .await
    .expect("work-done progress end notification");
    let integer_progress: Vec<_> = client
        .notifications
        .iter()
        .filter(|message| {
            message["method"] == "$/progress" && message["params"]["token"].as_i64() == Some(42)
        })
        .map(|message| message["params"]["value"]["kind"].as_str().unwrap())
        .collect();
    assert!(integer_progress.len() >= 3);
    assert_eq!(integer_progress.first(), Some(&"begin"));
    assert_eq!(integer_progress.last(), Some(&"end"));
    assert!(
        integer_progress[1..integer_progress.len() - 1]
            .iter()
            .all(|kind| *kind == "report")
    );
    let integer_events: Vec<_> = client
        .notifications
        .iter()
        .filter(|message| {
            message["method"] == "grpctestify/testRunEvent"
                && message["params"]["runId"].as_i64() == Some(42)
        })
        .collect();
    assert_eq!(integer_events.len(), 4);
    assert!(integer_events.iter().all(|message| {
        message["params"]["runId"].as_i64() == Some(42)
            && message["params"]["event"].is_string()
            && message["params"].get("payload").is_none()
    }));
}

#[tokio::test]
async fn run_delivers_events_beyond_the_bounded_channel_capacity() {
    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": env!("CARGO_BIN_EXE_grpctestify")}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("dataset.gctf");
    let rows = (0..40)
        .map(|index| format!("- id: row-{index}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(
        &fixture,
        format!(
            "--- ENDPOINT ---\ntest.Service/Method\n\n--- DATASET ---\n{rows}\n\n--- REQUEST ---\n{{\"id\":\"{{{{dataset.id}}}}\"}}\n\n--- RESPONSE ---\n{{}}\n"
        ),
    )
    .unwrap();

    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({
                "command": "grpctestify.run",
                "arguments": [fixture.to_string_lossy(), "--dry-run"],
                "workDoneToken": "bounded-events",
            }),
        )
        .await;
    assert!(response.get("error").is_none(), "{response}");
    assert_eq!(response["result"]["status"], "ok", "{response}");
    let events: Vec<_> = client
        .notifications
        .iter()
        .filter(|message| message["method"] == "grpctestify/testRunEvent")
        .collect();
    assert_eq!(events.len(), 80, "{events:?}");
}

#[tokio::test]
async fn run_cancellation_drops_the_in_flight_http_request() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
    let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = accepted_tx.send(());
        let mut byte = [0];
        while socket.read(&mut byte).await.unwrap_or(0) != 0 {}
        let _ = closed_tx.send(());
    });

    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": env!("CARGO_BIN_EXE_grpctestify")}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("slow.httf");
    std::fs::write(
        &fixture,
        format!(
            "--- ADDRESS ---\nhttp://{address}\n\n--- ENDPOINT ---\nGET /slow\n\n--- ASSERTS ---\n@status() == 200\n"
        ),
    )
    .unwrap();
    let request_id = 900;
    client
        .write_message(&json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": "workspace/executeCommand",
            "params": {
                "command": "grpctestify.run",
                "arguments": [fixture.to_string_lossy()],
                "workDoneToken": "cancel-run",
            },
        }))
        .await;
    tokio::time::timeout(std::time::Duration::from_secs(5), accepted_rx)
        .await
        .unwrap()
        .unwrap();
    client.wait_for_notification("$/progress").await;
    client
        .notify("$/cancelRequest", json!({"id": request_id}))
        .await;

    let (response, progress_ended) =
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut response = None;
            let mut progress_ended = false;
            while response.is_none() || !progress_ended {
                let message = client.read_message().await;
                if message.get("id") == Some(&json!(request_id)) {
                    response = Some(message.clone());
                }
                if message["method"] == "$/progress"
                    && message["params"]["token"] == "cancel-run"
                    && message["params"]["value"]["kind"] == "end"
                {
                    progress_ended = true;
                }
            }
            (response.unwrap(), progress_ended)
        })
        .await
        .unwrap();
    assert_eq!(response["error"]["code"], -32800, "{response}");
    assert!(
        progress_ended,
        "canceled run must end its work-done progress"
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), closed_rx)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn health_command_reports_the_configured_server_without_cli_arguments() {
    let mut client = start_and_open_with_options(
        "--- ENDPOINT ---\ntest.Service/Method\n",
        json!({"grpctestifyPath": env!("CARGO_BIN_EXE_grpctestify")}),
    )
    .await;
    let response = client
        .request_message(
            "workspace/executeCommand",
            json!({"command": "grpctestify.health", "arguments": []}),
        )
        .await;

    assert!(
        response.get("error").is_none(),
        "unexpected error: {response}"
    );
    assert_eq!(response["result"]["status"], "ok", "{response}");
    assert_eq!(response["result"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(
        response["result"]["commands"]
            .as_array()
            .is_some_and(|commands| commands
                .iter()
                .any(|command| command == "grpctestify.check")),
        "health response should report advertised IDE commands: {response}"
    );
}
