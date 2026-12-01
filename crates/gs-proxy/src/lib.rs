//! The UDP proxy engine shared by the CLI and the future app.
//!
//! Two thin, transport-generic shells sit on top of [`gs_core::Transport`]:
//!
//! - [`HostProxy`] maps tunnel peers to the local game server. Every peer gets
//!   its own upstream socket, preferring a distinct `127.0.0.2`, `127.0.0.3`,
//!   ... source address so the game server can tell players apart.
//! - [`ClientProxy`] exposes a loopback listener to the local game, learns the
//!   game's source address, and forwards both ways.
//!
//! Both are self-contained tasks with no shared peer state across tasks, bounded
//! queues (the transport's), and drop-oldest overload behaviour. [`stats`]
//! contains the `--stats` counters and histogram as a library feature.
//!
//! This crate does not implement port mapping or argument parsing.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod client;
mod error;
mod host;
pub mod stats;

pub use client::{
    ClientProxy, ClientProxyConfig, DEFAULT_MAX_PORT_ATTEMPTS, DEFAULT_SOURCE_RELEARN_AFTER,
};
pub use error::ProxyError;
pub use host::{DEFAULT_PEER_IP_POOL, HostProxy, HostProxyConfig};
pub use stats::{
    Direction, DirectionSnapshot, HISTOGRAM_BUCKETS, SizeBucket, Stats, StatsReporter,
    StatsSnapshot,
};
