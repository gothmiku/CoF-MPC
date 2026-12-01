#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Mock-gateway tests for the port-mapping policy.
//!
//! Every test here uses [`support::MockGateway`]; no socket, router, or
//! internet access is involved.

mod support;

use std::net::SocketAddr;
use std::time::Duration;

use gs_portmap::{GatewayError, PortMapError, PortMapStatus, PortMapper, Protocol};
use support::{MockDiscovery, MockGateway, config, config_with, lan, public_ip, settle};

fn external(port: u16) -> SocketAddr {
    SocketAddr::from(([81, 2, 3, 4], port))
}

fn ip(text: &str) -> std::net::IpAddr {
    text.parse().unwrap()
}

#[tokio::test]
async fn public_address_maps_udp_and_reports_the_external_address() {
    let gateway = MockGateway::new(Ok(public_ip()));
    let discovery = MockDiscovery::new(gateway.clone());
    let mapper = PortMapper::start(discovery.clone(), config()).await;

    assert_eq!(mapper.status(), &PortMapStatus::Mapped(external(27050)));
    assert!(mapper.status().is_mapped());
    assert_eq!(discovery.calls(), 1);
    assert_eq!(gateway.external_ip_calls(), 1);

    let adds = gateway.adds();
    assert_eq!(adds.len(), 1, "unexpected adds: {adds:?}");
    let add = &adds[0];
    assert_eq!(add.protocol, Protocol::Udp);
    assert_eq!(add.external_port, 27050);
    assert_eq!(add.local_addr, lan(27050));
    assert_eq!(add.lease, Duration::from_secs(60));
    assert_eq!(add.description, gs_portmap::DEFAULT_DESCRIPTION);

    mapper.release().await.unwrap();
    assert_eq!(gateway.remove_calls(), vec![(Protocol::Udp, 27050)]);
}

#[tokio::test]
async fn cgnat_external_address_needs_a_relay_and_is_never_mapped() {
    let gateway = MockGateway::new(Ok(ip("100.64.0.1")));
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config()).await;

    let status = mapper.status();
    assert!(matches!(status, PortMapStatus::NeedsRelay(reason) if reason.contains("CGNAT")));
    assert_eq!(status.external_addr(), None);
    assert!(gateway.adds().is_empty());
    assert_eq!(gateway.external_ip_calls(), 1);

    mapper.release().await.unwrap();
    assert!(gateway.remove_calls().is_empty());
}

#[tokio::test]
async fn private_external_address_needs_a_relay_and_is_never_mapped() {
    let gateway = MockGateway::new(Ok(ip("192.168.1.1")));
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config()).await;

    assert!(matches!(
        mapper.status(),
        PortMapStatus::NeedsRelay(reason) if reason.contains("private")
    ));
    assert!(gateway.adds().is_empty());
    mapper.release().await.unwrap();
}

#[tokio::test]
async fn discovery_failure_is_reported_as_not_available() {
    let discovery = MockDiscovery::failing(GatewayError::Discovery("no IGD found".to_owned()));
    let mapper = PortMapper::start(discovery.clone(), config()).await;

    assert!(matches!(
        mapper.status(),
        PortMapStatus::NotAvailable(reason) if reason.contains("no IGD found")
    ));
    assert_eq!(discovery.calls(), 1);
    mapper.release().await.unwrap();
}

#[tokio::test]
async fn external_ip_failure_is_reported_before_any_mapping_attempt() {
    let gateway = MockGateway::new(Err(GatewayError::ExternalIp("timed out".to_owned())));
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config()).await;

    assert!(matches!(
        mapper.status(),
        PortMapStatus::NotAvailable(reason) if reason.contains("GetExternalIPAddress")
    ));
    assert!(gateway.adds().is_empty());
    mapper.release().await.unwrap();
}

#[tokio::test]
async fn error_718_tries_the_next_external_port() {
    let gateway = MockGateway::new(Ok(public_ip()))
        .with_add_results([Err(GatewayError::PortInUse), Err(GatewayError::PortInUse)]);
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config()).await;

    assert_eq!(mapper.status(), &PortMapStatus::Mapped(external(27052)));
    let ports: Vec<u16> = gateway.adds().iter().map(|add| add.external_port).collect();
    assert_eq!(ports, vec![27050, 27051, 27052]);
    assert!(
        gateway
            .adds()
            .iter()
            .all(|add| add.lease == Duration::from_secs(60))
    );

    mapper.release().await.unwrap();
    assert_eq!(gateway.remove_calls(), vec![(Protocol::Udp, 27052)]);
}

#[tokio::test]
async fn error_718_stops_after_the_configured_attempts() {
    let gateway = MockGateway::new(Ok(public_ip()))
        .with_add_results([Err(GatewayError::PortInUse), Err(GatewayError::PortInUse)]);
    let config = config().with_max_port_attempts(2).unwrap();
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config).await;

    assert!(matches!(
        mapper.status(),
        PortMapStatus::NotAvailable(reason) if reason.contains("after 2 attempts")
    ));
    let ports: Vec<u16> = gateway.adds().iter().map(|add| add.external_port).collect();
    assert_eq!(ports, vec![27050, 27051]);
    mapper.release().await.unwrap();
    assert!(gateway.remove_calls().is_empty());
}

