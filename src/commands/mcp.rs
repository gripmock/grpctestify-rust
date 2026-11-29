use std::{
    path::{Component, Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use rmcp::{
    ServiceExt,
    handler::server::wrapper::{Json, Parameters},
    tool, tool_router,
    transport::io::stdio,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

use crate::{
    application::{
        call::{CallInput, CallOutcome, CallProtocol, GrpcCallOptions},
        target_policy::TargetPolicy,
        test_workflow,
        workspace::write_test_file,
    },
    cli::args::McpArgs,
    grpc::{CompressionMode, ProtoConfig, TlsConfig, WireProtocol},
};

#[derive(Clone)]
struct McpServer {
    workspace: PathBuf,
    target_policy: TargetPolicy,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct TestFileInput {
    path: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct WriteTestInput {
    path: String,
    content: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct RunTestInput {
    path: String,
    #[serde(default)]
    address: Option<String>,
    #[serde(default = "default_timeout_seconds")]
    timeout_seconds: u64,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct HttpCallInput {
    url: String,
    method: String,
    #[serde(default)]
    headers: HashMap<String, String>,
    body: Option<Value>,
    #[serde(default = "default_timeout_seconds")]
    timeout_seconds: u64,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct GrpcCallInput {
    address: String,
    service: String,
    method: String,
    requests: Vec<Value>,
    #[serde(default = "default_grpc_protocol")]
    protocol: String,
    #[serde(default)]
    authority: Option<String>,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default = "default_timeout_seconds")]
    timeout_seconds: u64,
    #[serde(default)]
    tls: Option<GrpcTlsInput>,
    #[serde(default)]
    proto_files: Vec<String>,
    #[serde(default)]
    import_paths: Vec<String>,
    #[serde(default)]
    descriptor_set: Option<String>,
    #[serde(default)]
    descriptor_set_base64: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct GrpcTlsInput {
    #[serde(default)]
    ca_cert: Option<String>,
    #[serde(default)]
    client_cert: Option<String>,
    #[serde(default)]
    client_key: Option<String>,
    #[serde(default)]
    server_name: Option<String>,
    #[serde(default)]
    insecure_skip_verify: bool,
}

fn default_timeout_seconds() -> u64 {
    30
}

const MAX_SERIALIZED_RESULT_BYTES: usize = 1024 * 1024;

#[tool_router(server_handler)]
impl McpServer {
    #[tool(
        name = "write_test",
        description = "Create a test file in the workspace without replacing existing files"
    )]
    async fn write_test(&self, Parameters(input): Parameters<WriteTestInput>) -> Json<Value> {
        let result = write_test_file(
            &self.workspace,
            Path::new(&input.path),
            &input.content,
            false,
        )
        .map(|path| json!({ "path": path }));
        response(result)
    }

    #[tool(
        name = "validate_test",
        description = "Validate a .gctf, .httf, or .apif test file in the workspace"
    )]
    async fn validate_test(&self, Parameters(input): Parameters<TestFileInput>) -> Json<Value> {
        let result =
            read_test_source(&self.workspace, &input.path).and_then(|(source, file_name)| {
                test_workflow::validate_test(&source, &file_name)
                    .map(|diagnostics| json!({ "path": file_name, "diagnostics": diagnostics }))
            });
        response(result)
    }

    #[tool(
        name = "format_test",
        description = "Format a test file in the workspace without writing changes"
    )]
    async fn format_test(&self, Parameters(input): Parameters<TestFileInput>) -> Json<Value> {
        let result =
            read_test_source(&self.workspace, &input.path).and_then(|(source, file_name)| {
                test_workflow::format_test(&source, &file_name)
                    .map(|content| json!({ "path": file_name, "content": content }))
            });
        response(result)
    }

    #[tool(
        name = "check_test",
        description = "Check a test file and return diagnostics and structure"
    )]
    async fn check_test(&self, Parameters(input): Parameters<TestFileInput>) -> Json<Value> {
        let result =
            read_test_source(&self.workspace, &input.path).and_then(|(source, file_name)| {
                test_workflow::check_content(&source, &file_name)
                    .map(|report| json!({ "path": file_name, "report": report }))
            });
        response(result)
    }

    #[tool(name = "run_test", description = "Run a test file in the workspace")]
    async fn run_test(
        &self,
        Parameters(input): Parameters<RunTestInput>,
        context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> Json<Value> {
        let result = match read_test_source(&self.workspace, &input.path) {
            Ok((source, file_name)) => {
                tokio::select! {
                    _ = context.ct.cancelled() => {
                        return response(Ok(json!({ "cancelled": true })));
                    }
                    result = test_workflow::run_test(test_workflow::TestRunInput {
                        source,
                        file_name: file_name.clone(),
                        address: input.address,
                        timeout: Duration::from_secs(input.timeout_seconds),
                        target_policy: Some(self.target_policy.clone()),
                    }) => result.map(|result| {
                        let status = match result.status {
                            crate::execution::runner::TestExecutionStatus::Pass => {
                                json!({ "passed": true })
                            }
                            crate::execution::runner::TestExecutionStatus::Fail(message) => {
                                json!({ "passed": false, "message": message })
                            }
                        };
                        json!({
                            "path": file_name,
                            "status": status,
                            "call_duration_ms": result.call_duration_ms,
                            "http_status": result.http_status,
                            "grpc_status": result.grpc_status,
                            "assertions": format!("{:?}", result.assertions),
                            "steps": result.steps,
                        })
                    })
                }
            }
            Err(error) => Err(error),
        };
        response(result)
    }

    #[tool(
        name = "http_call",
        description = "Make a bounded HTTP request to an explicit target"
    )]
    async fn http_call(
        &self,
        Parameters(input): Parameters<HttpCallInput>,
        context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> Json<Value> {
        let call = CallInput {
            endpoint: input.url.clone(),
            address: Some(input.url),
            protocol: CallProtocol::Http {
                method: input.method,
            },
            headers: input.headers.into_iter().collect(),
            body: input.body,
            http_raw_body: None,
            http_raw_body_bytes: None,
            follow_redirects: false,
            grpc_options: None,
            network_policy: Some(self.target_policy.clone()),
            timeout: Duration::from_secs(input.timeout_seconds.max(1)),
        };
        response(Ok(execute_call_cancellable(call, context).await))
    }

    #[tool(
        name = "grpc_call",
        description = "Make a bounded gRPC request to an explicit target"
    )]
    async fn grpc_call(
        &self,
        Parameters(input): Parameters<GrpcCallInput>,
        context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> Json<Value> {
        let call = match grpc_call_input(&self.workspace, &self.target_policy, input) {
            Ok(call) => call,
            Err(error) => return response(Err(error)),
        };
        response(Ok(execute_call_cancellable(call, context).await))
    }

    #[tool(
        name = "inspect_test",
        description = "Inspect a test file's parsed structure and diagnostics"
    )]
    async fn inspect_test(&self, Parameters(input): Parameters<TestFileInput>) -> Json<Value> {
        let result =
            read_test_source(&self.workspace, &input.path).and_then(|(source, file_name)| {
                test_workflow::inspect_content(&source, &file_name)
                    .map(|report| json!({ "path": file_name, "report": report }))
            });
        response(result)
    }

    #[tool(
        name = "explain_test",
        description = "Explain a test file's execution plan"
    )]
    async fn explain_test(&self, Parameters(input): Parameters<TestFileInput>) -> Json<Value> {
        let result =
            read_test_source(&self.workspace, &input.path).map(|(source, file_name)| {
                json!({ "path": file_name, "explanation": test_workflow::explain_content(&source, &file_name) })
            });
        response(result)
    }
}

