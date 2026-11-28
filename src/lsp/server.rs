use anyhow::Result;
use clap::Parser;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{RwLock, mpsc};
use tower_lsp::jsonrpc::Result as LspResult;
use tower_lsp::{Client, LanguageServer, LspService, Server, lsp_types::*};

use crate::cli::Cli;
use crate::config;
use crate::grpc::client::{GrpcClient, GrpcClientConfig};
use crate::grpc::{ProtoConfig, WireProtocol};
use crate::lsp::handlers::{self, get_var_hover, get_variable_completions};
use crate::lsp::proto_definition;
use crate::lsp::variable_definition;
use crate::parser::ast::SectionType;
use crate::parser::{self, GctfDocument};
use crate::plugins::PluginPurity;

static IDE_PROGRESS_ID: AtomicU64 = AtomicU64::new(1);

struct TestRunEventNotification;

impl tower_lsp::lsp_types::notification::Notification for TestRunEventNotification {
    type Params = serde_json::Value;
    const METHOD: &'static str = "grpctestify/testRunEvent";
}

struct WorkDoneEndGuard {
    client: Client,
    token: ProgressToken,
    ended: bool,
}

impl WorkDoneEndGuard {
    async fn finish(&mut self) {
        send_work_done_end(&self.client, self.token.clone()).await;
        self.ended = true;
    }
}

impl Drop for WorkDoneEndGuard {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let client = self.client.clone();
        let token = self.token.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                send_work_done_end(&client, token).await;
            });
        }
    }
}

async fn send_work_done_end(client: &Client, token: ProgressToken) {
    let _ = client
        .send_notification::<tower_lsp::lsp_types::notification::Progress>(ProgressParams {
            token,
            value: ProgressParamsValue::WorkDone(WorkDoneProgress::End(WorkDoneProgressEnd {
                message: None,
            })),
        })
        .await;
}

const IDE_COMMANDS: &[&str] = &[
    "grpctestify.run",
    "grpctestify.check",
    "grpctestify.fmt",
    "grpctestify.inspect",
    "grpctestify.explain",
    "grpctestify.reflect",
    "grpctestify.health",
];

type DocumentMap<T> = Arc<RwLock<HashMap<String, T>>>;
type VersionedMap<T> = Arc<RwLock<HashMap<String, (i32, T)>>>;
type EndpointCompletionCache = Arc<RwLock<HashMap<String, (Instant, Vec<CompletionItem>)>>>;

pub struct GrpctestifyLsp {
    client: Client,
    cli_path: Arc<RwLock<PathBuf>>,
    documents: DocumentMap<String>,
    doc_versions: DocumentMap<i32>,
    parsed_docs: DocumentMap<GctfDocument>,
    parsed_doc_versions: DocumentMap<i32>,
    semantic_tokens_cache: VersionedMap<SemanticTokens>,
    inlay_hints_cache: VersionedMap<Vec<InlayHint>>,
    endpoint_completion_cache: EndpointCompletionCache,
}

