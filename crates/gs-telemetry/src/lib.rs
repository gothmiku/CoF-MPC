//! Opt-in, content-free telemetry for the GoldSrc P2P launcher.
//!
//! # What this crate is allowed to do
//!
//! Telemetry is **off unless the user turned it on**. When it is on, the launcher
//! sends at most a handful of small JSON events per session that answer one
//! question: does the launcher work for people? Nothing in a report identifies a
//! person, a machine or a game session ([`Report`] is the complete, closed list
//! and every field is a small enum or a coarse bucket).
//!
//! Guarantees that the code below enforces, not just documents:
//!
//! * a disabled [`Telemetry`] never constructs a client and never opens a
//!   socket ([`EventSink`] is only called on the enabled path);
//! * the payload contains no free-form string taken from the environment, a
//!   room code, a ticket, an endpoint ID, an address or a path;
//! * counters are bucketed by [`bucket`] so the payload cannot be used to
//!   fingerprint a session by its exact traffic volume;
//! * a report that fails to send is dropped, never retried in a loop, and a
//!   failing endpoint switches reporting off for the rest of the process run.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod client;
pub mod events;

pub use client::{EventSink, HttpSink, SendOutcome, Telemetry, check_endpoint};
pub use events::{
    Arch, CURRENT_SCHEMA, OsFamily, PathKind, Report, Role, SessionOutcome, Settings, Transport,
    bucket, schema_version,
};
