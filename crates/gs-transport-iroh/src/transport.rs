//! iroh implementation of [`gs_core::Transport`].
//!
//! Behaviour:
//! * **Relay-first.** Host tickets carry only the relay address, so the first
//!   connection is always proxied. iroh hole-punches in the background and
//!   migrates the live connection to a direct path without a session drop.
//! * **Path observability.** A 250 ms poller records the selected path's kind
//!   and RTT; [`gs_core::Transport::path`] exposes it to the engine.
//! * **Oversized datagrams.** Anything above the live QUIC datagram budget is
//!   fragmented at the tunnel layer (see [`crate::fragment`]).

use std::collections::HashMap;
use std::future::Future;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use gs_core::config::MAX_TUNNEL_DATAGRAM_SIZE;
use gs_core::{
    PeerDownReason, PeerId, Transport, TransportError, TransportEvent, TransportPath,
    TransportPathKind,
};
use iroh::endpoint::{Connection, SendDatagramError, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, TransportAddr};
use iroh_tickets::Ticket;
use iroh_tickets::endpoint::EndpointTicket;
use tokio::time::{MissedTickBehavior, interval};
use tracing::{debug, info, trace, warn};

use crate::config::{ALPN, IrohTransportConfig, MAX_FRAGMENTS, RelayChoice, Role};
use crate::error::IrohTransportError;
use crate::events::EventQueue;
use crate::fragment::{self, FRAGMENT_HEADER_LEN, Reassembler};
use crate::stats::{Counters, IrohStats};

/// How often the selected path is sampled.
const PATH_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// How often partial reassemblies are checked for expiry.
const REASSEMBLY_SWEEP_INTERVAL: Duration = Duration::from_millis(500);

/// How long the reader waits after a transient `read_many_datagrams` error on a
/// connection that has not closed (for example mid path migration). Short
/// enough to keep a live session responsive, long enough not to spin.
const READ_RETRY_BACKOFF: Duration = Duration::from_millis(20);

/// Smallest fragment chunk worth sending.
const MIN_CHUNK: usize = 96;

/// QUIC application close code used by [`IrohTransport::close`].
const CLOSE_CODE: u32 = 1;

/// How long a host waits for its first relay connection before starting anyway.
const RELAY_ONLINE_TIMEOUT: Duration = Duration::from_secs(20);

/// One live remote endpoint.
struct PeerEntry {
    conn: Connection,
    endpoint_id: EndpointId,
    /// Bumped when the same endpoint reconnects; stale tasks must not remove
    /// the newer entry.
    generation: u64,
    down: AtomicBool,
}

#[derive(Default)]
struct PeerTable {
    peers: HashMap<PeerId, Arc<PeerEntry>>,
    by_endpoint: HashMap<EndpointId, PeerId>,
    paths: HashMap<PeerId, TransportPath>,
    next: u64,
}

struct Inner {
    endpoint: Endpoint,
    config: IrohTransportConfig,
    events: Arc<EventQueue>,
    table: Mutex<PeerTable>,
    reassembler: Reassembler,
    counters: Counters,
    started: Instant,
    closed: AtomicBool,
    next_packet: AtomicU32,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, PeerTable> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn peer_count(&self) -> u64 {
        self.lock().peers.len() as u64
    }

    fn connection(&self, peer: PeerId) -> Result<Connection, TransportError> {
        self.lock()
            .peers
            .get(&peer)
            .map(|entry| entry.conn.clone())
            .ok_or(TransportError::UnknownPeer { peer })
    }
}

