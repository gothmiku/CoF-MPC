//! Client-side proxy: loopback listener to tunnel.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use gs_core::{PeerId, Transport, TransportError, TransportEvent};
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, trace, warn};

use crate::error::ProxyError;
use crate::stats::{Direction, Stats, StatsSnapshot};

/// How many consecutive loopback ports to try when the requested one is busy.
pub const DEFAULT_MAX_PORT_ATTEMPTS: u16 = 16;

/// How long the current game source must be silent before a different loopback
/// source is accepted as the new game.
pub const DEFAULT_SOURCE_RELEARN_AFTER: Duration = Duration::from_secs(5);

/// Largest UDP payload we can receive from the game.
const RECV_BUFFER_SIZE: usize = 65_535;

/// Client proxy settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientProxyConfig {
    listen_addr: SocketAddr,
    max_port_attempts: u16,
    source_relearn_after: Duration,
}

impl ClientProxyConfig {
    /// Creates a configuration for `listen_addr`.
    ///
    /// The listener must be loopback; port 0 is allowed and picks an ephemeral
    /// port (used by tests). The production default is
    /// [`gs_core::config::default_listen_addr`].
    pub fn new(listen_addr: SocketAddr) -> Result<Self, ProxyError> {
        if !listen_addr.ip().is_loopback() {
            return Err(ProxyError::Config(
                "the client proxy may only listen on a loopback address",
            ));
        }
        Ok(Self {
            listen_addr,
            max_port_attempts: DEFAULT_MAX_PORT_ATTEMPTS,
            source_relearn_after: DEFAULT_SOURCE_RELEARN_AFTER,
        })
    }

    /// Sets how many consecutive ports to try (1 to 65535).
    pub fn with_max_port_attempts(mut self, attempts: u16) -> Result<Self, ProxyError> {
        if attempts == 0 {
            return Err(ProxyError::Config(
                "max port attempts must be greater than zero",
            ));
        }
        self.max_port_attempts = attempts;
        Ok(self)
    }

    /// Sets how long the pinned game source must be silent before another
    /// loopback source may take over.
    #[must_use]
    pub fn with_source_relearn_after(mut self, idle: Duration) -> Self {
        self.source_relearn_after = idle;
        self
    }

    /// Requested loopback listener address.
    #[must_use]
    pub fn listen_addr(&self) -> SocketAddr {
        self.listen_addr
    }

    /// Number of consecutive ports to try.
    #[must_use]
    pub fn max_port_attempts(&self) -> u16 {
        self.max_port_attempts
    }

    /// Idle window before the game source may be re-learned.
    #[must_use]
    pub fn source_relearn_after(&self) -> Duration {
        self.source_relearn_after
    }
}

