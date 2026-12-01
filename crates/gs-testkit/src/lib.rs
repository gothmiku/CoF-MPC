//! Loopback-only test doubles for the GoldSrc P2P launcher.
//!
//! - [`FakeGameServer`] behaves like a GoldSrc dedicated server for the parts
//!   the proxy cares about: it echoes datagrams (optionally resized), answers
//!   `A2S_INFO`, and records the distinct source addresses it observes.
//! - [`run_traffic`] drives N concurrent fake clients at a configurable rate
//!   and payload size, reporting per-client sent/received counts.
//!
//! Nothing here opens a non-loopback socket on its own: tests pass the address
//! to bind, and [`FakeGameServer::start`] binds `127.0.0.1:0`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod a2s;
mod error;
pub mod fake_server;
pub mod latency;
pub mod traffic;

pub use error::TestkitError;
pub use fake_server::{FakeGameServer, FakeServerConfig, SourceStats};
pub use latency::{LatencyBenchConfig, LatencyReport, run_latency_bench};
pub use traffic::{
    ClientReport, TRAFFIC_HEADER_LEN, TrafficConfig, TrafficLimit, TrafficReport, run_traffic,
};
