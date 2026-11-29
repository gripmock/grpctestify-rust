use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WireProtocol {
    #[default]
    Grpc,
    GrpcWeb,
    ConnectRpc,
}

impl std::str::FromStr for WireProtocol {
    type Err = std::convert::Infallible;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "grpc-web" => Self::GrpcWeb,
            "connectrpc" => Self::ConnectRpc,
            _ => Self::Grpc,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct TlsConfig {
    pub ca_cert_path: Option<String>,
    pub client_cert_path: Option<String>,
    pub client_key_path: Option<String>,
    pub server_name: Option<String>,
    pub insecure_skip_verify: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ProtoConfig {
    pub files: Vec<String>,
    pub import_paths: Vec<String>,
    pub descriptor: Option<String>,
    pub descriptor_set_bytes: Option<Arc<[u8]>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompressionMode {
    #[default]
    None,
    Gzip,
}

#[derive(Debug, Clone)]
pub struct GrpcClientConfig {
    pub address: String,
    pub authority: Option<String>,
    pub timeout_seconds: u64,
    pub tls_config: Option<Arc<TlsConfig>>,
    pub proto_config: Option<Arc<ProtoConfig>>,
    pub metadata: Option<Arc<HashMap<String, String>>>,
    pub target_service: Option<String>,
    pub compression: CompressionMode,
    pub connection_id: u64,
    pub protocol: WireProtocol,
    pub version: String,
    pub resolved_addresses: Option<Arc<Vec<SocketAddr>>>,
}

impl Default for GrpcClientConfig {
    fn default() -> Self {
        Self {
            address: String::new(),
            authority: None,
            timeout_seconds: 0,
            tls_config: None,
            proto_config: None,
            metadata: None,
            target_service: None,
            compression: CompressionMode::default(),
            connection_id: 0,
            protocol: WireProtocol::default(),
            version: "unknown".to_string(),
            resolved_addresses: None,
        }
    }
}
