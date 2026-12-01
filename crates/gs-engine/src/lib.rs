//! The session engine shared by the CLI and the Tauri app.
//!
//! The engine is an actor: one task owns the session state, commands arrive on
//! a bounded `mpsc`, and snapshots leave on a `watch`. Network work (tunnel
//! receive loop, A2S game probe, UPnP discovery) runs in child tasks and reports
//! back by message, so the UI can never be blocked by a slow socket or router.
//!
//! Phase 2 drives the Phase 1 plain UDP transport. That transport is
//! unauthenticated, so every entry point requires
//! [`EngineConfig::allow_insecure_dev_transport`] to be set explicitly (the app
//! shows a warning banner while it is on).
//!
//! ```no_run
//! # async fn example() -> Result<(), gs_engine::EngineError> {
//! use gs_engine::{Engine, EngineCommand, EngineConfig, HostSettings};
//!
//! let handle = Engine::start(EngineConfig::default())?;
//! handle.try_send(EngineCommand::CreateRoom(HostSettings::default()))?;
//! let mut snapshots = handle.subscribe();
//! let snapshot = snapshots.borrow_and_update().clone();
//! println!("{:?} {:?}", snapshot.session, snapshot.host);
//! handle.shutdown().await;
//! # Ok(())
//! # }
//! ```

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod actor;
pub mod command;
mod error;
pub mod room_code;
pub mod session;
pub mod signaling;
pub mod snapshot;
mod throttle;
pub mod tunnel;

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

pub use actor::{
    DEFAULT_COMMAND_CAPACITY, DEFAULT_PROBE_INTERVAL, DEFAULT_PROBE_TIMEOUT,
    DEFAULT_SNAPSHOT_INTERVAL, EngineConfig,
};
pub use command::{DEFAULT_UPNP_LEASE, EngineCommand, HostSettings, JoinSettings, JoinTarget};
pub use error::EngineError;
pub use room_code::{
    ROOM_CODE_LEN, ROOM_CODE_VERSION, RoomCode, RoomCodeError, decode as decode_room_code,
    encode as encode_room_code, looks_valid as looks_like_room_code,
};
pub use session::{IllegalTransition, SessionState, StatusColor};
pub use signaling::{
    JOIN_POLL_WAIT_SECS, ROOM_RENEW_INTERVAL, RoomSignaling, SignalClientSignaling,
};
pub use snapshot::{
    EngineSnapshot, GameDetection, HostView, JoinView, PathKind, PeerView, RoomStateView,
    StatsView, UpnpView,
};
pub use tunnel::{
    BoxFuture, ClientTarget, IrohTransportFactory, TransportFactory, Tunnel, UdpTransportFactory,
};

/// Starts engine instances.
///
/// [`Engine::start`] uses the Phase 1 UDP transport. [`Engine::start_with`]
/// takes a factory so tests can inject a fake tunnel without any network.
pub struct Engine;

impl Engine {
    /// Starts the real engine on top of the plain UDP development transport.
    ///
    /// Must be called from within a Tokio runtime; the actor is spawned on it.
    ///
    /// # Errors
    ///
    /// Currently infallible; the [`Result`] keeps the door open for future
    /// transports that need to fail at construction.
    pub fn start(config: EngineConfig) -> Result<EngineHandle, EngineError> {
        let factory = UdpTransportFactory::new(config.allow_insecure_dev_transport);
        Self::start_with(config, factory)
    }

    /// Starts the engine on top of the authenticated iroh transport.
    ///
    /// `template` controls relays, identity, and TLS; each session fills in its
    /// role and ticket. No insecure acknowledgement is needed because iroh
    /// authenticates and encrypts every connection.
    ///
    /// # Errors
    ///
    /// See [`Engine::start`].
    pub fn start_iroh(
        config: EngineConfig,
        template: gs_transport_iroh::IrohTransportConfig,
    ) -> Result<EngineHandle, EngineError> {
        Self::start_with(config, IrohTransportFactory::new(template))
    }

    /// Starts the engine with a caller-supplied transport factory.
    ///
    /// # Errors
    ///
    /// See [`Engine::start`].
    pub fn start_with<F: TransportFactory>(
        config: EngineConfig,
        factory: F,
    ) -> Result<EngineHandle, EngineError> {
        let capacity = config.command_capacity.max(1);
        let (commands, command_rx) = mpsc::channel(capacity);
        let (snapshot_tx, snapshots) =
            watch::channel(EngineSnapshot::idle(config.allow_insecure_dev_transport));
        let task = tokio::spawn(actor::run(config, factory, command_rx, snapshot_tx));
        Ok(EngineHandle {
            commands: Some(commands),
            snapshots,
            task: Some(task),
        })
    }
}

/// The UI's handle to a running engine.
///
/// Commands are enqueued, never executed inline, so a call here cannot block on
/// a network operation. Dropping the handle closes the command channel and stops
/// the actor, which releases sockets and mappings.
pub struct EngineHandle {
    commands: Option<mpsc::Sender<EngineCommand>>,
    snapshots: watch::Receiver<EngineSnapshot>,
    task: Option<JoinHandle<()>>,
}

impl EngineHandle {
    /// Enqueues a command without waiting.
    ///
    /// # Errors
    ///
    /// Returns [`EngineError::Busy`] when the bounded queue is full and
    /// [`EngineError::Stopped`] when the actor is gone.
    pub fn try_send(&self, command: EngineCommand) -> Result<(), EngineError> {
        let Some(commands) = self.commands.as_ref() else {
            return Err(EngineError::Stopped);
        };
        commands.try_send(command).map_err(|error| match error {
            TrySendError::Full(_) => EngineError::Busy,
            TrySendError::Closed(_) => EngineError::Stopped,
        })
    }

    /// The most recent snapshot.
    #[must_use]
    pub fn snapshot(&self) -> EngineSnapshot {
        self.snapshots.borrow().clone()
    }

    /// Subscribes to future snapshots. The receiver starts at the latest value.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<EngineSnapshot> {
        self.snapshots.clone()
    }

    /// Stops the session and waits for the actor to finish.
    pub async fn shutdown(mut self) {
        if let Some(commands) = self.commands.take() {
            let _ = commands.send(EngineCommand::Stop).await;
            // Closing the channel is what ends the actor loop; keeping the
            // sender alive here would deadlock the await below.
            drop(commands);
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_fresh_engine_is_idle_and_stops_cleanly() {
        let handle = Engine::start(EngineConfig::default()).unwrap();
        assert_eq!(handle.snapshot().session, SessionState::Idle);
        assert!(!handle.snapshot().insecure_dev_transport);
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn commands_are_rejected_without_the_insecure_acknowledgement() {
        let handle = Engine::start(EngineConfig::default()).unwrap();
        let mut snapshots = handle.subscribe();
        handle
            .try_send(EngineCommand::CreateRoom(HostSettings::default()))
            .unwrap();

        let snapshot = loop {
            let current = snapshots.borrow_and_update().clone();
            if current.error.is_some() {
                break current;
            }
            snapshots.changed().await.unwrap();
        };
        let error = snapshot.error.unwrap();
        assert!(error.contains("unauthenticated"), "{error}");
        assert_eq!(snapshot.session, SessionState::Idle);
        handle.shutdown().await;
    }
}
