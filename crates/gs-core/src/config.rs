//! Shared configuration and defaults for the proxy and engine.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use crate::error::ConfigError;

/// Default GoldSrc game server port.
pub const DEFAULT_GAME_PORT: u16 = 27015;

/// Default tunnel port (host binds it; client connects to it).
pub const DEFAULT_TUNNEL_PORT: u16 = 27050;

/// Default loopback port the client proxy exposes to the game.
pub const DEFAULT_LISTEN_PORT: u16 = 27016;

/// Upper bound for GoldSrc traffic used by stats buckets and test tooling.
///
/// This is not a transport MTU: the active [`crate::Transport`] reports its own
/// maximum datagram size.
pub const MAX_GOLDSRC_DATAGRAM_SIZE: usize = 1400;

/// Default depth of the bounded per-direction packet queues.
pub const DEFAULT_CHANNEL_CAPACITY: usize = 1024;

/// Largest UDP payload an IPv4 datagram can carry.
///
/// The iroh transport accepts datagrams up to this size and fragments anything
/// above the live QUIC datagram budget at the tunnel layer.
pub const MAX_TUNNEL_DATAGRAM_SIZE: usize = 65_507;

/// Largest permitted queue depth; guards against accidental unbounded memory use.
pub const MAX_CHANNEL_CAPACITY: usize = 1 << 20;

/// How often `--stats` prints the rolling counters.
pub const STATS_INTERVAL: Duration = Duration::from_secs(5);

/// Returns `127.0.0.1:27015`.
#[must_use]
pub fn default_game_addr() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, DEFAULT_GAME_PORT))
}

/// Returns `127.0.0.1:27016`.
#[must_use]
pub fn default_listen_addr() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, DEFAULT_LISTEN_PORT))
}

/// Returns `0.0.0.0:27050`.
#[must_use]
pub fn default_tunnel_bind() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::UNSPECIFIED, DEFAULT_TUNNEL_PORT))
}

/// Host-side settings: where the game server listens and where the tunnel binds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConfig {
    game_addr: SocketAddr,
    tunnel_bind: SocketAddr,
    channel_capacity: usize,
}

impl HostConfig {
    /// Builds and validates a host configuration.
    pub fn new(
        game_addr: SocketAddr,
        tunnel_bind: SocketAddr,
        channel_capacity: usize,
    ) -> Result<Self, ConfigError> {
        if game_addr.port() == 0 {
            return Err(ConfigError::ZeroPort { field: "game" });
        }
        if tunnel_bind.port() == 0 {
            return Err(ConfigError::ZeroPort { field: "tunnel" });
        }
        validate_channel_capacity(channel_capacity)?;
        Ok(Self {
            game_addr,
            tunnel_bind,
            channel_capacity,
        })
    }

    /// Address of the local GoldSrc game server.
    #[must_use]
    pub fn game_addr(&self) -> SocketAddr {
        self.game_addr
    }

    /// Address the tunnel transport binds on the host.
    #[must_use]
    pub fn tunnel_bind(&self) -> SocketAddr {
        self.tunnel_bind
    }

    /// Depth of each bounded packet queue.
    #[must_use]
    pub fn channel_capacity(&self) -> usize {
        self.channel_capacity
    }
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            game_addr: default_game_addr(),
            tunnel_bind: default_tunnel_bind(),
            channel_capacity: DEFAULT_CHANNEL_CAPACITY,
        }
    }
}

/// Client-side settings: the loopback listener and the host tunnel endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    listen_addr: SocketAddr,
    host_tunnel_addr: SocketAddr,
    channel_capacity: usize,
}

impl ClientConfig {
    /// Builds a client configuration, enforcing the loopback-only listener rule.
    pub fn new(
        listen_addr: SocketAddr,
        host_tunnel_addr: SocketAddr,
        channel_capacity: usize,
    ) -> Result<Self, ConfigError> {
        if !listen_addr.ip().is_loopback() {
            return Err(ConfigError::NonLoopbackListen(listen_addr));
        }
        if listen_addr.port() == 0 {
            return Err(ConfigError::ZeroPort { field: "listen" });
        }
        if host_tunnel_addr.ip().is_unspecified() || host_tunnel_addr.port() == 0 {
            return Err(ConfigError::InvalidRemote(host_tunnel_addr));
        }
        validate_channel_capacity(channel_capacity)?;
        Ok(Self {
            listen_addr,
            host_tunnel_addr,
            channel_capacity,
        })
    }

    /// Loopback address the game connects to.
    #[must_use]
    pub fn listen_addr(&self) -> SocketAddr {
        self.listen_addr
    }

    /// Host tunnel endpoint to send to.
    #[must_use]
    pub fn host_tunnel_addr(&self) -> SocketAddr {
        self.host_tunnel_addr
    }

