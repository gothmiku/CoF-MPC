//! Errors raised while constructing the UDP development transport.

use std::net::SocketAddr;

/// Failure while configuring or binding [`crate::UdpTransport`].
#[derive(Debug, thiserror::Error)]
pub enum UdpTransportError {
    /// The unauthenticated development transport was started without the
    /// explicit `--insecure-dev-transport` acknowledgement.
    #[error(
        "the UDP development transport is unauthenticated and unencrypted; \
         start it only with --insecure-dev-transport"
    )]
    InsecureDevTransportNotEnabled,

    /// A configuration field is invalid.
    #[error("invalid UDP transport configuration: {0}")]
    Config(&'static str),

    /// The address is not IPv4; the development transport only supports IPv4.
    #[error("the UDP development transport only supports IPv4 addresses, got {0}")]
    NonIpv4Address(SocketAddr),

    /// The operating system rejected the socket setup.
    #[error("UDP transport socket error: {0}")]
    Io(#[from] std::io::Error),
}