impl Inner {
    /// Registers an established connection and starts its reader/path tasks.
    fn attach(self: &Arc<Self>, conn: Connection) {
        if self.closed.load(Ordering::Acquire) {
            conn.close(CLOSE_CODE.into(), b"closed");
            return;
        }
        let endpoint_id = conn.remote_id();
        let (peer, announce, generation) = {
            let mut table = self.lock();
            match table.by_endpoint.get(&endpoint_id).copied() {
                Some(peer) => {
                    let had_live_entry = table.peers.contains_key(&peer);
                    let generation = table
                        .peers
                        .get(&peer)
                        .map_or(1, |entry| entry.generation + 1);
                    table.peers.insert(
                        peer,
                        Arc::new(PeerEntry {
                            conn: conn.clone(),
                            endpoint_id,
                            generation,
                            down: AtomicBool::new(false),
                        }),
                    );
                    // A reconnect reuses the existing `PeerId` and keeps the
                    // peer "up"; nothing new is announced. If the previous entry
                    // had already been torn down, the peer is coming back, so
                    // announce it again exactly once for this connection.
                    (peer, !had_live_entry, generation)
                }
                None => {
                    table.next += 1;
                    let peer = PeerId::new(table.next);
                    table.by_endpoint.insert(endpoint_id, peer);
                    table.peers.insert(
                        peer,
                        Arc::new(PeerEntry {
                            conn: conn.clone(),
                            endpoint_id,
                            generation: 0,
                            down: AtomicBool::new(false),
                        }),
                    );
                    (peer, true, 0)
                }
            }
        };
        if announce {
            info!(
                target: "gs_transport_iroh",
                peer = %peer,
                endpoint = %endpoint_id,
                "peer connected"
            );
            self.events.push(TransportEvent::PeerUp { peer });
        }
        tokio::spawn(read_loop(Arc::clone(self), peer, generation, conn.clone()));
        // Sample the path once now, before the poller's first tick. `path()` is
        // the engine's signal that a peer is usable, so a freshly connected peer
        // must report one immediately instead of waiting up to a full
        // `PATH_POLL_INTERVAL` for the background poller.
        self.update_path(peer, generation, &conn);
        tokio::spawn(path_loop(Arc::clone(self), peer, generation, conn));
    }

    fn peer_down(self: &Arc<Self>, peer: PeerId, generation: u64, reason: PeerDownReason) {
        let removed = {
            let mut table = self.lock();
            let entry = table.peers.get(&peer).map(Arc::clone);
            match entry {
                Some(entry)
                    if entry.generation == generation
                        && !entry.down.swap(true, Ordering::AcqRel) =>
                {
                    table.peers.remove(&peer);
                    table.by_endpoint.remove(&entry.endpoint_id);
                    table.paths.remove(&peer);
                    true
                }
                _ => false,
            }
        };
        if removed {
            self.reassembler.forget_peer(peer);
            info!(target: "gs_transport_iroh", peer = %peer, ?reason, "peer gone");
            self.events.push(TransportEvent::PeerDown { peer, reason });
        }
    }
}

impl Inner {
    /// Samples the connection's path and records kind/RTT changes.
    ///
    /// Prefers the selected path, as that is the one carrying traffic. A live
    /// connection does not always have a selected path in the first moments
    /// after the handshake, so it falls back to any known IP/relay path; that
    /// keeps `path()` honest (a connected peer always has a usable path)
    /// instead of reporting `None` until the next 250 ms poll.
    fn update_path(&self, peer: PeerId, generation: u64, conn: &Connection) {
        let paths = conn.paths();
        let candidate = paths
            .iter()
            .find(|path| path.is_selected())
            .or_else(|| paths.iter().find(|path| path.is_relay() || path.is_ip()));
        let Some(path) = candidate else {
            return;
        };
        let kind = if path.is_relay() {
            TransportPathKind::Relay
        } else if path.is_ip() {
            TransportPathKind::Direct
        } else {
            return;
        };
        let rtt = path.rtt();
        let mut table = self.lock();
        let still_current = table
            .peers
            .get(&peer)
            .is_some_and(|entry| entry.generation == generation);
        if !still_current {
            return;
        }
        let previous = table.paths.insert(
            peer,
            TransportPath {
                kind,
                rtt: Some(rtt),
            },
        );
        if previous.is_some_and(|previous| previous.kind == kind) {
            return;
        }
        Counters::add(&self.counters.path_changes, 1);
        if kind == TransportPathKind::Direct {
            self.counters.direct.store(true, Ordering::Relaxed);
            let millis = self.started.elapsed().as_millis() as u64;
            let _ = self.counters.direct_millis.compare_exchange(
                0,
                millis.max(1),
                Ordering::AcqRel,
                Ordering::Relaxed,
            );
            info!(target: "gs_transport_iroh", peer = %peer, ?rtt, "selected a direct path");
        } else {
            self.counters.direct.store(false, Ordering::Relaxed);
            info!(target: "gs_transport_iroh", peer = %peer, ?rtt, "traffic is on the relay");
        }
    }
}

