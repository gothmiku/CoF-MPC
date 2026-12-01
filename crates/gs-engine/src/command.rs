//! Commands accepted by the engine actor.

use std::net::SocketAddr;
use std::time::Duration;

use gs_core::config::{default_game_addr, default_listen_addr, default_tunnel_bind};

/// Default UPnP lease requested by the UI (one hour).
pub const DEFAULT_UPNP_LEASE: Duration = Duration::from_secs(3600);

/// One request from the UI or CLI.
#[derive(Clone, Debug)]
pub enum EngineCommand {
    /// Start hosting the local game server.
    CreateRoom(HostSettings),
    /// Join a host from a room code or an explicit endpoint.
    JoinRoom(JoinSettings),
    /// Stop the current session and release everything.
    Stop,
    /// Publish the current snapshot immediately.
    RefreshNow,
}

/// Host-side settings supplied by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostSettings {
    /// Local game server address; the host proxy requires loopback.
    pub game_addr: SocketAddr,
    /// Tunnel bind address (`0.0.0.0:<port>`).
    pub tunnel_bind: SocketAddr,
    /// Ask the gateway for a UDP mapping.
    pub upnp: bool,
    /// Requested UPnP lease.
    pub upnp_lease: Duration,
    /// Override the address advertised in the room code. Used by tests and by
    /// users whose detected LAN address is wrong; `None` means detect it.
    pub advertise_addr: Option<SocketAddr>,
}

impl Default for HostSettings {
    fn default() -> Self {
        Self {
            game_addr: default_game_addr(),
            tunnel_bind: default_tunnel_bind(),
            upnp: false,
            upnp_lease: DEFAULT_UPNP_LEASE,
            advertise_addr: None,
        }
    }
}

impl HostSettings {
    /// The game server's port, published with the room so a joiner can show it.
    #[must_use]
    pub fn game_port(&self) -> u16 {
        self.game_addr.port()
    }
}

/// Join-side settings supplied by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinSettings {
    /// Where to look up the host.
    pub target: JoinTarget,
    /// Loopback listener for the game; port 0 picks an ephemeral port.
    pub listen_addr: SocketAddr,
}

impl JoinSettings {
    /// Joins using a room code typed by the player.
    #[must_use]
    pub fn from_room_code(room_code: impl Into<String>) -> Self {
        Self {
            target: JoinTarget::RoomCode(room_code.into()),
            listen_addr: default_listen_addr(),
        }
    }

    /// Joins a known endpoint directly (tests, LAN, debugging).
    #[must_use]
    pub fn from_endpoint(endpoint: SocketAddr) -> Self {
        Self {
            target: JoinTarget::Endpoint(endpoint),
            listen_addr: default_listen_addr(),
        }
    }

    /// Joins with a long `endpoint...` ticket (serverless iroh).
    #[must_use]
    pub fn from_ticket(ticket: impl Into<String>) -> Self {
        Self {
            target: JoinTarget::Ticket(ticket.into()),
            listen_addr: default_listen_addr(),
        }
    }

    /// Overrides the loopback listener.
    #[must_use]
    pub fn with_listen_addr(mut self, listen_addr: SocketAddr) -> Self {
        self.listen_addr = listen_addr;
        self
    }
}

/// How a join resolves the host endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinTarget {
    /// A code produced by [`crate::room_code::encode`].
    RoomCode(String),
    /// A literal `ip:port`.
    Endpoint(SocketAddr),
    /// An iroh `endpoint...` ticket (serverless).
    Ticket(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_shared_constants() {
        let settings = HostSettings::default();
        assert_eq!(settings.game_addr, default_game_addr());
        assert_eq!(settings.tunnel_bind, default_tunnel_bind());
        assert!(!settings.upnp);
        assert_eq!(settings.upnp_lease, DEFAULT_UPNP_LEASE);
        assert_eq!(settings.advertise_addr, None);

        let join = JoinSettings::from_room_code("ABC");
        assert_eq!(join.listen_addr, default_listen_addr());
        assert_eq!(join.target, JoinTarget::RoomCode("ABC".to_owned()));
    }

    #[test]
    fn endpoint_join_and_listen_override_round_trip() {
        let endpoint: SocketAddr = "192.0.2.10:27050".parse().unwrap();
        let listen: SocketAddr = "127.0.0.1:27016".parse().unwrap();
        let join = JoinSettings::from_endpoint(endpoint).with_listen_addr(listen);
        assert_eq!(join.target, JoinTarget::Endpoint(endpoint));
        assert_eq!(join.listen_addr, listen);
    }
}
