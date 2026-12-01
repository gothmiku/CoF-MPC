#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Loopback integration test: two real iroh endpoints, no relay, no internet.
//!
//! Both endpoints bind `127.0.0.1:0` and the ticket carries only loopback
//! addresses, so the connection is direct by construction and the test never
//! touches a network interface other than loopback.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use bytes::Bytes;
use gs_core::{PeerId, Transport, TransportEvent};
use gs_transport_iroh::{IrohTransport, IrohTransportConfig};

fn loopback() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
}

/// Waits for any `PeerUp` and returns the peer id.
async fn wait_for_peer(transport: &IrohTransport) -> PeerId {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match transport.recv().await {
                Ok(TransportEvent::PeerUp { peer }) => return peer,
                Ok(_) => continue,
                Err(error) => panic!("transport ended while waiting for a peer: {error}"),
            }
        }
    })
    .await
    .expect("no peer connected within 20 s")
}

/// Waits for a datagram, skipping lifecycle events.
async fn wait_for_datagram(transport: &IrohTransport) -> Bytes {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match transport.recv().await {
                Ok(TransportEvent::Datagram { payload, .. }) => return payload,
                Ok(_) => continue,
                Err(error) => panic!("transport ended while waiting for a datagram: {error}"),
            }
        }
    })
    .await
    .expect("no datagram arrived within 20 s")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_and_client_exchange_datagrams_including_a_reassembled_payload() {
    let host = IrohTransport::start(
        IrohTransportConfig::host(loopback())
            .without_relays()
            .with_port_mapping(false)
            .with_relay_first(false),
    )
    .await
    .expect("host endpoint");

    let client = IrohTransport::start(
        IrohTransportConfig::client(host.ticket())
            .without_relays()
            .with_port_mapping(false)
            .with_relay_first(false),
    )
    .await
    .expect("client endpoint");

    let client_peer = wait_for_peer(&client).await;
    let host_peer = wait_for_peer(&host).await;

    // Small payload: one unfragmented tunnel datagram.
    client
        .send(client_peer, Bytes::from_static(b"hello from the client"))
        .await
        .expect("client send");
    assert_eq!(
        &wait_for_datagram(&host).await[..],
        b"hello from the client"
    );

    // Large payload: far above any QUIC datagram budget, so the tunnel layer
    // must fragment and the peer must reassemble it byte for byte.
    let large: Vec<u8> = (0..8000u32).map(|index| (index % 251) as u8).collect();
    host.send(host_peer, Bytes::from(large.clone()))
        .await
        .expect("host send");
    let received = wait_for_datagram(&client).await;
    assert_eq!(received.len(), large.len());
    assert_eq!(&received[..], &large[..]);

    // The selected path is observable and, being loopback, direct.
    let path = host.path(host_peer).expect("host reports a path");
    assert!(path.rtt.is_some(), "direct path should have an RTT");

    let stats = host.stats();
    assert!(stats.packets_sent >= 1);
    assert!(stats.packets_received >= 1);

    client.close().await;
    host.close().await;
}