impl Inner {
    async fn send_payload(&self, peer: PeerId, datagram: Bytes) -> Result<(), TransportError> {
        let conn = self.connection(peer)?;
        if datagram.len() > MAX_TUNNEL_DATAGRAM_SIZE {
            return Err(TransportError::Oversized {
                size: datagram.len(),
                max: MAX_TUNNEL_DATAGRAM_SIZE,
            });
        }
        let budget = conn
            .max_datagram_size()
            .unwrap_or(self.config.datagram_budget)
            .max(1);
        if datagram.len() < budget {
            let framed = fragment::frame_unfragmented(&datagram);
            return match conn.send_datagram(framed) {
                Ok(()) => {
                    Counters::add(&self.counters.packets_sent, 1);
                    Counters::add(&self.counters.bytes_sent, datagram.len() as u64);
                    Ok(())
                }
                Err(SendDatagramError::TooLarge) => {
                    Counters::add(&self.counters.too_large, 1);
                    self.send_fragmented(&conn, &datagram, budget).await
                }
                Err(error) => Err(self.send_error(error)),
            };
        }
        self.send_fragmented(&conn, &datagram, budget).await
    }

    fn send_error(&self, error: SendDatagramError) -> TransportError {
        match error {
            SendDatagramError::TooLarge => {
                Counters::add(&self.counters.too_large, 1);
                TransportError::Backend(Box::new(IrohBackendError(
                    "datagram exceeds the path budget".to_owned(),
                )))
            }
            SendDatagramError::ConnectionLost(_) => TransportError::Closed,
            SendDatagramError::UnsupportedByPeer | SendDatagramError::Disabled => {
                Counters::add(&self.counters.send_errors, 1);
                TransportError::Backend(Box::new(IrohBackendError(error.to_string())))
            }
        }
    }

    async fn send_fragmented(
        &self,
        conn: &Connection,
        payload: &Bytes,
        initial_budget: usize,
    ) -> Result<(), TransportError> {
        let mut budget = initial_budget;
        for _attempt in 0..3 {
            let chunk = budget.saturating_sub(FRAGMENT_HEADER_LEN + 1);
            if chunk < MIN_CHUNK {
                return Err(TransportError::Oversized {
                    size: payload.len(),
                    max: budget,
                });
            }
            let count = payload.len().div_ceil(chunk);
            if count > MAX_FRAGMENTS as usize {
                return Err(TransportError::Oversized {
                    size: payload.len(),
                    max: count,
                });
            }
            // A fresh packet id per attempt: fragments of a failed attempt must
            // never be mixed into the retry.
            let packet_id = self.next_packet.fetch_add(1, Ordering::Relaxed);
            let mut too_large = false;
            for (index, part) in payload.chunks(chunk).enumerate() {
                let framed = fragment::frame_fragment(
                    packet_id,
                    index as u16,
                    count as u16,
                    payload.len(),
                    part,
                );
                match conn.send_datagram(framed) {
                    Ok(()) => Counters::add(&self.counters.fragments_sent, 1),
                    Err(SendDatagramError::TooLarge) => {
                        too_large = true;
                        break;
                    }
                    Err(error) => return Err(self.send_error(error)),
                }
            }
            if !too_large {
                Counters::add(&self.counters.packets_sent, 1);
                Counters::add(&self.counters.bytes_sent, payload.len() as u64);
                return Ok(());
            }
            Counters::add(&self.counters.too_large, 1);
            let reported = conn
                .max_datagram_size()
                .unwrap_or(chunk + FRAGMENT_HEADER_LEN + 1);
            budget = reported
                .saturating_sub(2)
                .max(MIN_CHUNK + FRAGMENT_HEADER_LEN + 1);
        }
        Err(TransportError::Oversized {
            size: payload.len(),
            max: budget,
        })
    }
}

