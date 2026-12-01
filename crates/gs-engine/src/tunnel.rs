//! The seam between the engine and a datagram transport.
//!
//! The engine needs three things a bare [`Transport`] does not offer: a
//! shutdown hook (so BYE can be sent), the bound address (a host may bind port
//! 0), and a way to substitute a fake tunnel in tests. [`Tunnel`] adds the
//! first two; [`TransportFactory`] adds the third without making the whole
//! engine generic at the API boundary.
//!
//! Phase 3 adds an iroh factory. Nothing above this module knows which transport
//! is in use.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use gs_core::{PeerId, Transport, TransportError, TransportEvent, TransportPath};
use gs_transport_iroh::{IrohTransport, IrohTransportConfig};
use gs_transport_udp::{UdpTransport, UdpTransportConfig};
use tokio::sync::mpsc;

use crate::error::EngineError;

/// A boxed future, used so the factory trait stays object-friendly and the
/// actor does not need to name the concrete transport type.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How a client reaches its host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientTarget {
    /// Plain UDP: a literal `ip:port`.
    Udp(SocketAddr),
    /// iroh: a long `endpoint...` ticket.
    Ticket(String),
}

impl ClientTarget {
    /// Human-readable label for snapshots and logs.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Udp(addr) => addr.to_string(),
            Self::Ticket(_) => "iroh ticket".to_owned(),
        }
    }
}

/// A live tunnel plus the operations the engine needs beyond [`Transport`].
pub trait Tunnel: Transport + Clone + Send + Sync + 'static {
    /// Stops the transport and sends a BYE when the backend supports it.
    ///
    /// Safe to call more than once.
    fn shutdown(&self) -> BoxFuture<'static, ()>;

    /// The address the tunnel socket is bound to, if the transport exposes one.
    fn local_addr(&self) -> Option<SocketAddr>;
}

/// Creates tunnels for the engine.
///
/// Implementations must not block the caller: everything runs on the actor's
/// runtime, and the UI only enqueues commands.
pub trait TransportFactory: Send + Sync + 'static {
    /// The tunnel type this factory produces.
    type Tunnel: Tunnel;

    /// True when clients reach this factory's hosts with a ticket rather than a
    /// literal `ip:port`.
    ///
    /// The engine uses this to decide how a room code is resolved: a
    /// ticket-based transport (iroh) must turn the code into a ticket through
    /// the signal server, while the plain UDP transport decodes it into an
    /// address itself.
    fn uses_tickets(&self) -> bool {
        false
    }

    /// Binds a host tunnel.
    fn start_host(&self, bind: SocketAddr)
    -> BoxFuture<'static, Result<Self::Tunnel, EngineError>>;

    /// Creates a client tunnel towards `target`.
    fn start_client(
        &self,
        target: ClientTarget,
    ) -> BoxFuture<'static, Result<Self::Tunnel, EngineError>>;
}

/// Factory for the Phase 1 plain UDP development transport.
#[derive(Clone, Debug)]
pub struct UdpTransportFactory {
    insecure_dev_transport: bool,
    keepalive_interval: Option<Duration>,
    rtt_interval: Option<Duration>,
    peer_timeout: Duration,
}

impl UdpTransportFactory {
    /// Creates a factory. `insecure_dev_transport` is the explicit opt-in the
    /// transport itself requires.
    #[must_use]
    pub fn new(insecure_dev_transport: bool) -> Self {
        Self {
            insecure_dev_transport,
            keepalive_interval: Some(gs_transport_udp::DEFAULT_KEEPALIVE_INTERVAL),
            rtt_interval: Some(gs_transport_udp::DEFAULT_RTT_INTERVAL),
            peer_timeout: gs_transport_udp::DEFAULT_PEER_TIMEOUT,
        }
    }

    /// Overrides the keepalive interval.
    #[must_use]
    pub fn with_keepalive_interval(mut self, interval: Option<Duration>) -> Self {
        self.keepalive_interval = interval;
        self
    }

