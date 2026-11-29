#![allow(clippy::unwrap_used, clippy::expect_used)]
use anyhow::Result;
use apif_grpc_transport::client::GrpcClient as _;
use apif_grpc_transport::types::RequestPayload;
use futures::stream::{Stream, StreamExt};
use prost_reflect::DynamicMessage;
use serde_json::Value;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

pub use apif_grpc_transport::error::GrpcError;

type PreparedRequestMessages = Vec<Result<Arc<DynamicMessage>, GrpcError>>;

pub struct GrpcClient {
    inner: ClientInner,
}

enum ClientInner {
    Tonic(apif_grpc_transport::tonic::client::TonicGrpcClient),
    Http {
        config: apif_grpc_transport::config::GrpcClientConfig,
        pool: Option<prost_reflect::DescriptorPool>,
    },
}

impl GrpcClient {
    pub async fn new(config: apif_grpc_transport::config::GrpcClientConfig) -> Result<Self> {
        match config.protocol {
            apif_grpc_transport::config::WireProtocol::Grpc => Ok(Self {
                inner: ClientInner::Tonic(
                    apif_grpc_transport::tonic::client::TonicGrpcClient::new(config).await?,
                ),
            }),
            apif_grpc_transport::config::WireProtocol::GrpcWeb
            | apif_grpc_transport::config::WireProtocol::ConnectRpc => {
                let pool = if config.proto_config.is_some() {
                    Some(
                        (*apif_grpc_transport::tonic::descriptor::load_descriptors(&config)
                            .await?)
                            .clone(),
                    )
                } else {
                    crate::grpc::web_reflection::pool_for(&config).await?
                };
                Ok(Self {
                    inner: ClientInner::Http { config, pool },
                })
            }
        }
    }

    pub fn descriptor_pool(&self) -> &prost_reflect::DescriptorPool {
        match &self.inner {
            ClientInner::Tonic(c) => c.descriptor_pool(),
            ClientInner::Http { pool, .. } => pool.as_ref().unwrap_or(&EMPTY_POOL),
        }
    }

    pub fn prepare_request_messages(
        &self,
        service_name: &str,
        method_name: &str,
        requests: Vec<Value>,
    ) -> std::result::Result<Option<PreparedRequestMessages>, GrpcError> {
        match &self.inner {
            ClientInner::Tonic(client) => Ok(Some(client.prepare_request_messages(
                service_name,
                method_name,
                requests,
            )?)),
            ClientInner::Http { .. } => Ok(None),
        }
    }

    pub async fn reflect_rpc_mode(&self, service_name: &str, method_name: &str) -> Option<RpcMode> {
        match &self.inner {
            ClientInner::Http { config, .. }
                if config.protocol == crate::grpc::WireProtocol::ConnectRpc =>
            {
                crate::grpc::web_reflection::resolve_rpc_mode(config, service_name, method_name)
                    .await
            }
            _ => None,
        }
    }

    pub fn describe(&self, symbol: Option<&str>) -> Result<String> {
        match &self.inner {
            ClientInner::Tonic(c) => {
                let pool = c.descriptor_pool();
                Self::describe_pool(pool, symbol)
            }
            ClientInner::Http { .. } => {
                anyhow::bail!("describe is not supported for HTTP transport")
            }
        }
    }

    fn describe_pool(pool: &prost_reflect::DescriptorPool, symbol: Option<&str>) -> Result<String> {
        if let Some(sym) = symbol {
            let parts: Vec<&str> = sym.split('/').collect();
            if parts.len() != 2 {
                if let Some(service) = pool.get_service_by_name(sym) {
                    let mut out = format!("Service: {}\n", service.name());
                    for m in service.methods() {
                        out.push_str(&format!(
                            "  rpc {}({}) returns ({});\n",
                            m.name(),
                            m.input().name(),
                            m.output().name()
                        ));
                    }
                    return Ok(out);
                }
                return Ok(format!(
                    "Invalid symbol: {}. Expected 'package.Service/Method' or 'package.Service'",
                    sym
                ));
            }
            let svc = pool
                .get_service_by_name(parts[0])
                .ok_or_else(|| anyhow::anyhow!("Service '{}' not found", parts[0]))?;
            let m = svc
                .methods()
                .find(|m| m.name() == parts[1])
                .ok_or_else(|| anyhow::anyhow!("Method '{}' not found", parts[1]))?;
            Ok(format!(
                "rpc {}({}) returns ({})\n  Input: {}\n  Output: {}",
                m.name(),
                m.input().name(),
                m.output().name(),
                m.input().full_name(),
                m.output().full_name()
            ))
        } else {
            let services: Vec<_> = pool.services().map(|s| s.name().to_string()).collect();
            Ok(format!(
                "Services ({}):\n  - {}",
                services.len(),
                services.join("\n  - ")
            ))
        }
    }

