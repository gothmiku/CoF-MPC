#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Integration tests for the plain UDP development transport.
//!
//! Everything runs on loopback with ephemeral ports; no external network access.

use std::net::SocketAddr;
use std::time::Duration;

use bytes::Bytes;
use gs_core::{PeerDownReason, PeerId, Transport, TransportEvent};
use gs_transport_udp::{MAX_DATAGRAM_SIZE, UdpTransport, UdpTransportConfig, UdpTransportError};
use tokio::net::UdpSocket;
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(2);

fn addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

async fn start_host(peer_timeout: Duration, keepalive: Option<Duration>) -> UdpTransport {
    UdpTransport::start(
        UdpTransportConfig::host(addr(0))
            .with_insecure_dev_transport(true)
            .with_peer_timeout(peer_timeout)
            .with_keepalive_interval(keepalive),
    )
    .await
    .unwrap()
}

async fn start_client(
    host: SocketAddr,
    peer_timeout: Duration,
    keepalive: Option<Duration>,
) -> UdpTransport {
    UdpTransport::start(
        UdpTransportConfig::client(host)
            .with_insecure_dev_transport(true)
            .with_peer_timeout(peer_timeout)
            .with_keepalive_interval(keepalive),
    )
    .await
    .unwrap()
}

async fn next_event(transport: &UdpTransport) -> TransportEvent {
    timeout(WAIT, transport.recv())
        .await
        .expect("timed out waiting for a transport event")
        .expect("transport failed")
}

async fn expect_peer_up(transport: &UdpTransport) -> PeerId {
    match next_event(transport).await {
        TransportEvent::PeerUp { peer } => peer,
        other => panic!("expected PeerUp, got {other:?}"),
    }
}

async fn expect_datagram(transport: &UdpTransport) -> (PeerId, Bytes) {
    match next_event(transport).await {
        TransportEvent::Datagram { peer, payload } => (peer, payload),
        other => panic!("expected Datagram, got {other:?}"),
    }
}

#[tokio::test]
async fn round_trips_datagrams_in_both_directions() {
    let host = start_host(Duration::from_secs(5), Some(Duration::from_secs(1))).await;
    let host_addr = host.local_addr().unwrap();
    let client = start_client(
        host_addr,
        Duration::from_secs(5),
        Some(Duration::from_secs(1)),
    )
    .await;

    let client_peer = expect_peer_up(&client).await;

    client
        .send(client_peer, Bytes::from_static(b"ping"))
        .await
        .unwrap();
    let host_peer = expect_peer_up(&host).await;
    let (from, payload) = expect_datagram(&host).await;
    assert_eq!(from, host_peer);
    assert_eq!(&payload[..], b"ping");
    assert_eq!(host.peer_count(), 1);

    host.send(host_peer, Bytes::from_static(b"pong"))
        .await
        .unwrap();
    let (to, payload) = expect_datagram(&client).await;
    assert_eq!(to, client_peer);
    assert_eq!(&payload[..], b"pong");
}

#[tokio::test]
async fn bye_ends_the_peer_and_closes_the_transport() {
    let host = start_host(Duration::from_secs(5), Some(Duration::from_secs(1))).await;
    let host_addr = host.local_addr().unwrap();
    let client = start_client(
        host_addr,
        Duration::from_secs(5),
        Some(Duration::from_secs(1)),
    )
    .await;

    let client_peer = expect_peer_up(&client).await;
    client
        .send(client_peer, Bytes::from_static(b"hello"))
        .await
        .unwrap();
    let host_peer = expect_peer_up(&host).await;
    expect_datagram(&host).await;

    client.close().await;

    match next_event(&host).await {
        TransportEvent::PeerDown { peer, reason } => {
            assert_eq!(peer, host_peer);
            assert_eq!(reason, PeerDownReason::Closed);
        }
        other => panic!("expected PeerDown(Closed), got {other:?}"),
    }
    assert_eq!(host.peer_count(), 0);

    assert!(matches!(
        client.send(client_peer, Bytes::from_static(b"late")).await,
        Err(gs_core::TransportError::Closed)
    ));
    match next_event(&client).await {
        TransportEvent::PeerDown { peer, reason } => {
            assert_eq!(peer, client_peer);
            assert_eq!(reason, PeerDownReason::Closed);
        }
        other => panic!("expected local PeerDown(Closed), got {other:?}"),
    }
    assert!(matches!(
        client.recv().await,
        Err(gs_core::TransportError::Closed)
    ));
}

#[tokio::test]
async fn silent_peer_times_out() {
    let host = start_host(Duration::from_millis(300), None).await;
    let host_addr = host.local_addr().unwrap();
    let client = start_client(host_addr, Duration::from_millis(300), None).await;

    let client_peer = expect_peer_up(&client).await;
    client
        .send(client_peer, Bytes::from_static(b"one"))
        .await
        .unwrap();
    let host_peer = expect_peer_up(&host).await;
    expect_datagram(&host).await;

    match next_event(&host).await {
        TransportEvent::PeerDown { peer, reason } => {
            assert_eq!(peer, host_peer);
            assert_eq!(reason, PeerDownReason::TimedOut);
        }
        other => panic!("expected PeerDown(TimedOut), got {other:?}"),
    }
    assert_eq!(host.peer_count(), 0);
}

