//! Configuration for the iroh transport.
//!
//! Nothing here touches the network; [`crate::IrohTransport::start`] does.

use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;
use std::time::Duration;

use gs_core::config::DEFAULT_CHANNEL_CAPACITY;
use iroh::{RelayUrl, SecretKey};

use crate::error::IrohTransportError;

/// The ALPN both sides negotiate. Changing it is a protocol break.
pub const ALPN: &[u8] = b"gs/iroh/1";

/// Datagram budget assumed before iroh has measured the path MTU.
///
/// iroh documents that `max_datagram_size` is a little over a kilobyte at
/// minimum; 1100 bytes is conservative and still carries every GoldSrc packet
/// measured in `docs/CAPTURE1.md` without fragmentation.
pub const DEFAULT_DATAGRAM_BUDGET: usize = 1100;

/// How long a partially reassembled datagram may wait for its missing fragments.
pub const DEFAULT_FRAGMENT_TIMEOUT: Duration = Duration::from_secs(2);

/// Upper bound on fragments per tunnel datagram.
pub const MAX_FRAGMENTS: u16 = 512;

/// Upper bound on concurrent partial reassemblies.
pub const DEFAULT_MAX_REASSEMBLIES: usize = 256;

/// Which relay servers the endpoint should use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RelayChoice {
    /// The relay map that ships with iroh (n0 production relays).
    #[default]
    Default,
    /// No relay at all. Only useful on a LAN or inside the test lab.
    Disabled,
    /// A self-hosted relay set. Clients must reach these URLs over HTTPS.
    Custom(Vec<RelayUrl>),
}

/// Which side of the tunnel this transport plays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Accept connections and expose every remote endpoint as a peer.
    Host,
    /// Dial one ticket and expose exactly one peer.
    Client { ticket: String },
}

/// Settings for [`crate::IrohTransport`].
#[derive(Clone)]
pub struct IrohTransportConfig {
    pub(crate) role: Role,
    pub(crate) relays: RelayChoice,
    pub(crate) relay_token: Option<String>,
    /// Bind address for the host endpoint. `None` lets iroh pick.
    pub(crate) bind_addr: Option<SocketAddr>,
    pub(crate) secret_key: Option<SecretKey>,
    /// Strip direct IP addresses from the ticket so the first connection is
    /// always relayed and hole punching happens in the background.
    pub(crate) relay_first: bool,
    /// Ask iroh to create UPnP/PCP/NAT-PMP mappings for its UDP port.
    pub(crate) port_mapping: bool,
    pub(crate) event_capacity: usize,
    pub(crate) fragment_timeout: Duration,
    pub(crate) max_reassemblies: usize,
    /// Assumed datagram budget before iroh reports one.
    pub(crate) datagram_budget: usize,
}

impl fmt::Debug for IrohTransportConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print the secret key or the relay token.
        f.debug_struct("IrohTransportConfig")
            .field("role", &self.role)
            .field("relays", &self.relays)
            .field(
                "relay_token",
                &self.relay_token.as_ref().map(|_| "<redacted>"),
            )
            .field("bind_addr", &self.bind_addr)
            .field(
                "secret_key",
                &self.secret_key.as_ref().map(|_| "<redacted>"),
            )
            .field("relay_first", &self.relay_first)
            .field("port_mapping", &self.port_mapping)
            .field("event_capacity", &self.event_capacity)
            .field("fragment_timeout", &self.fragment_timeout)
            .field("max_reassemblies", &self.max_reassemblies)
            .field("datagram_budget", &self.datagram_budget)
            .finish()
    }
}

impl IrohTransportConfig {
    /// Host role, binding `bind` (use port 0 unless a fixed port is required).
    #[must_use]
    pub fn host(bind: SocketAddr) -> Self {
        Self {
            role: Role::Host,
            relays: RelayChoice::Default,
            relay_token: None,
            bind_addr: Some(bind),
            secret_key: None,
            relay_first: true,
            port_mapping: true,
            event_capacity: DEFAULT_CHANNEL_CAPACITY,
            fragment_timeout: DEFAULT_FRAGMENT_TIMEOUT,
            max_reassemblies: DEFAULT_MAX_REASSEMBLIES,
            datagram_budget: DEFAULT_DATAGRAM_BUDGET,
        }
    }

    /// Client role, dialing a long `endpoint...` ticket.
    #[must_use]
    pub fn client(ticket: impl Into<String>) -> Self {
        Self {
            role: Role::Client {
                ticket: ticket.into(),
            },
            bind_addr: None,
            ..Self::host(SocketAddr::from(([0, 0, 0, 0], 0)))
        }
    }

    /// Uses a self-hosted relay set.
    #[must_use]
    pub fn with_relays(mut self, relays: Vec<RelayUrl>) -> Self {
        self.relays = RelayChoice::Custom(relays);
        self
    }