    /// Overrides the round-trip probe interval.
    #[must_use]
    pub fn with_rtt_interval(mut self, interval: Option<Duration>) -> Self {
        self.rtt_interval = interval;
        self
    }

    /// Overrides the peer idle timeout.
    #[must_use]
    pub fn with_peer_timeout(mut self, timeout: Duration) -> Self {
        self.peer_timeout = timeout;
        self
    }

    fn config(&self, role_is_host: bool, addr: SocketAddr) -> UdpTransportConfig {
        let config = if role_is_host {
            UdpTransportConfig::host(addr)
        } else {
            UdpTransportConfig::client(addr)
        };
        config
            .with_insecure_dev_transport(self.insecure_dev_transport)
            .with_keepalive_interval(self.keepalive_interval)
            .with_rtt_interval(self.rtt_interval)
            .with_peer_timeout(self.peer_timeout)
    }
}

impl TransportFactory for UdpTransportFactory {
    type Tunnel = Arc<UdpTransport>;

    fn start_host(
        &self,
        bind: SocketAddr,
    ) -> BoxFuture<'static, Result<Self::Tunnel, EngineError>> {
        let config = self.config(true, bind);
        Box::pin(async move {
            UdpTransport::start(config)
                .await
                .map(Arc::new)
                .map_err(|error| EngineError::Tunnel(error.to_string()))
        })
    }

    fn start_client(
        &self,
        target: ClientTarget,
    ) -> BoxFuture<'static, Result<Self::Tunnel, EngineError>> {
        let ClientTarget::Udp(host) = target else {
            return Box::pin(async {
                Err(EngineError::Config(
                    "the plain UDP transport needs an ip:port, not a ticket".to_owned(),
                ))
            });
        };
        let config = self.config(false, host);
        Box::pin(async move {
            UdpTransport::start(config)
                .await
                .map(Arc::new)
                .map_err(|error| EngineError::Tunnel(error.to_string()))
        })
    }
}

impl Tunnel for Arc<UdpTransport> {
    fn shutdown(&self) -> BoxFuture<'static, ()> {
        let transport = Arc::clone(self);
        Box::pin(async move { transport.close().await })
    }

    fn local_addr(&self) -> Option<SocketAddr> {
        UdpTransport::local_addr(self).ok()
    }
}

/// Factory for the authenticated iroh transport.
///
/// The template controls relays, identity, and TLS; the role and bind address
/// are filled in per session.
#[derive(Clone, Debug)]
pub struct IrohTransportFactory {
    template: IrohTransportConfig,
}

impl IrohTransportFactory {
    /// Creates a factory from a host-shaped template configuration.
    #[must_use]
    pub fn new(template: IrohTransportConfig) -> Self {
        Self { template }
    }

    /// The template configuration.
    #[must_use]
    pub fn config(&self) -> &IrohTransportConfig {
        &self.template
    }
}

impl TransportFactory for IrohTransportFactory {
    type Tunnel = IrohTransport;

    fn uses_tickets(&self) -> bool {
        true
    }

    fn start_host(
        &self,
        bind: SocketAddr,
    ) -> BoxFuture<'static, Result<Self::Tunnel, EngineError>> {
        let config = self.template.for_host(bind);
        Box::pin(async move {
            IrohTransport::start(config)
                .await
                .map_err(|error| EngineError::Tunnel(error.to_string()))
        })
    }

    fn start_client(
        &self,
        target: ClientTarget,
    ) -> BoxFuture<'static, Result<Self::Tunnel, EngineError>> {
        let ClientTarget::Ticket(ticket) = target else {
            return Box::pin(async {
                Err(EngineError::Config(
                    "the iroh transport needs a ticket, not an ip:port".to_owned(),
                ))
            });
        };
        let config = self.template.for_client(ticket);
        Box::pin(async move {
            IrohTransport::start(config)
                .await
                .map_err(|error| EngineError::Tunnel(error.to_string()))
        })
    }
}

