//! The seam between the engine and a room-code signal server.
//!
//! Room codes need a service both players can reach: the host registers its
//! iroh ticket under a short code, and a joiner resolves that code back to the
//! ticket. The engine never talks HTTP directly; it goes through [`RoomSignaling`]
//! so tests can substitute an in-memory server and never touch a network.
//!
//! [`SignalClientSignaling`] is the real adapter over the signal server's HTTP
//! client.

use gs_signal_server::{
    CreateRoomRequest, CreateRoomResponse, PendingJoins, SignalClient, SignalError,
};

use crate::error::EngineError;
use crate::tunnel::BoxFuture;

/// How long the host's long poll parks while waiting for join requests.
///
/// Matches the server's maximum wait, so a host sees a join within a second of
/// it being created without polling in a tight loop.
pub const JOIN_POLL_WAIT_SECS: u64 = 20;

/// How often the host renews its room.
///
/// The server's default room TTL is 120 s, so a 30 s renewal leaves two missed
/// renewals of headroom before the code lapses (the CLI uses the same value).
pub const ROOM_RENEW_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

/// Everything the engine needs from a signal server.
///
/// Every method is a boxed future so the trait stays object-safe: the actor
/// holds `Arc<dyn RoomSignaling>` and never needs the concrete type.
pub trait RoomSignaling: Send + Sync + 'static {
    /// Registers a room and returns its short code plus the host token.
    fn create_room(
        &self,
        request: CreateRoomRequest,
    ) -> BoxFuture<'static, Result<CreateRoomResponse, EngineError>>;

    /// Extends a room's lifetime.
    fn renew_room(
        &self,
        code: String,
        token: String,
    ) -> BoxFuture<'static, Result<(), EngineError>>;

    /// Long-polls the pending joins of a room (host only).
    fn pending_joins(
        &self,
        code: String,
        token: String,
        wait_secs: u64,
    ) -> BoxFuture<'static, Result<PendingJoins, EngineError>>;

    /// Approves one pending join, releasing the ticket to that joiner.
    fn approve(
        &self,
        join_id: String,
        token: String,
    ) -> BoxFuture<'static, Result<(), EngineError>>;

    /// Closes a room so its code stops working.
    fn delete_room(
        &self,
        code: String,
        token: String,
    ) -> BoxFuture<'static, Result<(), EngineError>>;

    /// Resolves a typed room code into the host ticket, waiting for approval.
    fn join_code(&self, code: String) -> BoxFuture<'static, Result<String, EngineError>>;
}

/// The real adapter: a [`SignalClient`] behind [`RoomSignaling`].
#[derive(Clone)]
pub struct SignalClientSignaling {
    client: SignalClient,
}

impl std::fmt::Debug for SignalClientSignaling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The client holds a server token; never print it.
        f.debug_struct("SignalClientSignaling")
            .finish_non_exhaustive()
    }
}

impl SignalClientSignaling {
    /// Wraps a client. Use [`SignalClient::with_token`] for a private server.
    #[must_use]
    pub fn new(client: SignalClient) -> Self {
        Self { client }
    }

    /// Creates an adapter from a base URL such as `https://signal.example.org`.
    ///
    /// # Errors
    ///
    /// Returns [`EngineError::Config`] when the URL is not absolute http(s).
    pub fn from_url(base_url: &str) -> Result<Self, EngineError> {
        SignalClient::new(base_url)
            .map(Self::new)
            .map_err(signal_error)
    }
}

/// Maps a signal failure onto an engine error with a player-readable message.
fn signal_error(error: SignalError) -> EngineError {
    EngineError::Signal(error.to_string())
}

impl RoomSignaling for SignalClientSignaling {
    fn create_room(
        &self,
        request: CreateRoomRequest,
    ) -> BoxFuture<'static, Result<CreateRoomResponse, EngineError>> {
        let client = self.client.clone();
        Box::pin(async move { client.create_room(&request).await.map_err(signal_error) })
    }

    fn renew_room(
        &self,
        code: String,
        token: String,
    ) -> BoxFuture<'static, Result<(), EngineError>> {
        let client = self.client.clone();
        Box::pin(async move { client.renew_room(&code, &token).await.map_err(signal_error) })
    }

    fn pending_joins(
        &self,
        code: String,
        token: String,
        wait_secs: u64,
    ) -> BoxFuture<'static, Result<PendingJoins, EngineError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .pending_joins(&code, &token, wait_secs)
                .await
                .map_err(signal_error)
        })
    }

    fn approve(
        &self,
        join_id: String,
        token: String,
    ) -> BoxFuture<'static, Result<(), EngineError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .decide(&join_id, &token, true)
                .await
                .map_err(signal_error)
        })
    }

    fn delete_room(
        &self,
        code: String,
        token: String,
    ) -> BoxFuture<'static, Result<(), EngineError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .delete_room(&code, &token)
                .await
                .map_err(signal_error)
        })
    }

    fn join_code(&self, code: String) -> BoxFuture<'static, Result<String, EngineError>> {
        let client = self.client.clone();
        Box::pin(async move { client.join_and_wait(&code).await.map_err(signal_error) })
    }
}
