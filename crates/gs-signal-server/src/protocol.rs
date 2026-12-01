//! Wire types shared by the signal server and its client.
//!
//! The server never returns a ticket from a room lookup or from creating a
//! join: a ticket is only released after the host approves that specific join.

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Room codes are 8 Crockford base32 symbols (40 bits).
pub const ROOM_CODE_LEN: usize = 8;

/// Default room TTL: two minutes, renewed by the host every 30 s.
pub const DEFAULT_ROOM_TTL: Duration = Duration::from_secs(120);

/// Default join approval TTL.
pub const DEFAULT_JOIN_TTL: Duration = Duration::from_secs(30);

/// Default maximum pending joins per room.
pub const DEFAULT_MAX_PENDING: usize = 8;

/// Default global room cap.
pub const DEFAULT_MAX_ROOMS: usize = 10_000;

/// Longest long-poll the server will hold.
pub const MAX_WAIT_SECS: u64 = 25;

/// Body for `POST /v1/rooms`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateRoomRequest {
    /// Host endpoint ID (hex). Opaque to the server; validated for shape.
    pub host_endpoint_id: String,
    /// The host's long `endpoint...` ticket.
    pub ticket: String,
    /// GoldSrc server port, informational for the client.
    pub game_port: u16,
    /// Requested TTL in seconds; clamped to the server maximum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
}

/// Response for `POST /v1/rooms`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateRoomResponse {
    /// Short code players type.
    pub code: String,
    /// Bearer token for renew/delete/pending/approve. Host-only.
    pub host_token: String,
    /// Seconds until the room expires unless renewed.
    pub expires_in_secs: u64,
}

/// Public room information. Deliberately contains no ticket.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoomLookup {
    /// Normalized room code.
    pub code: String,
    /// Host endpoint ID, so the joiner can show who they are connecting to.
    pub host_endpoint_id: String,
    /// GoldSrc game port on the host machine.
    pub game_port: u16,
    /// Always true today; kept explicit in the protocol.
    pub approval_required: bool,
    /// Seconds until the room expires.
    pub expires_in_secs: u64,
}

/// Response for `POST /v1/rooms/{code}/join`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct JoinCreated {
    /// Identifier the host approves.
    pub join_id: String,
    /// Secret the joiner presents when polling the status.
    pub join_secret: String,
    /// Seconds until the request expires.
    pub expires_in_secs: u64,
}

/// State of one join request.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum JoinState {
    /// Waiting for the host.
    Pending,
    /// Approved; the ticket is available.
    Approved,
    /// Refused by the host.
    Denied,
    /// Timed out or the room closed.
    Expired,
}

impl fmt::Display for JoinState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Expired => "expired",
        };
        f.write_str(text)
    }
}

/// Response for `GET /v1/joins/{join_id}`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct JoinStatus {
    /// Current state.
    pub status: JoinState,
    /// The host's ticket, present only when `status == Approved`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    /// Seconds left on the approval grant, present only when approved.
    ///
    /// The grant is a short-lived token, not a permanent permission: after it
    /// lapses the server refuses to hand out the ticket any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_expires_in_secs: Option<u64>,
    /// Host endpoint ID.
    pub host_endpoint_id: String,
    /// GoldSrc game port.
    pub game_port: u16,
}

impl JoinStatus {
    /// True when no further polling can change the answer.
    #[must_use]
    pub fn terminal(status: JoinState) -> bool {
        matches!(
            status,
            JoinState::Approved | JoinState::Denied | JoinState::Expired
        )
    }
}

/// One pending join as shown to the host.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingJoin {
    /// Identifier to approve or deny.
    pub join_id: String,
    /// Seconds since the request was created.
    pub age_secs: u64,
}

/// Response for `GET /v1/rooms/{code}/joins`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingJoins {
    /// Pending requests, oldest first.
    pub joins: Vec<PendingJoin>,
}

/// Body for `POST /v1/joins/{join_id}/approve`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Approval {
    /// True to release the ticket, false to deny.
    pub approve: bool,
}

/// Error body returned by every failing route.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiErrorBody {
    /// Stable machine-readable code (`unknown_room`, `rate_limited`, ...).
    pub error: String,
    /// Operator-facing message.
    pub message: String,
}

/// Normalizes a user-typed room code.
///
/// Uppercases, strips spaces/dashes, and maps the Crockford confusables
/// `I`/`L` -> `1`, `O` -> `0`.
#[must_use]
pub fn normalize_room_code(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '-')
        .map(|ch| match ch.to_ascii_uppercase() {
            'I' | 'L' => '1',
            'O' => '0',
            other => other,
        })
        .collect()
}

/// Returns true when `code` is a syntactically valid normalized room code.
#[must_use]
pub fn is_valid_room_code(code: &str) -> bool {
    const ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    code.len() == ROOM_CODE_LEN && code.bytes().all(|byte| ALPHABET.as_bytes().contains(&byte))
}

/// Returns true when `id` looks like a 64-character hex endpoint ID.
#[must_use]
pub fn is_valid_endpoint_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Returns true when `ticket` looks like an iroh endpoint ticket.
#[must_use]
pub fn is_valid_ticket(ticket: &str) -> bool {
    ticket.len() >= 32
        && ticket.len() <= 4096
        && ticket.starts_with("endpoint")
        && ticket
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

/// Clamps a requested wait to [`MAX_WAIT_SECS`].
#[must_use]
pub fn clamp_wait(wait_secs: Option<u64>) -> u64 {
    wait_secs.unwrap_or(0).min(MAX_WAIT_SECS)
}
