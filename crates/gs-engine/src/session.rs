//! The typed session state machine.
//!
//! The enum carries every state the design names, including the Phase 3 relay
//! states. With the Phase 1 plain UDP transport the engine only walks
//! `Idle -> Preparing -> Signaling -> Active`; `ConnectedViaRelay`,
//! `UpgradingDirect`, and `Degraded` are implemented and unit-tested here so
//! Phase 3 can emit them without a breaking change.
//!
//! Same-state transitions are allowed so callers can be idempotent.

use serde::Serialize;

/// Where a session is in its lifecycle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum SessionState {
    /// No session. The only state a fresh engine starts in.
    #[default]
    Idle,
    /// Validating settings and starting sockets.
    Preparing,
    /// The tunnel exists and a room code (host) or join (client) is pending.
    Signaling,
    /// Phase 3: connected through the relay while a direct path is attempted.
    ConnectedViaRelay,
    /// Phase 3: a direct path exists and traffic is migrating to it.
    UpgradingDirect,
    /// The tunnel carries traffic for at least one peer.
    Active,
    /// The session exists but no peer is currently usable.
    Degraded,
    /// The session was stopped; sockets and mappings are released.
    Closed,
}

impl SessionState {
    /// Every state, in lifecycle order.
    pub const ALL: [Self; 8] = [
        Self::Idle,
        Self::Preparing,
        Self::Signaling,
        Self::ConnectedViaRelay,
        Self::UpgradingDirect,
        Self::Active,
        Self::Degraded,
        Self::Closed,
    ];

    /// Stable machine-readable name used in snapshots and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Preparing => "preparing",
            Self::Signaling => "signaling",
            Self::ConnectedViaRelay => "connectedViaRelay",
            Self::UpgradingDirect => "upgradingDirect",
            Self::Active => "active",
            Self::Degraded => "degraded",
            Self::Closed => "closed",
        }
    }

    /// Colour the tray and the status badge should use.
    #[must_use]
    pub const fn color(self) -> StatusColor {
        match self {
            Self::Idle | Self::Closed => StatusColor::Neutral,
            Self::Preparing | Self::Signaling => StatusColor::Busy,
            Self::ConnectedViaRelay | Self::UpgradingDirect => StatusColor::Good,
            Self::Active => StatusColor::Good,
            Self::Degraded => StatusColor::Warning,
        }
    }

    /// Returns `true` if `next` is a legal successor.
    #[must_use]
    pub const fn can_transition(self, next: Self) -> bool {
        if next as u8 == self as u8 {
            return true;
        }
        match self {
            Self::Idle => matches!(next, Self::Preparing),
            Self::Preparing => matches!(next, Self::Signaling | Self::Closed | Self::Idle),
            Self::Signaling => {
                matches!(next, Self::ConnectedViaRelay | Self::Active | Self::Closed)
            }
            Self::ConnectedViaRelay => matches!(
                next,
                Self::UpgradingDirect | Self::Active | Self::Degraded | Self::Closed
            ),
            Self::UpgradingDirect => matches!(
                next,
                Self::Active | Self::ConnectedViaRelay | Self::Degraded | Self::Closed
            ),
            Self::Active => matches!(
                next,
                Self::Degraded | Self::Closed | Self::ConnectedViaRelay | Self::UpgradingDirect
            ),
            Self::Degraded => matches!(
                next,
                Self::Active | Self::ConnectedViaRelay | Self::UpgradingDirect | Self::Closed
            ),
            // A finished session may be restarted without dropping the engine.
            Self::Closed => matches!(next, Self::Preparing | Self::Idle),
        }
    }

    /// Validates and returns the successor state.
    ///
    /// # Errors
    ///
    /// Returns [`IllegalTransition`] when the edge is not in the table.
    pub fn transition(self, next: Self) -> Result<Self, IllegalTransition> {
        if self.can_transition(next) {
            Ok(next)
        } else {
            Err(IllegalTransition {
                from: self.as_str(),
                to: next.as_str(),
            })
        }
    }
}

/// Tray and badge colour classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum StatusColor {
    /// Nothing running.
    Neutral,
    /// Working on something.
    Busy,
    /// Healthy.
    Good,
    /// Running but impaired.
    Warning,
    /// Failed.
    Bad,
}

impl StatusColor {
    /// Hex colour used by the UI and by the tray icon renderer.
    #[must_use]
    pub const fn hex(self) -> &'static str {
        match self {
            Self::Neutral => "#8b949e",
            Self::Busy => "#58a6ff",
            Self::Good => "#3fb950",
            Self::Warning => "#d29922",
            Self::Bad => "#f85149",
        }
    }
}

/// An edge that is not in the transition table.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("illegal session transition {from} -> {to}")]
pub struct IllegalTransition {
    /// State the session was in.
    pub from: &'static str,
    /// State the caller asked for.
    pub to: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_two_path_is_legal() {
        let path = [
            SessionState::Idle,
            SessionState::Preparing,
            SessionState::Signaling,
            SessionState::Active,
            SessionState::Degraded,
            SessionState::Active,
            SessionState::Closed,
        ];
        for pair in path.windows(2) {
            assert!(
                pair[0].can_transition(pair[1]),
                "{} -> {} should be legal",
                pair[0].as_str(),
                pair[1].as_str()
            );
        }
    }

    #[test]
    fn phase_three_relay_path_is_legal() {
        let path = [
            SessionState::Signaling,
            SessionState::ConnectedViaRelay,
            SessionState::UpgradingDirect,
            SessionState::Active,
            SessionState::Degraded,
            SessionState::ConnectedViaRelay,
        ];
        for pair in path.windows(2) {
            assert!(pair[0].can_transition(pair[1]));
        }
    }

    #[test]
    fn illegal_edges_are_rejected() {
        assert!(!SessionState::Idle.can_transition(SessionState::Active));
        assert!(!SessionState::Active.can_transition(SessionState::Signaling));
        assert!(!SessionState::Closed.can_transition(SessionState::Active));
        assert_eq!(
            SessionState::Idle
                .transition(SessionState::Active)
                .unwrap_err(),
            IllegalTransition {
                from: "idle",
                to: "active"
            }
        );
    }

    #[test]
    fn same_state_is_idempotent() {
        for state in SessionState::ALL {
            assert_eq!(state.transition(state).unwrap(), state);
        }
    }

    #[test]
    fn closed_can_restart() {
        assert!(SessionState::Closed.can_transition(SessionState::Preparing));
        assert!(SessionState::Closed.can_transition(SessionState::Idle));
    }

    #[test]
    fn every_state_has_a_colour_and_name() {
        for state in SessionState::ALL {
            assert!(!state.as_str().is_empty());
            assert!(state.color().hex().starts_with('#'));
            assert_eq!(state.color().hex().len(), 7);
        }
    }
}
