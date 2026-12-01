//! The datagram transport abstraction.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use crate::error::TransportError;

/// Stable handle for one remote peer.
///
/// The value is assigned by the transport implementation and is opaque to the
/// proxy. Implementations must never reuse a value for a different peer within
/// a session, so a proxy can keep per-peer state keyed by `PeerId`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PeerId(u64);

impl PeerId {
    /// Wraps a raw transport-assigned identifier.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the raw transport-assigned identifier.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "peer-{:04}", self.0)
    }
}

/// Why a peer disappeared from a transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerDownReason {
    /// The peer or the local side closed the tunnel deliberately.
    Closed,
    /// No traffic or keepalive was observed within the idle timeout.
    TimedOut,
    /// The transport or the underlying connection failed.
    Failed,
}

/// How a transport currently reaches one peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportPathKind {
    /// The Phase 1 plain UDP tunnel. Not a direct NAT traversal path.
    PlainUdp,
    /// Traffic is forwarded through a relay server.
    Relay,
    /// A direct (hole-punched) path is selected.
    Direct,
}

/// The selected path for one peer plus its measured round-trip time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportPath {
    /// Which kind of path is currently selected.
    pub kind: TransportPathKind,
    /// Round-trip time of the selected path, when the backend reports one.
    pub rtt: Option<Duration>,
}

/// One event in a transport's ordered receive stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportEvent {
    /// A peer is ready to exchange datagrams.
    PeerUp { peer: PeerId },
    /// A peer is gone; the proxy must tear down its per-peer state.
    PeerDown {
        peer: PeerId,
        reason: PeerDownReason,
    },
    /// One datagram received from a peer.
    Datagram { peer: PeerId, payload: Bytes },
}

/// A peer-addressed, unreliable datagram transport.
///
/// Why this shape:
/// 1. One peer-keyed event stream hides UDP addresses and iroh endpoints, so gs-proxy is unchanged.
/// 2. Ref-counted `Bytes` makes each forwarding hop a cheap clone while transports recycle buffers.
/// 3. `send(&self)` and `recv(&self)` let one task `select!` both directions without splitting or locking.
/// 4. Sharing one queue for datagrams and peer up/down prevents lifecycle events from overtaking data.
/// 5. A sync `max_datagram_size` keeps oversize accounting, logging, and dropping policy in the proxy.
///
/// Contract:
/// - Exactly one task may call [`Transport::recv`] at a time; the returned future is
///   cancellation-safe, so it may be used as a `select!` branch.
/// - For each peer, `PeerUp` is delivered before any `Datagram` and `PeerDown` after
///   the last delivered `Datagram`.
/// - Implementations may shed datagrams under overload (oldest first), but must keep
///   lifecycle events consistent with the datagrams that were actually delivered.
/// - `send` may be called concurrently from multiple tasks.
pub trait Transport: Send + Sync + 'static {
    /// Largest payload, in bytes, that [`Transport::send`] accepts.
    ///
    /// This is a property of the transport, not of the game: the UDP development
    /// transport reports the UDP payload limit (65,501 bytes including its frame
    /// header). The iroh transport reports [`crate::config::MAX_TUNNEL_DATAGRAM_SIZE`]
    /// (65,507 bytes) because it fragments anything above the QUIC datagram
    /// budget at the tunnel layer, so callers never have to know the live path
    /// MTU.
    fn max_datagram_size(&self) -> usize;

    /// Sends one datagram to `peer`.
    ///
    /// Fails with [`TransportError::Oversized`] when `datagram` is larger than
    /// [`Transport::max_datagram_size`], and with
    /// [`TransportError::UnknownPeer`] when `peer` is not an active peer.
    fn send(
        &self,
        peer: PeerId,
        datagram: Bytes,
    ) -> impl Future<Output = Result<(), TransportError>> + Send;

    /// Waits for the next peer lifecycle event or datagram.
    ///
    /// Returns [`TransportError::Closed`] once the transport has shut down.
    fn recv(&self) -> impl Future<Output = Result<TransportEvent, TransportError>> + Send;

    /// Best available round-trip time estimate for `peer`, if the transport
    /// measures one.
    ///
    /// This is the *tunnel* RTT, never the game's latency. The default returns
    /// `None` so a transport without an RTT notion (or one that has not
    /// measured a peer yet) needs no extra work. The UI must render `None` as
    /// "unknown" rather than inventing a number.
    fn rtt(&self, _peer: PeerId) -> Option<Duration> {
        None
    }

    /// The path currently carrying traffic for `peer`, when the transport can
    /// tell. Transports without path observability return `None`.
    ///
    /// The engine reads this on every snapshot to drive
    /// `ConnectedViaRelay -> UpgradingDirect -> Active` without recreating the
    /// session.
    fn path(&self, _peer: PeerId) -> Option<TransportPath> {
        None
    }

    /// A long, copy-paste ticket a friend can use to dial this side without a
    /// signal server. Only transports with public-key addressing provide one.
    fn ticket(&self) -> Option<String> {
        None
    }

    /// This side's stable public identity (an iroh endpoint ID), when the
    /// transport has one. Used by the signal server to map room codes.
    fn endpoint_id(&self) -> Option<String> {
        None
    }
}

