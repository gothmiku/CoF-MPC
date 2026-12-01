//! The unauthenticated UDP development transport.
//!
//! This crate implements [`gs_core::Transport`] over plain UDP so Phase 1 can be
//! exercised without the iroh transport. It is a development aid only:
//!
//! - there is no authentication, encryption, or replay protection;
//! - the host identifies peers by source address, which is trivially spoofable;
//! - [`UdpTransport::start`] refuses to run unless
//!   [`UdpTransportConfig::with_insecure_dev_transport`] was called, and logs a
//!   warning when it does start.
//!
//! Peer lifecycle follows the transport contract: `PeerUp` precedes any
//! datagram from that peer, and `PeerDown` follows the last delivered datagram.
//! A peer ends with an explicit BYE frame or after the configured idle timeout.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod config;
mod error;
mod events;
mod frame;
mod rtt;
mod table;
mod transport;

pub use config::{
    DEFAULT_KEEPALIVE_INTERVAL, DEFAULT_PEER_TIMEOUT, DEFAULT_RECV_BUFFER_SIZE,
    DEFAULT_RTT_INTERVAL, UdpTransportConfig,
};
pub use error::UdpTransportError;
pub use frame::MAX_DATAGRAM_SIZE;
pub use transport::UdpTransport;
