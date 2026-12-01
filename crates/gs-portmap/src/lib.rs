//! UPnP port mapping and NAT classification for the host side.
//!
//! The crate is split into three layers:
//!
//! - [`classify_ip`] turns the gateway's reported external IPv4 address into
//!   [`IpClass::Public`], [`IpClass::Private`], or [`IpClass::CarrierGradeNat`].
//!   CGNAT and private addresses are never mapped; the caller is told that the
//!   session needs a relay instead.
//! - [`Gateway`] and [`GatewayDiscovery`] are the only places that talk to a
//!   router. Everything above them is generic policy, so the whole mapping flow
//!   is exercised with a mock gateway in tests.
//! - [`PortMapper`] runs the policy: discover, classify, add a UDP mapping,
//!   renew it before the lease expires, and delete it on shutdown.
//!
//! [`IgdDiscovery`] is the real `igd-next` implementation. It is only used by
//! the host CLI; no test in this crate touches a real router unless it is
//! explicitly marked `#[ignore]`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod classify;
mod error;
mod gateway;
mod igd;
mod manager;

pub use classify::{IpClass, classify_ip};
pub use error::{GatewayError, PortMapError};
pub use gateway::{Gateway, GatewayDiscovery, GatewayFuture, MappingRequest, Protocol};
pub use igd::{DEFAULT_DISCOVERY_TIMEOUT, IgdDiscovery, detect_local_ipv4};
pub use manager::{
    DEFAULT_DESCRIPTION, DEFAULT_MAX_PORT_ATTEMPTS, PortMapConfig, PortMapStatus, PortMapper,
};
