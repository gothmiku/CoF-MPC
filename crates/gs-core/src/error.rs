//! Shared error types.

use std::net::SocketAddr;

use crate::transport::PeerId;

/// Failure while sending on or receiving from a [`crate::Transport`].
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    /// The peer is not (or no longer) known to the transport.
    #[error("unknown peer {peer}")]
    UnknownPeer { peer: PeerId },

    /// The datagram exceeds the transport's maximum datagram size.
    #[error("datagram of {size} bytes exceeds transport maximum of {max} bytes")]
    Oversized { size: usize, max: usize },

    /// The transport has shut down.
    #[error("transport is closed")]
    Closed,

    /// The operating system rejected a socket operation.
    #[error("transport I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// An implementation-specific backend error (for example iroh).
    #[error("transport backend error: {0}")]
    Backend(#[source] Box<dyn std::error::Error + Send + Sync>),
}

/// Invalid proxy configuration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// The client proxy may only listen on a loopback address.
    #[error("client listen address must be loopback, got {0}")]
    NonLoopbackListen(SocketAddr),

    /// The remote tunnel endpoint is unspecified or uses port 0.
    #[error("remote address must be specified and use a non-zero port, got {0}")]
    InvalidRemote(SocketAddr),

    /// A local port was set to 0, which would require a later discovery step.
    #[error("{field} port must be non-zero")]
    ZeroPort { field: &'static str },

    /// A bounded channel must have room for at least one item.
    #[error("channel capacity must be greater than zero")]
    ZeroChannelCapacity,

    /// The requested channel capacity is unreasonably large.
    #[error("channel capacity {capacity} exceeds maximum {max}")]
    ChannelCapacityTooLarge { capacity: usize, max: usize },
}