impl GrpctestifyLsp {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            cli_path: Arc::new(RwLock::new(
                std::env::current_exe().unwrap_or_else(|_| PathBuf::from("grpctestify")),
            )),
            documents: Arc::new(RwLock::new(HashMap::new())),
            doc_versions: Arc::new(RwLock::new(HashMap::new())),
            parsed_docs: Arc::new(RwLock::new(HashMap::new())),
            parsed_doc_versions: Arc::new(RwLock::new(HashMap::new())),
            semantic_tokens_cache: Arc::new(RwLock::new(HashMap::new())),
            inlay_hints_cache: Arc::new(RwLock::new(HashMap::new())),
            endpoint_completion_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    fn parse_string_list(raw: &str) -> Vec<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }

        if let Ok(values) = serde_json::from_str::<Vec<String>>(trimmed) {
            return values;
        }

        trimmed
            .split(',')
            .map(|value| value.trim().trim_matches('"').trim_matches('\''))
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    }

    fn resolve_relative_path(base_dir: &Path, value: &str) -> String {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return value.to_string();
        }
        base_dir.join(path).to_string_lossy().to_string()
    }

    fn proto_config_from_document(doc: &GctfDocument, uri: &Url) -> Option<ProtoConfig> {
        let config = doc.get_proto_config()?;
        let base_dir = uri
            .to_file_path()
            .ok()
            .and_then(|path| path.parent().map(ToOwned::to_owned))
            .unwrap_or_else(|| PathBuf::from("."));

        let descriptor = config
            .get("descriptor")
            .map(|value| Self::resolve_relative_path(&base_dir, value));

        let files = config
            .get("files")
            .map(|value| Self::parse_string_list(value))
            .unwrap_or_default()
            .into_iter()
            .map(|value| Self::resolve_relative_path(&base_dir, &value))
            .collect::<Vec<_>>();

        let import_paths = config
            .get("import_paths")
            .map(|value| Self::parse_string_list(value))
            .unwrap_or_default()
            .into_iter()
            .map(|value| Self::resolve_relative_path(&base_dir, &value))
            .collect::<Vec<_>>();

        if descriptor.is_none() && files.is_empty() {
            return None;
        }

        Some(ProtoConfig {
            files,
            import_paths,
            descriptor,
            descriptor_set_bytes: None,
        })
    }

    fn protocol_from_document(doc: &GctfDocument) -> WireProtocol {
        doc.get_options()
            .and_then(|opts| opts.get("protocol").cloned())
            .map(|s| s.parse::<WireProtocol>().unwrap_or_default())
            .unwrap_or_default()
    }

    async fn create_schema_client(
        &self,
        address: &str,
        proto_config: Option<ProtoConfig>,
        target_service: Option<String>,
        protocol: WireProtocol,
    ) -> Option<GrpcClient> {
        const SCHEMA_TIMEOUT: Duration = Duration::from_secs(3);

        let config = GrpcClientConfig {
            address: address.to_string(),
            authority: None,
            timeout_seconds: 3,
            tls_config: None,
            proto_config: proto_config.map(std::sync::Arc::new),
            metadata: None,
            target_service,
            compression: Default::default(),
            connection_id: 0,
            protocol,
            version: env!("CARGO_PKG_VERSION").to_string(),
            resolved_addresses: None,
        };

        let created = tokio::time::timeout(SCHEMA_TIMEOUT, GrpcClient::new(config)).await;
        let Ok(Ok(client)) = created else {
            return None;
        };
        Some(client)
    }

    async fn schema_endpoint_completions(
        &self,
        address: &str,
        proto_config: Option<ProtoConfig>,
    ) -> Vec<CompletionItem> {
        const CACHE_TTL: Duration = Duration::from_secs(30);
        let cache_key = format!(
            "{}|{:?}",
            address,
            proto_config.as_ref().map(|config| (
                config.descriptor.clone(),
                config.files.clone(),
                config.import_paths.clone(),
            ))
        );

        {
            let cache = self.endpoint_completion_cache.read().await;
            if let Some((cached_at, cached_items)) = cache.get(&cache_key)
                && cached_at.elapsed() < CACHE_TTL
            {
                return cached_items.clone();
            }
        }

        let proto = WireProtocol::default();
        let Some(client) = self
            .create_schema_client(address, proto_config, None, proto)
            .await
        else {
            return Vec::new();
        };

        let mut items = Vec::new();
        for service in client.descriptor_pool().services() {
            let service_name = service.full_name().to_string();
            for method in service.methods() {
                let endpoint = format!("{}/{}", service_name, method.name());
                items.push(CompletionItem {
                    label: endpoint.clone(),
                    kind: Some(CompletionItemKind::METHOD),
                    detail: Some(format!("Reflected from {}", address)),
                    insert_text: Some(endpoint),
                    ..CompletionItem::default()
                });
            }
        }
        items.sort_by(|a, b| a.label.cmp(&b.label));
        items.dedup_by(|a, b| a.label == b.label);

        self.endpoint_completion_cache
            .write()
            .await
            .insert(cache_key, (Instant::now(), items.clone()));

        items
    }

    async fn schema_message_field_completions(
        &self,
        doc: &GctfDocument,
        uri: &Url,
        content: &str,
        section_start_line: usize,
        cursor_line: usize,
        for_response: bool,
    ) -> Vec<CompletionItem> {
        let endpoint = match doc.get_endpoint() {
            Some(value) => value,
            None => return Vec::new(),
        };

        let mut parts = endpoint.split('/');
        let service_name = match parts.next() {
            Some(value) if !value.is_empty() => value,
            _ => return Vec::new(),
        };
        let method_name = match parts.next() {
            Some(value) if !value.is_empty() => value,
            _ => return Vec::new(),
        };

        let proto_config = Self::proto_config_from_document(doc, uri);
        let proto = Self::protocol_from_document(doc);
        let address = doc
            .get_address(
                std::env::var(config::ENV_GRPCTESTIFY_ADDRESS)
                    .ok()
                    .as_deref(),
            )
            .unwrap_or_else(|| crate::grpc::default_address_for(proto).to_string());

        let Some(client) = self
            .create_schema_client(
                &address,
                proto_config,
                Some(service_name.to_string()),
                proto,
            )
            .await
        else {
            return Vec::new();
        };

        let Some(service) = client.descriptor_pool().get_service_by_name(service_name) else {
            return Vec::new();
        };
        let Some(method) = service
            .methods()
            .find(|method| method.name() == method_name)
        else {
            return Vec::new();
        };

        let message_desc = if for_response {
            method.output()
        } else {
            method.input()
        };

        let json_path = Self::infer_json_object_path(content, section_start_line, cursor_line);
        let target_message = Self::resolve_message_path(&message_desc, &json_path)
            .unwrap_or_else(|| message_desc.clone());

        let mut items: Vec<CompletionItem> = target_message
            .fields()
            .map(|field| {
                let value_snippet = Self::json_value_snippet_for_field(&field, 0, 2);
                CompletionItem {
                    label: field.name().to_string(),
                    kind: Some(CompletionItemKind::FIELD),
                    detail: Some(format!(
                        "{} field from {} schema",
                        if for_response { "Response" } else { "Request" },
                        service_name
                    )),
                    insert_text: Some(format!("\"{}\": {}", field.name(), value_snippet)),
                    insert_text_format: Some(InsertTextFormat::SNIPPET),
                    ..CompletionItem::default()
                }
            })
            .collect();

        if items.is_empty() {
            items.push(CompletionItem {
                label: "\"field\": \"value\"".to_string(),
                kind: Some(CompletionItemKind::SNIPPET),
                detail: Some("JSON field template (schema unavailable)".to_string()),
                insert_text: Some("\"${1:field}\": \"${2:value}\"".to_string()),
                insert_text_format: Some(InsertTextFormat::SNIPPET),
                ..CompletionItem::default()
            });
        }

        items
    }

    fn document_json_key_completions(
        doc: &GctfDocument,
        section_type: &SectionType,
    ) -> Vec<CompletionItem> {
        fn collect_keys(value: &serde_json::Value, keys: &mut std::collections::BTreeSet<String>) {
            match value {
                serde_json::Value::Object(object) => {
                    for (key, value) in object {
                        keys.insert(key.clone());
                        collect_keys(value, keys);
                    }
                }
                serde_json::Value::Array(values) => {
                    for value in values {
                        collect_keys(value, keys);
                    }
                }
                _ => {}
            }
        }

        let mut keys = std::collections::BTreeSet::new();
        for section in doc
            .sections
            .iter()
            .filter(|section| &section.section_type == section_type)
        {
            match &section.content {
                crate::parser::ast::SectionContent::Json(value) => {
                    collect_keys(value, &mut keys);
                }
                crate::parser::ast::SectionContent::JsonLines(values) => {
                    for value in values {
                        collect_keys(value, &mut keys);
                    }
                }
                _ => {}
            }
        }

        keys.into_iter()
            .map(|key| {
                let json_key = serde_json::Value::String(key).to_string();
                let snippet_key = json_key
                    .replace('\\', "\\\\")
                    .replace('$', "\\$")
                    .replace('}', "\\}");

                CompletionItem {
                    label: format!("{json_key}:"),
                    kind: Some(CompletionItemKind::PROPERTY),
                    detail: Some("Key from document".to_string()),
                    insert_text: Some(format!("{snippet_key}: $1")),
                    insert_text_format: Some(InsertTextFormat::SNIPPET),
                    ..CompletionItem::default()
                }
            })
            .collect()
    }

    fn resolve_message_path(
        root: &prost_reflect::MessageDescriptor,
        path: &[String],
    ) -> Option<prost_reflect::MessageDescriptor> {
        let mut current = root.clone();
        for segment in path {
            let field = current.fields().find(|field| field.name() == segment)?;
            let prost_reflect::Kind::Message(child) = field.kind() else {
                return None;
            };
            current = child;
        }
        Some(current)
    }

    fn infer_json_object_path(
        content: &str,
        section_start_line: usize,
        cursor_line: usize,
    ) -> Vec<String> {
        let lines: Vec<&str> = content.lines().collect();
        if lines.is_empty() {
            return Vec::new();
        }

        let start = section_start_line.saturating_sub(1);
        let end = cursor_line.min(lines.len().saturating_sub(1));
        let mut object_stack: Vec<Option<String>> = Vec::new();
        let mut pending_key: Option<String> = None;

        for line in lines.iter().take(end + 1).skip(start) {
            let mut string_buf = String::new();
            let mut previous_state = crate::parser::text_scanner::TextState::InCode;
            let mut escaped = false;

            for item in crate::parser::text_scanner::TextScanner::new(
                line,
                crate::parser::text_scanner::CommentRules {
                    hash: true,
                    slash_slash: true,
                    ..crate::parser::text_scanner::CommentRules::default()
                },
            ) {
                if item.state == crate::parser::text_scanner::TextState::InString {
                    if previous_state != crate::parser::text_scanner::TextState::InString {
                        string_buf.clear();
                        escaped = false;
                    } else if escaped {
                        escaped = false;
                        string_buf.push(item.ch);
                    } else if item.ch == '\\' {
                        escaped = true;
                    } else if item.ch == '"' {
                        if line[item.position + 1..].trim_start().starts_with(':') {
                            pending_key = Some(string_buf.clone());
                        }
                        string_buf.clear();
                    } else {
                        string_buf.push(item.ch);
                    }
                    previous_state = item.state;
                    continue;
                }

                if item.state == crate::parser::text_scanner::TextState::InComment {
                    break;
                }

                previous_state = item.state;
                match item.ch {
                    '"' => {
                        string_buf.clear();
                    }
                    '{' => {
                        object_stack.push(pending_key.take());
                    }
                    '}' => {
                        if !object_stack.is_empty() {
                            object_stack.pop();
                        }
                        pending_key = None;
                    }
                    _ => {}
                }
            }
        }

        object_stack.into_iter().flatten().collect()
    }

    async fn schema_assert_path_completions(
        &self,
        doc: &GctfDocument,
        uri: &Url,
    ) -> Vec<CompletionItem> {
        let endpoint = match doc.get_endpoint() {
            Some(value) => value,
            None => return Vec::new(),
        };

        let mut parts = endpoint.split('/');
        let service_name = match parts.next() {
            Some(value) if !value.is_empty() => value,
            _ => return Vec::new(),
        };
        let method_name = match parts.next() {
            Some(value) if !value.is_empty() => value,
            _ => return Vec::new(),
        };

        let proto_config = Self::proto_config_from_document(doc, uri);
        let proto = Self::protocol_from_document(doc);
        let address = doc
            .get_address(
                std::env::var(config::ENV_GRPCTESTIFY_ADDRESS)
                    .ok()
                    .as_deref(),
            )
            .unwrap_or_else(|| crate::grpc::default_address_for(proto).to_string());

        let Some(client) = self
            .create_schema_client(
                &address,
                proto_config,
                Some(service_name.to_string()),
                proto,
            )
            .await
        else {
            return Vec::new();
        };

        let Some(service) = client.descriptor_pool().get_service_by_name(service_name) else {
            return Vec::new();
        };
        let Some(method) = service
            .methods()
            .find(|method| method.name() == method_name)
        else {
            return Vec::new();
        };

        let mut paths = Vec::new();
        Self::collect_message_json_paths(&method.output(), String::new(), 0, 3, &mut paths);

        paths.sort();
        paths.dedup();
        paths
            .into_iter()
            .map(|path| CompletionItem {
                label: path.clone(),
                kind: Some(CompletionItemKind::PROPERTY),
                detail: Some("Response JSON path from schema".to_string()),
                insert_text: Some(path),
                ..CompletionItem::default()
            })
            .collect()
    }

    fn collect_message_json_paths(
        message_desc: &prost_reflect::MessageDescriptor,
        prefix: String,
        depth: usize,
        max_depth: usize,
        out: &mut Vec<String>,
    ) {
        if depth > max_depth {
            return;
        }

        for field in message_desc.fields() {
            let base = if prefix.is_empty() {
                format!(".{}", field.name())
            } else {
                format!("{}.{}", prefix, field.name())
            };

            if field.is_list() {
                out.push(format!("{}[]", base));
                continue;
            }
            if field.is_map() {
                out.push(format!("{}.<key>", base));
                continue;
            }

            out.push(base.clone());
            if let prost_reflect::Kind::Message(child) = field.kind() {
                Self::collect_message_json_paths(&child, base, depth + 1, max_depth, out);
            }
        }
    }

    fn json_value_snippet_for_field(
        field: &prost_reflect::FieldDescriptor,
        depth: usize,
        max_depth: usize,
    ) -> String {
        if field.is_list() {
            return "[]".to_string();
        }
        if field.is_map() {
            return "{}".to_string();
        }

        match field.kind() {
            prost_reflect::Kind::Bool => "false".to_string(),
            prost_reflect::Kind::String | prost_reflect::Kind::Bytes => {
                "\"${1:value}\"".to_string()
            }
            prost_reflect::Kind::Double | prost_reflect::Kind::Float => "0.0".to_string(),
            prost_reflect::Kind::Enum(enum_desc) => enum_desc
                .values()
                .next()
                .map(|value| format!("\"{}\"", value.name()))
                .unwrap_or_else(|| "\"\"".to_string()),
            prost_reflect::Kind::Message(message_desc) => {
                Self::json_object_snippet_for_message(&message_desc, depth + 1, max_depth)
            }
            _ => "0".to_string(),
        }
    }

    fn json_object_snippet_for_message(
        message_desc: &prost_reflect::MessageDescriptor,
        depth: usize,
        max_depth: usize,
    ) -> String {
        if depth > max_depth {
            return "{}".to_string();
        }

        let fields: Vec<_> = message_desc.fields().take(6).collect();
        if fields.is_empty() {
            return "{}".to_string();
        }

        let mut lines = Vec::new();
        for field in fields {
            let value = Self::json_value_snippet_for_field(&field, depth, max_depth);
            lines.push(format!("  \"{}\": {}", field.name(), value));
        }
        format!("{{\n{}\n}}", lines.join(",\n"))
    }

    fn inlay_cache_key(uri: &Url, range: &Range) -> String {
        format!(
            "{}:{}:{}:{}:{}",
            uri, range.start.line, range.start.character, range.end.line, range.end.character
        )
    }

    async fn current_doc_version(&self, uri: &Url) -> i32 {
        self.doc_versions
            .read()
            .await
            .get(&uri.to_string())
            .copied()
            .unwrap_or(-1)
    }

    async fn set_document(&self, uri: &Url, content: String, version: i32) {
        let mut docs = self.documents.write().await;
        let mut vers = self.doc_versions.write().await;
        docs.insert(uri.to_string(), content);
        vers.insert(uri.to_string(), version);
    }

    async fn document_snapshot(&self, uri: &Url) -> Option<(String, i32)> {
        if is_request_file_uri(uri) {
            return None;
        }
        let docs = self.documents.read().await;
        let vers = self.doc_versions.read().await;
        let content = docs.get(&uri.to_string())?.clone();
        let version = vers.get(&uri.to_string()).copied().unwrap_or(-1);
        Some((content, version))
    }

    async fn invalidate_analysis_cache(&self, uri: &Url) {
        let uri_key = uri.to_string();
        self.parsed_docs.write().await.remove(&uri_key);
        self.parsed_doc_versions.write().await.remove(&uri_key);
        self.semantic_tokens_cache.write().await.remove(&uri_key);

        let mut inlay_cache = self.inlay_hints_cache.write().await;
        let prefix = format!("{}:", uri_key);
        inlay_cache.retain(|k, _| !k.starts_with(&prefix));
    }

    async fn get_or_parse_document(
        &self,
        uri: &Url,
        content: &str,
        version: i32,
    ) -> Option<GctfDocument> {
        if is_request_file_uri(uri) {
            return None;
        }
        let uri_key = uri.to_string();

        {
            let parsed = self.parsed_docs.read().await;
            let parsed_versions = self.parsed_doc_versions.read().await;
            if let (Some(doc), Some(doc_ver)) =
                (parsed.get(&uri_key), parsed_versions.get(&uri_key))
                && *doc_ver == version
            {
                return Some(doc.clone());
            }
        }

        let file_name = uri
            .to_file_path()
            .ok()
            .and_then(|p| p.to_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| uri.to_string());
        let parsed = parser::parse_gctf_from_str(content, &file_name).ok()?;

        self.parsed_docs
            .write()
            .await
            .insert(uri_key.clone(), parsed.clone());
        self.parsed_doc_versions
            .write()
            .await
            .insert(uri_key, version);

        Some(parsed)
    }

    async fn publish_diagnostics(&self, uri: &Url, content: &str, version: i32) {
        if is_request_file_uri(uri) {
            let parsed = apif_request_file::parse(content);
            self.parsed_docs.write().await.remove(&uri.to_string());
            self.parsed_doc_versions
                .write()
                .await
                .remove(&uri.to_string());
            let diagnostics = parsed
                .diagnostics
                .into_iter()
                .map(|diagnostic| Diagnostic {
                    range: Range::new(
                        byte_offset_to_position(content, diagnostic.span.start),
                        byte_offset_to_position(content, diagnostic.span.end),
                    ),
                    severity: Some(DiagnosticSeverity::ERROR),
                    code: Some(NumberOrString::String("REQUEST_FILE_PARSE".to_string())),
                    source: Some("grpctestify".to_string()),
                    message: diagnostic.message,
                    ..Diagnostic::default()
                })
                .collect();
            self.client
                .publish_diagnostics(uri.clone(), diagnostics, Some(version))
                .await;
            return;
        }

        let file_name = uri
            .to_file_path()
            .ok()
            .and_then(|p| p.to_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| uri.to_string());

        if let Ok(document) = parser::parse_gctf_from_str(content, &file_name) {
            self.parsed_docs
                .write()
                .await
                .insert(uri.to_string(), document);
            self.parsed_doc_versions
                .write()
                .await
                .insert(uri.to_string(), version);
        }

        let lsp_diags = handlers::collect_all_diagnostics(content, &file_name);
        self.client
            .publish_diagnostics(uri.clone(), lsp_diags, None)
            .await;
    }

    async fn forward_test_run_event(
        &self,
        token: &ProgressToken,
        event: crate::application::test_workflow::BatchTestRunEvent,
    ) {
        let event = match event {
            crate::application::test_workflow::BatchTestRunEvent::Started {
                lifecycle: Some(event),
                ..
            }
            | crate::application::test_workflow::BatchTestRunEvent::Lifecycle(event) => event,
            _ => return,
        };
        if let crate::application::test_workflow::TestRunEvent::Started {
            index,
            total,
            label,
            ..
        } = &event
        {
            let percentage = ((*index * 100) / (*total).max(1)).min(100) as u32;
            self.client
                .send_notification::<tower_lsp::lsp_types::notification::Progress>(ProgressParams {
                    token: token.clone(),
                    value: ProgressParamsValue::WorkDone(WorkDoneProgress::Report(
                        WorkDoneProgressReport {
                            percentage: Some(percentage),
                            message: Some(label.clone()),
                            ..Default::default()
                        },
                    )),
                })
                .await;
        }
        let Ok(mut params) = serde_json::to_value(event) else {
            return;
        };
        let (Some(params), Ok(run_id)) = (params.as_object_mut(), serde_json::to_value(token))
        else {
            return;
        };
        params.insert("runId".to_string(), run_id);
        let _ = self
            .client
            .send_notification::<TestRunEventNotification>(serde_json::Value::Object(
                std::mem::take(params),
            ))
            .await;
    }

    async fn execute_run_with_events(
        &self,
        arguments: Vec<String>,
        token: ProgressToken,
    ) -> serde_json::Value {
        if let Err(message) = validate_ide_run_arguments(&arguments) {
            return serde_json::json!({
                "status": "error",
                "exitCode": 2,
                "stdout": "",
                "stderr": message,
                "durationMs": 0,
                "message": message,
            });
        }
        let mut options = crate::application::test_workflow::BatchTestRunOptions::default();
        let mut selected_paths = Vec::new();
        let mut arguments = arguments.into_iter();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--dry-run" => options.dry_run = true,
                "--stream" => options.stream = true,
                "--verbose" => options.verbose = true,
                "--coverage" => options.coverage = true,
                "--coverage-format" => {
                    let _ = arguments.next();
                }
                path => selected_paths.push(PathBuf::from(path)),
            }
        }
        let (event_tx, mut event_rx) = mpsc::channel(32);
        let run: Pin<
            Box<
                dyn Future<
                        Output = anyhow::Result<
                            crate::application::test_workflow::BatchTestRunOutput,
                        >,
                    > + Send,
            >,
        > = Box::pin(crate::application::test_workflow::run_tests(
            crate::application::test_workflow::BatchTestRunInput {
                selected_paths,
                options,
                events: Some(event_tx),
            },
        ));
        tokio::pin!(run);
        let started = Instant::now();
        let result = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                tokio::select! {
                    result = &mut run => {
                        while let Some(event) = event_rx.recv().await {
                            self.forward_test_run_event(&token, event).await;
                        }
                        break result;
                    },
                    event = event_rx.recv() => {
                        let Some(event) = event else {
                            continue;
                        };
                        self.forward_test_run_event(&token, event).await;
                    }
                }
            }
        })
        .await;

        match result {
            Ok(Ok(output)) => {
                let passed = output.results.all_passed();
                let mut response = serde_json::json!({
                    "status": if passed { "ok" } else { "failed" },
                    "exitCode": if passed { 0 } else { 1 },
                    "stdout": serde_json::to_string(&output.results).unwrap_or_default(),
                    "testResults": output.results,
                    "stderr": "",
                    "durationMs": started.elapsed().as_millis(),
                });
                if let Some(coverage) = output.coverage {
                    response["coverage"] =
                        serde_json::to_value(coverage).unwrap_or(serde_json::Value::Null);
                }
                response
            }
            Ok(Err(error)) => serde_json::json!({
                "status": "failed",
                "exitCode": 1,
                "stdout": "",
                "stderr": error.to_string(),
                "durationMs": started.elapsed().as_millis(),
                "message": error.to_string(),
            }),
            Err(_) => serde_json::json!({
                "status": "timeout",
                "exitCode": 124,
                "stdout": "",
                "stderr": "",
                "durationMs": started.elapsed().as_millis(),
                "message": "run timed out after 60 seconds",
            }),
        }
    }

    async fn execute_file_command(subcommand: &str, arguments: &[String]) -> serde_json::Value {
        let started = Instant::now();
        let result = async {
            let (path, options) = arguments
                .split_first()
                .ok_or_else(|| anyhow::anyhow!("{subcommand} requires a file path"))?;
            let source = tokio::fs::read_to_string(path).await?;
            let stdout = match subcommand {
                "check" => {
                    if !options.is_empty() && options != ["--format", "json"] {
                        anyhow::bail!("check only supports --format json in LSP requests");
                    }
                    let report = crate::application::test_workflow::check_content(&source, path)?;
                    let serialized = serde_json::to_string_pretty(&report)?;
                    let failed = report.summary.total_errors > 0;
                    return Ok((
                        if failed { "failed" } else { "ok" },
                        if failed { 1 } else { 0 },
                        serialized,
                    ));
                }
                "fmt" => {
                    let write = match options {
                        [] => false,
                        [option] if option == "--write" => true,
                        _ => anyhow::bail!("fmt only supports --write in LSP requests"),
                    };
                    let formatted = crate::application::test_workflow::format_test(&source, path)?;
                    if write {
                        tokio::fs::write(path, formatted).await?;
                        String::new()
                    } else {
                        formatted
                    }
                }
                "inspect" => {
                    if !options.is_empty() {
                        anyhow::bail!("inspect does not accept additional LSP arguments");
                    }
                    serde_json::to_string_pretty(
                        &crate::application::test_workflow::inspect_content(&source, path)?,
                    )?
                }
                "explain" => {
                    if !options.is_empty() {
                        anyhow::bail!("explain does not accept additional LSP arguments");
                    }
                    let explanation =
                        crate::application::test_workflow::explain_content(&source, path);
                    let failed = explanation.error.is_some();
                    let serialized = serde_json::to_string_pretty(&explanation)?;
                    return Ok((
                        if failed { "failed" } else { "ok" },
                        if failed { 1 } else { 0 },
                        serialized,
                    ));
                }
                _ => unreachable!(),
            };
            Ok(("ok", 0, stdout))
        }
        .await;

        match result {
            Ok((status, exit_code, stdout)) => serde_json::json!({
                "status": status,
                "exitCode": exit_code,
                "stdout": stdout,
                "stderr": "",
                "durationMs": started.elapsed().as_millis(),
            }),
            Err(error) => serde_json::json!({
                "status": "error",
                "exitCode": 1,
                "stdout": "",
                "stderr": error.to_string(),
                "durationMs": started.elapsed().as_millis(),
                "message": error.to_string(),
            }),
        }
    }

    async fn execute_reflect_command(arguments: &[String]) -> serde_json::Value {
        let started = Instant::now();
        let result = async {
            let cli = Cli::try_parse_from(
                ["grpctestify", "reflect"]
                    .into_iter()
                    .map(str::to_string)
                    .chain(arguments.iter().cloned()),
            )?;
            let Some(crate::cli::Commands::Reflect(args)) = cli.command else {
                anyhow::bail!("invalid reflect arguments");
            };
            let address = args.address.unwrap_or_else(|| {
                std::env::var(config::ENV_GRPCTESTIFY_ADDRESS)
                    .unwrap_or_else(|_| config::default_address())
            });
            if args.format != "json" && args.format != "text" {
                anyhow::bail!("reflect format must be text or json");
            }
            if args.plaintext && address.starts_with("https://") {
                anyhow::bail!("--plaintext cannot be used with an https:// address");
            }
            let tls_config = if args.plaintext {
                None
            } else {
                Some(crate::commands::tls_config_from_flags(
                    args.tls_ca,
                    args.tls_cert,
                    args.tls_key,
                    args.insecure || !address.starts_with("https://"),
                ))
            };
            let client = GrpcClient::new(GrpcClientConfig {
                address: address.clone(),
                authority: None,
                timeout_seconds: 30,
                tls_config: tls_config.map(Arc::new),
                proto_config: None,
                metadata: None,
                target_service: None,
                compression: Default::default(),
                connection_id: 0,
                protocol: args.protocol.parse().unwrap_or_default(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                resolved_addresses: None,
            })
            .await
            .map_err(|error| anyhow::anyhow!("Failed to connect to {address}: {error}"))?;

            let stdout = if let Some(symbol) = args.symbol.as_deref() {
                client.describe(Some(symbol))?
            } else if let Some(symbol) = args.describe.as_deref() {
                client.describe(Some(symbol))?
            } else {
                let mut methods = Vec::new();
                for service in client.descriptor_pool().services() {
                    let service_name = service.full_name().to_string();
                    for method in service.methods() {
                        let method_name = method.name().to_string();
                        if args.filter.as_deref().is_some_and(|filter| {
                            let filter = filter.to_lowercase();
                            !service_name.to_lowercase().contains(&filter)
                                && !method_name.to_lowercase().contains(&filter)
                        }) {
                            continue;
                        }
                        methods.push(serde_json::json!({
                            "service": service_name,
                            "method": method_name,
                            "rpc_mode": match (method.is_client_streaming(), method.is_server_streaming()) {
                                (false, false) => "unary",
                                (false, true) => "server_stream",
                                (true, false) => "client_stream",
                                (true, true) => "bidi",
                            },
                            "input": method.input().full_name(),
                            "output": method.output().full_name(),
                        }));
                    }
                }
                if args.format == "json" {
                    if args.list_methods {
                        serde_json::to_string_pretty(&methods)?
                    } else {
                        let mut services: Vec<_> = methods
                            .iter()
                            .filter_map(|method| method["service"].as_str())
                            .map(str::to_string)
                            .collect();
                        services.sort();
                        services.dedup();
                        serde_json::to_string_pretty(&services)?
                    }
                } else {
                    let mut output = String::new();
                    for method in methods {
                        let service = method["service"].as_str().unwrap_or_default();
                        let name = method["method"].as_str().unwrap_or_default();
                        let input = method["input"].as_str().unwrap_or_default();
                        let response = method["output"].as_str().unwrap_or_default();
                        use std::fmt::Write as _;
                        if args.list_methods {
                            writeln!(output, "{service}/{name} ({input} -> {response})")?;
                        } else {
                            writeln!(output, "{service}")?;
                            writeln!(output, "  {name} ({input} -> {response})")?;
                        }
                    }
                    output
                }
            };
            Ok::<_, anyhow::Error>(stdout)
        }
        .await;

        match result {
            Ok(stdout) => serde_json::json!({
                "status": "ok",
                "exitCode": 0,
                "stdout": stdout,
                "stderr": "",
                "durationMs": started.elapsed().as_millis(),
            }),
            Err(error) => serde_json::json!({
                "status": "error",
                "exitCode": 1,
                "stdout": "",
                "stderr": error.to_string(),
                "durationMs": started.elapsed().as_millis(),
                "message": error.to_string(),
            }),
        }
    }
}

