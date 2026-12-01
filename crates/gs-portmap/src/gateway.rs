//! The gateway abstraction.
//!
//! Discovery and mapping requests are the only operations that touch a router.
//! Keeping them behind these two traits makes the mapper's policy fully
//! testable with a scripted mock, including the UPnP error paths.
//!
//! Unlike `gs_core::Transport`, these traits are object-safe: mapping calls
//! happen at most a handful of times per session, so one boxed future per call
//! is irrelevant, and the future engine can store `Arc<dyn GatewayDiscovery>`
//! without making the whole actor generic.

use std::fmt;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::error::GatewayError;

/// A boxed, `Send` gateway operation.
pub type GatewayFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, GatewayError>> + Send + 'a>>;

/// Transport protocol of a port mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// UDP, used by the game tunnel.
    Udp,
    /// TCP, defined for completeness; the tunnel does not use it in Phase 1.
    Tcp,
}

impl Protocol {
    /// Upper-case protocol name used in logs.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Udp => "UDP",
            Self::Tcp => "TCP",
        }
    }
}

/// One `AddPortMapping` request.
///
/// A zero [`MappingRequest::lease`] means a permanent mapping (the UPnP
/// convention). All other values are finite leases in whole seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappingRequest<'a> {
    /// Mapping protocol.
    pub protocol: Protocol,
    /// External (WAN) port to open.
    pub external_port: u16,
    /// Internal (LAN) address and port that receives the traffic.
    pub local_addr: SocketAddr,
    /// Lease duration; zero requests a permanent mapping.
    pub lease: Duration,
    /// Human-readable description stored by the gateway.
    pub description: &'a str,
}

/// A discovered UPnP gateway.
pub trait Gateway: Send + Sync + fmt::Debug {
    /// Socket address of the gateway's control endpoint, for diagnostics.
    fn gateway_addr(&self) -> SocketAddr;

    /// Reads the gateway's external IP address (`GetExternalIPAddress`).
    fn external_ip(&self) -> GatewayFuture<'_, IpAddr>;

    /// Adds or refreshes a mapping (`AddPortMapping`).
    ///
    /// Re-issuing the same request with the same lease is how a mapping is
    /// renewed.
    fn add_mapping<'a>(&'a self, request: MappingRequest<'a>) -> GatewayFuture<'a, ()>;

    /// Deletes a mapping (`DeletePortMapping`).
    fn remove_mapping(&self, protocol: Protocol, external_port: u16) -> GatewayFuture<'_, ()>;
}

/// Finds the UPnP gateway on the local network.
pub trait GatewayDiscovery: Send + Sync + fmt::Debug {
    /// Runs SSDP discovery and returns the first usable gateway.
    fn discover(&self) -> GatewayFuture<'_, Arc<dyn Gateway>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_labels_match_upnp_names() {
        assert_eq!(Protocol::Udp.label(), "UDP");
        assert_eq!(Protocol::Tcp.label(), "TCP");
    }

    /// Compile-time proof that both traits are object-safe.
    #[test]
    fn traits_are_object_safe() {
        fn assert_object_safe(_: &dyn Gateway, _: &dyn GatewayDiscovery) {}
        let _ = assert_object_safe;
    }
}
