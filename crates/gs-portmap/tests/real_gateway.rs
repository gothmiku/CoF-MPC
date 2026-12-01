#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Manual smoke test against a real router.
//!
//! This test performs actual SSDP discovery and `GetExternalIPAddress` on the
//! local network. It is ignored by default so `cargo test` never touches the
//! LAN or the internet, and it does not add or delete any port mapping.
//!
//! Run it explicitly, on a machine behind the router under test:
//!
//! ```text
//! cargo test -p gs-portmap --test real_gateway -- --ignored --nocapture
//! ```

use std::net::IpAddr;
use std::time::Duration;

use gs_portmap::{GatewayDiscovery, IgdDiscovery, IpClass, classify_ip};

#[tokio::test]
#[ignore = "requires a real UPnP gateway on the LAN; run manually and never in CI"]
async fn real_gateway_discovery_smoke_test() {
    let gateway = IgdDiscovery::new()
        .with_timeout(Duration::from_secs(10))
        .discover()
        .await
        .expect("discovery failed: is UPnP enabled on the router?");
    let external = gateway
        .external_ip()
        .await
        .expect("GetExternalIPAddress failed");

    match external {
        IpAddr::V4(ip) => println!(
            "gateway={} external_ip={} class={:?}",
            gateway.gateway_addr(),
            ip,
            classify_ip(ip)
        ),
        IpAddr::V6(ip) => println!(
            "gateway={} external_ip={} (IPv6, would be reported as NotAvailable)",
            gateway.gateway_addr(),
            ip
        ),
    }

    if let IpAddr::V4(ip) = external {
        assert!(
            matches!(
                classify_ip(ip),
                IpClass::Public | IpClass::Private | IpClass::CarrierGradeNat
            ),
            "classification is exhaustive"
        );
    }
}
