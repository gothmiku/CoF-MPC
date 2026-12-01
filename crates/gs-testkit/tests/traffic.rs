#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::time::Duration;

use gs_testkit::{
    FakeGameServer, FakeServerConfig, TestkitError, TrafficConfig, TrafficLimit, run_traffic,
};
use tokio::time::timeout;

const RUN_TIMEOUT: Duration = Duration::from_secs(5);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn four_clients_do_not_cross_talk() {
    let server = FakeGameServer::start(FakeServerConfig::default())
        .await
        .unwrap();
    let config = TrafficConfig::new(
        server.local_addr(),
        4,
        1000,
        64,
        TrafficLimit::PacketsPerClient(20),
    )
    .unwrap();

    let report = timeout(RUN_TIMEOUT, run_traffic(&config))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(report.total_sent(), 80);
    assert_eq!(report.total_received(), 80);
    assert_eq!(report.total_lost(), 0);
    assert_eq!(report.total_foreign_received(), 0);
    assert_eq!(report.clients.len(), 4);
    for client in &report.clients {
        assert_eq!(client.sent, 20);
        assert_eq!(client.received, 20);
        assert_eq!(client.foreign_received, 0);
    }

    let sources = server.sources();
    assert_eq!(sources.len(), 4);
    for client in &report.clients {
        assert!(sources.contains(&client.local_addr));
    }
    let stats = server.source_stats();
    assert_eq!(stats.len(), 4);
    for (_, source) in stats {
        assert_eq!(source.packets, 20);
        assert_eq!(source.bytes, 20 * 64);
    }
}

#[tokio::test]
async fn duration_limit_terminates() {
    let server = FakeGameServer::start(FakeServerConfig::default())
        .await
        .unwrap();
    let config = TrafficConfig::new(
        server.local_addr(),
        2,
        50,
        32,
        TrafficLimit::Duration(Duration::from_millis(100)),
    )
    .unwrap();

    let report = timeout(RUN_TIMEOUT, run_traffic(&config))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(report.clients.len(), 2);
    assert!(
        report.total_sent() >= 2,
        "each client should send at least once, got {}",
        report.total_sent()
    );
    assert!(
        report.total_sent() <= 30,
        "duration limit sent unexpectedly many datagrams: {}",
        report.total_sent()
    );
}

#[test]
fn traffic_config_rejects_invalid_values() {
    let target: SocketAddr = "127.0.0.1:27015".parse().unwrap();
    let limit = TrafficLimit::PacketsPerClient(1);

    assert!(matches!(
        TrafficConfig::new(target, 0, 100, 64, limit),
        Err(TestkitError::NoClients)
    ));
    assert!(matches!(
        TrafficConfig::new(target, 257, 100, 64, limit),
        Err(TestkitError::TooManyClients { .. })
    ));
    assert!(matches!(
        TrafficConfig::new(target, 1, 0, 64, limit),
        Err(TestkitError::ZeroRate)
    ));
    assert!(matches!(
        TrafficConfig::new(target, 1, 100, 7, limit),
        Err(TestkitError::InvalidPayloadSize { min: 8, .. })
    ));
    assert!(matches!(
        TrafficConfig::new(target, 1, 100, 1401, limit),
        Err(TestkitError::InvalidPayloadSize { max: 1400, .. })
    ));
    assert!(matches!(
        TrafficConfig::new(target, 1, 100, 64, TrafficLimit::PacketsPerClient(0)),
        Err(TestkitError::EmptyLimit)
    ));
    assert!(matches!(
        TrafficConfig::new(target, 1, 100, 64, TrafficLimit::Duration(Duration::ZERO)),
        Err(TestkitError::EmptyLimit)
    ));
    assert!(matches!(
        TrafficConfig::new("0.0.0.0:27015".parse().unwrap(), 1, 100, 64, limit),
        Err(TestkitError::InvalidTarget(_))
    ));
    assert!(matches!(
        TrafficConfig::new("127.0.0.1:0".parse().unwrap(), 1, 100, 64, limit),
        Err(TestkitError::InvalidTarget(_))
    ));
}
