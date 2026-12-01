//! Authenticated datagram transport over iroh 1.x.
//!
//! The engine speaks to this crate exactly like it speaks to the Phase 1 UDP
//! development transport: peer-addressed unreliable datagrams plus lifecycle
//! events. What changes:
//!
//! * traffic is encrypted and authenticated by QUIC (no `--insecure-*` flag);
//! * the host publishes a long `endpoint...` ticket instead of an `ip:port`;
//! * the first connection is relayed, then iroh upgrades it to a direct path;
//! * datagrams above the live QUIC budget are fragmented at the tunnel layer.
//!
//! ```no_run
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! use gs_core::Transport;
//! use gs_transport_iroh::{IrohTransport, IrohTransportConfig};
//!
//! let host = IrohTransport::start(IrohTransportConfig::host("0.0.0.0:0".parse()?)).await?;
//! let ticket = host.ticket();
//!
//! let client = IrohTransport::start(IrohTransportConfig::client(ticket)).await?;
//! let _ = client.max_datagram_size();
//! host.close().await;
//! client.close().await;
//! # Ok(())
//! # }
//! ```

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod config;
mod error;
mod events;
mod fragment;
mod stats;
mod transport;

pub use config::{
    ALPN, DEFAULT_DATAGRAM_BUDGET, DEFAULT_FRAGMENT_TIMEOUT, DEFAULT_MAX_REASSEMBLIES,
    IrohTransportConfig, MAX_FRAGMENTS, RelayChoice,
};
pub use error::IrohTransportError;
pub use stats::IrohStats;
pub use transport::IrohTransport;
