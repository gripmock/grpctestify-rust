#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "servers/servers.rs"]
mod servers;

use grpctestify::grpc::client::{CompressionMode, GrpcClient, GrpcClientConfig, ProtoConfig};
use serde_json::json;
use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tonic::{
    codegen::http::Request,
    transport::{Identity, Server, ServerTlsConfig},
};
use tower::{Layer, Service};

const TEST_SERVERS_DESCRIPTOR: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/test_servers_descriptor.bin"));
const TEST_CERT_PEM: &str = include_str!("fixtures/grpc-authority-cert.pem");
const TEST_KEY_PEM: &str = include_str!("fixtures/grpc-authority-key.pem");

#[derive(Clone)]
struct AuthorityCaptureLayer(Arc<Mutex<Option<String>>>);

impl<S> Layer<S> for AuthorityCaptureLayer {
    type Service = AuthorityCaptureService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        AuthorityCaptureService {
            inner,
            authority: self.0.clone(),
        }
    }
}

#[derive(Clone)]
struct AuthorityCaptureService<S> {
    inner: S,
    authority: Arc<Mutex<Option<String>>>,
}

impl<S, B> Service<Request<B>> for AuthorityCaptureService<S>
where
    S: Service<Request<B>> + Unpin,
    S::Future: Send + 'static,
    S::Response: Send + 'static,
    S::Error: Send + 'static,
    B: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        if request.headers().contains_key("x-capture-authority") {
            *self.authority.lock().expect("authority lock") = request
                .uri()
                .authority()
                .map(|authority| authority.as_str().to_string());
        }
        let response = self.inner.call(request);
        Box::pin(response)
    }
}

#[tokio::test]
async fn tonic_requests_use_the_configured_authority() {
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("install rustls crypto provider");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let address = listener.local_addr().expect("server address");
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let seen_authority = Arc::new(Mutex::new(None));
    let service = servers::echo::echo_proto::echo_service_server::EchoServiceServer::new(
        servers::echo::EchoServiceImpl,
    );
    let layer = AuthorityCaptureLayer(seen_authority.clone());
    tokio::spawn(async move {
        Server::builder()
            .tls_config(
                ServerTlsConfig::new().identity(Identity::from_pem(TEST_CERT_PEM, TEST_KEY_PEM)),
            )
            .expect("TLS server config")
            .layer(layer)
            .add_service(service)
            .serve_with_incoming(incoming)
            .await
            .expect("test server");
    });
    let descriptor = tempfile::NamedTempFile::new().expect("descriptor temp file");
    let ca_cert = tempfile::NamedTempFile::new().expect("CA certificate temp file");
    std::fs::write(ca_cert.path(), TEST_CERT_PEM).expect("write CA certificate");
    std::fs::write(descriptor.path(), TEST_SERVERS_DESCRIPTOR).expect("write descriptor");
    let config = GrpcClientConfig {
        address: address.to_string(),
        authority: Some("requested.authority:8443".to_string()),
        timeout_seconds: 5,
        tls_config: Some(std::sync::Arc::new(grpctestify::grpc::client::TlsConfig {
            ca_cert_path: Some(ca_cert.path().to_string_lossy().to_string()),
            server_name: Some("localhost".to_string()),
            ..Default::default()
        })),
        proto_config: Some(std::sync::Arc::new(ProtoConfig {
            files: vec![],
            import_paths: vec![],
            descriptor: Some(descriptor.path().to_string_lossy().to_string()),
            descriptor_set_bytes: None,
        })),
        metadata: Some(std::sync::Arc::new(HashMap::from([(
            "x-capture-authority".to_string(),
            "true".to_string(),
        )]))),
        compression: CompressionMode::None,
        ..Default::default()
    };
    let mut client = GrpcClient::new(config).await.expect("gRPC client");

    let response = client
        .call(
            "echo.EchoService",
            "SayHello",
            vec![json!({"message": "authority check"})],
        )
        .await
        .expect("gRPC call");

    assert_eq!(response.messages[0]["message"], "Hello, authority check!");
    assert_eq!(
        seen_authority.lock().expect("authority lock").as_deref(),
        Some("requested.authority:8443")
    );
}
