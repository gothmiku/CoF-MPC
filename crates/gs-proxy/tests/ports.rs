#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Client listener port selection.

mod common;

use common::client_transport;
use gs_proxy::{ClientProxy, ClientProxyConfig};
use tokio::net::UdpSocket;

#[tokio::test]
async fn client_port_auto_increments_when_the_requested_port_is_busy() {
    let blocker = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let busy = blocker.local_addr().unwrap();
    assert!(busy.port() < u16::MAX, "need room to increment");

    let transport = client_transport("127.0.0.1:27050".parse().unwrap()).await;
    let config = ClientProxyConfig::new(busy)
        .unwrap()
        .with_max_port_attempts(4)
        .unwrap();
    let proxy = ClientProxy::start(transport, config).await.unwrap();

    let bound = proxy.local_addr();
    assert_eq!(bound.ip(), busy.ip());
    assert_ne!(bound.port(), busy.port());
    assert!(bound.port() > busy.port());
    assert!(bound.port() <= busy.port().saturating_add(4));
}

#[tokio::test]
async fn client_listener_is_loopback_only() {
    assert!(ClientProxyConfig::new("0.0.0.0:27016".parse().unwrap()).is_err());
    assert!(ClientProxyConfig::new("[::]:27016".parse().unwrap()).is_err());
    assert!(ClientProxyConfig::new("127.0.0.1:27016".parse().unwrap()).is_ok());
}
