//! The state snapshots the engine publishes.
//!
//! Everything here is plain data with display-ready strings: the UI must not
//! have to re-derive a room code, a `connect` line, or a status colour. All
//! addresses are formatted here so the types stay portable across IPC and
//! `specta` does not need special handling for `SocketAddr`.

use gs_proxy::StatsSnapshot;
use serde::Serialize;

use crate::session::{SessionState, StatusColor};

/// How the tunnel currently reaches the other side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum PathKind {
    /// No session.
    None,
    /// The Phase 1 plain UDP tunnel. Not a direct NAT traversal path.
    PlainUdp,
    /// Phase 3: traffic is relayed.
    Relay,
    /// Phase 3: a direct path was negotiated.
    Direct,
}

/// State of the host's UPnP attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UpnpView {
    /// The host did not ask for a mapping.
    Disabled,
    /// Discovery or mapping is in flight; the UI shows a spinner.
    Discovering,
    /// A mapping exists. `permanent` mirrors `PortMapStatus::MappedUnverified`.
    Mapped {
        /// Public endpoint reported by the gateway.
        external: String,
        /// True when the gateway only granted a permanent lease.
        permanent: bool,
    },
    /// The gateway exists but the mapping failed.
    Unavailable {
        /// Operator-facing reason.
        reason: String,
    },
    /// The external address cannot accept inbound UDP (CGNAT or private).
    NeedsRelay {
        /// Operator-facing reason.
        reason: String,
    },
}

/// Whether the local game server has been observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum GameDetection {
    /// Not probed yet.
    Unknown,
    /// `A2S_INFO` was answered by `127.0.0.1:<game-port>`.
    Detected,
    /// The probe stayed silent but the game sent traffic through the proxy.
    TrafficOnly,
    /// No probe reply and no game traffic.
    NotDetected,
}

/// One tunnel peer as shown in the peer list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PeerView {
    /// Opaque peer label from the transport (`peer-0001`).
    pub peer: String,
    /// Tunnel RTT in milliseconds, rounded. `None` means "not measured yet".
    pub rtt_ms: Option<u32>,
}

/// The counters worth showing in the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct StatsView {
    /// Datagrams from the local game into the tunnel.
    pub game_to_tunnel_packets: u64,
    /// Datagrams from the tunnel to the local game.
    pub tunnel_to_game_packets: u64,
    /// Largest datagram seen in either direction.
    pub max_datagram_size: u32,
    /// Datagrams dropped because they exceeded the transport limit.
    pub oversize_dropped: u64,
}

impl StatsView {
    /// Condenses a proxy snapshot.
    #[must_use]
    pub fn from_proxy(snapshot: &StatsSnapshot) -> Self {
        let max = snapshot
            .game_to_tunnel
            .max_datagram_size
            .max(snapshot.tunnel_to_game.max_datagram_size);
        Self {
            game_to_tunnel_packets: snapshot.game_to_tunnel.packets,
            tunnel_to_game_packets: snapshot.tunnel_to_game.packets,
            max_datagram_size: u32::try_from(max).unwrap_or(u32::MAX),
            oversize_dropped: snapshot.game_to_tunnel.oversize_dropped
                + snapshot.tunnel_to_game.oversize_dropped,
        }
    }
}
/// State of the host's signal-server room.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RoomStateView {
    /// No signal server is configured, so only the ticket can be shared.
    Off,
    /// Registering the room with the signal server.
    Registering,
    /// The code is live; friends can type it.
    Live,
    /// The room could not be registered; the message is for the player.
    Failed {
        /// Operator-facing reason.
        reason: String,
    },
}

