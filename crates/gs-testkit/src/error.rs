//! Errors produced by the testkit.

use std::net::SocketAddr;

/// Failure while configuring or running a testkit component.
#[derive(Debug, thiserror::Error)]
pub enum TestkitError {
    /// A loopback socket operation failed.
    #[error("testkit I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// The configured reply size is outside the accepted range.
    #[error("reply size {size} is invalid; must be between {min} and {max} bytes")]
    InvalidReplySize { size: usize, min: usize, max: usize },

    /// A traffic run needs at least one client.
    #[error("traffic config requires at least one client")]
    NoClients,

    /// More clients were requested than the testkit allows.
    #[error("clients {clients} exceeds maximum {max}")]
    TooManyClients { clients: usize, max: usize },

    /// The pacing rate must be positive.
    #[error("packets per second must be greater than zero")]
    ZeroRate,

    /// The payload must be large enough for the correlation header and fit in a GoldSrc datagram.
    #[error("payload size {size} is invalid; must be between {min} and {max} bytes")]
    InvalidPayloadSize { size: usize, min: usize, max: usize },

    /// A traffic limit of zero packets or zero duration would never send anything.
    #[error("traffic limit must be greater than zero")]
    EmptyLimit,

    /// The latency bench needs a non-zero window to collect late replies.
    #[error("latency drain window must be greater than zero")]
    ZeroDrainWindow,

    /// The traffic target is unspecified or has port 0.
    #[error("target address must be specified with a non-zero port, got {0}")]
    InvalidTarget(SocketAddr),

    /// A spawned testkit task panicked or was cancelled.
    #[error("testkit task failed: {0}")]
    Join(#[from] tokio::task::JoinError),
}