async fn execute_call_cancellable(
    call: CallInput,
    context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
) -> Value {
    tokio::select! {
        _ = context.ct.cancelled() => json!({
            "error": {
                "kind": "cancelled",
                "message": "request cancelled",
            }
        }),
        outcome = crate::application::call::execute_call(call) => call_outcome_json(outcome),
    }
}

fn default_grpc_protocol() -> String {
    "grpc".to_string()
}

fn grpc_call_input(
    workspace: &Path,
    target_policy: &TargetPolicy,
    input: GrpcCallInput,
) -> Result<CallInput> {
    let protocol = match input.protocol.as_str() {
        "grpc" => WireProtocol::Grpc,
        "grpc-web" => WireProtocol::GrpcWeb,
        "connectrpc" => WireProtocol::ConnectRpc,
        other => anyhow::bail!("unsupported gRPC protocol: {other}"),
    };
    let tls_config = input
        .tls
        .map(|tls| -> Result<TlsConfig> {
            Ok(TlsConfig {
                ca_cert_path: tls
                    .ca_cert
                    .map(|path| workspace_file(workspace, &path))
                    .transpose()?
                    .map(|path| path.to_string_lossy().into_owned()),
                client_cert_path: tls
                    .client_cert
                    .map(|path| workspace_file(workspace, &path))
                    .transpose()?
                    .map(|path| path.to_string_lossy().into_owned()),
                client_key_path: tls
                    .client_key
                    .map(|path| workspace_file(workspace, &path))
                    .transpose()?
                    .map(|path| path.to_string_lossy().into_owned()),
                server_name: tls.server_name,
                insecure_skip_verify: tls.insecure_skip_verify,
            })
        })
        .transpose()?;
    let files = input
        .proto_files
        .iter()
        .map(|path| workspace_file(workspace, path).map(|path| path.to_string_lossy().into_owned()))
        .collect::<Result<Vec<_>>>()?;
    let import_paths = input
        .import_paths
        .iter()
        .map(|path| {
            workspace_directory(workspace, path).map(|path| path.to_string_lossy().into_owned())
        })
        .collect::<Result<Vec<_>>>()?;
    if input.descriptor_set.is_some() && input.descriptor_set_base64.is_some() {
        anyhow::bail!("choose either descriptor_set or descriptor_set_base64");
    }
    let descriptor = input
        .descriptor_set
        .as_deref()
        .map(|path| workspace_file(workspace, path).map(|path| path.to_string_lossy().into_owned()))
        .transpose()?;
    let descriptor_set_bytes = input
        .descriptor_set_base64
        .as_deref()
        .map(|encoded| {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .context("invalid base64 descriptor set")
                .map(std::sync::Arc::<[u8]>::from)
        })
        .transpose()?;
    let options = GrpcCallOptions {
        protocol,
        authority: input.authority,
        tls_config,
        proto_config: (!files.is_empty()
            || !import_paths.is_empty()
            || descriptor.is_some()
            || descriptor_set_bytes.is_some())
        .then_some(ProtoConfig {
            files,
            import_paths,
            descriptor,
            descriptor_set_bytes,
        }),
        compression: CompressionMode::None,
        connection_id: 0,
        messages: input.requests,
    };
    let timeout = Duration::from_secs(input.timeout_seconds.max(1));
    Ok(CallInput {
        endpoint: format!("{}/{}", input.service, input.method),
        address: Some(input.address),
        protocol: CallProtocol::Grpc,
        headers: input.headers.into_iter().collect(),
        body: None,
        http_raw_body: None,
        http_raw_body_bytes: None,
        follow_redirects: false,
        grpc_options: Some(options),
        network_policy: Some(target_policy.clone()),
        timeout,
    })
}