fn validate_ide_run_arguments(arguments: &[String]) -> Result<(), String> {
    let mut coverage = false;
    let mut coverage_format = false;
    let mut args = arguments.iter();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--stream" | "--dry-run" | "--verbose" => {}
            "--coverage" => coverage = true,
            "--coverage-format" => {
                if args.next().is_none_or(|format| format != "json") {
                    return Err("--coverage-format only supports json in IDE runs".to_string());
                }
                coverage_format = true;
            }
            value if value.starts_with('-') => {
                return Err(format!("Unsupported IDE run argument: {value}"));
            }
            _ => {}
        }
    }
    if coverage != coverage_format {
        return Err("--coverage requires --coverage-format json".to_string());
    }
    Ok(())
}

#[tower_lsp::async_trait]
impl LanguageServer for GrpctestifyLsp {
    async fn initialize(&self, params: InitializeParams) -> LspResult<InitializeResult> {
        if let Some(path) = params
            .initialization_options
            .as_ref()
            .and_then(|value| value.get("grpctestifyPath"))
            .and_then(serde_json::Value::as_str)
        {
            *self.cli_path.write().await = PathBuf::from(path);
        }
        let plugin_metadata = crate::plugins::rhai_plugin::configured_plugin_metadata();
        apif_semantics::register_extra_plugin_names(plugin_metadata.plugin_names);
        apif_optimizer::register_extra_boolean_plugins(
            plugin_metadata.optimizer_safe_boolean_names,
        );
        crate::parser::register_extra_inline_option_keys(plugin_metadata.inline_option_keys);

        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::FULL,
                )),
                completion_provider: Some(CompletionOptions {
                    resolve_provider: Some(false),
                    trigger_characters: Some(vec![
                        "-".to_string(),
                        ".".to_string(),
                        "/".to_string(),
                        "@".to_string(),
                        ":".to_string(),
                        "#".to_string(),
                        "\"".to_string(),
                        "{".to_string(),
                        "[".to_string(),
                        ",".to_string(),
                        " ".to_string(),
                    ]),
                    ..Default::default()
                }),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                document_formatting_provider: Some(OneOf::Left(true)),
                document_symbol_provider: Some(OneOf::Left(true)),
                code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
                definition_provider: Some(OneOf::Left(true)),
                references_provider: Some(OneOf::Left(true)),
                rename_provider: Some(OneOf::Right(RenameOptions {
                    prepare_provider: Some(true),
                    work_done_progress_options: Default::default(),
                })),
                signature_help_provider: Some(SignatureHelpOptions {
                    trigger_characters: Some(vec!["(".to_string()]),
                    retrigger_characters: None,
                    work_done_progress_options: Default::default(),
                }),
                semantic_tokens_provider: Some(
                    SemanticTokensOptions {
                        work_done_progress_options: WorkDoneProgressOptions {
                            work_done_progress: Some(false),
                        },
                        legend: SemanticTokensLegend {
                            token_types: vec![
                                SemanticTokenType::KEYWORD,
                                SemanticTokenType::VARIABLE,
                                SemanticTokenType::FUNCTION,
                                SemanticTokenType::NUMBER,
                                SemanticTokenType::OPERATOR,
                                SemanticTokenType::STRING,
                                SemanticTokenType::REGEXP,
                            ],
                            token_modifiers: vec![],
                        },
                        range: None,
                        full: Some(SemanticTokensFullOptions::Bool(true)),
                    }
                    .into(),
                ),
                folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
                inlay_hint_provider: Some(OneOf::Left(true)),
                execute_command_provider: Some(ExecuteCommandOptions {
                    commands: IDE_COMMANDS
                        .iter()
                        .map(|command| command.to_string())
                        .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client
            .log_message(MessageType::INFO, "grpctestify LSP initialized")
            .await;
    }

    async fn shutdown(&self) -> LspResult<()> {
        Ok(())
    }

    async fn execute_command(
        &self,
        params: ExecuteCommandParams,
    ) -> LspResult<Option<serde_json::Value>> {
        let subcommand = match params.command.as_str() {
            "grpctestify.run" => "run",
            "grpctestify.check" => "check",
            "grpctestify.fmt" => "fmt",
            "grpctestify.inspect" => "inspect",
            "grpctestify.explain" => "explain",
            "grpctestify.reflect" => "reflect",
            "grpctestify.health" => "health",
            _ => {
                return Err(tower_lsp::jsonrpc::Error::invalid_params(
                    "Unsupported gRPCTestify command",
                ));
            }
        };
        let arguments = params
            .arguments
            .into_iter()
            .map(|value| {
                value.as_str().map(ToOwned::to_owned).ok_or_else(|| {
                    tower_lsp::jsonrpc::Error::invalid_params(
                        "gRPCTestify command arguments must be strings",
                    )
                })
            })
            .collect::<LspResult<Vec<_>>>()?;
        if params.command == "grpctestify.health" {
            if !arguments.is_empty() {
                return Err(tower_lsp::jsonrpc::Error::invalid_params(
                    "gRPCTestify health does not accept arguments",
                ));
            }
            return Ok(Some(serde_json::json!({
                "status": "ok",
                "binaryPath": self.cli_path.read().await.display().to_string(),
                "version": env!("CARGO_PKG_VERSION"),
                "commands": IDE_COMMANDS,
            })));
        }
        let token = params
            .work_done_progress_params
            .work_done_token
            .unwrap_or_else(|| {
                ProgressToken::String(format!(
                    "grpctestify-{}",
                    IDE_PROGRESS_ID.fetch_add(1, Ordering::Relaxed)
                ))
            });
        self.client
            .send_notification::<tower_lsp::lsp_types::notification::Progress>(ProgressParams {
                token: token.clone(),
                value: ProgressParamsValue::WorkDone(WorkDoneProgress::Begin(
                    WorkDoneProgressBegin {
                        title: "gRPCTestify".to_string(),
                        message: Some(format!("Running {subcommand}")),
                        ..Default::default()
                    },
                )),
            })
            .await;
        let mut progress = WorkDoneEndGuard {
            client: self.client.clone(),
            token: token.clone(),
            ended: false,
        };
        if subcommand == "run" {
            let value = self.execute_run_with_events(arguments, token.clone()).await;
            progress.finish().await;
            return Ok(Some(value));
        }

        if subcommand == "reflect" {
            let value = tokio::time::timeout(
                Duration::from_secs(60),
                Self::execute_reflect_command(&arguments),
            )
            .await
            .unwrap_or_else(|_| {
                serde_json::json!({
                    "status": "timeout",
                    "exitCode": 124,
                    "stdout": "",
                    "stderr": "",
                    "message": "reflect timed out after 60 seconds",
                })
            });
            progress.finish().await;
            return Ok(Some(value));
        }

        if ["check", "fmt", "inspect", "explain"].contains(&subcommand) {
            let value = tokio::time::timeout(
                Duration::from_secs(60),
                Self::execute_file_command(subcommand, &arguments),
            )
            .await
            .unwrap_or_else(|_| {
                serde_json::json!({
                    "status": "timeout",
                    "exitCode": 124,
                    "stdout": "",
                    "stderr": "",
                    "message": format!("{subcommand} timed out after 60 seconds"),
                })
            });
            progress.finish().await;
            return Ok(Some(value));
        }
        Err(tower_lsp::jsonrpc::Error::invalid_params(
            "Unsupported gRPCTestify command",
        ))
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri;
        let content = params.text_document.text;
        let version = params.text_document.version;
        self.set_document(&uri, content.clone(), version).await;
        self.invalidate_analysis_cache(&uri).await;
        self.publish_diagnostics(&uri, &content, version).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        let version = params.text_document.version;
        let Some(content) = params.content_changes.last().map(|c| c.text.clone()) else {
            return;
        };
        self.set_document(&uri, content.clone(), version).await;
        self.invalidate_analysis_cache(&uri).await;
        self.publish_diagnostics(&uri, &content, version).await;
    }

    async fn did_save(&self, params: DidSaveTextDocumentParams) {
        let uri = params.text_document.uri;
        if let Ok(content) = tokio::fs::read_to_string(uri.to_file_path().unwrap_or_default()).await
        {
            let version = self.current_doc_version(&uri).await;
            self.set_document(&uri, content.clone(), version).await;
            self.invalidate_analysis_cache(&uri).await;
            self.publish_diagnostics(&uri, &content, version).await;
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri;
        self.documents.write().await.remove(&uri.to_string());
        self.doc_versions.write().await.remove(&uri.to_string());
        self.parsed_docs.write().await.remove(&uri.to_string());
        self.parsed_doc_versions
            .write()
            .await
            .remove(&uri.to_string());
        self.semantic_tokens_cache
            .write()
            .await
            .remove(&uri.to_string());
        let mut inlay_cache = self.inlay_hints_cache.write().await;
        let prefix = format!("{}:", uri);
        inlay_cache.retain(|k, _| !k.starts_with(&prefix));
        self.client.publish_diagnostics(uri, vec![], None).await;
    }

    async fn completion(&self, params: CompletionParams) -> LspResult<Option<CompletionResponse>> {
        let uri = params.text_document_position.text_document.uri;
        let position = params.text_document_position.position;
        let family = family_of(&uri);

        let (content, doc_version) = match self.document_snapshot(&uri).await {
            Some(snapshot) => snapshot,
            None => return Ok(None),
        };

        let mut items = Vec::new();
        let current_line_raw = content.lines().nth(position.line as usize).unwrap_or("");
        let current_line = current_line_raw.trim();
        let line_prefix = current_line_raw
            .chars()
            .take(position.character as usize)
            .collect::<String>();
        let line_prefix_trimmed = line_prefix.trim();
        let typing_section_header_prefix = line_prefix_trimmed.chars().all(|ch| ch == '-')
            || line_prefix_trimmed.starts_with("--- ");
        let on_section_header_line =
            current_line.starts_with("---") && current_line.ends_with("---");

        if typing_section_header_prefix {
            items.extend(handlers::section_completions_for(family));
        }

        if let Some(document) = self
            .get_or_parse_document(&uri, &content, doc_version)
            .await
        {
            let line0 = position.line as usize;
            let doc = document
                .iter_chain()
                .find(|candidate| {
                    handlers::section_index_at_line(&candidate.sections, line0).is_some()
                })
                .unwrap_or(&document);

            let in_any_section = handlers::section_index_at_line(&doc.sections, line0).is_some();
            if current_line.is_empty() && !in_any_section {
                items.extend(handlers::section_completions_for(family));
            }

            for section in &doc.sections {
                if section.start_line <= line0 && line0 < section.end_line {
                    let on_section_header = line0 == section.start_line || on_section_header_line;
                    if on_section_header {
                        items.extend(handlers::get_section_header_option_completions(
                            &section.section_type,
                        ));
                    }

                    match section.section_type {
                        SectionType::Address if !on_section_header => {
                            items.extend(handlers::address_completions_for(family))
                        }
                        SectionType::Endpoint if !on_section_header => {
                            items.push(CompletionItem {
                                label: "package.Service/Method".to_string(),
                                kind: Some(CompletionItemKind::SNIPPET),
                                detail: Some("gRPC endpoint template".to_string()),
                                insert_text: Some(
                                    "${1:package}.${2:Service}/${3:Method}".to_string(),
                                ),
                                insert_text_format: Some(InsertTextFormat::SNIPPET),
                                ..CompletionItem::default()
                            });

                            let proto = Self::protocol_from_document(doc);
                            let address = handlers::get_address_from_document(&content)
                                .or_else(|| std::env::var(config::ENV_GRPCTESTIFY_ADDRESS).ok())
                                .unwrap_or_else(|| {
                                    crate::grpc::default_address_for(proto).to_string()
                                });
                            let proto_config = Self::proto_config_from_document(doc, &uri);
                            items.extend(
                                self.schema_endpoint_completions(&address, proto_config)
                                    .await,
                            );
                        }
                        SectionType::Request if !on_section_header => {
                            items.extend(get_variable_completions(doc, position.line as usize));
                            items.extend(Self::document_json_key_completions(
                                doc,
                                &SectionType::Request,
                            ));
                            items.extend(
                                self.schema_message_field_completions(
                                    doc,
                                    &uri,
                                    &content,
                                    section.start_line,
                                    position.line as usize,
                                    false,
                                )
                                .await,
                            );
                        }
                        SectionType::Response if !on_section_header => {
                            items.extend(Self::document_json_key_completions(
                                doc,
                                &SectionType::Response,
                            ));
                            items.extend(
                                self.schema_message_field_completions(
                                    doc,
                                    &uri,
                                    &content,
                                    section.start_line,
                                    position.line as usize,
                                    true,
                                )
                                .await,
                            );
                        }
                        SectionType::RequestHeaders if !on_section_header => {
                            items.extend(get_variable_completions(doc, position.line as usize));
                        }
                        SectionType::Asserts if !on_section_header => {
                            items.extend(handlers::assertion_completions_for(family));
                            items.extend(self.schema_assert_path_completions(doc, &uri).await);
                        }
                        SectionType::Extract if !on_section_header => {
                            items.extend(handlers::get_extract_completions())
                        }
                        SectionType::Proto
                        | SectionType::Tls
                        | SectionType::Options
                        | SectionType::Bench
                            if !on_section_header =>
                        {
                            items.extend(handlers::section_key_completions_for(
                                family,
                                &section.section_type,
                            ));
                        }
                        _ => {}
                    }
                    break;
                }
            }
        }

        if !items.is_empty() {
            let mut seen = std::collections::HashSet::new();
            items.retain(|item| seen.insert(item.label.clone()));
        }

        Ok(if items.is_empty() {
            None
        } else {
            Some(CompletionResponse::Array(items))
        })
    }

    async fn hover(&self, params: HoverParams) -> LspResult<Option<Hover>> {
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;

        let (content, doc_version) = match self.document_snapshot(&uri).await {
            Some(snapshot) => snapshot,
            None => return Ok(None),
        };
        if let Some(doc) = self
            .get_or_parse_document(&uri, &content, doc_version)
            .await
        {
            let line0 = position.line as usize;

            if let Some(var_hover) = get_var_hover(&doc, position.line as usize, position.character)
            {
                return Ok(Some(var_hover));
            }

            if let Some(plugin_hover) =
                handlers::get_plugin_hover(&doc, position.line as usize, position.character)
            {
                return Ok(Some(plugin_hover));
            }

            for section in &doc.sections {
                if section.start_line <= line0
                    && line0 < section.end_line
                    && let Some(content) =
                        handlers::section_hover_for(family_of(&uri), &section.section_type)
                {
                    return Ok(Some(Hover {
                        contents: HoverContents::Scalar(MarkedString::String(content)),
                        range: None,
                    }));
                }
            }
        }
        Ok(None)
    }

    async fn formatting(
        &self,
        params: DocumentFormattingParams,
    ) -> LspResult<Option<Vec<TextEdit>>> {
        let uri = params.text_document.uri;
        let docs = self.documents.read().await;
        let content = match docs.get(&uri.to_string()) {
            Some(c) => c,
            None => return Ok(None),
        };

        let file_name = uri
            .to_file_path()
            .ok()
            .and_then(|p| p.to_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| uri.to_string());
        if let Ok(formatted) = crate::commands::fmt::format_gctf_content(content, &file_name)
            && formatted != *content
        {
            let line_count = content.lines().count() as u32;
            let last_len = content.lines().last().map(|l| l.len()).unwrap_or(0) as u32;
            return Ok(Some(vec![TextEdit::new(
                Range::new(Position::new(0, 0), Position::new(line_count, last_len)),
                formatted,
            )]));
        }
        Ok(None)
    }

    #[expect(deprecated)]
    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> LspResult<Option<DocumentSymbolResponse>> {
        let uri = params.text_document.uri;
        let (content, doc_version) = match self.document_snapshot(&uri).await {
            Some(snapshot) => snapshot,
            None => return Ok(None),
        };
        if let Some(doc) = self
            .get_or_parse_document(&uri, &content, doc_version)
            .await
        {
            let section_children =
                |s: &crate::parser::ast::Section| -> Option<Vec<DocumentSymbol>> {
                    crate::lsp::build_section_children_for_doc(&doc)
                        .into_iter()
                        .find(|child| child.name == format!("{:?}", s.section_type))
                        .and_then(|sym| sym.children)
                };

            if !doc.is_single_document() {
                let mut doc_symbols: Vec<DocumentSymbol> = Vec::new();
                for (doc_idx, d) in doc.iter_chain().enumerate() {
                    let endpoint = d.get_endpoint().unwrap_or_else(|| "unknown".to_string());
                    let doc_name = format!("Document {}: {}", doc_idx + 1, endpoint);

                    let section_children = crate::lsp::build_section_children_for_doc(d);

                    let first_line = d.sections.first().map(|s| s.start_line).unwrap_or(0) as u32;
                    let last_line = d.sections.last().map(|s| s.end_line).unwrap_or(0) as u32;

                    doc_symbols.push(DocumentSymbol {
                        name: doc_name,
                        detail: Some(format!("Lines {}-{}", first_line, last_line)),
                        kind: SymbolKind::MODULE,
                        tags: None,
                        deprecated: None,
                        range: Range::new(
                            Position::new(first_line, 0),
                            Position::new(last_line, 0),
                        ),
                        selection_range: Range::new(
                            Position::new(first_line, 0),
                            Position::new(first_line, 15),
                        ),
                        children: Some(section_children),
                    });
                }
                return Ok(Some(DocumentSymbolResponse::Nested(doc_symbols)));
            }

            let symbols = doc
                .sections
                .iter()
                .map(|s| {
                    #[expect(deprecated)]
                    DocumentSymbol {
                        name: format!("{:?}", s.section_type),
                        detail: Some(format!("Lines {}-{}", s.start_line, s.end_line)),
                        kind: SymbolKind::MODULE,
                        tags: None,
                        deprecated: None,
                        range: Range::new(
                            Position::new(s.start_line as u32, 0),
                            Position::new(s.end_line as u32, 0),
                        ),
                        selection_range: Range::new(
                            Position::new(s.start_line as u32, 3),
                            Position::new(s.start_line as u32, 15),
                        ),
                        children: section_children(s),
                    }
                })
                .collect();
            return Ok(Some(DocumentSymbolResponse::Nested(symbols)));
        }
        Ok(None)
    }

    async fn code_action(&self, params: CodeActionParams) -> LspResult<Option<CodeActionResponse>> {
        let mut actions = Vec::new();
        let uri = params.text_document.uri.clone();
        if is_request_file_uri(&uri) {
            return Ok(None);
        }

        if let Some(path) = operation_path(&uri) {
            actions.extend(current_file_operation_actions(path));
        }

        for diagnostic in &params.context.diagnostics {
            if diagnostic.code == Some(NumberOrString::String("DEPRECATED_SECTION".to_string()))
                && diagnostic.message.contains("HEADERS")
            {
                let action = handlers::create_headers_deprecated_action(
                    &params.text_document.uri,
                    diagnostic.range,
                );
                actions.push(CodeActionOrCommand::CodeAction(action));
            }

            if let Some(NumberOrString::String(code)) = &diagnostic.code
                && code.starts_with("OPT_")
                && let Some(data) = &diagnostic.data
                && let Some(replacement) = data.get("replacement").and_then(|v| v.as_str())
            {
                let action = handlers::create_optimizer_rewrite_action(
                    &params.text_document.uri,
                    diagnostic.range,
                    replacement,
                    code,
                );
                actions.push(CodeActionOrCommand::CodeAction(action));
            }

            if (diagnostic.code == Some(NumberOrString::String("BENCH_UNKNOWN_KEY".to_string()))
                || diagnostic.code
                    == Some(NumberOrString::String(
                        "DEPRECATED_KEY_SPELLING".to_string(),
                    )))
                && let Some(data) = &diagnostic.data
                && let (Some(unknown_key), Some(suggested_key)) = (
                    data.get("unknown_key").and_then(|v| v.as_str()),
                    data.get("suggested_key").and_then(|v| v.as_str()),
                )
                && let Some(content) = self.documents.read().await.get(&uri.to_string())
                && let Some(action) = handlers::create_bench_key_fix_action(
                    &params.text_document.uri,
                    diagnostic.range,
                    unknown_key,
                    suggested_key,
                    content,
                )
            {
                actions.push(CodeActionOrCommand::CodeAction(action));
            }
        }

        let docs = self.documents.read().await;
        if let Some(content) = docs.get(&uri.to_string())
            && let Ok(doc) = parser::parse_gctf_from_str(content, uri.as_str())
        {
            let edits = handlers::collect_optimizer_rewrite_edits(&doc, content);
            if !edits.is_empty() {
                let action = handlers::create_apply_all_optimizer_rewrite_action(
                    &uri,
                    edits.clone(),
                    edits.len(),
                );
                actions.push(CodeActionOrCommand::CodeAction(action));
            }
        }

        Ok(if actions.is_empty() {
            None
        } else {
            Some(actions)
        })
    }

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> LspResult<Option<GotoDefinitionResponse>> {
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;

        let (content, doc_version) = match self.document_snapshot(&uri).await {
            Some(snapshot) => snapshot,
            None => return Ok(None),
        };

        if let Some(loc) =
            variable_definition::find_variable_definition(&content, position, uri.as_str())
        {
            return Ok(variable_definition::variable_location_to_lsp(&loc)
                .map(GotoDefinitionResponse::Scalar));
        }

        let Some(doc) = self
            .get_or_parse_document(&uri, &content, doc_version)
            .await
        else {
            return Ok(None);
        };

        let line0 = position.line as usize;
        let on_endpoint_line = handlers::section_index_at_line(&doc.sections, line0)
            .map(|idx| doc.sections[idx].section_type == SectionType::Endpoint)
            .unwrap_or(false);
        if !on_endpoint_line {
            return Ok(None);
        }

        let Some(proto_config) = Self::proto_config_from_document(&doc, &uri) else {
            return Ok(None);
        };
        if proto_config.files.is_empty() || proto_config.import_paths.is_empty() {
            return Ok(None);
        }
        let import_paths = proto_config.import_paths.clone();

        let proto = Self::protocol_from_document(&doc);
        let address = doc
            .get_address(
                std::env::var(config::ENV_GRPCTESTIFY_ADDRESS)
                    .ok()
                    .as_deref(),
            )
            .unwrap_or_else(|| crate::grpc::default_address_for(proto).to_string());

        let Some(client) = self
            .create_schema_client(&address, Some(proto_config), None, proto)
            .await
        else {
            return Ok(None);
        };

        let location = proto_definition::find_proto_definition(
            &doc,
            &content,
            position,
            client.descriptor_pool(),
            &import_paths,
        );

        Ok(location.map(GotoDefinitionResponse::Scalar))
    }

    async fn references(&self, params: ReferenceParams) -> LspResult<Option<Vec<Location>>> {
        let uri = params.text_document_position.text_document.uri;
        if is_request_file_uri(&uri) {
            return Ok(None);
        }
        let position = params.text_document_position.position;

        let docs = self.documents.read().await;
        let content = match docs.get(&uri.to_string()) {
            Some(c) => c,
            None => return Ok(None),
        };

        let lines: Vec<&str> = content.lines().collect();
        let line_idx = position.line as usize;
        if line_idx >= lines.len() {
            return Ok(None);
        }

        let line = lines[line_idx];
        let char_idx = crate::lsp::position::utf16_col_to_byte(line, position.character as usize);
        if char_idx >= line.len() {
            return Ok(None);
        }

        if let Some(var_name) = variable_definition::extract_variable_at_position(line, char_idx) {
            let locations =
                variable_definition::find_variable_references(content, &var_name, uri.as_str());
            Ok(if locations.is_empty() {
                None
            } else {
                Some(locations)
            })
        } else {
            Ok(None)
        }
    }

    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> LspResult<Option<PrepareRenameResponse>> {
        let uri = params.text_document.uri;
        if is_request_file_uri(&uri) {
            return Ok(None);
        }
        let position = params.position;

        let docs = self.documents.read().await;
        let content = match docs.get(&uri.to_string()) {
            Some(c) => c,
            None => return Ok(None),
        };

        let lines: Vec<&str> = content.lines().collect();
        let line_idx = position.line as usize;
        if line_idx >= lines.len() {
            return Ok(None);
        }

        let line = lines[line_idx];
        let char_idx = crate::lsp::position::utf16_col_to_byte(line, position.character as usize);
        if char_idx >= line.len() {
            return Ok(None);
        }

        if let Some(_var_name) = variable_definition::extract_variable_at_position(line, char_idx) {
            if let Some(start) = line[..char_idx].rfind("{{") {
                if let Some(end) = line[char_idx..].find("}}") {
                    let end_byte = char_idx + end + 2;
                    let range = Range::new(
                        Position::new(
                            line_idx as u32,
                            crate::lsp::position::byte_to_utf16_col(line, start) as u32,
                        ),
                        Position::new(
                            line_idx as u32,
                            crate::lsp::position::byte_to_utf16_col(line, end_byte) as u32,
                        ),
                    );
                    Ok(Some(PrepareRenameResponse::Range(range)))
                } else {
                    Ok(None)
                }
            } else {
                Ok(None)
            }
        } else {
            Ok(None)
        }
    }

    async fn rename(&self, params: RenameParams) -> LspResult<Option<WorkspaceEdit>> {
        let uri = params.text_document_position.text_document.uri;
        if is_request_file_uri(&uri) {
            return Ok(None);
        }
        let position = params.text_document_position.position;
        let new_name = params.new_name;

        let docs = self.documents.read().await;
        let content = match docs.get(&uri.to_string()) {
            Some(c) => c,
            None => return Ok(None),
        };

        let lines: Vec<&str> = content.lines().collect();
        let line_idx = position.line as usize;
        if line_idx >= lines.len() {
            return Ok(None);
        }

        let line = lines[line_idx];
        let char_idx = crate::lsp::position::utf16_col_to_byte(line, position.character as usize);
        if char_idx >= line.len() {
            return Ok(None);
        }

        if let Some(var_name) = variable_definition::extract_variable_at_position(line, char_idx) {
            match variable_definition::build_rename_edits(
                content,
                &var_name,
                &new_name,
                uri.as_str(),
            ) {
                Some(changes) => Ok(Some(WorkspaceEdit {
                    changes: Some(changes),
                    ..Default::default()
                })),
                None => Ok(None),
            }
        } else {
            Ok(None)
        }
    }

    async fn signature_help(
        &self,
        params: SignatureHelpParams,
    ) -> LspResult<Option<SignatureHelp>> {
        let uri = params.text_document_position_params.text_document.uri;
        if is_request_file_uri(&uri) {
            return Ok(None);
        }
        let position = params.text_document_position_params.position;

        let docs = self.documents.read().await;
        let content = match docs.get(&uri.to_string()) {
            Some(c) => c,
            None => return Ok(None),
        };

        let lines: Vec<&str> = content.lines().collect();
        let line_idx = position.line as usize;
        if line_idx >= lines.len() {
            return Ok(None);
        }

        let line = lines[line_idx];
        let char_idx = crate::lsp::position::utf16_col_to_byte(line, position.character as usize);
        if char_idx >= line.len() {
            return Ok(None);
        }

        if let Some(at_pos) = line[..char_idx].rfind('@')
            && let Some(paren_pos) = line[at_pos..].find('(')
        {
            let plugin_name = &line[at_pos + 1..at_pos + paren_pos];
            let open_paren_abs = at_pos + paren_pos;
            let active_param = infer_active_parameter(line, open_paren_abs, char_idx);

            let signatures = get_plugin_signatures();
            if let Some(sig) = signatures.get(plugin_name) {
                return Ok(Some(SignatureHelp {
                    signatures: vec![SignatureInformation {
                        label: sig.label.clone(),
                        documentation: Some(Documentation::String(sig.documentation.clone())),
                        parameters: Some(sig.parameters.clone()),
                        active_parameter: None,
                    }],
                    active_signature: Some(0),
                    active_parameter: Some(active_param),
                }));
            }
        }

        Ok(None)
    }

    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> LspResult<Option<SemanticTokensResult>> {
        let uri = params.text_document.uri;
        let (content, version) = match self.document_snapshot(&uri).await {
            Some(snapshot) => snapshot,
            None => return Ok(None),
        };

        if let Some((cached_ver, cached_tokens)) = self
            .semantic_tokens_cache
            .read()
            .await
            .get(&uri.to_string())
            .cloned()
            && cached_ver == version
        {
            return Ok(Some(SemanticTokensResult::Tokens(cached_tokens)));
        }

        let tokens = crate::lsp::build_semantic_tokens(&content);
        self.semantic_tokens_cache
            .write()
            .await
            .insert(uri.to_string(), (version, tokens.clone()));
        Ok(Some(SemanticTokensResult::Tokens(tokens)))
    }

    async fn folding_range(
        &self,
        params: FoldingRangeParams,
    ) -> LspResult<Option<Vec<FoldingRange>>> {
        let uri = params.text_document.uri;
        if is_request_file_uri(&uri) {
            return Ok(None);
        }

        let docs = self.documents.read().await;
        let content = match docs.get(&uri.to_string()) {
            Some(c) => c,
            None => return Ok(None),
        };

        let ranges = crate::lsp::build_folding_ranges(content);
        Ok(Some(ranges))
    }

    async fn inlay_hint(&self, params: InlayHintParams) -> LspResult<Option<Vec<InlayHint>>> {
        let uri = params.text_document.uri;
        let range = params.range;
        let (content, version) = match self.document_snapshot(&uri).await {
            Some(snapshot) => snapshot,
            None => return Ok(None),
        };
        let cache_key = Self::inlay_cache_key(&uri, &range);

        if let Some((cached_ver, cached_hints)) =
            self.inlay_hints_cache.read().await.get(&cache_key).cloned()
            && cached_ver == version
        {
            return Ok(Some(cached_hints));
        }

        let hints = crate::lsp::build_inlay_hints(&content, range);
        self.inlay_hints_cache
            .write()
            .await
            .insert(cache_key, (version, hints.clone()));
        Ok(Some(hints))
    }
}

struct LspPluginSignature {
    label: String,
    documentation: String,
    parameters: Vec<ParameterInformation>,
}

fn family_of(uri: &Url) -> crate::parser::ast::Family {
    let name = uri
        .to_file_path()
        .ok()
        .and_then(|p| p.to_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| uri.to_string());
    crate::parser::ast::Family::of(&name)
}

fn is_request_file_uri(uri: &Url) -> bool {
    uri.path()
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.').map(|(_, ext)| ext))
        .is_some_and(|ext| ext.eq_ignore_ascii_case("http") || ext.eq_ignore_ascii_case("rest"))
}

fn byte_offset_to_position(source: &str, offset: usize) -> Position {
    let prefix = source.get(..offset).unwrap_or(source);
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count();
    let line_text = prefix.rsplit('\n').next().unwrap_or_default();
    Position::new(
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(line_text.encode_utf16().count()).unwrap_or(u32::MAX),
    )
}

fn operation_path(uri: &Url) -> Option<String> {
    let path = uri.to_file_path().ok()?;
    let extension = path.extension()?.to_str()?;
    if !["gctf", "httf", "apif"]
        .iter()
        .any(|supported| extension.eq_ignore_ascii_case(supported))
    {
        return None;
    }
    Some(path.to_string_lossy().into_owned())
}

fn current_file_operation_actions(path: String) -> Vec<CodeActionOrCommand> {
    [
        ("Run this file", "grpctestify.run"),
        ("Check this file", "grpctestify.check"),
        ("Format this file", "grpctestify.fmt"),
        ("Inspect this file", "grpctestify.inspect"),
        ("Explain this file", "grpctestify.explain"),
    ]
    .into_iter()
    .map(|(title, command)| {
        CodeActionOrCommand::Command(tower_lsp::lsp_types::Command {
            title: title.to_string(),
            command: command.to_string(),
            arguments: Some(vec![serde_json::Value::String(path.clone())]),
        })
    })
    .collect()
}

fn get_plugin_signatures() -> std::collections::HashMap<String, LspPluginSignature> {
    use std::collections::HashMap;

    let mut signatures = HashMap::new();
    let manager = crate::execution::plugin_dir::build_plugin_manager();

    for plugin in manager.list() {
        let name = plugin.name();
        let normalized = name.trim_start_matches('@').to_string();
        let signature = plugin.signature();
        let template: Vec<&str> = signature.arg_names.to_vec();
        let label = if template.is_empty() {
            format!("@{}()", normalized)
        } else {
            format!("@{}({})", normalized, template.join(", "))
        };

        let return_type_name = signature.return_type.display_name();
        let purity = match signature.purity {
            PluginPurity::Pure => "pure",
            PluginPurity::ContextDependent => "context-dependent",
            PluginPurity::Impure => "impure",
        };

        let documentation = format!(
            "{}\n\nReturns: {} | Purity: {} | Deterministic: {} | Idempotent: {}",
            plugin.description(),
            return_type_name,
            purity,
            signature.deterministic,
            signature.idempotent
        );

        let parameters = template
            .into_iter()
            .map(|p| ParameterInformation {
                label: ParameterLabel::Simple(p.to_string()),
                documentation: None,
            })
            .collect();

        signatures.insert(
            normalized,
            LspPluginSignature {
                label,
                documentation,
                parameters,
            },
        );
    }

    signatures
}

fn infer_active_parameter(line: &str, open_paren_abs: usize, cursor_idx: usize) -> u32 {
    let start = (open_paren_abs + 1).min(line.len());
    let end = cursor_idx.min(line.len());
    if end <= start {
        return 0;
    }

    let mut commas = 0u32;

    for item in crate::parser::text_scanner::TextScanner::new(
        &line[start..end],
        crate::parser::text_scanner::CommentRules::default(),
    ) {
        if item.state == crate::parser::text_scanner::TextState::InCode
            && item.ch == ','
            && item.bracket_depth == 0
        {
            commas += 1;
        }
    }

    commas
}

pub async fn start_lsp_server() -> Result<()> {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = LspService::new(GrpctestifyLsp::new);
    Server::new(stdin, stdout, socket).serve(service).await;

    Ok(())
}