#[tokio::test(start_paused = true)]
async fn error_725_falls_back_to_a_permanent_lease_without_renewal() {
    let gateway = MockGateway::new(Ok(public_ip()))
        .with_add_results([Err(GatewayError::OnlyPermanentLeasesSupported)]);
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config_with(3, 1)).await;

    assert_eq!(
        mapper.status(),
        &PortMapStatus::MappedUnverified(external(27050))
    );
    let leases: Vec<Duration> = gateway.adds().iter().map(|add| add.lease).collect();
    assert_eq!(leases, vec![Duration::from_secs(3), Duration::ZERO]);

    settle().await;
    tokio::time::advance(Duration::from_secs(5)).await;
    settle().await;
    assert_eq!(
        gateway.adds().len(),
        2,
        "a permanent lease must not be renewed"
    );

    mapper.release().await.unwrap();
    assert_eq!(gateway.remove_calls(), vec![(Protocol::Udp, 27050)]);
}

#[tokio::test]
async fn error_725_then_718_keeps_the_permanent_lease_on_the_next_port() {
    let gateway = MockGateway::new(Ok(public_ip())).with_add_results([
        Err(GatewayError::OnlyPermanentLeasesSupported),
        Err(GatewayError::PortInUse),
    ]);
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config()).await;

    assert_eq!(
        mapper.status(),
        &PortMapStatus::MappedUnverified(external(27051))
    );
    let recorded: Vec<(u16, Duration)> = gateway
        .adds()
        .iter()
        .map(|add| (add.external_port, add.lease))
        .collect();
    assert_eq!(
        recorded,
        vec![
            (27050, Duration::from_secs(60)),
            (27050, Duration::ZERO),
            (27051, Duration::ZERO),
        ]
    );

    mapper.release().await.unwrap();
    assert_eq!(gateway.remove_calls(), vec![(Protocol::Udp, 27051)]);
}

#[tokio::test]
async fn error_729_stops_without_retrying_or_removing() {
    let gateway = MockGateway::new(Ok(public_ip()))
        .with_add_results([Err(GatewayError::ConflictWithOtherMechanisms)]);
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config()).await;

    assert!(matches!(
        mapper.status(),
        PortMapStatus::NotAvailable(reason) if reason.contains("729")
    ));
    assert_eq!(gateway.adds().len(), 1, "729 must not be retried");
    mapper.release().await.unwrap();
    assert!(gateway.remove_calls().is_empty());
}

#[tokio::test]
async fn ipv6_external_address_is_not_mapped() {
    let gateway = MockGateway::new(Ok(ip("2001:db8::1")));
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config()).await;

    assert!(matches!(
        mapper.status(),
        PortMapStatus::NotAvailable(reason) if reason.contains("IPv6")
    ));
    assert!(gateway.adds().is_empty());
    mapper.release().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn renews_before_the_lease_expires_and_deletes_on_release() {
    let gateway = MockGateway::new(Ok(public_ip()));
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config_with(3, 1)).await;

    assert_eq!(gateway.adds().len(), 1);

    settle().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(gateway.adds().len(), 2, "first renewal did not run");

    tokio::time::advance(Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(gateway.adds().len(), 3, "second renewal did not run");

    let adds = gateway.adds();
    assert!(adds.iter().all(|add| add.external_port == 27050));
    assert!(adds.iter().all(|add| add.lease == Duration::from_secs(3)));
    assert!(adds.iter().all(|add| add.protocol == Protocol::Udp));

    mapper.release().await.unwrap();
    assert_eq!(gateway.remove_calls(), vec![(Protocol::Udp, 27050)]);
}

#[tokio::test(start_paused = true)]
async fn a_failed_renewal_is_logged_and_retried() {
    let gateway = MockGateway::new(Ok(public_ip())).with_add_results([
        Ok(()),
        Err(GatewayError::Request("temporary failure".to_owned())),
        Ok(()),
    ]);
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config_with(3, 1)).await;

    settle().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(gateway.adds().len(), 2, "failed renewal was not attempted");

    tokio::time::advance(Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(gateway.adds().len(), 3, "renewal was not retried");

    mapper.release().await.unwrap();
    assert_eq!(gateway.remove_calls(), vec![(Protocol::Udp, 27050)]);
}

#[tokio::test(start_paused = true)]
async fn dropping_without_release_stops_renewal_but_leaves_the_mapping() {
    let gateway = MockGateway::new(Ok(public_ip()));
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config_with(3, 1)).await;
    assert_eq!(gateway.adds().len(), 1);

    settle().await;
    drop(mapper);
    tokio::time::advance(Duration::from_secs(5)).await;
    settle().await;

    assert_eq!(gateway.adds().len(), 1, "renewal task was not aborted");
    assert!(
        gateway.remove_calls().is_empty(),
        "drop must not delete the mapping"
    );
}

#[tokio::test]
async fn release_reports_delete_failures() {
    let gateway =
        MockGateway::new(Ok(public_ip())).with_remove_results([Err(GatewayError::NoSuchMapping)]);
    let mapper = PortMapper::start(MockDiscovery::new(gateway.clone()), config()).await;

    let error = mapper.release().await.unwrap_err();
    assert!(matches!(
        error,
        PortMapError::Gateway(GatewayError::NoSuchMapping)
    ));
    assert_eq!(gateway.remove_calls(), vec![(Protocol::Udp, 27050)]);
}
