//! Engine actor tests: no external network, no router, no real game.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use gs_core::PeerDownReason;
use gs_engine::{
    Engine, EngineCommand, EngineConfig, EngineError, EngineSnapshot, HostSettings, JoinSettings,
    PathKind, RoomStateView, SessionState, TransportFactory, decode_room_code,
};
use gs_testkit::{FakeGameServer, FakeServerConfig};
use support::{FakeSignaling, MockFactory};
use tokio::sync::watch;
use tokio::time::{Instant, sleep, timeout};

fn config() -> EngineConfig {
    EngineConfig::default()
        .with_insecure_dev_transport(true)
        .with_snapshot_interval(Duration::from_millis(50))
        .with_probe_timing(Duration::from_millis(50), Duration::from_millis(10))
}

fn host_settings(game: std::net::SocketAddr) -> HostSettings {
    HostSettings {
        game_addr: game,
        advertise_addr: Some("192.0.2.10:27050".parse().unwrap()),
        ..HostSettings::default()
    }
}

fn local(addr: &str) -> Option<std::net::SocketAddr> {
    Some(addr.parse().unwrap())
}

async fn wait_for(
    mut snapshots: watch::Receiver<EngineSnapshot>,
    predicate: impl Fn(&EngineSnapshot) -> bool,
) -> EngineSnapshot {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = snapshots.borrow_and_update().clone();
        if predicate(&snapshot) {
            return snapshot;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out; last snapshot {snapshot:?}"
        );
        match timeout(remaining, snapshots.changed()).await {
            Ok(Ok(())) => {}
            _ => panic!("timed out; last snapshot {snapshot:?}"),
        }
    }
}

#[tokio::test]
async fn create_room_publishes_a_decodable_room_code() {
    let factory = MockFactory::new(local("127.0.0.1:27050"));
    let handle = Engine::start_with(config(), factory).unwrap();
    let snapshots = handle.subscribe();
    handle
        .try_send(EngineCommand::CreateRoom(host_settings(
            "127.0.0.1:1".parse().unwrap(),
        )))
        .unwrap();

    let snapshot = wait_for(snapshots, |snapshot| {
        snapshot
            .host
            .as_ref()
            .and_then(|host| host.room_code.as_deref())
            .is_some()
    })
    .await;

    assert_eq!(snapshot.session, SessionState::Signaling);
    assert_eq!(snapshot.path, PathKind::PlainUdp);
    let host = snapshot.host.unwrap();
    let code = host.room_code.clone().unwrap();
    assert_eq!(
        decode_room_code(&code).unwrap().to_string(),
        "192.0.2.10:27050"
    );
    assert_eq!(host.tunnel_endpoint.as_deref(), Some("127.0.0.1:27050"));

    handle.shutdown().await;
}

#[tokio::test]
async fn peers_drive_active_degraded_and_rtt() {
    let factory = MockFactory::new(local("127.0.0.1:27050"));
    let mock = factory.handle();
    let handle = Engine::start_with(config(), factory).unwrap();
    let snapshots = handle.subscribe();
    handle
        .try_send(EngineCommand::CreateRoom(host_settings(
            "127.0.0.1:1".parse().unwrap(),
        )))
        .unwrap();
    wait_for(snapshots.clone(), |snapshot| snapshot.host.is_some()).await;

    mock.peer_up(1).await;
    let active = wait_for(snapshots.clone(), |snapshot| {
        snapshot.session == SessionState::Active
    })
    .await;
    assert_eq!(active.host.as_ref().unwrap().peers.len(), 1);

    mock.set_rtt(1, Duration::from_millis(37));
    let measured = wait_for(snapshots.clone(), |snapshot| {
        snapshot
            .host
            .as_ref()
            .is_some_and(|host| host.peers.first().and_then(|peer| peer.rtt_ms) == Some(37))
    })
    .await;
    assert_eq!(
        measured.host.unwrap().peers.first().unwrap().peer,
        "peer-0001"
    );

    mock.peer_down(1, PeerDownReason::TimedOut).await;
    let degraded = wait_for(snapshots, |snapshot| {
        snapshot.session == SessionState::Degraded
    })
    .await;
    assert!(degraded.host.unwrap().peers.is_empty());

    handle.shutdown().await;
}

#[tokio::test]
async fn join_room_emits_the_connect_command() {
    let factory = MockFactory::new(None);
    let handle = Engine::start_with(config(), factory).unwrap();
    let snapshots = handle.subscribe();
    handle
        .try_send(EngineCommand::JoinRoom(
            JoinSettings::from_endpoint("192.0.2.10:27050".parse().unwrap())
                .with_listen_addr("127.0.0.1:0".parse().unwrap()),
        ))
        .unwrap();

    let snapshot = wait_for(snapshots, |snapshot| {
        snapshot
            .join
            .as_ref()
            .and_then(|join| join.connect_command.as_deref())
            .is_some()
    })
    .await;

    let join = snapshot.join.unwrap();
    assert_eq!(join.host_endpoint, "192.0.2.10:27050");
    assert!(
        join.connect_command
            .as_deref()
            .unwrap()
            .starts_with("connect 127.0.0.1:")
    );

    handle.shutdown().await;
}