/// A running client proxy.
///
/// The proxy is stopped by [`ClientProxy::shutdown`] or by dropping the handle.
#[derive(Debug)]
pub struct ClientProxy {
    local_addr: SocketAddr,
    stats: Arc<Stats>,
    shutdown: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl ClientProxy {
    /// Binds the loopback listener and starts forwarding.
    ///
    /// If the requested port is busy, the next ports are tried up to
    /// [`ClientProxyConfig::max_port_attempts`]. [`ClientProxy::local_addr`]
    /// reports the port actually bound; that is the port the player must
    /// `connect` to.
    pub async fn start<T: Transport>(
        transport: T,
        config: ClientProxyConfig,
    ) -> Result<Self, ProxyError> {
        let socket = Arc::new(bind_listener(&config).await?);
        let local_addr = socket.local_addr()?;
        let stats = Arc::new(Stats::new());
        let (shutdown, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(client_loop(
            socket,
            Arc::new(transport),
            config,
            Arc::clone(&stats),
            shutdown_rx,
        ));
        Ok(Self {
            local_addr,
            stats,
            shutdown,
            task: Some(task),
        })
    }

    /// Loopback address the game should connect to.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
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

    /// Stops the proxy and waits for its task to finish.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for ClientProxy {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn bind_listener(config: &ClientProxyConfig) -> Result<UdpSocket, ProxyError> {
    let base = config.listen_addr.port();
    let attempts = if base == 0 {
        1
    } else {
        u32::from(config.max_port_attempts)
    };
    let mut last_error = None;
    for offset in 0..attempts {
        let raw = u32::from(base) + offset;
        let Ok(port) = u16::try_from(raw) else {
            break;
        };
        let addr = SocketAddr::new(config.listen_addr.ip(), port);
        match UdpSocket::bind(addr).await {
            Ok(socket) => return Ok(socket),
            Err(error) => {
                trace!(target: "gs_proxy", %addr, %error, "loopback port unavailable");
                last_error = Some((addr, error));
            }
        }
    }
    let (addr, source) = last_error.unwrap_or_else(|| {
        (
            config.listen_addr,
            std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                "no candidate loopback port could be bound",
            ),
        )
    });
    Err(ProxyError::Bind { addr, source })
}

/// Pins the game's loopback source, allowing a replacement only after the
/// current source has been silent for `relearn_after`.
fn accept_game_source(
    current: &mut Option<(SocketAddr, Instant)>,
    from: SocketAddr,
    now: Instant,
    relearn_after: Duration,
) -> bool {
    match *current {
        None => {
            *current = Some((from, now));
            true
        }
        Some((addr, _)) if addr == from => {
            *current = Some((from, now));
            true
        }
        Some((_, last_seen)) if now.saturating_duration_since(last_seen) >= relearn_after => {
            *current = Some((from, now));
            true
        }
        Some(_) => false,
    }
}

async fn send_or_note<T: Transport>(
    transport: &T,
    peer: PeerId,
    payload: Bytes,
    current: &mut Option<PeerId>,
) {
    if let Err(error) = transport.send(peer, payload).await {
        match error {
            TransportError::UnknownPeer { .. } => *current = None,
            other => {
                trace!(target: "gs_proxy", %other, "failed to send on the tunnel");
            }
        }
    }
}

async fn client_loop<T: Transport>(
    socket: Arc<UdpSocket>,
    transport: Arc<T>,
    config: ClientProxyConfig,
    stats: Arc<Stats>,
    mut shutdown: watch::Receiver<bool>,
) {
    let max_datagram_size = transport.max_datagram_size();
    let mut buffer = vec![0_u8; RECV_BUFFER_SIZE];
    let mut game_source: Option<(SocketAddr, Instant)> = None;
    let mut peer: Option<PeerId> = None;
    // A game datagram that arrived before the transport reported PeerUp. One
    // packet is enough: GoldSrc clients retransmit, and stale packets are worse
    // than lost ones.
    let mut pending: Option<Bytes> = None;

    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            received = socket.recv_from(&mut buffer) => {
                let (len, from) = match received {
                    Ok(received) => received,
                    Err(error) => {
                        warn!(target: "gs_proxy", %error, "client proxy receive failed");
                        break;
                    }
                };
                if !from.ip().is_loopback() {
                    trace!(target: "gs_proxy", %from, "ignoring non-loopback game datagram");
                    continue;
                }
                let now = Instant::now();
                let previous = game_source.map(|(addr, _)| addr);
                if !accept_game_source(&mut game_source, from, now, config.source_relearn_after) {
                    trace!(target: "gs_proxy", %from, "ignoring datagram from a non-current game source");
                    continue;
                }
                if previous.is_some_and(|addr| addr != from) {
                    info!(target: "gs_proxy", %from, "game source changed; re-learned the loopback address");
                }

                stats.record_datagram(Direction::GameToTunnel, len);
                if len > max_datagram_size {
                    let first_in_bucket = stats.record_oversize(Direction::GameToTunnel, len);
                    if first_in_bucket {
                        warn!(
                            target: "gs_proxy",
                            size = len,
                            max = max_datagram_size,
                            "dropping oversized game datagram (logged once per size bucket)"
                        );
                    }
                    continue;
                }
                let payload = Bytes::copy_from_slice(&buffer[..len]);
                match peer {
                    Some(active) => {
                        send_or_note(transport.as_ref(), active, payload, &mut peer).await;
                    }
                    None => pending = Some(payload),
                }
            }
            event = transport.recv() => match event {
                Ok(TransportEvent::PeerUp { peer: id }) => {
                    peer = Some(id);
                    info!(target: "gs_proxy", %id, "tunnel peer is up");
                    if let Some(payload) = pending.take() {
                        send_or_note(transport.as_ref(), id, payload, &mut peer).await;
                    }
                }
                Ok(TransportEvent::PeerDown { peer: id, reason }) => {
                    if peer == Some(id) {
                        peer = None;
                        info!(target: "gs_proxy", %id, ?reason, "tunnel peer is down");
                    }
                }
                Ok(TransportEvent::Datagram { payload, .. }) => {
                    stats.record_datagram(Direction::TunnelToGame, payload.len());
                    match game_source {
                        Some((addr, _)) => {
                            if let Err(error) = socket.send_to(&payload, addr).await {
                                debug!(target: "gs_proxy", %addr, %error, "failed to send to the game");
                            }
                        }
                        None => {
                            trace!(target: "gs_proxy", "dropping tunnel datagram before the game sent anything");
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(last: u8) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, last], 5000))
    }

    #[test]
    fn pins_the_first_source_and_ignores_a_busy_second() {
        let now = Instant::now();
        let window = Duration::from_secs(5);
        let mut state = None;

        assert!(accept_game_source(&mut state, source(1), now, window));
        assert!(accept_game_source(
            &mut state,
            source(1),
            now + Duration::from_millis(100),
            window
        ));
        assert!(!accept_game_source(
            &mut state,
            source(2),
            now + Duration::from_millis(200),
            window
        ));
        assert_eq!(state.map(|(addr, _)| addr), Some(source(1)));
    }

    #[test]
    fn relearns_after_the_source_has_been_idle() {
        let now = Instant::now();
        let window = Duration::from_secs(5);
        let mut state = None;

        assert!(accept_game_source(&mut state, source(1), now, window));
        assert!(accept_game_source(
            &mut state,
            source(2),
            now + window,
            window
        ));
        assert_eq!(state.map(|(addr, _)| addr), Some(source(2)));
    }

    #[test]
    fn config_rejects_non_loopback_and_zero_attempts() {
        assert!(ClientProxyConfig::new("0.0.0.0:27016".parse().unwrap()).is_err());
        assert!(ClientProxyConfig::new("192.168.1.2:27016".parse().unwrap()).is_err());

        let config = ClientProxyConfig::new("127.0.0.1:0".parse().unwrap()).unwrap();
        assert_eq!(config.max_port_attempts(), DEFAULT_MAX_PORT_ATTEMPTS);
        assert_eq!(config.source_relearn_after(), DEFAULT_SOURCE_RELEARN_AFTER);
        assert!(config.with_max_port_attempts(0).is_err());
    }
}
