//! Plain UDP implementation of [`gs_core::Transport`] for development.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use gs_core::{PeerDownReason, PeerId, Transport, TransportError, TransportEvent};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;
use tokio::time::{Instant, Interval, MissedTickBehavior, interval};
use tracing::{debug, trace, warn};

use crate::config::{Role, UdpTransportConfig};
use crate::error::UdpTransportError;
use crate::events::EventQueue;
use crate::frame::{self, FrameKind, MAX_DATAGRAM_SIZE, MAX_UDP_PAYLOAD};
use crate::rtt::{PENDING_RETENTION, RttTracker};
use crate::table::PeerTableHandle;

/// Interval at which peers are checked for keepalive expiry.
const SWEEP_INTERVAL: Duration = Duration::from_millis(100);

/// A peer-addressed datagram transport over plain, unauthenticated UDP.
///
/// The host learns peers from the source address of incoming frames; the client
/// has exactly one peer, the configured host. Liveness is maintained by
/// keepalive frames and ended explicitly by a BYE frame or by a timeout.
#[derive(Debug)]
pub struct UdpTransport {
    socket: Arc<UdpSocket>,
    table: PeerTableHandle,
    events: Arc<EventQueue>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    closed: AtomicBool,
}

impl UdpTransport {
    /// Binds the socket and starts the receive, keepalive, and sweep tasks.
    ///
    /// Fails with [`UdpTransportError::InsecureDevTransportNotEnabled`] unless
    /// the configuration acknowledged that this transport is unauthenticated.
    pub async fn start(config: UdpTransportConfig) -> Result<Self, UdpTransportError> {
        validate(&config)?;
        if !config.insecure_dev_transport {
            return Err(UdpTransportError::InsecureDevTransportNotEnabled);
        }
        warn!(
            target: "gs_transport_udp",
            "starting the UNAUTHENTICATED UDP development transport; \
             anyone who can reach the tunnel port can inject or read game traffic"
        );

        let bind_addr = match config.role {
            Role::Host { bind } => bind,
            Role::Client { .. } => SocketAddr::from(([0, 0, 0, 0], 0)),
        };
        let socket = Arc::new(bind_socket(bind_addr, config.recv_buffer_size)?);
        let table = PeerTableHandle::new();
        let rtt = RttTracker::new(table.clone());
        let events = Arc::new(EventQueue::new(config.event_capacity));

        if let Role::Client { host } = config.role {
            let (peer, _) = table.lock().get_or_insert(host, Instant::now());
            events.push(TransportEvent::PeerUp { peer });
        }

        let mut tasks = Vec::new();
        tasks.push(tokio::spawn(receive_loop(
            Arc::clone(&socket),
            config.role,
            table.clone(),
            rtt.clone(),
            Arc::clone(&events),
        )));
        tasks.push(tokio::spawn(sweep_loop(
            table.clone(),
            Arc::clone(&events),
            config.peer_timeout,
        )));
        if let Some(keepalive_interval) = config.keepalive_interval {
            tasks.push(tokio::spawn(keepalive_loop(
                Arc::clone(&socket),
                table.clone(),
                keepalive_interval,
            )));
        }
        if let Some(rtt_interval) = config.rtt_interval {
            tasks.push(tokio::spawn(rtt_loop(
                Arc::clone(&socket),
                table.clone(),
                rtt.clone(),
                rtt_interval,
            )));
        }

        Ok(Self {
            socket,
            table,
            events,
            tasks: Mutex::new(tasks),
            closed: AtomicBool::new(false),
        })
    }

    /// Local address the tunnel socket is bound to.
    ///
    /// Useful on the host when binding port 0 and in tests.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// Number of peers currently considered active.
    #[must_use]
    pub fn peer_count(&self) -> usize {
        self.table.lock().len()
    }

