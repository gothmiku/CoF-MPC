//! Configuration for the UDP development transport.

use std::net::SocketAddr;
use std::time::Duration;

use gs_core::config::DEFAULT_CHANNEL_CAPACITY;

/// Default keepalive interval.
pub const DEFAULT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(2);

/// Default interval between transport-level round-trip probes.
pub const DEFAULT_RTT_INTERVAL: Duration = Duration::from_secs(1);

/// Default time without any frame after which a peer is considered gone.
pub const DEFAULT_PEER_TIMEOUT: Duration = Duration::from_secs(10);

/// Default requested receive buffer size (~1 MiB).
pub const DEFAULT_RECV_BUFFER_SIZE: usize = 1 << 20;

/// Which side of the tunnel this transport plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Bind a public-ish UDP socket and learn peers from their source address.
    Host { bind: SocketAddr },
    /// Send to a known host and expose a single peer to the proxy.
    Client { host: SocketAddr },
}

/// Settings for [`crate::UdpTransport`].
///
/// The transport is unauthenticated, so it refuses to start until
/// [`UdpTransportConfig::with_insecure_dev_transport`] is called. The CLI maps
/// its `--insecure-dev-transport` flag to that method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UdpTransportConfig {
    pub(crate) role: Role,
    pub(crate) keepalive_interval: Option<Duration>,
    pub(crate) rtt_interval: Option<Duration>,
    pub(crate) peer_timeout: Duration,
    pub(crate) event_capacity: usize,
    pub(crate) insecure_dev_transport: bool,
    pub(crate) recv_buffer_size: usize,
}

impl UdpTransportConfig {
    /// Host role: bind `bind` and accept tunnel peers from any source address.
    #[must_use]
    pub fn host(bind: SocketAddr) -> Self {
        Self {
            role: Role::Host { bind },
            keepalive_interval: Some(DEFAULT_KEEPALIVE_INTERVAL),
            rtt_interval: Some(DEFAULT_RTT_INTERVAL),
            peer_timeout: DEFAULT_PEER_TIMEOUT,
            event_capacity: DEFAULT_CHANNEL_CAPACITY,
            insecure_dev_transport: false,
            recv_buffer_size: DEFAULT_RECV_BUFFER_SIZE,
        }
    }

    /// Client role: send to `host` and present exactly one peer to the proxy.
    #[must_use]
    pub fn client(host: SocketAddr) -> Self {
        Self {
            role: Role::Client { host },
            ..Self::host(SocketAddr::from(([127, 0, 0, 1], 0)))
        }
    }

    /// Acknowledges that this transport is unauthenticated (required to start).
    #[must_use]
    pub fn with_insecure_dev_transport(mut self, acknowledged: bool) -> Self {
        self.insecure_dev_transport = acknowledged;
        self
    }

    /// Sets the keepalive interval, or disables keepalives with `None`.
    #[must_use]
    pub fn with_keepalive_interval(mut self, interval: Option<Duration>) -> Self {
        self.keepalive_interval = interval;
        self
    }

    /// Sets the round-trip probe interval, or disables probing with `None`.
    ///
    /// With probing disabled, [`gs_core::Transport::rtt`] always returns `None`.
    #[must_use]
    pub fn with_rtt_interval(mut self, interval: Option<Duration>) -> Self {
        self.rtt_interval = interval;
        self
    }

    /// Sets how long a peer may stay silent before `PeerDown(TimedOut)`.
    #[must_use]
    pub fn with_peer_timeout(mut self, timeout: Duration) -> Self {
        self.peer_timeout = timeout;
        self
    }

    /// Sets the depth of the bounded transport event queue.
    #[must_use]
    pub fn with_event_capacity(mut self, capacity: usize) -> Self {
        self.event_capacity = capacity;
        self
    }

    /// Sets the requested `SO_RCVBUF` value; failures are logged, not fatal.
    #[must_use]
    pub fn with_recv_buffer_size(mut self, bytes: usize) -> Self {
        self.recv_buffer_size = bytes;
        self
    }
}