fn workspace_file(workspace: &Path, path: &str) -> Result<PathBuf> {
    workspace_path(workspace, path, false)
}

fn workspace_directory(workspace: &Path, path: &str) -> Result<PathBuf> {
    workspace_path(workspace, path, true)
}

fn workspace_path(workspace: &Path, path: &str, directory: bool) -> Result<PathBuf> {
    let relative = Path::new(path);
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        anyhow::bail!("input path must be workspace-relative and contain no traversal components");
    }
    let root = dunce::canonicalize(workspace).context("failed to resolve workspace root")?;
    let resolved =
        dunce::canonicalize(root.join(relative)).context("failed to resolve workspace input")?;
    if !resolved.starts_with(&root)
        || (directory && !resolved.is_dir())
        || (!directory && !resolved.is_file())
    {
        anyhow::bail!("input path escapes the workspace or has the wrong file type");
    }
    Ok(resolved)
}

fn call_outcome_json(outcome: CallOutcome) -> Value {
    match outcome {
        CallOutcome::Http(result) => json!({
            "status": result.status,
            "headers": result.headers,
            "body": result.body,
            "duration_ms": result.duration_ms,
        }),
        CallOutcome::Grpc(result) => json!({
            "messages": result.messages,
            "status": result.status.map(|status| json!({
                "code": status.code,
                "message": status.message,
            })),
            "headers": result.headers,
            "trailers": result.trailers,
            "shape": result.shape,
            "duration_ms": result.duration_ms,
        }),
        CallOutcome::Failure(failure) => json!({
            "error": {
                "kind": format!("{:?}", failure.kind).to_ascii_lowercase(),
                "code": failure.code,
                "message": failure.message,
            }
        }),
    }
}

