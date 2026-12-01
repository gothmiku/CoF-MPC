#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Oversize datagrams must be counted and dropped, never crash the proxy.

mod common;

use std::time::Duration;

use common::{Limited, WAIT, client_proxy, client_transport, game_socket, start_host_stack};
use gs_proxy::{HostProxy, HostProxyConfig, SizeBucket};
use gs_testkit::{FakeGameServer, FakeServerConfig};
use gs_transport_udp::{UdpTransport, UdpTransportConfig};
use tokio::time::{sleep, timeout};

#[tokio::test]
async fn client_drops_oversized_game_datagrams() {
    let (server, _host_proxy, tunnel_addr) = start_host_stack(FakeServerConfig::default()).await;
    let transport = Limited::new(client_transport(tunnel_addr).await, 1_400);
    let proxy = client_proxy(transport).await;
    let game = game_socket().await;
    let proxy_addr = proxy.local_addr();

    let oversized = vec![0xAB_u8; 1_401];
    game.send_to(&oversized, proxy_addr).await.unwrap();
    sleep(Duration::from_millis(150)).await;

    let stats = proxy.snapshot();
    assert_eq!(stats.game_to_tunnel.packets, 1);
    assert_eq!(stats.game_to_tunnel.oversize_dropped, 1);
    assert_eq!(stats.game_to_tunnel.bucket(SizeBucket::Over1400), 1);
    assert_eq!(stats.tunnel_to_game.packets, 0);
    assert!(
        server.sources().is_empty(),
        "dropped datagram reached the server"
    );

    // A normal datagram must still flow through the same proxy.
    game.send_to(b"ok", proxy_addr).await.unwrap();
    let mut reply = [0_u8; 64];
    let (len, _) = timeout(WAIT, game.recv_from(&mut reply))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&reply[..len], b"ok");
    assert_eq!(server.sources().len(), 1);
}

#[tokio::test]
async fn host_drops_oversized_game_server_datagrams() {
    let server_config = FakeServerConfig::new().with_reply_size(200).unwrap();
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
    let host_proxy = HostProxy::start(
        Limited::new(transport, 100),
        HostProxyConfig::new(server.local_addr()).unwrap(),
    );

    let proxy = client_proxy(client_transport(tunnel_addr).await).await;
    let game = game_socket().await;
    game.send_to(b"request", proxy.local_addr()).await.unwrap();

    let mut reply = [0_u8; 512];
    assert!(
        timeout(Duration::from_millis(500), game.recv_from(&mut reply))
            .await
            .is_err(),
        "oversized server reply was forwarded"
    );

    let stats = host_proxy.snapshot();
    assert_eq!(stats.game_to_tunnel.packets, 1);
    assert_eq!(stats.game_to_tunnel.oversize_dropped, 1);
    assert_eq!(stats.game_to_tunnel.max_datagram_size, 200);
    assert_eq!(stats.tunnel_to_game.packets, 1);
    assert_eq!(proxy.snapshot().tunnel_to_game.packets, 0);
}

#[tokio::test]
async fn real_udp_limit_drops_datagrams_above_the_transport_maximum() {
    let (server, _host_proxy, tunnel_addr) = start_host_stack(FakeServerConfig::default()).await;
    let proxy = client_proxy(client_transport(tunnel_addr).await).await;
    let game = game_socket().await;
    let proxy_addr = proxy.local_addr();

    // The UDP transport accepts at most 65_501 payload bytes; a full-size
    // 65_507-byte UDP datagram therefore has to be dropped by the proxy.
    let oversized = vec![0x5A_u8; 65_507];
    game.send_to(&oversized, proxy_addr).await.unwrap();
    sleep(Duration::from_millis(200)).await;

    let stats = proxy.snapshot();
    assert_eq!(stats.game_to_tunnel.oversize_dropped, 1);
    assert!(server.sources().is_empty());

    game.send_to(b"small", proxy_addr).await.unwrap();
    let mut reply = [0_u8; 64];
    let (len, _) = timeout(WAIT, game.recv_from(&mut reply))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&reply[..len], b"small");
}
