#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(dead_code)]

//! Shared helpers for the gs-proxy integration tests.
//!
//! Everything is loopback-only and uses ephemeral ports.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use gs_core::{Transport, TransportError, TransportEvent};
use gs_proxy::{ClientProxy, ClientProxyConfig, HostProxy, HostProxyConfig};
use gs_testkit::{FakeGameServer, FakeServerConfig};
use gs_transport_udp::{UdpTransport, UdpTransportConfig};
use tokio::net::UdpSocket;
use tokio::time::{sleep, timeout};

/// Upper bound for any single test-side wait.
pub const WAIT: Duration = Duration::from_secs(3);

/// Wraps a shared transport so a test can keep a handle for `close()`.
pub struct Shared<T>(pub Arc<T>);

impl<T: Transport> Transport for Shared<T> {
    fn max_datagram_size(&self) -> usize {
        self.0.max_datagram_size()
    }

    async fn send(&self, peer: gs_core::PeerId, datagram: Bytes) -> Result<(), TransportError> {
        self.0.send(peer, datagram).await
    }

    async fn recv(&self) -> Result<TransportEvent, TransportError> {
        self.0.recv().await
    }
}

/// Presents a smaller maximum datagram size than the wrapped transport.
///
/// This makes the proxy's oversize policy testable without sending 64 KiB
/// datagrams, while still using the real UDP transport underneath.
pub struct Limited<T> {
    inner: T,
    max: usize,
}

impl<T> Limited<T> {
    /// Wraps `inner` and reports `max` as its datagram limit.
    pub fn new(inner: T, max: usize) -> Self {
        Self { inner, max }
    }
}

impl<T: Transport> Transport for Limited<T> {
    fn max_datagram_size(&self) -> usize {
        self.max
    }

    async fn send(&self, peer: gs_core::PeerId, datagram: Bytes) -> Result<(), TransportError> {
        if datagram.len() > self.max {
            return Err(TransportError::Oversized {
                size: datagram.len(),
                max: self.max,
            });
        }
        self.inner.send(peer, datagram).await
    }

    async fn recv(&self) -> Result<TransportEvent, TransportError> {
        self.inner.recv().await
    }
}

/// Starts a fake game server, a host transport, and a host proxy on loopback.
pub async fn start_host_stack(
    server_config: FakeServerConfig,
) -> (FakeGameServer, HostProxy, SocketAddr) {
    let server = FakeGameServer::start(server_config).await.unwrap();
    let transport = UdpTransport::start(
        UdpTransportConfig::host("127.0.0.1:0".parse().unwrap())
            .with_insecure_dev_transport(true)
            .with_keepalive_interval(Some(Duration::from_millis(200)))
            .with_peer_timeout(Duration::from_secs(5)),
    )
    .await
    .unwrap();
    let tunnel_addr = transport.local_addr().unwrap();
    let proxy = HostProxy::start(
        transport,
        HostProxyConfig::new(server.local_addr()).unwrap(),
    );
    (server, proxy, tunnel_addr)
}

/// Starts a client-side transport pointing at `host`.
pub async fn client_transport(host: SocketAddr) -> UdpTransport {
    UdpTransport::start(
        UdpTransportConfig::client(host)
            .with_insecure_dev_transport(true)
            .with_keepalive_interval(Some(Duration::from_millis(200)))
            .with_peer_timeout(Duration::from_secs(5)),
    )
    .await
    .unwrap()
}

/// Starts a client proxy on an ephemeral loopback port.
pub async fn client_proxy<T: Transport>(transport: T) -> ClientProxy {
    let config = ClientProxyConfig::new("127.0.0.1:0".parse().unwrap()).unwrap();
    ClientProxy::start(transport, config).await.unwrap()
}

/// Binds an ephemeral loopback socket that acts as the game.
pub async fn game_socket() -> UdpSocket {
    UdpSocket::bind("127.0.0.1:0").await.unwrap()
}

/// Result of one tagged request/reply exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exchange {
    /// Datagrams sent.
    pub sent: usize,
    /// Replies carrying this client's tag.
    pub matched: usize,
    /// Replies carrying another tag (cross-talk).
    pub foreign: usize,
    /// Requests without a reply inside the per-packet window.
    pub lost: usize,
}

/// Sends `packets` sequentially tagged datagrams through `proxy` and checks that
/// every reply carries the same tag.
pub async fn tagged_exchange(proxy: SocketAddr, tag: u32, packets: usize) -> Exchange {
    let socket = game_socket().await;
    let mut report = Exchange {
        sent: 0,
        matched: 0,
        foreign: 0,
        lost: 0,
    };
    let mut payload = vec![0_u8; 64];
    payload[..4].copy_from_slice(&tag.to_le_bytes());
    let mut buffer = [0_u8; 2048];

    for sequence in 0..packets {
        payload[4..8].copy_from_slice(&(sequence as u32).to_le_bytes());
        socket.send_to(&payload, proxy).await.unwrap();
        report.sent += 1;
        match timeout(WAIT, socket.recv_from(&mut buffer)).await {
            Ok(Ok((len, _))) => {
                let reply_tag = buffer
                    .get(..4)
                    .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                    .map(u32::from_le_bytes);
                if reply_tag == Some(tag) && len == payload.len() {
                    report.matched += 1;
                } else {
                    report.foreign += 1;
                }
            }
            _ => report.lost += 1,
        }
    }
    report
}

/// Polls `predicate` until it holds or [`WAIT`] expires; returns the last result.
pub async fn wait_until<F: FnMut() -> bool>(mut predicate: F) -> bool {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if predicate() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        sleep(Duration::from_millis(25)).await;
    }
}
