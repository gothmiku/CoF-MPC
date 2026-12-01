#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use gs_testkit::{FakeGameServer, FakeServerConfig};
use tokio::net::UdpSocket;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(2);

async fn new_client() -> UdpSocket {
    UdpSocket::bind(("127.0.0.1", 0)).await.unwrap()
}

async fn recv_datagram(socket: &UdpSocket, buffer: &mut [u8]) -> usize {
    let (len, _from) = timeout(WAIT, socket.recv_from(buffer))
        .await
        .unwrap()
        .unwrap();
    len
}

#[tokio::test]
async fn echoes_and_records_distinct_sources() {
    let server = FakeGameServer::start(FakeServerConfig::default())
        .await
        .unwrap();
    let first = new_client().await;
    let second = new_client().await;
    let mut buffer = [0_u8; 64];

    first.send_to(b"alpha", server.local_addr()).await.unwrap();
    let len = recv_datagram(&first, &mut buffer).await;
    assert_eq!(&buffer[..len], b"alpha");

    second
        .send_to(b"bravo-bravo", server.local_addr())
        .await
        .unwrap();
    let len = recv_datagram(&second, &mut buffer).await;
    assert_eq!(&buffer[..len], b"bravo-bravo");

    let first_addr = first.local_addr().unwrap();
    let second_addr = second.local_addr().unwrap();
    let sources = server.sources();
    assert_eq!(sources.len(), 2);
    assert!(sources.contains(&first_addr));
    assert!(sources.contains(&second_addr));

    let stats = server.source_stats();
    assert_eq!(stats.len(), 2);
    let first_stats = stats.iter().find(|(addr, _)| *addr == first_addr);
    assert_eq!(
        first_stats.map(|(_, stats)| (stats.packets, stats.bytes)),
        Some((1, 5))
    );
    let second_stats = stats.iter().find(|(addr, _)| *addr == second_addr);
    assert_eq!(
        second_stats.map(|(_, stats)| (stats.packets, stats.bytes)),
        Some((1, 11))
    );
}

#[tokio::test]
async fn replies_are_resized_to_configured_size() {
    let config = FakeServerConfig::new().with_reply_size(1200).unwrap();
    let server = FakeGameServer::start(config).await.unwrap();
    let client = new_client().await;
    let mut buffer = [0_u8; 1400];

    client.send_to(b"tiny", server.local_addr()).await.unwrap();
    let len = recv_datagram(&client, &mut buffer).await;
    assert_eq!(len, 1200);
    assert_eq!(&buffer[..4], b"tiny");
    assert!(buffer[4..1200].iter().all(|byte| *byte == 0));

    let oversized_request = vec![0xAB_u8; 1400];
    client
        .send_to(&oversized_request, server.local_addr())
        .await
        .unwrap();
    let len = recv_datagram(&client, &mut buffer).await;
    assert_eq!(len, 1200);
    assert!(buffer[..1200].iter().all(|byte| *byte == 0xAB));
}

#[tokio::test]
async fn answers_a2s_info_with_canned_reply() {
    let server = FakeGameServer::start(FakeServerConfig::default())
        .await
        .unwrap();
    let client = new_client().await;
    let mut buffer = [0_u8; 1400];

    client
        .send_to(gs_core::a2s::A2S_INFO_QUERY, server.local_addr())
        .await
        .unwrap();
    let len = recv_datagram(&client, &mut buffer).await;
    let reply = &buffer[..len];

    assert_eq!(&reply[..5], &[0xFF, 0xFF, 0xFF, 0xFF, 0x49]);
    assert_eq!(reply[5], 17);
    assert!(reply.windows(12).any(|window| window == b"Cry of Fear\0"));
}
