//! Loopback-only test doubles for `gs-engine`.
//!
//! `MockTunnel` is a `Transport` plus `Tunnel` whose events the test injects
//! directly. Nothing here opens a socket except the upstream proxy sockets the
//! engine itself creates.

#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use gs_core::{PeerDownReason, PeerId, Transport, TransportError, TransportEvent};
use gs_engine::{BoxFuture, EngineError, RoomSignaling, TransportFactory, Tunnel};
use gs_signal_server::{CreateRoomRequest, CreateRoomResponse, PendingJoin, PendingJoins};
use tokio::sync::mpsc;

/// Per-peer RTT samples shared between the tunnel and its handle.
type RttMap = Arc<Mutex<HashMap<PeerId, Duration>>>;
/// Datagrams the proxy sent towards peers, for assertions.
type SentLog = Arc<Mutex<Vec<(PeerId, Vec<u8>)>>>;

pub struct MockTunnel {
    events: tokio::sync::Mutex<mpsc::Receiver<TransportEvent>>,
    sender: mpsc::Sender<TransportEvent>,
    rtt: RttMap,
    sent: SentLog,
    closed: Arc<AtomicBool>,
    local: Option<SocketAddr>,
}

#[derive(Clone)]
pub struct MockHandle {
    sender: mpsc::Sender<TransportEvent>,
    rtt: RttMap,
    sent: SentLog,
    closed: Arc<AtomicBool>,
}

impl MockTunnel {
    /// The address the engine should report for this tunnel.
    #[must_use]
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local
    }
}

impl MockHandle {
    /// Injects `PeerUp`.
    pub async fn peer_up(&self, peer: u64) {
        let _ = self
            .sender
            .send(TransportEvent::PeerUp {
                peer: PeerId::new(peer),
            })
            .await;
    }

    /// Injects `PeerDown`.
    pub async fn peer_down(&self, peer: u64, reason: PeerDownReason) {
        let _ = self
            .sender
            .send(TransportEvent::PeerDown {
                peer: PeerId::new(peer),
                reason,
            })
            .await;
    }

    /// Injects a game datagram from `peer`.
    pub async fn datagram(&self, peer: u64, payload: &[u8]) {
        let _ = self
            .sender
            .send(TransportEvent::Datagram {
                peer: PeerId::new(peer),
                payload: Bytes::copy_from_slice(payload),
            })
            .await;
    }

    /// Sets the RTT the engine will read for `peer`.
    pub fn set_rtt(&self, peer: u64, rtt: Duration) {
        if let Ok(mut rtts) = self.rtt.lock() {
            rtts.insert(PeerId::new(peer), rtt);
        }
    }

    /// Datagrams the proxy has sent towards peers.
    #[must_use]
    pub fn sent(&self) -> Vec<(PeerId, Vec<u8>)> {
        self.sent
            .lock()
            .map(|sent| sent.clone())
            .unwrap_or_default()
    }

