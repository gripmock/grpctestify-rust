use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
};

use anyhow::{Context, Result, bail};
use url::{Host, Url};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetPolicy {
    allow_targets: HashSet<(String, u16)>,
}

impl TargetPolicy {
    pub fn new(allow_targets: Vec<String>) -> Result<Self> {
        Ok(Self {
            allow_targets: allow_targets
                .iter()
                .map(|target| normalize_authority(target))
                .collect::<Result<_>>()?,
        })
    }

    pub fn authorize(&self, authority: &str, addresses: &[SocketAddr]) -> Result<()> {
        if addresses.is_empty() {
            bail!("target resolution returned no addresses");
        }

        let normalized = normalize_authority(authority)?;
        if addresses
            .iter()
            .any(|address| address.port() != normalized.1)
        {
            bail!("resolved target port does not match its authority");
        }

        if addresses.iter().any(|address| is_prohibited(address.ip())) {
            bail!("target resolves to a metadata or link-local address");
        }

        if addresses.iter().all(|address| address.ip().is_loopback()) {
            return Ok(());
        }

        if !self.allow_targets.contains(&normalized) {
            bail!("target is not allowlisted");
        }

        Ok(())
    }

    pub async fn resolve_and_authorize(&self, authority: &str) -> Result<Vec<SocketAddr>> {
        normalize_authority(authority)?;
        let addresses: Vec<_> = tokio::net::lookup_host(authority)
            .await
            .context("failed to resolve target")?
            .collect();
        self.authorize(authority, &addresses)?;
        Ok(addresses)
    }

    pub async fn resolve_target(
        &self,
        target: &str,
        default_scheme: &str,
    ) -> Result<Vec<SocketAddr>> {
        let uri = if target.contains("://") {
            Url::parse(target).context("invalid target URL")?
        } else {
            Url::parse(&format!("{default_scheme}://{target}")).context("invalid target URL")?
        };
        if !matches!(uri.scheme(), "http" | "https") {
            bail!("target URL scheme must be http or https");
        }
        if !uri.username().is_empty() || uri.password().is_some() {
            bail!("target URL must not contain credentials");
        }
        let host = match uri.host().context("target URL has no host")? {
            Host::Domain(domain) => domain.to_string(),
            Host::Ipv4(address) => address.to_string(),
            Host::Ipv6(address) => format!("[{address}]"),
        };
        let port = uri
            .port_or_known_default()
            .context("target URL has no usable port")?;
        self.resolve_and_authorize(&format!("{host}:{port}")).await
    }
}

fn normalize_authority(authority: &str) -> Result<(String, u16)> {
    let url = Url::parse(&format!("http://{authority}")).context("invalid target authority")?;
    let port = authority
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse().ok())
        .context("target authority must contain an explicit port")?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("target authority must contain only a host and explicit port");
    }
    let host = match url.host().context("target authority has no host")? {
        Host::Domain(domain) => domain.to_ascii_lowercase(),
        Host::Ipv4(address) => address.to_string(),
        Host::Ipv6(address) => format!("[{address}]"),
    };
    Ok((host, port))
}

fn is_prohibited(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => address.octets()[..2] == [169, 254],
        IpAddr::V6(address) => {
            let segments = address.segments();
            (segments[0] & 0xffc0) == 0xfe80 || address.to_string() == "fd00:ec2::254"
        }
    }
}