    /// Depth of each bounded packet queue.
    #[must_use]
    pub fn channel_capacity(&self) -> usize {
        self.channel_capacity
    }
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            listen_addr: default_listen_addr(),
            host_tunnel_addr: default_tunnel_bind(),
            channel_capacity: DEFAULT_CHANNEL_CAPACITY,
        }
    }
}

fn validate_channel_capacity(capacity: usize) -> Result<(), ConfigError> {
    if capacity == 0 {
        return Err(ConfigError::ZeroChannelCapacity);
    }
    if capacity > MAX_CHANNEL_CAPACITY {
        return Err(ConfigError::ChannelCapacityTooLarge {
            capacity,
            max: MAX_CHANNEL_CAPACITY,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(ip: [u8; 4], port: u16) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::from(ip), port))
    }

    #[test]
    fn defaults_match_documented_ports() {
        let host = HostConfig::default();
        assert_eq!(host.game_addr(), addr([127, 0, 0, 1], 27015));
        assert_eq!(host.tunnel_bind(), addr([0, 0, 0, 0], 27050));
        assert_eq!(host.channel_capacity(), DEFAULT_CHANNEL_CAPACITY);

        let client = ClientConfig::default();
        assert_eq!(client.listen_addr(), addr([127, 0, 0, 1], 27016));
        assert_eq!(client.channel_capacity(), DEFAULT_CHANNEL_CAPACITY);
    }

    #[test]
    fn client_rejects_non_loopback_listener() {
        let result = ClientConfig::new(
            addr([0, 0, 0, 0], 27016),
            addr([192, 0, 2, 1], 27050),
            DEFAULT_CHANNEL_CAPACITY,
        );
        assert_eq!(
            result,
            Err(ConfigError::NonLoopbackListen(addr([0, 0, 0, 0], 27016)))
        );

        let lan = ClientConfig::new(
            addr([192, 168, 1, 10], 27016),
            addr([192, 0, 2, 1], 27050),
            DEFAULT_CHANNEL_CAPACITY,
        );
        assert!(matches!(lan, Err(ConfigError::NonLoopbackListen(_))));
    }

    #[test]
    fn client_accepts_loopback_and_ipv6_loopback() {
        assert!(
            ClientConfig::new(
                addr([127, 0, 0, 1], 27016),
                addr([192, 0, 2, 1], 27050),
                DEFAULT_CHANNEL_CAPACITY,
            )
            .is_ok()
        );
        let ipv6 = SocketAddr::new(std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), 27016);
        assert!(
            ClientConfig::new(ipv6, addr([192, 0, 2, 1], 27050), DEFAULT_CHANNEL_CAPACITY).is_ok()
        );
    }

    #[test]
    fn client_rejects_bad_remote_and_zero_ports() {
        let client_addr = addr([127, 0, 0, 1], 27016);
        assert!(matches!(
            ClientConfig::new(
                client_addr,
                addr([0, 0, 0, 0], 27050),
                DEFAULT_CHANNEL_CAPACITY
            ),
            Err(ConfigError::InvalidRemote(_))
        ));
        assert!(matches!(
            ClientConfig::new(
                client_addr,
                addr([192, 0, 2, 1], 0),
                DEFAULT_CHANNEL_CAPACITY
            ),
            Err(ConfigError::InvalidRemote(_))
        ));
        assert!(matches!(
            ClientConfig::new(
                addr([127, 0, 0, 1], 0),
                addr([192, 0, 2, 1], 27050),
                DEFAULT_CHANNEL_CAPACITY
            ),
            Err(ConfigError::ZeroPort { field: "listen" })
        ));
    }

    #[test]
    fn channel_capacity_is_validated() {
        let client_addr = addr([127, 0, 0, 1], 27016);
        let remote = addr([192, 0, 2, 1], 27050);
        assert!(matches!(
            ClientConfig::new(client_addr, remote, 0),
            Err(ConfigError::ZeroChannelCapacity)
        ));
        assert!(matches!(
            ClientConfig::new(client_addr, remote, MAX_CHANNEL_CAPACITY + 1),
            Err(ConfigError::ChannelCapacityTooLarge { .. })
        ));
        assert!(ClientConfig::new(client_addr, remote, 1).is_ok());
    }

    #[test]
    fn host_rejects_zero_ports() {
        assert!(matches!(
            HostConfig::new(addr([127, 0, 0, 1], 0), addr([0, 0, 0, 0], 27050), 16),
            Err(ConfigError::ZeroPort { field: "game" })
        ));
        assert!(matches!(
            HostConfig::new(addr([127, 0, 0, 1], 27015), addr([0, 0, 0, 0], 0), 16),
            Err(ConfigError::ZeroPort { field: "tunnel" })
        ));
    }
}