    /// True once the engine called `shutdown`.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

/// The ticket a ticket-based mock tunnel reports, so a host panel sees one.
pub const MOCK_TICKET: &str = "endpointmockticketticket";

pub struct MockFactory {
    tunnel: Arc<MockTunnel>,
    handle: MockHandle,
    tickets: bool,
}

/// Cloneable tunnel handle handed to the engine.
///
/// A newtype is required: `Arc` is not a `#[fundamental]` type, so the engine's
/// `Tunnel` trait cannot be implemented directly for `Arc<MockTunnel>`.
#[derive(Clone)]
pub struct ArcMockTunnel {
    tunnel: Arc<MockTunnel>,
    /// Reported by `Transport::ticket`; `None` for a plain mock.
    ticket: Option<String>,
}

impl MockFactory {
    /// Creates a factory and the handle used to inject events.
    #[must_use]
    pub fn new(local: Option<SocketAddr>) -> Self {
        let (sender, receiver) = mpsc::channel(64);
        let rtt = Arc::new(Mutex::new(HashMap::new()));
        let sent = Arc::new(Mutex::new(Vec::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let tunnel = Arc::new(MockTunnel {
            events: tokio::sync::Mutex::new(receiver),
            sender: sender.clone(),
            rtt: Arc::clone(&rtt),
            sent: Arc::clone(&sent),
            closed: Arc::clone(&closed),
            local,
        });
        let handle = MockHandle {
            sender,
            rtt,
            sent,
            closed,
        };
        Self {
            tunnel,
            handle,
            tickets: false,
        }
    }

    /// Marks the factory as ticket-based, like the iroh transport.
    #[must_use]
    pub fn with_tickets(mut self) -> Self {
        self.tickets = true;
        self
    }

    /// The injection handle.
    #[must_use]
    pub fn handle(&self) -> MockHandle {
        self.handle.clone()
    }

    /// A tunnel handle sharing this factory's event stream, reporting a ticket
    /// only when the factory is marked as ticket-based.
    fn tunnel_handle(&self) -> ArcMockTunnel {
        ArcMockTunnel {
            tunnel: Arc::clone(&self.tunnel),
            ticket: self.tickets.then(|| MOCK_TICKET.to_owned()),
        }
    }
}

impl Transport for MockTunnel {
    fn max_datagram_size(&self) -> usize {
        1400
    }

    async fn send(&self, peer: PeerId, datagram: Bytes) -> Result<(), TransportError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(TransportError::Closed);
        }
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((peer, datagram.to_vec()));
        }
        Ok(())
    }

    async fn recv(&self) -> Result<TransportEvent, TransportError> {
        let mut events = self.events.lock().await;
        events.recv().await.ok_or(TransportError::Closed)
    }

    fn rtt(&self, peer: PeerId) -> Option<Duration> {
        self.rtt
            .lock()
            .ok()
            .and_then(|rtts| rtts.get(&peer).copied())
    }
}

impl Tunnel for ArcMockTunnel {
    fn shutdown(&self) -> BoxFuture<'static, ()> {
        self.tunnel.closed.store(true, Ordering::SeqCst);
        Box::pin(async {})
    }

    fn local_addr(&self) -> Option<SocketAddr> {
        self.tunnel.local_addr()
    }
}

impl Transport for ArcMockTunnel {
    fn max_datagram_size(&self) -> usize {
        self.tunnel.max_datagram_size()
    }

    async fn send(&self, peer: PeerId, datagram: Bytes) -> Result<(), TransportError> {
        self.tunnel.send(peer, datagram).await
    }

    async fn recv(&self) -> Result<TransportEvent, TransportError> {
        self.tunnel.recv().await
    }

    fn rtt(&self, peer: PeerId) -> Option<Duration> {
        self.tunnel.rtt(peer)
    }

    fn ticket(&self) -> Option<String> {
        self.ticket.clone()
    }
}

impl TransportFactory for MockFactory {
    type Tunnel = ArcMockTunnel;

    fn uses_tickets(&self) -> bool {
        self.tickets
    }

    fn start_host(
        &self,
        _bind: SocketAddr,
    ) -> BoxFuture<'static, Result<Self::Tunnel, EngineError>> {
        let tunnel = self.tunnel_handle();
        Box::pin(async move { Ok(tunnel) })
    }

    fn start_client(
        &self,
        _target: gs_engine::ClientTarget,
    ) -> BoxFuture<'static, Result<Self::Tunnel, EngineError>> {
        let tunnel = self.tunnel_handle();
        Box::pin(async move { Ok(tunnel) })
    }
}

/// An in-memory signal server implementing [`RoomSignaling`].
///
/// Mirrors the real server's contract for the parts the engine uses: a created
/// room maps a code to a ticket and a host token, approving a join releases the
/// ticket to that joiner, and a joiner needs an approval before it sees one.
/// Nothing here opens a socket.
#[derive(Clone, Default)]
pub struct FakeSignaling {
    inner: Arc<Mutex<FakeSignalingState>>,
}