    /// Sends BYE to every peer, emits `PeerDown(Closed)`, and stops all tasks.
    ///
    /// Idempotent and safe to call from any task.
    pub async fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let peers = self.table.lock().peers();
        let bye = frame::encode(FrameKind::Bye, b"");
        for (_, addr) in &peers {
            if let Err(error) = self.socket.send_to(&bye, addr).await {
                trace!(%error, %addr, "failed to send BYE");
            }
        }
        let removed = self.table.lock().clear();
        for peer in removed {
            self.events.push(TransportEvent::PeerDown {
                peer,
                reason: PeerDownReason::Closed,
            });
        }
        self.events.close();
        self.stop_tasks().await;
    }

    fn tasks(&self) -> MutexGuard<'_, Vec<JoinHandle<()>>> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn stop_tasks(&self) {
        let tasks: Vec<JoinHandle<()>> = std::mem::take(&mut *self.tasks());
        for task in &tasks {
            task.abort();
        }
        for task in tasks {
            let _ = task.await;
        }
    }
}

impl Drop for UdpTransport {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        self.events.close();
        for task in std::mem::take(&mut *self.tasks()) {
            task.abort();
        }
    }
}

impl Transport for UdpTransport {
    fn max_datagram_size(&self) -> usize {
        MAX_DATAGRAM_SIZE
    }

    async fn send(&self, peer: PeerId, datagram: Bytes) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(TransportError::Closed);
        }
        if datagram.len() > MAX_DATAGRAM_SIZE {
            return Err(TransportError::Oversized {
                size: datagram.len(),
                max: MAX_DATAGRAM_SIZE,
            });
        }
        let Some(addr) = self.table.lock().addr(peer) else {
            return Err(TransportError::UnknownPeer { peer });
        };
        let frame = frame::encode(FrameKind::Data, &datagram);
        self.socket.send_to(&frame, addr).await?;
        Ok(())
    }

    async fn recv(&self) -> Result<TransportEvent, TransportError> {
        self.events.recv().await
    }

    fn rtt(&self, peer: PeerId) -> Option<Duration> {
        self.table.lock().rtt(peer)
    }
}

fn validate(config: &UdpTransportConfig) -> Result<(), UdpTransportError> {
    if config.event_capacity == 0 {
        return Err(UdpTransportError::Config(
            "event capacity must be greater than zero",
        ));
    }
    if config.peer_timeout.is_zero() {
        return Err(UdpTransportError::Config(
            "peer timeout must be greater than zero",
        ));
    }
    if let Some(keepalive) = config.keepalive_interval
        && (keepalive.is_zero() || keepalive >= config.peer_timeout)
    {
        return Err(UdpTransportError::Config(
            "keepalive interval must be non-zero and shorter than the peer timeout",
        ));
    }
    if config
        .rtt_interval
        .is_some_and(|interval| interval.is_zero())
    {
        return Err(UdpTransportError::Config(
            "round-trip probe interval must be non-zero",
        ));
    }
    match config.role {
        Role::Host { bind } => {
            if !bind.is_ipv4() {
                return Err(UdpTransportError::NonIpv4Address(bind));
            }
        }
        Role::Client { host } => {
            if !host.is_ipv4() {
                return Err(UdpTransportError::NonIpv4Address(host));
            }
            if host.ip().is_unspecified() || host.port() == 0 {
                return Err(UdpTransportError::Config(
                    "client host address must be specified with a non-zero port",
                ));
            }
        }
    }
    Ok(())
}

fn bind_socket(addr: SocketAddr, recv_buffer_size: usize) -> Result<UdpSocket, UdpTransportError> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    if let Err(error) = socket.set_recv_buffer_size(recv_buffer_size) {
        warn!(
            target: "gs_transport_udp",
            %error,
            requested = recv_buffer_size,
            "could not raise SO_RCVBUF; continuing with the OS default"
        );
    }
    socket.bind(&SockAddr::from(addr))?;
    socket.set_nonblocking(true)?;
    let std_socket: std::net::UdpSocket = socket.into();
    UdpSocket::from_std(std_socket).map_err(UdpTransportError::Io)
}

