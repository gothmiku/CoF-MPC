//! Shared types for the GoldSrc peer-to-peer launcher.
//!
//! This crate contains the transport abstraction that both the plain UDP
//! development transport and the future iroh transport implement, plus the
//! configuration and protocol constants shared by the engine, CLI, and tests.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod a2s;
pub mod config;
mod error;
pub mod transport;

pub use error::{ConfigError, TransportError};
pub use transport::{
    PeerDownReason, PeerId, Transport, TransportEvent, TransportPath, TransportPathKind,
};