/// Backend error that carries iroh's message without naming its error type.
#[derive(Debug)]
struct IrohBackendError(String);

impl std::fmt::Display for IrohBackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for IrohBackendError {}

async fn read_loop(inner: Arc<Inner>, peer: PeerId, generation: u64, conn: Connection) {
    // Reused across reads; read_many_datagrams refills from the front.
    let mut buffer = vec![Bytes::new(); 32];
    loop {
        match conn.read_many_datagrams(&mut buffer).await {
            Ok(0) => continue,
            Ok(count) => {
                for slot in buffer.iter().take(count) {
                    let bytes = slot.clone();
                    Counters::add(&inner.counters.packets_received, 1);
                    Counters::add(&inner.counters.bytes_received, bytes.len() as u64);
                    if bytes.first() == Some(&fragment::KIND_FRAGMENT) {
                        Counters::add(&inner.counters.fragments_received, 1);
                    }
                    if let Some(payload) = inner.reassembler.accept(peer, bytes) {
                        inner
                            .events
                            .push(TransportEvent::Datagram { peer, payload });
                    }
                }
            }
            Err(error) => {
                trace!(target: "gs_transport_iroh", %peer, %error, "datagram read error");
                // A read error is not proof the peer is gone: iroh can surface a
                // transient error while a path migrates (relay -> direct) or the
                // connection is still usable. Only report the peer down when the
                // connection has actually closed; otherwise back off briefly and
                // keep reading, so a migration cannot fabricate a `PeerDown` in
                // the middle of a datagram exchange.
                if conn.close_reason().is_some() {
                    break;
                }
                tokio::time::sleep(READ_RETRY_BACKOFF).await;
            }
        }
    }
    inner.peer_down(peer, generation, PeerDownReason::Failed);
}