    pub async fn call_stream(
        &mut self,
        service_name: &str,
        method_name: &str,
        requests: impl Stream<Item = RequestPayload> + Send + 'static,
        rpc_mode: Option<RpcMode>,
    ) -> Result<(
        HashMap<String, String>,
        Pin<Box<dyn Stream<Item = Result<StreamItem, GrpcError>> + Send + 'static>>,
    )> {
        match &mut self.inner {
            ClientInner::Tonic(c) => {
                let (headers, stream) = c
                    .call_stream(service_name, method_name, Box::pin(requests))
                    .await?;
                Ok((headers, Box::pin(stream)))
            }
            ClientInner::Http { config, .. } => {
                use crate::grpc::TransportRef;
                use futures::stream;

                let needs_collect = matches!(
                    rpc_mode,
                    Some(crate::grpc::RpcMode::ClientStream | crate::grpc::RpcMode::Bidi)
                );
                if needs_collect {
                    let all: Vec<RequestPayload> = requests.collect().await;
                    if all.is_empty() {
                        return Ok((HashMap::new(), Box::pin(stream::iter(vec![]))));
                    }
                    let all = all
                        .into_iter()
                        .map(request_payload_to_json)
                        .collect::<Result<Vec<_>>>()?;

                    let (
                        messages,
                        trailers,
                        error,
                        headers,
                        request_payload_bytes,
                        response_payload_bytes,
                    ) = send_framed_stream(config, service_name, method_name, &all).await?;

                    let mut items =
                        Self::convert_result(messages, trailers, error, headers.clone());
                    items.push(Ok(StreamItem::PayloadMetrics {
                        request_bytes: request_payload_bytes,
                        response_bytes: response_payload_bytes,
                    }));
                    return Ok((headers.clone(), Box::pin(stream::iter(items))));
                }

                let request_body = {
                    let mut pinned = Box::pin(requests);
                    pinned
                        .next()
                        .await
                        .map(request_payload_to_json)
                        .transpose()?
                        .unwrap_or(Value::Null)
                };

                let mut transport = TransportRef::new(config).await?;
                let result = transport
                    .execute(config, service_name, method_name, request_body, rpc_mode)
                    .await;

                let headers = result.headers.clone();
                let messages = result.messages;
                let trailers = result.trailers;
                let error = result.error;
                let request_payload_bytes = result.request_payload_bytes;
                let response_payload_bytes = result.response_payload_bytes;

                let mut items = Self::convert_result(messages, trailers, error, headers.clone());
                items.push(Ok(StreamItem::PayloadMetrics {
                    request_bytes: request_payload_bytes,
                    response_bytes: response_payload_bytes,
                }));
                Ok((headers, Box::pin(stream::iter(items))))
            }
        }
    }

    pub async fn call(
        &mut self,
        service_name: &str,
        method_name: &str,
        requests: Vec<Value>,
    ) -> Result<TestResponse> {
        let stream = futures::stream::iter(requests.into_iter().map(RequestPayload::Json));
        let (headers, mut stream) = self
            .call_stream(service_name, method_name, stream, None)
            .await?;
        let mut messages = Vec::new();
        let mut trailers = HashMap::new();
        while let Some(item) = stream.next().await {
            match item.map_err(|e| anyhow::anyhow!("gRPC error: {} {}", e.code, e.message))? {
                StreamItem::Message(m) => messages.push(m),
                StreamItem::Trailers(t) => trailers.extend(t),
                StreamItem::PayloadMetrics { .. } => {}
            }
        }
        Ok(TestResponse {
            headers,
            messages,
            trailers,
        })
    }

    fn convert_result(
        messages: Vec<Value>,
        trailers: HashMap<String, String>,
        error: Option<GrpcError>,
        headers: HashMap<String, String>,
    ) -> Vec<Result<StreamItem, GrpcError>> {
        let mut items: Vec<Result<StreamItem, GrpcError>> = Vec::new();

        if let Some(err) = error {
            let mut err_trailers = trailers;
            for (k, v) in &headers {
                err_trailers.entry(k.clone()).or_insert_with(|| v.clone());
            }
            items.push(Err(GrpcError::with_metadata(
                err.code,
                err.message,
                err.details,
                err_trailers,
            )));
        } else {
            for msg in messages {
                items.push(Ok(StreamItem::Message(msg)));
            }
            if !trailers.is_empty() {
                items.push(Ok(StreamItem::Trailers(trailers)));
            }
        }

        items
    }
}

fn request_payload_to_json(payload: RequestPayload) -> Result<Value> {
    match payload {
        RequestPayload::Json(value) => Ok(value),
        RequestPayload::Error(error) => Err(anyhow::anyhow!(error.to_string())),
        RequestPayload::Dynamic(_) => {
            anyhow::bail!("prebuilt protobuf messages are only supported by tonic transport")
        }
        RequestPayload::Bytes(_) => {
            anyhow::bail!("pre-encoded protobuf messages are only supported by tonic transport")
        }
    }
}

#[cfg(test)]
mod convert_result_tests {
    use super::*;