#[tokio::test]
async fn keepalives_hold_the_peer_open() {
    let host = start_host(Duration::from_millis(300), Some(Duration::from_millis(60))).await;
    let host_addr = host.local_addr().unwrap();
    let client = start_client(
        host_addr,
        Duration::from_millis(300),
        Some(Duration::from_millis(60)),
    )
    .await;

    let client_peer = expect_peer_up(&client).await;
    let host_peer = expect_peer_up(&host).await;

    sleep(Duration::from_millis(800)).await;
    client
        .send(client_peer, Bytes::from_static(b"still-here"))
        .await
        .unwrap();
    let (from, payload) = expect_datagram(&host).await;
    assert_eq!(from, host_peer);
    assert_eq!(&payload[..], b"still-here");
}

#[tokio::test]
async fn requires_the_insecure_flag() {
    let result = UdpTransport::start(UdpTransportConfig::host(addr(0))).await;
    assert!(matches!(
        result,
        Err(UdpTransportError::InsecureDevTransportNotEnabled)
    ));

    let result = UdpTransport::start(
        UdpTransportConfig::client(addr(27050)).with_insecure_dev_transport(true),
    )
    .await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn rejects_oversized_and_unknown_peer_sends() {
    let host = start_host(Duration::from_secs(5), Some(Duration::from_secs(1))).await;
    let host_addr = host.local_addr().unwrap();
    let client = start_client(
        host_addr,
        Duration::from_secs(5),
        Some(Duration::from_secs(1)),
    )
    .await;
    let client_peer = expect_peer_up(&client).await;

    let oversized = Bytes::from(vec![0_u8; MAX_DATAGRAM_SIZE + 1]);
    assert!(matches!(
        client.send(client_peer, oversized).await,
        Err(gs_core::TransportError::Oversized {
            size,
            max: MAX_DATAGRAM_SIZE
        }) if size == MAX_DATAGRAM_SIZE + 1
    ));
    assert!(matches!(
        client
            .send(PeerId::new(9_999), Bytes::from_static(b"x"))
            .await,
        Err(gs_core::TransportError::UnknownPeer { .. })
    ));
    assert!(matches!(
        host.send(PeerId::new(9_999), Bytes::from_static(b"x"))
            .await,
        Err(gs_core::TransportError::UnknownPeer { .. })
    ));
}

#[tokio::test]
async fn ignores_malformed_frames() {
    let host = start_host(Duration::from_secs(5), Some(Duration::from_secs(1))).await;
    let host_addr = host.local_addr().unwrap();
    let intruder = UdpSocket::bind(addr(0)).await.unwrap();
    intruder
        .send_to(b"not a tunnel frame", host_addr)
        .await
        .unwrap();
    intruder.send_to(&[0xFF; 4], host_addr).await.unwrap();

    let client = start_client(
        host_addr,
        Duration::from_secs(5),
        Some(Duration::from_secs(1)),
    )
    .await;
    let client_peer = expect_peer_up(&client).await;
    client
        .send(client_peer, Bytes::from_static(b"real"))
        .await
        .unwrap();

    let host_peer = expect_peer_up(&host).await;
    let (from, payload) = expect_datagram(&host).await;
    assert_eq!(from, host_peer);
    assert_eq!(&payload[..], b"real");
    assert_eq!(host.peer_count(), 1);
}

#[tokio::test]
async fn measures_tunnel_round_trip_time() {
    let host = start_host(Duration::from_secs(5), None).await;
    let host_addr = host.local_addr().unwrap();
    let client = UdpTransport::start(
        UdpTransportConfig::client(host_addr)
            .with_insecure_dev_transport(true)
            .with_peer_timeout(Duration::from_secs(5))
            .with_keepalive_interval(None)
            .with_rtt_interval(Some(Duration::from_millis(20))),
    )
    .await
    .unwrap();
    let peer = expect_peer_up(&client).await;

    let sample = timeout(WAIT, async {
        loop {
            if let Some(rtt) = client.rtt(peer) {
                break rtt;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("no round-trip sample arrived");

    assert!(sample > Duration::ZERO);
    assert!(
        sample < Duration::from_secs(1),
        "loopback RTT was {sample:?}"
    );
    assert_eq!(host.peer_count(), 1);

    client.close().await;
    host.close().await;
}

#[tokio::test]
async fn rtt_stays_unknown_without_probes() {
    let host = start_host(Duration::from_secs(5), None).await;
    let host_addr = host.local_addr().unwrap();
    let client = UdpTransport::start(
        UdpTransportConfig::client(host_addr)
            .with_insecure_dev_transport(true)
            .with_peer_timeout(Duration::from_secs(5))
            .with_keepalive_interval(None)
            .with_rtt_interval(None),
    )
    .await
    .unwrap();
    let peer = expect_peer_up(&client).await;
    client
        .send(peer, Bytes::from_static(b"hello"))
        .await
        .unwrap();
    let _ = expect_peer_up(&host).await;
    sleep(Duration::from_millis(100)).await;
    assert_eq!(client.rtt(peer), None);

    client.close().await;
    host.close().await;
}
