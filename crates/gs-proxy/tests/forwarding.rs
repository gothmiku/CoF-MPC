#![allow(clippy::unwrap_used, clippy::expect_used)]

//! End-to-end forwarding tests through the real UDP transport and fake server.

mod common;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use common::{
    Shared, WAIT, client_proxy, client_transport, game_socket, start_host_stack, tagged_exchange,
    wait_until,
};
use gs_testkit::FakeServerConfig;
use tokio::time::{sleep, timeout};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn four_concurrent_clients_have_distinct_sources_and_no_crosstalk() {
    let (server, host_proxy, tunnel_addr) = start_host_stack(FakeServerConfig::default()).await;

    let mut proxies = Vec::new();
    let mut exchanges = Vec::new();
    for tag in 0..4_u32 {
        let transport = client_transport(tunnel_addr).await;
        let proxy = client_proxy(transport).await;
        let proxy_addr = proxy.local_addr();
        proxies.push(proxy);
        exchanges.push(tokio::spawn(async move {
            tagged_exchange(proxy_addr, tag, 20).await
        }));
    }

    for exchange in exchanges {
        let report = timeout(WAIT * 2, exchange).await.unwrap().unwrap();
        assert_eq!(report.sent, 20);
        assert_eq!(report.matched, 20, "reply was lost: {report:?}");
        assert_eq!(report.foreign, 0, "cross-talk detected: {report:?}");
        assert_eq!(report.lost, 0, "reply was lost: {report:?}");
    }

    let sources = server.sources();
    assert_eq!(
        sources.len(),
        4,
        "expected one source per peer: {sources:?}"
    );
    let addresses: HashSet<_> = sources.iter().map(|source| source.ip()).collect();
    assert_eq!(
        addresses.len(),
        4,
        "host proxy should give each peer its own loopback address: {sources:?}"
    );
    assert!(addresses.iter().all(|ip| ip.is_loopback()));

    let stats = host_proxy.snapshot();
    assert_eq!(stats.active_peers, 4);
    assert_eq!(stats.game_to_tunnel.packets, 80);
    assert_eq!(stats.tunnel_to_game.packets, 80);
    assert_eq!(stats.game_to_tunnel.oversize_dropped, 0);

    for (source, counters) in server.source_stats() {
        assert_eq!(counters.packets, 20, "source {source}");
        assert_eq!(counters.bytes, 20 * 64, "source {source}");
    }
}

#[tokio::test]
async fn peer_disconnect_tears_down_the_upstream_socket() {
    let (server, host_proxy, tunnel_addr) = start_host_stack(FakeServerConfig::default()).await;

    let transport = Arc::new(client_transport(tunnel_addr).await);
    let proxy = client_proxy(Shared(Arc::clone(&transport))).await;
    let proxy_addr = proxy.local_addr();
    let game = game_socket().await;

    game.send_to(b"hello", proxy_addr).await.unwrap();
    let mut reply = [0_u8; 64];
    let (len, _) = timeout(WAIT, game.recv_from(&mut reply))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&reply[..len], b"hello");

    assert!(wait_until(|| host_proxy.snapshot().active_peers == 1).await);
    assert_eq!(server.sources().len(), 1);
    let before = server.source_stats();

    transport.close().await;

    assert!(
        wait_until(|| {
            let snapshot = host_proxy.snapshot();
            snapshot.active_peers == 0 && snapshot.peers_closed == 1
        })
        .await,
        "peer was not cleaned up: {:?}",
        host_proxy.snapshot()
    );

    // Nothing may reach the game server after the peer was torn down.
    game.send_to(b"after-bye", proxy_addr).await.unwrap();
    sleep(Duration::from_millis(300)).await;
    assert_eq!(server.source_stats(), before);
}
