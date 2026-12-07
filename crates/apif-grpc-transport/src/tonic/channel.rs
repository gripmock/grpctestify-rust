use super::proxy::ProxyEnv;
use crate::config::{GrpcClientConfig, TlsConfig};
use anyhow::{Context, Result};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{LazyLock, OnceLock};
use std::time::Duration;
use tokio::sync::RwLock;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Identity};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ChannelCacheKey {
    address: String,
    authority: Option<String>,
    timeout_seconds: u64,
    tls_config: Option<std::sync::Arc<TlsConfig>>,
    resolved_addresses: Option<std::sync::Arc<Vec<SocketAddr>>>,
    connection_id: u64,
}

struct BoundedChannelCache {
    map: HashMap<ChannelCacheKey, Channel>,
    order: VecDeque<ChannelCacheKey>,
    capacity: usize,
}

impl BoundedChannelCache {
    fn new(capacity: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    fn get(&self, key: &ChannelCacheKey) -> Option<&Channel> {
        self.map.get(key)
    }

    fn insert(&mut self, key: ChannelCacheKey, channel: Channel) {
        if self.map.insert(key.clone(), channel).is_none() {
            self.order.push_back(key);
        }
        while self.map.len() > self.capacity {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
    }
}

static CHANNEL_CACHE: LazyLock<RwLock<BoundedChannelCache>> =
    LazyLock::new(|| RwLock::new(BoundedChannelCache::new(CHANNEL_CACHE_MAX_ENTRIES)));
static PROXY_WARNED: OnceLock<()> = OnceLock::new();

const CHANNEL_CACHE_MAX_ENTRIES: usize = 512;

pub async fn create_channel(config: &GrpcClientConfig) -> Result<Channel> {
    if config.address.is_empty() {
        return Err(anyhow::anyhow!("gRPC address cannot be empty"));
    }
    if !config.address.contains(':') {
        return Err(anyhow::anyhow!(
            "Invalid gRPC address format '{}'. Expected format: host:port or scheme://host:port",
            config.address
        ));
    }

    let cache_key = ChannelCacheKey {
        address: config.address.clone(),
        authority: config.authority.clone(),
        timeout_seconds: config.timeout_seconds,
        tls_config: config.tls_config.clone(),
        resolved_addresses: config.resolved_addresses.clone(),
        connection_id: config.connection_id,
    };

    {
        let cache = CHANNEL_CACHE.read().await;
        if let Some(channel) = cache.get(&cache_key) {
            tracing::debug!("channel: reusing cached connection to {}", config.address);
            return Ok(channel.clone());
        }
    }

    PROXY_WARNED.get_or_init(|| ProxyEnv::from_env().warn_if_set());
    let channel = if let Some(tls_config) = &config.tls_config {
        tracing::debug!(
            "channel: connecting to {} with TLS (server_name={:?}, client_cert={}, insecure_skip_verify={})",
            config.address,
            tls_config.server_name,
            tls_config.client_cert_path.is_some(),
            tls_config.insecure_skip_verify
        );
        create_tls_channel(config, tls_config).await?
    } else {
        tracing::debug!(
            "channel: connecting to {} without TLS (plaintext)",
            config.address
        );
        create_plaintext_channel(config).await?
    };

    let mut cache = CHANNEL_CACHE.write().await;
    cache.insert(cache_key, channel.clone());
    Ok(channel)
}

fn tune(
    endpoint: tonic::transport::Endpoint,
    config: &GrpcClientConfig,
) -> Result<tonic::transport::Endpoint> {
    let endpoint = if let Some(authority) = &config.authority {
        let origin = authority_origin(authority, config.tls_config.is_some())?;
        endpoint.origin(origin)
    } else {
        endpoint
    };
    Ok(endpoint
        .timeout(Duration::from_secs(config.timeout_seconds))
        .connect_timeout(Duration::from_secs(5)))
}

fn authority_origin(authority: &str, tls: bool) -> Result<tonic::transport::Uri> {
    format!("{}://{authority}", if tls { "https" } else { "http" })
        .parse()
        .context("Invalid gRPC authority")
}

fn endpoint_uri(address: &str, scheme: &str) -> String {
    if address.contains("://") {
        address.to_string()
    } else {
        format!("{scheme}://{address}")
    }
}

async fn create_tls_channel(config: &GrpcClientConfig, tls_config: &TlsConfig) -> Result<Channel> {
    let mut tls = ClientTlsConfig::new();
    if let Some(domain) = &tls_config.server_name {
        tls = tls.domain_name(domain);
    }
    if let (Some(cert_path), Some(key_path)) =
        (&tls_config.client_cert_path, &tls_config.client_key_path)
    {
        let cert_pem =
            std::fs::read_to_string(cert_path).context("Failed to read client certificate")?;
        let key_pem = std::fs::read_to_string(key_path).context("Failed to read client key")?;
        tls = tls.identity(Identity::from_pem(cert_pem, key_pem));
    }
    let endpoint = Channel::from_shared(endpoint_uri(&config.address, "https"))
        .context("Invalid address format")?;
    let endpoint = tune(endpoint, config)?;
    if tls_config.insecure_skip_verify {
        tracing::warn!(
            "SECURITY WARNING: TLS certificate verification is disabled (insecure_skip_verify=true)."
        );
        let endpoint = endpoint
            .tls_config_with_verifier(tls, insecure::danger_accept_any_server_cert())
            .context("Failed to configure TLS (insecure)")?;
        return connect(endpoint, config).await;
    }
    if let Some(ca_path) = &tls_config.ca_cert_path {
        tls = tls.ca_certificate(Certificate::from_pem(
            std::fs::read_to_string(ca_path).context("Failed to read CA certificate")?,
        ));
    }
    let endpoint = endpoint
        .tls_config(tls)
        .context("Failed to configure TLS")?;
    connect(endpoint, config).await
}

mod insecure {
    use rustls::DigitallySignedStruct;
    use rustls::SignatureScheme;
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use std::sync::Arc;

    #[derive(Debug)]
    struct DangerAcceptAnyServerCert;

    pub(super) fn danger_accept_any_server_cert() -> Arc<dyn ServerCertVerifier> {
        Arc::new(DangerAcceptAnyServerCert)
    }

    impl ServerCertVerifier for DangerAcceptAnyServerCert {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp_response: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }

        fn verify_tls13_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            rustls::crypto::aws_lc_rs::default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        }
    }
}

