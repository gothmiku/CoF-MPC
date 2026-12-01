//! Room-code signaling for the GoldSrc P2P launcher.
//!
//! The server maps a short, short-lived room code to the host's iroh endpoint
//! ID and ticket. Lookups are rate limited, and **a ticket is only returned
//! after the host approves that specific join**. For serverless use, the host
//! can skip this service entirely and share the long `endpoint...` ticket.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod auth;
pub mod client;
pub mod error;
pub mod protocol;
pub mod routes;
pub mod store;

pub use auth::{ServerToken, bearer, render_metrics};
pub use client::{JOIN_WAIT_TIMEOUT, SignalClient, SignalError};
pub use error::StoreError;
pub use protocol::{
    Approval, CreateRoomRequest, CreateRoomResponse, JoinCreated, JoinState, JoinStatus,
    PendingJoin, PendingJoins, RoomLookup, clamp_wait, is_valid_endpoint_id, is_valid_room_code,
    is_valid_ticket, normalize_room_code,
};
pub use routes::{AppState, RouterConfig, SharedStore, router, router_with};
pub use store::{LimitClass, Metrics, SignalStore, StoreConfig, WaiterSlot};
