//! Host-side proxy: one upstream socket per tunnel peer.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use bytes::Bytes;
use gs_core::{PeerId, Transport, TransportError, TransportEvent};
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{debug, info, trace, warn};

use crate::error::ProxyError;
use crate::stats::{Direction, Stats, StatsSnapshot};

/// How many loopback addresses (`127.0.0.2`, `.3`, ...) to try per peer.
pub const DEFAULT_PEER_IP_POOL: u8 = 64;

/// Largest UDP payload we can receive from the game server.
const RECV_BUFFER_SIZE: usize = 65_535;

/// Host proxy settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostProxyConfig {
    game_addr: SocketAddr,
    peer_ip_pool: u8,
}

impl HostProxyConfig {
    /// Creates a configuration for the local game server at `game_addr`.
    ///
    /// The game address must be loopback: the host proxy is not a public relay
    /// and must not be usable to reach arbitrary remote hosts.
    pub fn new(game_addr: SocketAddr) -> Result<Self, ProxyError> {
        if game_addr.port() == 0 {
            return Err(ProxyError::Config("game port must be non-zero"));
        }
        if !game_addr.ip().is_loopback() {
            return Err(ProxyError::Config(
                "the host proxy game address must be loopback",
            ));
        }
        Ok(Self {
            game_addr,
            peer_ip_pool: DEFAULT_PEER_IP_POOL,
        })
    }

    /// Sets how many distinct `127.0.0.x` addresses to try (1 to 253).
    pub fn with_peer_ip_pool(mut self, size: u8) -> Result<Self, ProxyError> {
        if size == 0 {
            return Err(ProxyError::Config("peer IP pool must be greater than zero"));
        }
        self.peer_ip_pool = size;
        Ok(self)
    }

    /// Local GoldSrc server address.
    #[must_use]
    pub fn game_addr(&self) -> SocketAddr {
        self.game_addr
    }

    /// Number of loopback addresses to try per peer.
    #[must_use]
    pub fn peer_ip_pool(&self) -> u8 {
        self.peer_ip_pool
    }
}

#[derive(Debug)]
struct PeerState {
    socket: Arc<UdpSocket>,
    reader: JoinHandle<()>,
}

/// A running host proxy.
///
/// The proxy is stopped by [`HostProxy::shutdown`] or by dropping the handle.
#[derive(Debug)]
pub struct HostProxy {
    stats: Arc<Stats>,
    shutdown: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl HostProxy {
    /// Starts forwarding between the tunnel transport and the local game.
    pub fn start<T: Transport>(transport: T, config: HostProxyConfig) -> Self {
        let stats = Arc::new(Stats::new());
        let (shutdown, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(host_loop(
            Arc::new(transport),
            config,
            Arc::clone(&stats),
            shutdown_rx,
        ));
        Self {
            stats,
            shutdown,
            task: Some(task),
        }
    }

    /// Live statistics for this proxy.
    #[must_use]
    pub fn stats(&self) -> &Arc<Stats> {
        &self.stats
    }

    /// Statistics snapshot for printing or assertions.
    #[must_use]
    pub fn snapshot(&self) -> StatsSnapshot {
        self.stats.snapshot()
    }

    /// Stops the proxy, tearing down every upstream socket, and waits.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for HostProxy {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn host_loop<T: Transport>(
    transport: Arc<T>,
    config: HostProxyConfig,
    stats: Arc<Stats>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut peers: HashMap<PeerId, PeerState> = HashMap::new();
    let mut upstream_slot: usize = 0;
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            event = transport.recv() => match event {
                Ok(TransportEvent::PeerUp { peer }) => {
                    let socket = match bind_upstream(config.peer_ip_pool, upstream_slot).await {
                        Ok(socket) => Arc::new(socket),
                        Err(error) => {
                            warn!(target: "gs_proxy", %peer, %error, "could not bind an upstream socket");
                            continue;
                        }
                    };
                    upstream_slot = upstream_slot.wrapping_add(1);
                    match socket.local_addr() {
                        Ok(addr) => debug!(target: "gs_proxy", %peer, %addr, "peer up; upstream socket bound"),
                        Err(error) => debug!(target: "gs_proxy", %peer, %error, "peer up; upstream socket bound"),
                    }
                    let reader = tokio::spawn(upstream_loop(
                        Arc::clone(&socket),
                        peer,
                        Arc::clone(&transport),
                        Arc::clone(&stats),
                        config.game_addr,
                    ));
                    if let Some(previous) = peers.insert(peer, PeerState { socket, reader }) {
                        teardown(previous, &stats, peer).await;
                    }
                    stats.set_active_peers(peers.len());
                }
                Ok(TransportEvent::PeerDown { peer, reason }) => {
                    if let Some(state) = peers.remove(&peer) {
                        info!(target: "gs_proxy", %peer, ?reason, "peer down; tearing down its upstream socket");
                        teardown(state, &stats, peer).await;
                    }
                    stats.set_active_peers(peers.len());
                }
                Ok(TransportEvent::Datagram { peer, payload }) => {
                    stats.record_datagram(Direction::TunnelToGame, payload.len());
                    match peers.get(&peer) {
                        Some(state) => {
                            if let Err(error) = state.socket.send_to(&payload, config.game_addr).await {
                                debug!(target: "gs_proxy", %peer, %error, "failed to send to the game server");
                            }
                        }
                        None => {
                            trace!(target: "gs_proxy", %peer, "dropping datagram for an unknown peer");
                        }
                    }
                }
                Err(TransportError::Closed) => break,
                Err(error) => {
                    warn!(target: "gs_proxy", %error, "tunnel receive failed");
                    break;
                }
            }
        }
    }