async fn create_plaintext_channel(config: &GrpcClientConfig) -> Result<Channel> {
    let endpoint = Channel::from_shared(endpoint_uri(&config.address, "http"))
        .context("Invalid address format")?;
    connect(tune(endpoint, config)?, config).await
}

async fn connect(
    endpoint: tonic::transport::Endpoint,
    config: &GrpcClientConfig,
) -> Result<Channel> {
    let Some(addresses) = &config.resolved_addresses else {
        return Ok(endpoint.connect_lazy());
    };
    if addresses.is_empty() {
        anyhow::bail!("resolved target has no addresses");
    }
    let addresses = addresses.clone();
    let next = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let connector = tower::service_fn(move |_| {
        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % addresses.len();
        let address = addresses[index];
        async move {
            tokio::net::TcpStream::connect(address)
                .await
                .map(hyper_util::rt::TokioIo::new)
        }
    });
    endpoint
        .connect_with_connector(connector)
        .await
        .context("failed to connect to a validated target address")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache_key_of(connection_id: u64) -> ChannelCacheKey {
        ChannelCacheKey {
            address: "localhost:50051".to_string(),
            authority: None,
            timeout_seconds: 30,
            tls_config: None,
            resolved_addresses: None,
            connection_id,
        }
    }

    #[test]
    fn authority_origin_keeps_the_requested_host_independent_of_tls() {
        let origin = authority_origin("api.example.test", true).expect("authority URI");

        assert_eq!(
            origin.authority().map(|value| value.as_str()),
            Some("api.example.test")
        );
        assert_eq!(origin.scheme_str(), Some("https"));
    }

    #[test]
    fn authority_separates_cached_channels() {
        let plain = cache_key_of(0);
        let mut overridden = plain.clone();
        overridden.authority = Some("api.example.test".to_string());

        assert_ne!(plain, overridden);
    }

    #[test]
    fn tune_rejects_an_invalid_authority() {
        let config = GrpcClientConfig {
            authority: Some("not an authority".to_string()),
            ..Default::default()
        };
        let endpoint = Channel::from_static("http://localhost:50051");

        assert!(tune(endpoint, &config).is_err());
    }

    fn dummy_channel() -> Channel {
        Channel::from_static("http://127.0.0.1:1").connect_lazy()
    }

    #[tokio::test]
    async fn overflowing_the_cache_evicts_only_the_oldest() {
        let mut cache = BoundedChannelCache::new(3);
        for id in 0..3 {
            cache.insert(cache_key_of(id), dummy_channel());
        }
        cache.insert(cache_key_of(3), dummy_channel());

        assert!(cache.get(&cache_key_of(0)).is_none(), "oldest must go");
        for id in 1..=3 {
            assert!(cache.get(&cache_key_of(id)).is_some(), "slot {id} survives");
        }
        assert_eq!(cache.map.len(), 3);
    }

    #[tokio::test]
    async fn reinserting_a_key_does_not_double_count_it() {
        let mut cache = BoundedChannelCache::new(2);
        cache.insert(cache_key_of(0), dummy_channel());
        cache.insert(cache_key_of(0), dummy_channel());
        cache.insert(cache_key_of(1), dummy_channel());

        assert_eq!(cache.map.len(), 2);
        assert_eq!(cache.order.len(), 2);
        assert!(cache.get(&cache_key_of(0)).is_some());
        assert!(cache.get(&cache_key_of(1)).is_some());
    }

    #[test]
    fn channel_cache_key_separates_every_connection_slot() {
        assert_ne!(cache_key_of(0), cache_key_of(1));
        assert_ne!(cache_key_of(1), cache_key_of(2));
        assert_eq!(cache_key_of(3), cache_key_of(3));
    }

    #[tokio::test]
    async fn insecure_skip_verify_builds_channel() {
        let config = GrpcClientConfig {
            address: "localhost:50051".to_string(),
            tls_config: Some(std::sync::Arc::new(TlsConfig {
                insecure_skip_verify: true,
                ..Default::default()
            })),
            ..Default::default()
        };
        let result = create_tls_channel(&config, config.tls_config.as_ref().unwrap()).await;
        assert!(
            result.is_ok(),
            "insecure TLS channel should build: {:?}",
            result.err()
        );
    }

    #[tokio::test]
    async fn insecure_skip_verify_ignores_ca_path() {
        let config = GrpcClientConfig {
            address: "localhost:50051".to_string(),
            tls_config: Some(std::sync::Arc::new(TlsConfig {
                insecure_skip_verify: true,
                ca_cert_path: Some("/nonexistent/ca.pem".to_string()),
                ..Default::default()
            })),
            ..Default::default()
        };
        let result = create_tls_channel(&config, config.tls_config.as_ref().unwrap()).await;
        assert!(result.is_ok(), "CA path must be ignored in insecure mode");
    }

    #[tokio::test]
    async fn secure_tls_channel_builds() {
        let config = GrpcClientConfig {
            address: "localhost:50051".to_string(),
            tls_config: Some(std::sync::Arc::new(TlsConfig::default())),
            ..Default::default()
        };
        let result = create_tls_channel(&config, config.tls_config.as_ref().unwrap()).await;
        assert!(result.is_ok(), "default TLS channel should build");
    }

    #[tokio::test]
    async fn grpc_channel_connects_only_to_the_pre_resolved_address() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("listener address");
        let config = GrpcClientConfig {
            address: format!("pinned.invalid:{}", address.port()),
            connection_id: 741,
            resolved_addresses: Some(std::sync::Arc::new(vec![address])),
            ..Default::default()
        };

        let channel = create_channel(&config).await.expect("pinned channel");
        let (accepted, _) = tokio::time::timeout(Duration::from_secs(1), listener.accept())
            .await
            .expect("connection deadline")
            .expect("accepted connection");

        drop(accepted);
        drop(channel);
    }
}
