//! Store errors, mapped to HTTP status codes by the routes.

/// A request the store refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// No room with that code, or it expired.
    #[error("unknown or expired room code")]
    UnknownRoom,
    /// The bearer token does not belong to this room.
    #[error("not the host of this room")]
    BadToken,
    /// The global room cap was reached.
    #[error("the server is at its room capacity")]
    TooManyRooms,
    /// The room already has the maximum number of pending joins.
    #[error("too many pending joins for this room")]
    RoomFull,
    /// No join with that ID.
    #[error("unknown join request")]
    UnknownJoin,
    /// The join secret does not match.
    #[error("wrong join secret")]
    BadSecret,
    /// The join request timed out.
    #[error("join request expired")]
    JoinExpired,
    /// The room closed while the join was pending.
    #[error("room closed")]
    RoomClosed,
    /// The host already approved or denied this join.
    #[error("this join was already decided")]
    AlreadyDecided,
    /// A rate limit was hit.
    #[error("rate limited")]
    RateLimited,
    /// Too many long polls are in flight server-wide.
    #[error("too many concurrent waiters")]
    TooManyWaiters,
    /// The approved join's short-lived ticket grant has lapsed.
    #[error("the approval expired; ask the host to approve again")]
    ApprovalExpired,
    /// The room code is malformed.
    #[error("invalid room code")]
    BadCode,
    /// A field failed validation.
    #[error("invalid request: {0}")]
    Invalid(&'static str),
    /// The OS random number generator failed.
    #[error("could not read random bytes")]
    Random,
}
