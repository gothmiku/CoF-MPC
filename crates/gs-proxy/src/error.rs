//! Errors raised while starting or running a proxy.

use std::net::SocketAddr;

/// Failure while configuring or running the UDP proxy.
#[derive(Debug, thiserror::Error)]
pub enum ProxyError {
    /// The configuration is inconsistent with the proxy's safety rules.
    #[error("invalid proxy configuration: {0}")]
    Config(&'static str),

    /// No usable loopback port could be bound.
    #[error("could not bind {addr}: {source}")]
    Bind {
        /// Address that was requested.
        addr: SocketAddr,
        /// Last operating-system error.
        #[source]
        source: std::io::Error,
    },

    /// A socket operation failed after startup.
    #[error("proxy I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// The underlying transport failed.
    #[error("proxy transport error: {0}")]
    Transport(#[from] gs_core::TransportError),

    /// A proxy task panicked or was cancelled.
    #[error("proxy task failed: {0}")]
    Join(#[from] tokio::task::JoinError),
}