    for (peer, state) in peers.drain() {
        teardown(state, &stats, peer).await;
    }
    stats.set_active_peers(0);
}

async fn teardown(state: PeerState, stats: &Stats, peer: PeerId) {
    state.reader.abort();
    let _ = state.reader.await;
    drop(state.socket);
    stats.record_peer_closed();
    debug!(target: "gs_proxy", %peer, "upstream socket closed");
}

async fn bind_upstream(pool: u8, slot: usize) -> std::io::Result<UdpSocket> {
    let slots = u16::from(pool).clamp(1, 253);
    let start = u16::try_from(slot).unwrap_or(0) % slots;
    for index in 0..slots {
        let last = 2 + (start + index) % slots;
        let Ok(last) = u8::try_from(last) else {
            break;
        };
        let addr = SocketAddr::from(([127, 0, 0, last], 0));
        match UdpSocket::bind(addr).await {
            Ok(socket) => return Ok(socket),
            Err(error) => {
                trace!(target: "gs_proxy", %addr, %error, "loopback address unavailable");
            }
        }
    }
    // Fall back to the canonical loopback address; a distinct ephemeral port
    // still gives the game server a distinct source tuple.
    UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await
}

async fn upstream_loop<T: Transport>(
    socket: Arc<UdpSocket>,
    peer: PeerId,
    transport: Arc<T>,
    stats: Arc<Stats>,
    game_addr: SocketAddr,
) {
    let max_datagram_size = transport.max_datagram_size();
    let mut buffer = vec![0_u8; RECV_BUFFER_SIZE];
    loop {
        let (len, from) = match socket.recv_from(&mut buffer).await {
            Ok(received) => received,
            Err(error) => {
                debug!(target: "gs_proxy", %peer, %error, "upstream socket failed");
                break;
            }
        };
        if from != game_addr {
            trace!(target: "gs_proxy", %peer, %from, "ignoring datagram not sent by the game server");
            continue;
        }
        stats.record_datagram(Direction::GameToTunnel, len);
        if len > max_datagram_size {
            let first_in_bucket = stats.record_oversize(Direction::GameToTunnel, len);
            if first_in_bucket {
                warn!(
                    target: "gs_proxy",
                    %peer,
                    size = len,
                    max = max_datagram_size,
                    "dropping oversized game-server datagram (logged once per size bucket)"
                );
            }
            continue;
        }
        let payload = Bytes::copy_from_slice(&buffer[..len]);
        match transport.send(peer, payload).await {
            Ok(()) => {}
            Err(TransportError::UnknownPeer { .. } | TransportError::Closed) => break,
            Err(error) => {
                trace!(target: "gs_proxy", %peer, %error, "failed to send on the tunnel");
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_requires_a_loopback_game_address() {
        assert!(HostProxyConfig::new("0.0.0.0:27015".parse().unwrap()).is_err());
        assert!(HostProxyConfig::new("192.168.1.5:27015".parse().unwrap()).is_err());
        assert!(HostProxyConfig::new("127.0.0.1:0".parse().unwrap()).is_err());

        let config = HostProxyConfig::new("127.0.0.1:27015".parse().unwrap()).unwrap();
        assert_eq!(config.peer_ip_pool(), DEFAULT_PEER_IP_POOL);
        assert!(config.with_peer_ip_pool(0).is_err());
    }

    #[tokio::test]
    async fn upstream_sockets_use_distinct_loopback_addresses() {
        let first = bind_upstream(8, 0).await.unwrap();
        let second = bind_upstream(8, 1).await.unwrap();
        let first_addr = first.local_addr().unwrap();
        let second_addr = second.local_addr().unwrap();

        assert_eq!(first_addr.ip(), Ipv4Addr::new(127, 0, 0, 2));
        assert_eq!(second_addr.ip(), Ipv4Addr::new(127, 0, 0, 3));
        assert_ne!(first_addr, second_addr);
    }
}