async fn receive_loop(
    socket: Arc<UdpSocket>,
    role: Role,
    table: PeerTableHandle,
    rtt: RttTracker,
    events: Arc<EventQueue>,
) {
    let mut buffer = vec![0_u8; MAX_UDP_PAYLOAD];
    loop {
        let (len, from) = match socket.recv_from(&mut buffer).await {
            Ok(received) => received,
            Err(error) => {
                warn!(target: "gs_transport_udp", %error, "tunnel receive failed");
                break;
            }
        };
        let expected_host = match role {
            Role::Client { host } => Some(host),
            Role::Host { .. } => None,
        };
        if expected_host.is_some_and(|host| host != from) {
            trace!(target: "gs_transport_udp", %from, "ignoring frame from non-host address");
            continue;
        }
        let Some((kind, payload)) = frame::decode(&buffer[..len]) else {
            trace!(target: "gs_transport_udp", %from, len, "ignoring malformed tunnel frame");
            continue;
        };
        let now = Instant::now();
        match kind {
            FrameKind::Data => {
                let (peer, is_new) = table.lock().get_or_insert(from, now);
                if is_new {
                    events.push(TransportEvent::PeerUp { peer });
                }
                events.push(TransportEvent::Datagram {
                    peer,
                    payload: Bytes::copy_from_slice(payload),
                });
            }
            FrameKind::Keepalive => {
                let (peer, is_new) = table.lock().get_or_insert(from, now);
                if is_new {
                    events.push(TransportEvent::PeerUp { peer });
                }
            }
            FrameKind::Bye => {
                if let Some(peer) = table.lock().remove_addr(from) {
                    debug!(target: "gs_transport_udp", %from, %peer, "peer sent BYE");
                    events.push(TransportEvent::PeerDown {
                        peer,
                        reason: PeerDownReason::Closed,
                    });
                }
            }
            FrameKind::Ping => {
                let (peer, is_new) = table.lock().get_or_insert(from, now);
                if is_new {
                    events.push(TransportEvent::PeerUp { peer });
                }
                let reply = frame::encode(FrameKind::Pong, payload);
                if let Err(error) = socket.send_to(&reply, from).await {
                    trace!(target: "gs_transport_udp", %error, %from, "failed to answer PING");
                }
            }
            FrameKind::Pong => {
                let (peer, is_new) = table.lock().get_or_insert(from, now);
                if is_new {
                    events.push(TransportEvent::PeerUp { peer });
                }
                rtt.on_pong(peer, payload);
            }
        }
    }
    events.close();
}

fn make_interval(period: Duration) -> Interval {
    let mut ticker = interval(period);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticker
}

async fn keepalive_loop(socket: Arc<UdpSocket>, table: PeerTableHandle, period: Duration) {
    let frame = frame::encode(FrameKind::Keepalive, b"");
    let mut ticker = make_interval(period);
    loop {
        ticker.tick().await;
        let peers = table.lock().peers();
        for (_, addr) in peers {
            if let Err(error) = socket.send_to(&frame, addr).await {
                trace!(target: "gs_transport_udp", %error, %addr, "failed to send keepalive");
            }
        }
    }
}

async fn rtt_loop(
    socket: Arc<UdpSocket>,
    table: PeerTableHandle,
    rtt: RttTracker,
    period: Duration,
) {
    let mut ticker = make_interval(period);
    loop {
        ticker.tick().await;
        rtt.prune(Instant::now(), PENDING_RETENTION);
        // The guard is dropped before the first await: `peers()` returns an
        // owned vector, so no lock is held across a socket operation.
        let peers = table.lock().peers();
        for (peer, addr) in peers {
            let nonce = rtt.start_probe(peer);
            let frame = frame::encode(FrameKind::Ping, &nonce);
            if let Err(error) = socket.send_to(&frame, addr).await {
                trace!(target: "gs_transport_udp", %error, %addr, "failed to send PING");
            }
        }
    }
}

async fn sweep_loop(table: PeerTableHandle, events: Arc<EventQueue>, peer_timeout: Duration) {
    let period = peer_timeout
        .checked_div(4)
        .unwrap_or(peer_timeout)
        .max(SWEEP_INTERVAL);
    let mut ticker = make_interval(period);
    loop {
        ticker.tick().await;
        for peer in table.lock().expire(Instant::now(), peer_timeout) {
            debug!(target: "gs_transport_udp", %peer, "peer timed out");
            events.push(TransportEvent::PeerDown {
                peer,
                reason: PeerDownReason::TimedOut,
            });
        }
    }
}