    /// Uses the relay map that ships with iroh.
    #[must_use]
    pub fn with_default_relays(mut self) -> Self {
        self.relays = RelayChoice::Default;
        self
    }

    /// Disables relays. Direct addresses must then be present in the ticket.
    #[must_use]
    pub fn without_relays(mut self) -> Self {
        self.relays = RelayChoice::Disabled;
        self
    }

    /// Sends this bearer token to the relay (`Authorization: Bearer`).
    #[must_use]
    pub fn with_relay_token(mut self, token: impl Into<String>) -> Self {
        self.relay_token = Some(token.into());
        self
    }

    /// Overrides the endpoint's identity. Uses a random identity when absent.
    #[must_use]
    pub fn with_secret_key(mut self, secret_key: SecretKey) -> Self {
        self.secret_key = Some(secret_key);
        self
    }

    /// Keeps direct IP addresses in generated tickets instead of relay-only.
    ///
    /// Only useful on a trusted LAN; the default is relay-first.
    #[must_use]
    pub fn with_relay_first(mut self, relay_first: bool) -> Self {
        self.relay_first = relay_first;
        self
    }

    /// Enables or disables iroh's own port mapping attempts.
    #[must_use]
    pub fn with_port_mapping(mut self, enabled: bool) -> Self {
        self.port_mapping = enabled;
        self
    }

    /// Sets the depth of the bounded transport event queue.
    #[must_use]
    pub fn with_event_capacity(mut self, capacity: usize) -> Self {
        self.event_capacity = capacity;
        self
    }

    /// Sets how long a partial reassembly waits for missing fragments.
    #[must_use]
    pub fn with_fragment_timeout(mut self, timeout: Duration) -> Self {
        self.fragment_timeout = timeout;
        self
    }

    /// Sets the number of concurrent partial reassemblies.
    #[must_use]
    pub fn with_max_reassemblies(mut self, max: usize) -> Self {
        self.max_reassemblies = max;
        self
    }

    /// Sets the datagram budget assumed before iroh reports the path MTU.
    #[must_use]
    pub fn with_datagram_budget(mut self, budget: usize) -> Self {
        self.datagram_budget = budget;
        self
    }

    /// Parses a relay URL, keeping the error message operator-friendly.
    ///
    /// # Errors
    ///
    /// Returns [`IrohTransportError::RelayUrl`] when the URL does not parse.
    pub fn parse_relay_url(raw: &str) -> Result<RelayUrl, IrohTransportError> {
        RelayUrl::from_str(raw).map_err(|error| IrohTransportError::RelayUrl {
            url: raw.to_owned(),
            reason: error.to_string(),
        })
    }

    /// Returns a host-role copy of these settings bound to `bind`.
    #[must_use]
    pub fn for_host(&self, bind: SocketAddr) -> Self {
        let mut config = self.clone();
        config.role = Role::Host;
        config.bind_addr = Some(bind);
        config
    }

    /// Returns a client-role copy of these settings dialing `ticket`.
    #[must_use]
    pub fn for_client(&self, ticket: impl Into<String>) -> Self {
        let mut config = self.clone();
        config.role = Role::Client {
            ticket: ticket.into(),
        };
        config.bind_addr = None;
        config
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_defaults_are_relay_first_and_mapped() {
        let config = IrohTransportConfig::host("0.0.0.0:0".parse().unwrap());
        assert_eq!(config.role, Role::Host);
        assert_eq!(config.relays, RelayChoice::Default);
        assert!(config.relay_first);
        assert!(config.port_mapping);
        assert_eq!(config.event_capacity, DEFAULT_CHANNEL_CAPACITY);
        assert_eq!(config.fragment_timeout, DEFAULT_FRAGMENT_TIMEOUT);
    }

    #[test]
    fn client_keeps_the_ticket() {
        let config = IrohTransportConfig::client("endpointabc");
        assert_eq!(
            config.role,
            Role::Client {
                ticket: "endpointabc".to_owned()
            }
        );
        assert_eq!(config.bind_addr, None);
    }

    #[test]
    fn relay_urls_are_validated() {
        let url = IrohTransportConfig::parse_relay_url("https://relay.example.org").unwrap();
        assert!(url.as_str().starts_with("https://relay.example.org"));
        assert!(matches!(
            IrohTransportConfig::parse_relay_url("not a url"),
            Err(IrohTransportError::RelayUrl { .. })
        ));
    }

    #[test]
    fn debug_never_prints_secrets() {
        let key = SecretKey::from_bytes(&[7u8; 32]);
        let config = IrohTransportConfig::host("127.0.0.1:0".parse().unwrap())
            .with_secret_key(key)
            .with_relay_token("super-secret");
        let text = format!("{config:?}");
        assert!(!text.contains("super-secret"));
        assert!(text.contains("<redacted>"));
    }
}