/// A shared [`Transport`] is itself a [`Transport`].
///
/// The CLI needs to hand the transport to a proxy task and still keep a handle
/// for a graceful shutdown (`UdpTransport::close` sends BYE). Proxies stay
/// generic over `T: Transport`; nothing in `gs-proxy` changes.
impl<T: Transport + ?Sized> Transport for Arc<T> {
    fn max_datagram_size(&self) -> usize {
        (**self).max_datagram_size()
    }

    fn send(
        &self,
        peer: PeerId,
        datagram: Bytes,
    ) -> impl Future<Output = Result<(), TransportError>> + Send {
        (**self).send(peer, datagram)
    }

    fn recv(&self) -> impl Future<Output = Result<TransportEvent, TransportError>> + Send {
        (**self).recv()
    }

    fn rtt(&self, peer: PeerId) -> Option<Duration> {
        (**self).rtt(peer)
    }

    fn path(&self, peer: PeerId) -> Option<TransportPath> {
        (**self).path(peer)
    }

    fn ticket(&self) -> Option<String> {
        (**self).ticket()
    }

    fn endpoint_id(&self) -> Option<String> {
        (**self).endpoint_id()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compile-time proof that a concrete type can implement the RPITIT trait
    /// with `Send` futures, as both the UDP and iroh transports will.
    struct NullTransport {
        max: usize,
    }

    impl Transport for NullTransport {
        fn max_datagram_size(&self) -> usize {
            self.max
        }

        fn send(
            &self,
            peer: PeerId,
            datagram: Bytes,
        ) -> impl Future<Output = Result<(), TransportError>> + Send {
            let max = self.max;
            async move {
                if datagram.len() > max {
                    return Err(TransportError::Oversized {
                        size: datagram.len(),
                        max,
                    });
                }
                if peer.raw() == 0 {
                    return Err(TransportError::UnknownPeer { peer });
                }
                Ok(())
            }
        }

        fn recv(&self) -> impl Future<Output = Result<TransportEvent, TransportError>> + Send {
            std::future::pending()
        }
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        use std::task::{Context, Poll, Waker};

        let mut future = std::pin::pin!(future);
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
                return output;
            }
        }
    }

    #[test]
    fn null_transport_accepts_and_rejects_datagrams() {
        let transport = NullTransport { max: 4 };
        assert_eq!(transport.max_datagram_size(), 4);
        assert!(block_on(transport.send(PeerId::new(1), Bytes::from_static(b"abcd"))).is_ok());
        assert!(matches!(
            block_on(transport.send(PeerId::new(1), Bytes::from_static(b"abcde"))),
            Err(TransportError::Oversized { size: 5, max: 4 })
        ));
        assert!(matches!(
            block_on(transport.send(PeerId::new(0), Bytes::new())),
            Err(TransportError::UnknownPeer { .. })
        ));
    }

    #[test]
    fn arc_transport_forwards_to_the_inner_transport() {
        let transport = Arc::new(NullTransport { max: 4 });
        assert_eq!(transport.max_datagram_size(), 4);
        assert!(block_on(transport.send(PeerId::new(1), Bytes::from_static(b"abcd"))).is_ok());
        assert!(matches!(
            block_on(transport.send(PeerId::new(1), Bytes::from_static(b"abcde"))),
            Err(TransportError::Oversized { size: 5, max: 4 })
        ));
    }

    #[test]
    fn peer_id_round_trips_and_displays() {
        let peer = PeerId::new(7);
        assert_eq!(peer.raw(), 7);
        assert_eq!(peer.to_string(), "peer-0007");
    }

    #[test]
    fn rtt_defaults_to_unknown() {
        let transport = NullTransport { max: 4 };
        assert_eq!(transport.rtt(PeerId::new(1)), None);
    }
}
