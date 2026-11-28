use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use grpctestify::application::target_policy::TargetPolicy;

fn addresses(values: &[IpAddr]) -> Vec<SocketAddr> {
    values
        .iter()
        .copied()
        .map(|address| SocketAddr::new(address, 443))
        .collect()
}

#[test]
fn allows_loopback_targets_without_an_allow_rule() {
    let policy = TargetPolicy::new(Vec::<String>::new()).expect("policy");

    policy
        .authorize(
            "localhost:443",
            &addresses(&[IpAddr::V4(Ipv4Addr::LOCALHOST)]),
        )
        .expect("loopback target");
}

#[test]
fn allows_only_the_exact_normalized_host_and_port() {
    let policy = TargetPolicy::new(vec!["Api.Example.test:443".to_string()]).expect("policy");

    policy
        .authorize(
            "api.example.test:443",
            &addresses(&[IpAddr::V4(Ipv4Addr::new(203, 0, 113, 8))]),
        )
        .expect("allowlisted target");
    assert!(
        policy
            .authorize(
                "api.example.test:444",
                &addresses(&[IpAddr::V4(Ipv4Addr::new(203, 0, 113, 8))]),
            )
            .is_err()
    );
}

#[test]
fn rejects_unallowlisted_resolutions_before_a_connection_is_attempted() {
    let policy = TargetPolicy::new(Vec::<String>::new()).expect("policy");
    let mut dialed = false;

    if policy
        .authorize(
            "outside.example.test:443",
            &addresses(&[IpAddr::V4(Ipv4Addr::new(203, 0, 113, 8))]),
        )
        .is_ok()
    {
        dialed = true;
    }

    assert!(!dialed);
}

#[test]
fn rejects_metadata_and_link_local_addresses_even_when_allowlisted() {
    let policy = TargetPolicy::new(vec!["metadata.example.test:443".to_string()]).expect("policy");

    for ip in [
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V6("fe80::1".parse::<Ipv6Addr>().expect("IPv6 address")),
    ] {
        assert!(
            policy
                .authorize("metadata.example.test:443", &addresses(&[ip]))
                .is_err(),
            "accepted prohibited address {ip}"
        );
    }
}

#[tokio::test]
async fn resolves_and_authorizes_every_destination_before_returning_addresses() {
    let policy = TargetPolicy::new(Vec::<String>::new()).expect("policy");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let authority = format!(
        "localhost:{}",
        listener.local_addr().expect("address").port()
    );

    let resolved = policy
        .resolve_and_authorize(&authority)
        .await
        .expect("loopback resolution");

    assert!(!resolved.is_empty());
    assert!(resolved.iter().all(|address| address.ip().is_loopback()));
}

#[tokio::test]
async fn rejects_targets_with_embedded_credentials() {
    let policy = TargetPolicy::new(vec!["example.test:443".to_string()]).expect("policy");

    let result = policy
        .resolve_target("https://agent:secret@example.test:443", "http")
        .await;

    assert!(
        result
            .expect_err("embedded credentials must be rejected")
            .to_string()
            .contains("credentials")
    );
}
