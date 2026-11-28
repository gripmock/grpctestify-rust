use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use futures::Stream;
use serde_json::Value;

use crate::application::target_policy::TargetPolicy;
use crate::grpc::{
    CompressionMode, GrpcClient, GrpcClientConfig, ProtoConfig, RequestPayload, RpcMode,
    StreamItem, TlsConfig, TransportRef, WireProtocol,
};

type PreparedRequestMessages =
    Option<Vec<Result<std::sync::Arc<prost_reflect::DynamicMessage>, crate::grpc::GrpcError>>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallProtocol {
    Http { method: String },
    Grpc,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallInput {
    pub endpoint: String,
    pub address: Option<String>,
    pub protocol: CallProtocol,
    pub headers: Vec<(String, String)>,
    pub body: Option<Value>,
    pub http_raw_body: Option<String>,
    pub http_raw_body_bytes: Option<Vec<u8>>,
    pub follow_redirects: bool,
    pub grpc_options: Option<GrpcCallOptions>,
    pub network_policy: Option<TargetPolicy>,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrpcCallOptions {
    pub protocol: WireProtocol,
    pub authority: Option<String>,
    pub tls_config: Option<TlsConfig>,
    pub proto_config: Option<ProtoConfig>,
    pub compression: CompressionMode,
    pub connection_id: u64,
    pub messages: Vec<Value>,
}

pub struct GrpcCallSession {
    client: GrpcClient,
    service: String,
    method: String,
}

impl GrpcCallSession {
    pub fn descriptor_pool(&self) -> &prost_reflect::DescriptorPool {
        self.client.descriptor_pool()
    }

    pub fn prepare_request_messages(
        &self,
        requests: Vec<Value>,
    ) -> std::result::Result<PreparedRequestMessages, crate::grpc::GrpcError> {
        self.client
            .prepare_request_messages(&self.service, &self.method, requests)
    }

    pub async fn reflect_rpc_mode(&self) -> Option<RpcMode> {
        self.client
            .reflect_rpc_mode(&self.service, &self.method)
            .await
    }

    pub async fn call_stream(
        &mut self,
        requests: impl Stream<Item = RequestPayload> + Send + 'static,
        rpc_mode: Option<RpcMode>,
    ) -> anyhow::Result<(
        std::collections::HashMap<String, String>,
        std::pin::Pin<
            Box<dyn Stream<Item = Result<StreamItem, crate::grpc::GrpcError>> + Send + 'static>,
        >,
    )> {
        self.client
            .call_stream(&self.service, &self.method, requests, rpc_mode)
            .await
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallFailureKind {
    Protocol,
    Timeout,
    Transport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallFailure {
    pub kind: CallFailureKind,
    pub code: Option<i32>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CallOutcome {
    Http(HttpCallResult),
    Grpc(GrpcCallResult),
    Failure(CallFailure),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HttpCallResult {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub raw_headers: Vec<(String, String)>,
    pub body: Value,
    pub raw_body: String,
    pub raw_body_bytes: Vec<u8>,
    pub duration_ms: u64,
    pub stream_stop: Option<apif_http_transport::stream::StreamStop>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GrpcCallResult {
    pub messages: Vec<Value>,
    pub message_offsets_ms: Vec<u64>,
    pub status: Option<CallFailure>,
    pub headers: HashMap<String, String>,
    pub trailers: HashMap<String, String>,
    pub shape: Option<String>,
    pub duration_ms: u64,
}

pub async fn execute_call(input: CallInput) -> CallOutcome {
    execute_call_with_http_options(input, apif_http_transport::HttpRequestOptions::default()).await
}

pub async fn execute_call_with_http_options(
    input: CallInput,
    http_options: apif_http_transport::HttpRequestOptions,
) -> CallOutcome {
    let deadline = input.timeout;
    match tokio::time::timeout(deadline, execute_call_inner(input, http_options)).await {
        Ok(outcome) => outcome,
        Err(_) => CallOutcome::Failure(CallFailure {
            kind: CallFailureKind::Timeout,
            code: None,
            message: "call deadline exceeded".into(),
        }),
    }
}

pub async fn open_grpc_session(input: CallInput) -> Result<GrpcCallSession, CallFailure> {
    match tokio::time::timeout(input.timeout, open_grpc_session_inner(input)).await {
        Ok(result) => result,
        Err(_) => Err(CallFailure {
            kind: CallFailureKind::Timeout,
            code: None,
            message: "call deadline exceeded".into(),
        }),
    }
}

async fn open_grpc_session_inner(input: CallInput) -> Result<GrpcCallSession, CallFailure> {
    if input.protocol != CallProtocol::Grpc {
        return Err(CallFailure {
            kind: CallFailureKind::Protocol,
            code: None,
            message: "stream session requires gRPC protocol".into(),
        });
    }
    let Some((service, method)) = input.endpoint.split_once('/') else {
        return Err(CallFailure {
            kind: CallFailureKind::Protocol,
            code: None,
            message: "gRPC endpoint must be Service/Method".into(),
        });
    };
    if service.is_empty() || method.is_empty() || method.contains('/') {
        return Err(CallFailure {
            kind: CallFailureKind::Protocol,
            code: None,
            message: "gRPC endpoint must be Service/Method".into(),
        });
    }
    let Some(address) = input.address else {
        return Err(CallFailure {
            kind: CallFailureKind::Transport,
            code: None,
            message: "gRPC call requires an address".into(),
        });
    };
    let options = input.grpc_options.unwrap_or_default();
    let resolved_addresses = if let Some(policy) = &input.network_policy {
        match policy.resolve_target(&address, "http").await {
            Ok(addresses) => Some(std::sync::Arc::new(addresses)),
            Err(error) => {
                return Err(CallFailure {
                    kind: CallFailureKind::Transport,
                    code: None,
                    message: error.to_string(),
                });
            }
        }
    } else {
        None
    };
    let config = GrpcClientConfig {
        address,
        authority: options.authority,
        timeout_seconds: input.timeout.as_secs().max(1),
        tls_config: options.tls_config.map(std::sync::Arc::new),
        proto_config: options.proto_config.map(std::sync::Arc::new),
        metadata: Some(std::sync::Arc::new(input.headers.into_iter().collect())),
        target_service: Some(service.to_string()),
        connection_id: options.connection_id,
        compression: options.compression,
        protocol: options.protocol,
        version: env!("CARGO_PKG_VERSION").to_string(),
        resolved_addresses,
    };
    let client = GrpcClient::new(config).await.map_err(|error| CallFailure {
        kind: CallFailureKind::Transport,
        code: None,
        message: error.to_string(),
    })?;
    Ok(GrpcCallSession {
        client,
        service: service.to_string(),
        method: method.to_string(),
    })
}

async fn execute_call_inner(
    input: CallInput,
    http_options: apif_http_transport::HttpRequestOptions,
) -> CallOutcome {
    let started = Instant::now();
    let resolved_addresses = if let Some(policy) = &input.network_policy {
        let Some(address) = input.address.as_deref() else {
            return transport_failure("network policy calls require an explicit target");
        };
        let scheme = match &input.protocol {
            CallProtocol::Http { .. } => "http",
            CallProtocol::Grpc => "http",
        };
        match policy.resolve_target(address, scheme).await {
            Ok(addresses) => Some(addresses),
            Err(error) => return transport_failure(error.to_string()),
        }
    } else {
        None
    };
    match input.protocol {
        CallProtocol::Http { method } => {
            let url = apif_http_transport::url_for(input.address.as_deref(), &input.endpoint);
            let secrets = input
                .network_policy
                .as_ref()
                .map(|_| sensitive_values(&input.headers))
                .unwrap_or_default();
            let call = apif_http_transport::HttpCall {
                method,
                url,
                headers: input.headers,
                body: input
                    .http_raw_body_bytes
                    .or_else(|| input.http_raw_body.map(String::into_bytes))
                    .or_else(|| input.body.map(|body| body.to_string().into_bytes())),
                timeout: input.timeout,
                follow_redirects: input.follow_redirects,
                options: http_options,
            };
            let answer = match resolved_addresses {
                Some(addresses) => apif_http_transport::send_resolved(call, addresses).await,
                None => apif_http_transport::send(call).await,
            };

            match answer {
                Ok(answer) => {
                    let mut result = HttpCallResult {
                        status: answer.status,
                        headers: answer.headers,
                        raw_headers: answer.raw_headers,
                        body: answer.body,
                        raw_body: answer.raw_body,
                        raw_body_bytes: answer.raw_body_bytes,
                        duration_ms: answer.duration_ms,
                        stream_stop: answer.stream_stop,
                    };
                    redact_http_result(&mut result, &secrets);
                    CallOutcome::Http(result)
                }
                Err(message) if message.ends_with("did not answer in time") => {
                    CallOutcome::Failure(CallFailure {
                        kind: CallFailureKind::Timeout,
                        code: None,
                        message: redact_string(message, &secrets),
                    })
                }
                Err(message) => CallOutcome::Failure(CallFailure {
                    kind: CallFailureKind::Transport,
                    code: None,
                    message: redact_string(message, &secrets),
                }),
            }
        }
        CallProtocol::Grpc => {
            let Some((service, method)) = input.endpoint.split_once('/') else {
                return transport_failure("gRPC endpoint must be Service/Method");
            };
            if service.is_empty() || method.is_empty() || method.contains('/') {
                return transport_failure("gRPC endpoint must be Service/Method");
            }
            let Some(address) = input.address else {
                return transport_failure("gRPC call requires an address");
            };

            let options = input.grpc_options.unwrap_or_default();
            let secrets = input
                .network_policy
                .as_ref()
                .map(|_| sensitive_values(&input.headers))
                .unwrap_or_default();
            let requests = if options.messages.is_empty() {
                input.body.into_iter().collect()
            } else {
                options.messages
            };
            let has_proto_config = options.proto_config.is_some();
            if requests.is_empty() {
                return transport_failure("gRPC call requires at least one request message");
            }
            let config = GrpcClientConfig {
                address,
                authority: options.authority,
                timeout_seconds: input.timeout.as_secs().max(1),
                tls_config: options.tls_config.map(std::sync::Arc::new),
                proto_config: options.proto_config.map(std::sync::Arc::new),
                metadata: Some(std::sync::Arc::new(input.headers.into_iter().collect())),
                target_service: Some(service.to_string()),
                connection_id: options.connection_id,
                compression: options.compression,
                protocol: options.protocol,
                version: env!("CARGO_PKG_VERSION").to_string(),
                resolved_addresses: resolved_addresses.map(std::sync::Arc::new),
            };
            if options.protocol == WireProtocol::Grpc || has_proto_config {
                let pool =
                    match apif_grpc_transport::tonic::descriptor::load_descriptors(&config).await {
                        Ok(pool) => pool,
                        Err(error) => return transport_failure(error.to_string()),
                    };
                let prepared =
                    match apif_grpc_transport::tonic::client::prepare_request_messages_from_pool(
                        &pool,
                        service,
                        method,
                        requests.clone(),
                    ) {
                        Ok(prepared) => prepared,
                        Err(error) => {
                            return CallOutcome::Failure(grpc_failure(error.code, error.message));
                        }
                    };
                if let Some(Err(error)) = prepared.into_iter().find(Result::is_err) {
                    return CallOutcome::Failure(grpc_failure(error.code, error.message));
                }
            }
            let mut transport = match TransportRef::new(&config).await {
                Ok(transport) => transport,
                Err(error) => return transport_failure(error.to_string()),
            };
            let method_info = transport.method_info(service, method);
            let streams_from_client = method_info
                .as_ref()
                .map(|info| info.client_streaming)
                .unwrap_or(requests.len() > 1);
            let shape = method_info
                .as_ref()
                .map(
                    |info| match (info.client_streaming, info.server_streaming) {
                        (true, true) => "duplex",
                        (true, false) => "client",
                        (false, true) => "server",
                        (false, false) => "unary",
                    },
                )
                .map(str::to_string);
            let request_groups = if streams_from_client {
                vec![requests]
            } else {
                requests.into_iter().map(|request| vec![request]).collect()
            };
            let mut messages = Vec::new();
            let mut message_offsets_ms = Vec::new();
            let mut trailers = HashMap::new();
            let mut headers = HashMap::new();
            let mut status = None;
            for requests in request_groups {
                let call_base = started.elapsed().as_millis() as u64;
                let result = if streams_from_client {
                    transport
                        .execute_streaming(&config, service, method, requests, None)
                        .await
                } else {
                    transport
                        .execute(&config, service, method, requests[0].clone(), None)
                        .await
                };
                let elapsed = started.elapsed().as_millis() as u64;
                for offset in &result.message_offsets_ms {
                    message_offsets_ms.push(call_base + offset);
                }
                message_offsets_ms.extend(std::iter::repeat_n(
                    elapsed,
                    result
                        .messages
                        .len()
                        .saturating_sub(result.message_offsets_ms.len()),
                ));
                messages.extend(result.messages);
                trailers.extend(result.trailers);
                if headers.is_empty() {
                    headers = result.headers;
                }
                if let Some(error) = result.error {
                    status = Some(grpc_failure(error.code, error.message));
                    trailers.extend(error.metadata);
                    break;
                }
            }

            let mut result = GrpcCallResult {
                messages,
                message_offsets_ms,
                status,
                headers,
                trailers,
                shape,
                duration_ms: started.elapsed().as_millis() as u64,
            };
            redact_grpc_result(&mut result, &secrets);
            CallOutcome::Grpc(result)
        }
    }
}

fn sensitive_values(headers: &[(String, String)]) -> Vec<String> {
    headers
        .iter()
        .filter(|(name, _)| {
            let name = name.to_ascii_lowercase();
            [
                "authorization",
                "cookie",
                "token",
                "secret",
                "password",
                "credential",
                "api-key",
            ]
            .iter()
            .any(|marker| name.contains(marker))
        })
        .map(|(_, value)| value.clone())
        .filter(|value| !value.is_empty())
        .collect()
}

fn redact_string(mut value: String, secrets: &[String]) -> String {
    for secret in secrets {
        value = value.replace(secret, "[REDACTED]");
    }
    value
}

fn redact_json(value: &mut Value, secrets: &[String]) {
    match value {
        Value::String(value) => {
            *value = redact_string(std::mem::take(value), secrets);
        }
        Value::Array(values) => values
            .iter_mut()
            .for_each(|value| redact_json(value, secrets)),
        Value::Object(values) => values
            .values_mut()
            .for_each(|value| redact_json(value, secrets)),
        _ => {}
    }
}

fn redact_map(values: &mut HashMap<String, String>, secrets: &[String]) {
    values.values_mut().for_each(|value| {
        *value = redact_string(std::mem::take(value), secrets);
    });
}

fn redact_http_result(result: &mut HttpCallResult, secrets: &[String]) {
    redact_map(&mut result.headers, secrets);
    result
        .raw_headers
        .iter_mut()
        .for_each(|(_, value)| *value = redact_string(std::mem::take(value), secrets));
    redact_json(&mut result.body, secrets);
    result.raw_body = redact_string(std::mem::take(&mut result.raw_body), secrets);
}

fn redact_grpc_result(result: &mut GrpcCallResult, secrets: &[String]) {
    result
        .messages
        .iter_mut()
        .for_each(|message| redact_json(message, secrets));
    if let Some(status) = &mut result.status {
        status.message = redact_string(std::mem::take(&mut status.message), secrets);
    }
    redact_map(&mut result.headers, secrets);
    redact_map(&mut result.trailers, secrets);
}

fn grpc_failure(code: u32, message: String) -> CallFailure {
    CallFailure {
        kind: if code == 4 {
            CallFailureKind::Timeout
        } else {
            CallFailureKind::Protocol
        },
        code: Some(code as i32),
        message,
    }
}

fn transport_failure(message: impl Into<String>) -> CallOutcome {
    CallOutcome::Failure(CallFailure {
        kind: CallFailureKind::Transport,
        code: None,
        message: message.into(),
    })
}
