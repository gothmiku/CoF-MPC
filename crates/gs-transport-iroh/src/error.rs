//! Errors raised while configuring or starting the iroh transport.

/// Failure while configuring, binding, or dialing [`crate::IrohTransport`].
#[derive(Debug, thiserror::Error)]
pub enum IrohTransportError {
    /// A configuration field is invalid.
    #[error("invalid iroh transport configuration: {0}")]
    Config(&'static str),

    /// A relay URL could not be parsed.
    #[error("invalid relay URL {url:?}: {reason}")]
    RelayUrl {
        /// The offending URL.
        url: String,
        /// Parser message.
        reason: String,
    },

    /// A ticket could not be decoded.
    #[error("invalid ticket: {0}")]
    Ticket(String),

    /// The endpoint could not be bound.
    #[error("could not bind the iroh endpoint: {0}")]
    Bind(String),

    /// Dialing the host failed.
    #[error("could not connect to the host: {0}")]
    Connect(String),
}