#[tokio::test]
async fn stop_releases_the_session_and_closes() {
    let factory = MockFactory::new(local("127.0.0.1:27050"));
    let mock = factory.handle();
    let handle = Engine::start_with(config(), factory).unwrap();
    let snapshots = handle.subscribe();
    handle
        .try_send(EngineCommand::CreateRoom(host_settings(
            "127.0.0.1:1".parse().unwrap(),
        )))
        .unwrap();
    wait_for(snapshots.clone(), |snapshot| snapshot.host.is_some()).await;
    handle.try_send(EngineCommand::Stop).unwrap();

    let closed = wait_for(snapshots, |snapshot| {
        snapshot.session == SessionState::Closed
    })
    .await;
    assert!(closed.host.is_none());
    assert!(closed.join.is_none());
    assert_eq!(closed.path, PathKind::None);

    handle.shutdown().await;
    assert!(mock.is_closed(), "the engine must shut the tunnel down");
}

#[tokio::test]
async fn host_forwards_game_traffic_through_the_tunnel() {
    let server = FakeGameServer::start(FakeServerConfig::new())
        .await
        .unwrap();
    let game = server.local_addr();
    let factory = MockFactory::new(local("127.0.0.1:27050"));
    let mock = factory.handle();
    let handle = Engine::start_with(config(), factory).unwrap();
    let snapshots = handle.subscribe();
    handle
        .try_send(EngineCommand::CreateRoom(host_settings(game)))
        .unwrap();
    wait_for(snapshots.clone(), |snapshot| snapshot.host.is_some()).await;
    mock.peer_up(1).await;
    wait_for(snapshots, |snapshot| {
        snapshot.session == SessionState::Active
    })
    .await;

    mock.datagram(1, b"engine-ping").await;
    timeout(Duration::from_secs(2), async {
        loop {
            if mock
                .sent()
                .iter()
                .any(|(_, payload)| payload == b"engine-ping")
            {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the fake game server echo never came back through the tunnel");

    handle.shutdown().await;
    server.shutdown().await;
}

#[tokio::test]
async fn a_second_session_command_is_rejected() {
    let factory = MockFactory::new(local("127.0.0.1:27050"));
    let handle = Engine::start_with(config(), factory).unwrap();
    let snapshots = handle.subscribe();
    handle
        .try_send(EngineCommand::CreateRoom(host_settings(
            "127.0.0.1:1".parse().unwrap(),
        )))
        .unwrap();
    wait_for(snapshots.clone(), |snapshot| snapshot.host.is_some()).await;
    handle
        .try_send(EngineCommand::CreateRoom(host_settings(
            "127.0.0.1:1".parse().unwrap(),
        )))
        .unwrap();

    let rejected = wait_for(snapshots, |snapshot| {
        snapshot
            .error
            .as_deref()
            .is_some_and(|error| error.contains("stop the current session"))
    })
    .await;
    assert_eq!(rejected.session, SessionState::Signaling);

    handle.shutdown().await;
}

/// A factory that never finishes binding, used to prove the UI path is not
/// coupled to network progress.
struct HangingFactory;

impl TransportFactory for HangingFactory {
    type Tunnel = support::ArcMockTunnel;

    fn start_host(
        &self,
        _bind: std::net::SocketAddr,
    ) -> gs_engine::BoxFuture<'static, Result<Self::Tunnel, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn start_client(
        &self,
        _target: gs_engine::ClientTarget,
    ) -> gs_engine::BoxFuture<'static, Result<Self::Tunnel, EngineError>> {
        Box::pin(std::future::pending())
    }
}

#[tokio::test]
async fn commands_never_wait_for_a_stalled_transport() {
    let handle = Engine::start_with(config(), HangingFactory).unwrap();
    handle
        .try_send(EngineCommand::CreateRoom(host_settings(
            "127.0.0.1:1".parse().unwrap(),
        )))
        .unwrap();
    sleep(Duration::from_millis(100)).await;

    // The actor is still inside `start_host`, so the state is Preparing.
    assert_eq!(handle.snapshot().session, SessionState::Preparing);

    let start = Instant::now();
    handle.try_send(EngineCommand::Stop).unwrap();
    assert!(
        start.elapsed() < Duration::from_millis(20),
        "enqueueing a command took {:?}",
        start.elapsed()
    );
    // The handle is dropped here; the actor remains parked in the factory.
}

/// A ticket-based factory plus a signal server is how the app hosts today.
fn ticket_config(signal: &FakeSignaling) -> EngineConfig {
    config()
        .with_insecure_dev_transport(false)
        .with_signaling(std::sync::Arc::new(signal.clone()))
}

#[tokio::test]
async fn a_ticket_host_publishes_a_signal_room_code() {
    let signal = FakeSignaling::new();
    let factory = MockFactory::new(local("127.0.0.1:27050")).with_tickets();
    let handle = Engine::start_with(ticket_config(&signal), factory).unwrap();
    let snapshots = handle.subscribe();
    handle
        .try_send(EngineCommand::CreateRoom(host_settings(
            "127.0.0.1:1".parse().unwrap(),
        )))
        .unwrap();

    let snapshot = wait_for(snapshots, |snapshot| {
        snapshot
            .host
            .as_ref()
            .is_some_and(|host| host.room_code.is_some() && host.room_state == RoomStateView::Live)
    })
    .await;

    let host = snapshot.host.unwrap();
    assert_eq!(host.room_code.as_deref(), Some("CODE0001"));
    assert_eq!(host.room_state, RoomStateView::Live);
    assert_eq!(host.ticket.as_deref(), Some(support::MOCK_TICKET));
    let (created, _, _, _) = signal.counts();
    assert_eq!(created, 1);

    handle.shutdown().await;
}

#[tokio::test]
async fn a_room_code_resolves_through_the_signal_server_for_a_ticket_transport() {
    let signal = FakeSignaling::new();
    signal.preload_room("ABCDEFGH", "endpoint-ticket-room");
    let factory = MockFactory::new(local("127.0.0.1:27050")).with_tickets();
    let handle = Engine::start_with(ticket_config(&signal), factory).unwrap();
    let snapshots = handle.subscribe();
    handle
        .try_send(EngineCommand::JoinRoom(JoinSettings::from_room_code(
            "ABCD-EFGH",
        )))
        .unwrap();

    let snapshot = wait_for(snapshots, |snapshot| snapshot.join.is_some()).await;
    let join = snapshot.join.unwrap();
    // A relay-first ticket starts on the relay path; the session is live.
    assert_eq!(snapshot.path, PathKind::Relay);
    assert_eq!(snapshot.session, SessionState::ConnectedViaRelay);
    // The ticket path labels the host as the ticket, never as the raw code.
    assert_eq!(join.host_endpoint, "iroh ticket");
    assert!(join.connect_command.is_some());

    handle.shutdown().await;
}

#[tokio::test]
async fn a_room_code_without_a_signal_server_is_refused_before_any_socket() {
    let factory = MockFactory::new(local("127.0.0.1:27050")).with_tickets();
    let handle = Engine::start_with(config(), factory).unwrap();
    let snapshots = handle.subscribe();
    handle
        .try_send(EngineCommand::JoinRoom(JoinSettings::from_room_code(
            "ABCD-EFGH",
        )))
        .unwrap();

    let snapshot = wait_for(snapshots, |snapshot| snapshot.error.is_some()).await;
    let error = snapshot.error.unwrap();
    assert!(error.contains("signal server"), "{error}");
    assert!(snapshot.join.is_none());
    assert!(matches!(snapshot.session, SessionState::Idle));

    handle.shutdown().await;
}

#[tokio::test]
async fn a_signal_failure_is_reported_and_leaves_the_engine_idle() {
    let signal = FakeSignaling::new();
    signal.fail_joins("the host denied the join request");
    let factory = MockFactory::new(local("127.0.0.1:27050")).with_tickets();
    let handle = Engine::start_with(ticket_config(&signal), factory).unwrap();
    let snapshots = handle.subscribe();
    handle
        .try_send(EngineCommand::JoinRoom(JoinSettings::from_room_code(
            "ABCDEFGH",
        )))
        .unwrap();

    let snapshot = wait_for(snapshots, |snapshot| snapshot.error.is_some()).await;
    assert!(snapshot.error.unwrap().contains("denied"));
    assert!(matches!(snapshot.session, SessionState::Idle));

    handle.shutdown().await;
}

#[tokio::test]
async fn stopping_a_room_closes_its_signal_code() {
    let signal = FakeSignaling::new();
    let factory = MockFactory::new(local("127.0.0.1:27050")).with_tickets();
    let handle = Engine::start_with(ticket_config(&signal), factory).unwrap();
    let snapshots = handle.subscribe();
    handle
        .try_send(EngineCommand::CreateRoom(host_settings(
            "127.0.0.1:1".parse().unwrap(),
        )))
        .unwrap();
    wait_for(snapshots, |snapshot| {
        snapshot
            .host
            .as_ref()
            .is_some_and(|host| host.room_code.is_some())
    })
    .await;

    handle
        .try_send(EngineCommand::Stop)
        .unwrap_or_else(|error| panic!("{error}"));
    // The delete runs off the actor, so give it a moment to land.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let (_, _, _, deleted) = signal.counts();
        if !deleted.is_empty() {
            assert_eq!(deleted[0], "CODE0001");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the room code was not deleted on stop"
        );
        sleep(Duration::from_millis(10)).await;
    }

    handle.shutdown().await;
}
