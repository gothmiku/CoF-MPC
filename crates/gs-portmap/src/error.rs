//! Errors raised by gateway discovery, mapping requests, and the mapper task.

/// One normalized failure from a UPnP gateway.
///
/// The variants carry enough information to make policy decisions: the mapper
/// retries [`GatewayError::PortInUse`] on another port, falls back to a
/// permanent lease on [`GatewayError::OnlyPermanentLeasesSupported`], and stops
/// on [`GatewayError::ConflictWithOtherMechanisms`].
///
/// The error is `Clone` and `Eq` so scripted mock gateways and tests can return
/// it directly.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GatewayError {
    /// SSDP discovery did not find a gateway.
    #[error("gateway discovery failed: {0}")]
    Discovery(String),

    /// `GetExternalIPAddress` failed.
    #[error("GetExternalIPAddress failed: {0}")]
    ExternalIp(String),

    /// The gateway denied the request (`606 ActionNotAuthorized`).
    #[error("the gateway denied the request (UPnP error 606: action not authorized)")]
    ActionNotAuthorized,

    /// The requested mapping conflicts with another client (`718`).
    #[error("UPnP error 718: the requested mapping conflicts with another client")]
    PortInUse,

    /// The gateway only accepts permanent leases (`725`).
    #[error("UPnP error 725: the gateway only supports permanent leases")]
    OnlyPermanentLeasesSupported,

    /// Another mechanism already owns the mapping (`729`).
    #[error("UPnP error 729: the mapping conflicts with another mechanism")]
    ConflictWithOtherMechanisms,

    /// The gateway has no free mappings (`728`).
    #[error("UPnP error 728: the gateway has no free port mappings")]
    NoPortsAvailable,

    /// The gateway requires identical internal and external ports (`724`).
    #[error("UPnP error 724: the gateway requires identical internal and external ports")]
    SamePortValuesRequired,

    /// The mapping description was rejected (`605`).
    #[error("UPnP error 605: the mapping description is too long")]
    DescriptionTooLong,

    /// The gateway rejected external port 0.
    #[error("the gateway rejected external port 0")]
    ExternalPortZeroInvalid,

    /// The gateway rejected internal port 0.
    #[error("the gateway rejected internal port 0")]
    InternalPortZeroInvalid,

    /// The mapping to delete does not exist (`714`).
    #[error("UPnP error 714: no such port mapping")]
    NoSuchMapping,

    /// Any other UPnP error code returned by the gateway.
    #[error("UPnP error {code}: {description}")]
    Upnp {
        /// Numeric UPnP error code.
        code: u16,
        /// Description supplied by the gateway.
        description: String,
    },

    /// An I/O, HTTP, or parsing failure that is not a UPnP error code.
    #[error("gateway request failed: {0}")]
    Request(String),
}

/// Failure while configuring the mapper or shutting it down.
#[derive(Debug, thiserror::Error)]
pub enum PortMapError {
    /// The configuration violates a port-mapper invariant.
    #[error("invalid port-mapping configuration: {0}")]
    Config(&'static str),

    /// A gateway operation failed during shutdown.
    #[error("gateway operation failed: {0}")]
    Gateway(#[from] GatewayError),

    /// The renewal task panicked or was cancelled.
    #[error("port-mapping task failed: {0}")]
    Join(#[from] tokio::task::JoinError),
}