fn response(result: Result<Value>) -> Json<Value> {
    let value = match result {
        Ok(value) => json!({ "ok": true, "result": value }),
        Err(error) => json!({ "ok": false, "error": error.to_string() }),
    };
    if serde_json::to_vec(&value)
        .is_ok_and(|serialized| serialized.len() <= MAX_SERIALIZED_RESULT_BYTES)
    {
        Json(value)
    } else {
        Json(json!({
            "ok": true,
            "truncated": true,
            "result": { "message": "serialized result exceeded the 1 MiB limit" }
        }))
    }
}

fn read_test_source(workspace: &Path, relative_path: &str) -> Result<(String, String)> {
    let relative = Path::new(relative_path);
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        bail!("test path must be workspace-relative and contain no traversal components");
    }
    if !matches!(
        relative
            .extension()
            .and_then(|extension| extension.to_str()),
        Some("gctf" | "httf" | "apif")
    ) {
        bail!("test path must end in .gctf, .httf, or .apif");
    }

    let root = workspace
        .canonicalize()
        .context("failed to resolve workspace root")?;
    let path = root
        .join(relative)
        .canonicalize()
        .context("failed to resolve test file")?;
    if !path.starts_with(&root) || !path.is_file() {
        bail!("test path escapes the workspace or is not a file");
    }

    let source = std::fs::read_to_string(&path).context("failed to read test file")?;
    Ok((source, relative.to_string_lossy().into_owned()))
}

pub async fn handle_mcp(_args: &McpArgs) -> Result<()> {
    let workspace = std::env::current_dir().context("failed to resolve current directory")?;
    if !workspace.is_dir() {
        bail!("current directory is not a directory");
    }
    let target_policy = TargetPolicy::new(Vec::new())?;
    let server = McpServer {
        workspace,
        target_policy,
    };
    let service = server.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(
        miri,
        ignore = "serializing a 1 MiB response fixture is prohibitively slow under Miri"
    )]
    fn oversized_results_have_an_explicit_truncation_marker() {
        let Json(value) = response(Ok(json!({
            "payload": "x".repeat(MAX_SERIALIZED_RESULT_BYTES)
        })));

        assert_eq!(value["truncated"], true);
        assert_eq!(value["ok"], true);
        assert!(serde_json::to_vec(&value).unwrap().len() < MAX_SERIALIZED_RESULT_BYTES);
    }
}