#[derive(Default)]
struct FakeSignalingState {
    /// code -> (ticket, host token)
    rooms: HashMap<String, (String, String)>,
    /// code -> join ids waiting for a decision
    pending: HashMap<String, Vec<String>>,
    /// join id -> approved
    decided: HashMap<String, bool>,
    /// Calls made, for assertions.
    created: usize,
    renewed: usize,
    approved: usize,
    deleted: Vec<String>,
    /// When set, `join_code` returns this error instead of resolving.
    join_error: Option<String>,
    /// When true, `join_code` returns a ticket that no host ever approved.
    join_without_approval: bool,
}

impl FakeSignaling {
    /// Creates an empty fake.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of the call counters.
    #[must_use]
    pub fn counts(&self) -> (usize, usize, usize, Vec<String>) {
        let state = self.inner.lock().unwrap();
        (
            state.created,
            state.renewed,
            state.approved,
            state.deleted.clone(),
        )
    }

    /// Pre-registers a room so a joiner resolves a known code.
    pub fn preload_room(&self, code: &str, ticket: &str) {
        let mut state = self.inner.lock().unwrap();
        state.rooms.insert(
            code.to_owned(),
            (ticket.to_owned(), "host-token".to_owned()),
        );
    }

    /// Makes `join_code` fail with `message`.
    pub fn fail_joins(&self, message: &str) {
        let mut state = self.inner.lock().unwrap();
        state.join_error = Some(message.to_owned());
    }
}

impl RoomSignaling for FakeSignaling {
    fn create_room(
        &self,
        _request: CreateRoomRequest,
    ) -> BoxFuture<'static, Result<CreateRoomResponse, EngineError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let mut state = inner.lock().unwrap();
            state.created += 1;
            let code = format!("CODE{:04}", state.created);
            let ticket = format!("endpoint-ticket-{}", state.created);
            state
                .rooms
                .insert(code.clone(), (ticket, "host-token".to_owned()));
            Ok(CreateRoomResponse {
                code,
                host_token: "host-token".to_owned(),
                expires_in_secs: 120,
            })
        })
    }

    fn renew_room(
        &self,
        _code: String,
        _token: String,
    ) -> BoxFuture<'static, Result<(), EngineError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            inner.lock().unwrap().renewed += 1;
            Ok(())
        })
    }

    fn pending_joins(
        &self,
        code: String,
        _token: String,
        _wait_secs: u64,
    ) -> BoxFuture<'static, Result<PendingJoins, EngineError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            // Returns immediately to keep the test fast; the real server parks
            // for the long poll instead.
            let mut state = inner.lock().unwrap();
            let joins = state.pending.remove(&code).unwrap_or_default();
            Ok(PendingJoins {
                joins: joins
                    .into_iter()
                    .map(|join_id| PendingJoin {
                        join_id,
                        age_secs: 0,
                    })
                    .collect(),
            })
        })
    }

    fn approve(
        &self,
        join_id: String,
        _token: String,
    ) -> BoxFuture<'static, Result<(), EngineError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let mut state = inner.lock().unwrap();
            state.approved += 1;
            state.decided.insert(join_id, true);
            Ok(())
        })
    }

    fn delete_room(
        &self,
        code: String,
        _token: String,
    ) -> BoxFuture<'static, Result<(), EngineError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            inner.lock().unwrap().deleted.push(code);
            Ok(())
        })
    }

    fn join_code(&self, code: String) -> BoxFuture<'static, Result<String, EngineError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let mut state = inner.lock().unwrap();
            // The real server normalizes the code the same way.
            let code = gs_signal_server::normalize_room_code(&code);
            if let Some(message) = state.join_error.clone() {
                return Err(EngineError::Signal(message));
            }
            if state.join_without_approval {
                // A ticket that exists but no host ever released for a join.
                return Ok("endpoint-ticket-unapproved".to_owned());
            }
            match state.rooms.get(&code).cloned() {
                Some((ticket, _)) => {
                    // Record a pending join so the host side has something to
                    // approve; the ticket itself is the room's own.
                    let joining = format!("join-{}", state.decided.len() + 1);
                    state.pending.entry(code).or_default().push(joining);
                    Ok(ticket)
                }
                None => Err(EngineError::Signal(format!("unknown room {code}"))),
            }
        })
    }
}