impl Tunnel for IrohTransport {
    fn shutdown(&self) -> BoxFuture<'static, ()> {
        let transport = self.clone();
        Box::pin(async move { transport.close().await })
    }

    fn local_addr(&self) -> Option<SocketAddr> {
        // iroh owns several sockets; there is no single listen address.
        None
    }
}

/// Splits one transport event stream into two consumers.
///
/// [`Transport`] allows exactly one caller of `recv`, but two parts of the
/// engine need the same stream: the proxy needs datagrams and peer lifecycle,
/// and the actor needs the lifecycle events for its peer list and RTT. This
/// wrapper reads the tunnel once and clones every event to both consumers, so
/// the transport contract is respected.
pub(crate) struct SplitTransport<T> {
    sender: T,
    events: tokio::sync::Mutex<mpsc::Receiver<TransportEvent>>,
}

impl<T> SplitTransport<T>
where
    T: Transport + Clone + Send + Sync + 'static,
{
    /// Starts the single reader and returns the proxy-facing transport plus the
    /// actor-facing event receiver.
    pub(crate) fn pair(tunnel: T, capacity: usize) -> (Self, mpsc::Receiver<TransportEvent>) {
        let capacity = capacity.max(1);
        let (proxy_tx, proxy_rx) = mpsc::channel(capacity);
        let (actor_tx, actor_rx) = mpsc::channel(capacity);
        let reader = tunnel.clone();
        tokio::spawn(async move {
            // A transport error ends the stream for both consumers; dropping
            // the senders reports Closed to each of them.
            while let Ok(event) = reader.recv().await {
                if proxy_tx.send(event.clone()).await.is_err() {
                    break;
                }
                if actor_tx.send(event).await.is_err() {
                    break;
                }
            }
        });
        let transport = Self {
            sender: tunnel,
            events: tokio::sync::Mutex::new(proxy_rx),
        };
        (transport, actor_rx)
    }
}

impl<T> Transport for SplitTransport<T>
where
    T: Transport + Clone + Send + Sync + 'static,
{
    fn max_datagram_size(&self) -> usize {
        self.sender.max_datagram_size()
    }

    async fn send(&self, peer: PeerId, datagram: Bytes) -> Result<(), TransportError> {
        self.sender.send(peer, datagram).await
    }

    async fn recv(&self) -> Result<TransportEvent, TransportError> {
        let mut events = self.events.lock().await;
        events.recv().await.ok_or(TransportError::Closed)
    }

    fn rtt(&self, peer: PeerId) -> Option<Duration> {
        self.sender.rtt(peer)
    }

    fn path(&self, peer: PeerId) -> Option<TransportPath> {
        self.sender.path(peer)
    }

    fn ticket(&self) -> Option<String> {
        self.sender.ticket()
    }

    fn endpoint_id(&self) -> Option<String> {
        self.sender.endpoint_id()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_defaults_match_the_transport_defaults() {
        let factory = UdpTransportFactory::new(true);
        assert!(factory.insecure_dev_transport);
        assert_eq!(
            factory.rtt_interval,
            Some(gs_transport_udp::DEFAULT_RTT_INTERVAL)
        );
        assert_eq!(
            factory.keepalive_interval,
            Some(gs_transport_udp::DEFAULT_KEEPALIVE_INTERVAL)
        );
    }

    #[test]
    fn factory_passes_through_settings() {
        let factory = UdpTransportFactory::new(false)
            .with_keepalive_interval(None)
            .with_rtt_interval(None)
            .with_peer_timeout(Duration::from_secs(3));
        assert!(!factory.insecure_dev_transport);
        assert_eq!(factory.keepalive_interval, None);
        assert_eq!(factory.rtt_interval, None);
        assert_eq!(factory.peer_timeout, Duration::from_secs(3));
    }
}
