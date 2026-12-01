#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Assumption 3: can we bind and use distinct `127.0.0.x` loopback addresses?
//!
//! This test is the reported answer for the current OS. If it fails, the host
//! proxy's per-peer IP pool silently falls back to `127.0.0.1:0`, which still
//! yields distinct source tuples but relies on ephemeral ports only.

use std::time::Duration;

use gs_testkit::{FakeGameServer, FakeServerConfig};
use tokio::net::UdpSocket;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(2);

#[tokio::test]
async fn binds_and_receives_on_distinct_loopback_addresses() {
    let first = UdpSocket::bind("127.0.0.2:0").await.unwrap();
    let second = UdpSocket::bind("127.0.0.3:0").await.unwrap();
    let server = FakeGameServer::start(FakeServerConfig::default())
        .await
        .unwrap();

    first
        .send_to(b"from-two", server.local_addr())
        .await
        .unwrap();
    second
        .send_to(b"from-three", server.local_addr())
        .await
        .unwrap();

    let mut buffer = [0_u8; 64];
    let (len, _) = timeout(WAIT, first.recv_from(&mut buffer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&buffer[..len], b"from-two");
    let (len, _) = timeout(WAIT, second.recv_from(&mut buffer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&buffer[..len], b"from-three");

    let sources = server.sources();
    assert_eq!(sources.len(), 2);
    assert!(sources.contains(&first.local_addr().unwrap()));
    assert!(sources.contains(&second.local_addr().unwrap()));
    assert_eq!(first.local_addr().unwrap().ip().to_string(), "127.0.0.2");
    assert_eq!(second.local_addr().unwrap().ip().to_string(), "127.0.0.3");
}
