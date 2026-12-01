//! Engine errors.
//!
//! Every variant is either a configuration problem, a rejected command, or a
//! wrapped failure from the proxy, transport, or port mapper. The UI shows the
//! `Display` text, so each message is written for a player, not a developer.

use crate::room_code::RoomCodeError;
use crate::session::IllegalTransition;

/// Anything that can stop a command from taking effect.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// Settings failed validation before any socket was touched.
    #[error("invalid settings: {0}")]
    Config(String),

    /// The command does not apply in the current state.
    #[error("{0}")]
    Rejected(String),

    /// The actor queue is full; the caller should retry.
    #[error("the engine is busy; try again")]
    Busy,

    /// The actor task is gone.
    #[error("the engine has stopped")]
    Stopped,

    /// The tunnel transport failed.
    #[error(transparent)]
    Transport(#[from] gs_core::TransportError),

    /// The proxy failed to start.
    #[error(transparent)]
    Proxy(#[from] gs_proxy::ProxyError),

    /// A shared configuration type rejected the settings.
    #[error("invalid configuration: {0}")]
    CoreConfig(#[from] gs_core::ConfigError),

    /// The session state machine rejected an edge.
    #[error(transparent)]
    Session(#[from] IllegalTransition),

    /// A room code could not be produced or parsed.
    #[error(transparent)]
    RoomCode(#[from] RoomCodeError),

    /// The transport backend refused to start.
    #[error("could not start the tunnel: {0}")]
    Tunnel(String),

    /// The signal server refused a room operation.
    #[error("signal server: {0}")]
    Signal(String),

    /// A room code was typed but no signal server is configured, so there is
    /// nothing that can turn the code into a reachable host.
    #[error(
        "room codes need a signal server, and none is configured; \
         paste the host's ticket instead"
    )]
    SignalingNotConfigured,

    /// The unauthenticated development transport was not acknowledged.
    #[error(
        "this build only ships the unauthenticated development transport; \
         enable it explicitly to continue"
    )]
    InsecureTransportNotAcknowledged,
}