    #[cfg(not(miri))]
    #[tokio::test]
    async fn http_client_loads_editions_proto_without_reflection() {
        let workspace = tempfile::tempdir().expect("temporary workspace");
        let proto = workspace.path().join("service.proto");
        std::fs::write(
            &proto,
            "edition = \"2024\";\npackage editions;\nmessage Request { int32 value = 1; }\nmessage Reply {}\nservice Service { rpc Call(Request) returns (Reply); }\n",
        )
        .expect("write proto");
        let config = GrpcClientConfig {
            address: "127.0.0.1:1".to_string(),
            protocol: WireProtocol::ConnectRpc,
            proto_config: Some(Arc::new(ProtoConfig {
                files: vec![proto.to_string_lossy().into_owned()],
                import_paths: vec![workspace.path().to_string_lossy().into_owned()],
                descriptor: None,
                descriptor_set_bytes: None,
            })),
            ..Default::default()
        };

        let client = GrpcClient::new(config).await.expect("create HTTP client");

        let method = client
            .descriptor_pool()
            .get_service_by_name("editions.Service")
            .expect("local service")
            .methods()
            .next()
            .expect("method");
        assert!(
            method
                .input()
                .get_field_by_name("value")
                .expect("field")
                .supports_presence()
        );
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn structured_error_passes_through_with_trailers_folded() {
        let mut trailers = HashMap::new();
        trailers.insert("x-trace".to_string(), "t-1".to_string());
        let mut headers = HashMap::new();
        headers.insert("x-h".to_string(), "hv".to_string());

        let nasty = "bad: code=42 message=nested details=[inline]";
        let err = GrpcError::with_details(3, nasty, b"[{\"k\":\"v\"}]".to_vec());

        let items = GrpcClient::convert_result(vec![], trailers, Some(err), headers);
        assert_eq!(items.len(), 1);
        let e = items.into_iter().next().unwrap().unwrap_err();
        assert_eq!(e.code, 3);
        assert_eq!(e.message, nasty);
        assert_eq!(e.details, b"[{\"k\":\"v\"}]".to_vec());
        assert_eq!(e.metadata.get("x-trace").unwrap(), "t-1");
        assert_eq!(e.metadata.get("x-h").unwrap(), "hv");
    }

    #[cfg_attr(miri, ignore)]
    #[test]
    fn no_error_emits_messages_then_trailers() {
        let mut trailers = HashMap::new();
        trailers.insert("grpc-status".to_string(), "0".to_string());
        let items = GrpcClient::convert_result(
            vec![Value::String("m".into())],
            trailers,
            None,
            HashMap::new(),
        );
        assert_eq!(items.len(), 2);
        assert!(matches!(items[0], Ok(StreamItem::Message(_))));
        assert!(matches!(items[1], Ok(StreamItem::Trailers(_))));
    }
}

#[derive(Debug, Clone)]
pub struct TestResponse {
    pub headers: HashMap<String, String>,
    pub messages: Vec<Value>,
    pub trailers: HashMap<String, String>,
}

static EMPTY_POOL: std::sync::LazyLock<prost_reflect::DescriptorPool> =
    std::sync::LazyLock::new(|| {
        prost_reflect::DescriptorPool::from_file_descriptor_set(
            prost_types::FileDescriptorSet::default(),
        )
        .expect("empty FileDescriptorSet should always be valid")
    });

pub use apif_grpc_transport::config::{
    CompressionMode, GrpcClientConfig, ProtoConfig, TlsConfig, WireProtocol,
};
pub use apif_grpc_transport::types::{RpcMode, StreamItem};

pub(crate) async fn send_framed_stream(
    config: &apif_grpc_transport::config::GrpcClientConfig,
    service_name: &str,
    method_name: &str,
    all: &[Value],
) -> Result<(
    Vec<Value>,
    HashMap<String, String>,
    Option<apif_grpc_transport::GrpcError>,
    HashMap<String, String>,
    u64,
    u64,
)> {
    if config.protocol == crate::grpc::WireProtocol::GrpcWeb {
        let body = crate::grpc::web::encode_multi_request_grpc_web(all);
        let (_status, response_bytes, headers) = crate::grpc::web::send_http_post(
            config,
            service_name,
            method_name,
            "application/grpc-web+json",
            &body,
        )
        .await
        .map_err(|e| anyhow::anyhow!("{}", e))?;

        let (mut m, t, mut e) =
            crate::grpc::web::parse_grpc_web_framed_json_public(&response_bytes);
        crate::grpc::web::enrich_grpc_web_error(&mut m, &mut e);

        return Ok((
            m,
            t,
            e,
            headers,
            crate::grpc::web::framed_application_payload_bytes(&body),
            crate::grpc::web::framed_application_payload_bytes(&response_bytes),
        ));
    }

    let body = crate::grpc::web::encode_multi_request(all);
    let (_status, response_bytes, headers) = crate::grpc::web::send_http_post(
        config,
        service_name,
        method_name,
        "application/connect+json",
        &body,
    )
    .await
    .map_err(|e| anyhow::anyhow!("{}", e))?;

    let (m, t, e) = crate::grpc::web::parse_connect_framed_public(&response_bytes, None, &headers);

    Ok((
        m,
        t,
        e,
        headers,
        crate::grpc::web::framed_application_payload_bytes(&body),
        crate::grpc::web::framed_application_payload_bytes(&response_bytes),
    ))
}