async fn path_loop(inner: Arc<Inner>, peer: PeerId, generation: u64, conn: Connection) {
    let mut ticker = interval(PATH_POLL_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // The interval's first tick completes immediately, so the first sample does
    // not wait a whole `PATH_POLL_INTERVAL`. `attach` already sampled once; this
    // just keeps the cadence aligned with connection start.
    ticker.tick().await;
    loop {
        ticker.tick().await;
        if conn.close_reason().is_some() {
            break;
        }
        inner.update_path(peer, generation, &conn);
    }
}

async fn sweep_loop(inner: Arc<Inner>) {
    let mut ticker = interval(REASSEMBLY_SWEEP_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        if inner.closed.load(Ordering::Acquire) {
            break;
        }
        inner.reassembler.sweep();
    }
}

async fn accept_loop(inner: Arc<Inner>) {
    while let Some(incoming) = inner.endpoint.accept().await {
        let task = Arc::clone(&inner);
        tokio::spawn(async move {
            match incoming.accept() {
                Ok(accepting) => match accepting.await {
                    Ok(conn) => task.attach(conn),
                    Err(error) => {
                        debug!(target: "gs_transport_iroh", %error, "incoming handshake failed");
                    }
                },
                Err(error) => {
                    debug!(target: "gs_transport_iroh", %error, "incoming connection refused");
                }
            }
        });
    }
    inner.events.close();
}

/// An authenticated, encrypted datagram transport over iroh.
#[derive(Clone)]
pub struct IrohTransport {
    inner: Arc<Inner>,
}

impl IrohTransport {
    /// Binds the endpoint and, for the client role, dials the ticket.
    ///
    /// # Errors
    ///
    /// Returns [`IrohTransportError`] for invalid configuration, an invalid
    /// ticket, a bind failure, or a failed initial connection.
    pub async fn start(config: IrohTransportConfig) -> Result<Self, IrohTransportError> {
        if config.event_capacity == 0 {
            return Err(IrohTransportError::Config(
                "event capacity must be greater than zero",
            ));
        }
        if config.datagram_budget <= FRAGMENT_HEADER_LEN + MIN_CHUNK {
            return Err(IrohTransportError::Config(
                "datagram budget is too small for the fragment header",
            ));
        }
        if config.relay_token.is_some() && !matches!(config.relays, RelayChoice::Custom(_)) {
            return Err(IrohTransportError::Config(
                "a relay token requires explicit relay URLs",
            ));
        }

        let role = config.role.clone();
        let relay_first = config.relay_first;
        let events = Arc::new(EventQueue::new(config.event_capacity));
        let reassembler = Reassembler::new(config.max_reassemblies, config.fragment_timeout);
        let endpoint = build_endpoint(&config).await?;
        let inner = Arc::new(Inner {
            endpoint,
            config,
            events,
            table: Mutex::new(PeerTable::default()),
            reassembler,
            counters: Counters::default(),
            started: Instant::now(),
            closed: AtomicBool::new(false),
            next_packet: AtomicU32::new(1),
        });

        match role {
            Role::Host => {
                if !matches!(inner.config.relays, RelayChoice::Disabled)
                    && tokio::time::timeout(RELAY_ONLINE_TIMEOUT, inner.endpoint.online())
                        .await
                        .is_err()
                {
                    warn!(
                        target: "gs_transport_iroh",
                        "no relay connection after {}s; tickets will carry direct addresses only",
                        RELAY_ONLINE_TIMEOUT.as_secs()
                    );
                }
                info!(
                    target: "gs_transport_iroh",
                    endpoint = %inner.endpoint.id(),
                    "host endpoint is online"
                );
                tokio::spawn(accept_loop(Arc::clone(&inner)));
            }
            Role::Client { ticket } => {
                let addr = decode_ticket(&ticket)?;
                let addr = if relay_first {
                    prefer_relay(addr)
                } else {
                    addr
                };
                if addr.addrs.is_empty() {
                    return Err(IrohTransportError::Config(
                        "ticket contains no address this transport can use",
                    ));
                }
                let conn = inner
                    .endpoint
                    .connect(addr, ALPN)
                    .await
                    .map_err(|error| IrohTransportError::Connect(error.to_string()))?;
                inner.attach(conn);
            }
        }
        tokio::spawn(sweep_loop(Arc::clone(&inner)));
        Ok(Self { inner })
    }

    /// Stops the endpoint, closes every connection, and ends the event stream.
    ///
    /// Idempotent.
    pub async fn close(&self) {
        let inner = &self.inner;
        if inner.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let peers: Vec<(PeerId, Arc<PeerEntry>)> = {
            let mut table = inner.lock();
            table.by_endpoint.clear();
            table.paths.clear();
            table.peers.drain().collect()
        };
        for (peer, entry) in peers {
            entry.conn.close(CLOSE_CODE.into(), b"bye");
            inner.events.push(TransportEvent::PeerDown {
                peer,
                reason: PeerDownReason::Closed,
            });
        }
        inner.endpoint.close().await;
        inner.events.close();
    }

    /// A snapshot of the transport counters.
    #[must_use]
    pub fn stats(&self) -> IrohStats {
        let inner = &self.inner;
        inner.counters.snapshot(
            inner.peer_count(),
            inner.reassembler.completed(),
            inner.reassembler.timed_out(),
            inner.reassembler.dropped(),
        )
    }

    /// This endpoint's public ID (hex).
    #[must_use]
    pub fn local_endpoint_id(&self) -> String {
        self.inner.endpoint.id().to_string()
    }

    /// The long `endpoint...` ticket a friend can paste.
    ///
    /// Relay-first tickets carry only the relay URL; if no relay address is
    /// known yet, the direct addresses are included instead.
    #[must_use]
    pub fn ticket(&self) -> String {
        let addr = self.inner.endpoint.addr();
        let addr = if self.inner.config.relay_first {
            prefer_relay(addr)
        } else {
            addr
        };
        EndpointTicket::new(addr).encode_string()
    }
}

async fn build_endpoint(config: &IrohTransportConfig) -> Result<Endpoint, IrohTransportError> {
    let mut builder = Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        // No DNS/Pkarr lookup: tickets and room codes are the only signaling,
        // so tests and the lab never touch the internet.
        .clear_address_lookup()
        .relay_mode(relay_mode(config)?);
    if let Some(key) = config.secret_key.clone() {
        builder = builder.secret_key(key);
    }
    if let Some(bind) = config.bind_addr {
        builder = builder
            .bind_addr(bind)
            .map_err(|error| IrohTransportError::Bind(error.to_string()))?;
    }
    builder
        .bind()
        .await
        .map_err(|error| IrohTransportError::Bind(error.to_string()))
}

fn relay_mode(config: &IrohTransportConfig) -> Result<RelayMode, IrohTransportError> {
    Ok(match &config.relays {
        RelayChoice::Default => RelayMode::Default,
        RelayChoice::Disabled => RelayMode::Disabled,
        RelayChoice::Custom(urls) => {
            if urls.is_empty() {
                return Err(IrohTransportError::Config(
                    "a custom relay set cannot be empty",
                ));
            }
            let map = RelayMap::from_iter(urls.iter().cloned());
            let map = match &config.relay_token {
                Some(token) => map.with_auth_token(token.clone()),
                None => map,
            };
            RelayMode::Custom(map)
        }
    })
}

fn decode_ticket(text: &str) -> Result<EndpointAddr, IrohTransportError> {
    let ticket = EndpointTicket::from_str(text.trim())
        .map_err(|error| IrohTransportError::Ticket(error.to_string()))?;
    Ok(ticket.endpoint_addr().clone())
}

/// Keeps only relay addresses so the first connection is relayed.
///
/// Falls back to the original address set when the ticket has no relay, which
/// is what a LAN-only or relay-disabled setup looks like.
fn prefer_relay(addr: EndpointAddr) -> EndpointAddr {
    let addrs = addr
        .addrs
        .iter()
        .filter(|addr| matches!(addr, TransportAddr::Relay(_)))
        .cloned()
        .collect();
    let preferred = EndpointAddr { id: addr.id, addrs };
    if preferred.addrs.is_empty() {
        addr
    } else {
        preferred
    }
}

impl Transport for IrohTransport {
    fn max_datagram_size(&self) -> usize {
        MAX_TUNNEL_DATAGRAM_SIZE
    }

    fn send(
        &self,
        peer: PeerId,
        datagram: Bytes,
    ) -> impl Future<Output = Result<(), TransportError>> + Send {
        let inner = Arc::clone(&self.inner);
        async move { inner.send_payload(peer, datagram).await }
    }

    fn recv(&self) -> impl Future<Output = Result<TransportEvent, TransportError>> + Send {
        let inner = Arc::clone(&self.inner);
        async move { inner.events.recv().await }
    }

    fn rtt(&self, peer: PeerId) -> Option<Duration> {
        self.path(peer).and_then(|path| path.rtt)
    }

    fn path(&self, peer: PeerId) -> Option<TransportPath> {
        self.inner.lock().paths.get(&peer).copied()
    }

    fn ticket(&self) -> Option<String> {
        Some(IrohTransport::ticket(self))
    }

    fn endpoint_id(&self) -> Option<String> {
        Some(self.local_endpoint_id())
    }
}