/// Host-side panel data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct HostView {
    /// Long `endpoint...` ticket when the tunnel is iroh; `None` for plain UDP.
    ///
    /// This is the serverless path: the friend pastes it instead of typing a
    /// room code, and it needs no UPnP, no port forwarding, and no signal server.
    pub ticket: Option<String>,
    /// Room code to share, once an advertised endpoint is known.
    ///
    /// For iroh this comes from the signal server; for the plain UDP transport
    /// it is the self-contained code built from the advertised address.
    pub room_code: Option<String>,
    /// How the room code is obtained, so the panel can explain itself.
    pub room_state: RoomStateView,
    /// Join requests seen since the room went live.
    pub joins_approved: u32,
    /// Endpoint encoded in the room code (UPnP external address when mapped).
    pub public_endpoint: Option<String>,
    /// LAN address of this host, for the "same network" hint.
    pub lan_endpoint: Option<String>,
    /// Actual tunnel socket address.
    pub tunnel_endpoint: Option<String>,
    /// UPnP state.
    pub upnp: UpnpView,
    /// Whether the game server was detected.
    pub game: GameDetection,
    /// Connected peers.
    pub peers: Vec<PeerView>,
    /// Proxy counters.
    pub stats: StatsView,
}

/// Join-side panel data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct JoinView {
    /// Host tunnel endpoint the join targets.
    pub host_endpoint: String,
    /// Loopback listener the game should connect to.
    pub local_addr: Option<String>,
    /// The exact console line to paste, e.g. `connect 127.0.0.1:27016`.
    pub connect_command: Option<String>,
    /// Single-peer tunnel RTT in milliseconds.
    pub tunnel_rtt_ms: Option<u32>,
    /// Connected peers (normally one).
    pub peers: Vec<PeerView>,
    /// Proxy counters.
    pub stats: StatsView,
}

/// Everything the UI needs for one refresh.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct EngineSnapshot {
    /// Current lifecycle state.
    pub session: SessionState,
    /// Colour class for the tray and the status badge.
    pub color: StatusColor,
    /// Path kind, if a session exists.
    pub path: PathKind,
    /// True while the unauthenticated development transport is in use.
    pub insecure_dev_transport: bool,
    /// Host panel data, when hosting.
    pub host: Option<HostView>,
    /// Join panel data, when joining.
    pub join: Option<JoinView>,
    /// A non-fatal condition the user should read.
    pub warning: Option<String>,
    /// The last command error, cleared by the next successful command.
    pub error: Option<String>,
}

impl EngineSnapshot {
    /// The snapshot a freshly started engine publishes.
    #[must_use]
    pub fn idle(insecure_dev_transport: bool) -> Self {
        Self {
            session: SessionState::Idle,
            color: SessionState::Idle.color(),
            path: PathKind::None,
            insecure_dev_transport,
            host: None,
            join: None,
            warning: None,
            error: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_snapshot_is_neutral_and_empty() {
        let snapshot = EngineSnapshot::idle(true);
        assert_eq!(snapshot.session, SessionState::Idle);
        assert_eq!(snapshot.color, StatusColor::Neutral);
        assert_eq!(snapshot.path, PathKind::None);
        assert!(snapshot.insecure_dev_transport);
        assert!(snapshot.host.is_none());
        assert!(snapshot.join.is_none());
        assert!(snapshot.warning.is_none());
        assert!(snapshot.error.is_none());
    }

    #[test]
    fn stats_view_uses_the_worst_direction() {
        let mut proxy = StatsSnapshot::default();
        proxy.game_to_tunnel.max_datagram_size = 1200;
        proxy.tunnel_to_game.max_datagram_size = 1300;
        proxy.game_to_tunnel.packets = 7;
        proxy.tunnel_to_game.packets = 9;
        proxy.game_to_tunnel.oversize_dropped = 2;
        proxy.tunnel_to_game.oversize_dropped = 3;

        let view = StatsView::from_proxy(&proxy);
        assert_eq!(view.max_datagram_size, 1300);
        assert_eq!(view.game_to_tunnel_packets, 7);
        assert_eq!(view.tunnel_to_game_packets, 9);
        assert_eq!(view.oversize_dropped, 5);
    }
}
