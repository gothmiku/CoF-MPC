//! Port-mapping policy, lease renewal, and shutdown.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::classify::{IpClass, classify_ip};
use crate::error::{GatewayError, PortMapError};
use crate::gateway::{Gateway, GatewayDiscovery, MappingRequest, Protocol};

/// How many external ports to try when the gateway reports a conflict (718).
pub const DEFAULT_MAX_PORT_ATTEMPTS: u16 = 8;

/// Description stored in the gateway's mapping table.
pub const DEFAULT_DESCRIPTION: &str = "goldsrc-p2p tunnel";

/// Port-mapper settings.
///
/// `local_addr` is the host's LAN address and the tunnel port. A router cannot
/// forward to `0.0.0.0` or `127.0.0.1`, so the caller must supply a real
/// interface address (see [`crate::detect_local_ipv4`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortMapConfig {
    local_addr: SocketAddr,
    external_port: u16,
    lease: Duration,
    renew_at: Duration,
    max_port_attempts: u16,
    description: String,
}

impl PortMapConfig {
    /// Creates a configuration with a finite lease and an external port equal
    /// to the local tunnel port.
    ///
    /// # Errors
    ///
    /// Returns [`PortMapError::Config`] when the local address is not a usable
    /// IPv4 LAN address, the port is zero, or the lease is not a whole number
    /// of seconds in `1..=u32::MAX`.
    pub fn new(local_addr: SocketAddr, lease: Duration) -> Result<Self, PortMapError> {
        validate_local_addr(local_addr)?;
        validate_lease(lease)?;
        Ok(Self {
            local_addr,
            external_port: local_addr.port(),
            lease,
            renew_at: default_renew_at(lease),
            max_port_attempts: DEFAULT_MAX_PORT_ATTEMPTS,
            description: DEFAULT_DESCRIPTION.to_owned(),
        })
    }

    /// Overrides the external port (defaults to the local tunnel port).
    ///
    /// # Errors
    ///
    /// Returns [`PortMapError::Config`] when `port` is zero.
    pub fn with_external_port(mut self, port: u16) -> Result<Self, PortMapError> {
        if port == 0 {
            return Err(PortMapError::Config("external port must be non-zero"));
        }
        self.external_port = port;
        Ok(self)
    }

    /// Overrides when the mapping is renewed (defaults to two thirds of the
    /// lease).
    ///
    /// # Errors
    ///
    /// Returns [`PortMapError::Config`] when the renewal is zero or not before
    /// the lease expiry.
    pub fn with_renew_at(mut self, renew_at: Duration) -> Result<Self, PortMapError> {
        if renew_at.is_zero() {
            return Err(PortMapError::Config(
                "renewal interval must be greater than zero",
            ));
        }
        if renew_at >= self.lease {
            return Err(PortMapError::Config(
                "renewal must happen before the lease expires",
            ));
        }
        self.renew_at = renew_at;
        Ok(self)
    }

    /// Sets how many consecutive external ports to try on UPnP error 718.
    ///
    /// # Errors
    ///
    /// Returns [`PortMapError::Config`] when `attempts` is zero.
    pub fn with_max_port_attempts(mut self, attempts: u16) -> Result<Self, PortMapError> {
        if attempts == 0 {
            return Err(PortMapError::Config(
                "max port attempts must be greater than zero",
            ));
        }
        self.max_port_attempts = attempts;
        Ok(self)
    }

    /// Overrides the description stored by the gateway.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Internal (LAN) address and tunnel port.
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// External (WAN) port to open.
    #[must_use]
    pub const fn external_port(&self) -> u16 {
        self.external_port
    }

    /// Requested finite lease.
    #[must_use]
    pub const fn lease(&self) -> Duration {
        self.lease
    }

    /// Interval between renewals.
    #[must_use]
    pub const fn renew_at(&self) -> Duration {
        self.renew_at
    }

    /// Number of external ports to try after UPnP error 718.
    #[must_use]
    pub const fn max_port_attempts(&self) -> u16 {
        self.max_port_attempts
    }

    /// Description stored in the mapping table.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }
}

fn validate_local_addr(addr: SocketAddr) -> Result<(), PortMapError> {
    if addr.port() == 0 {
        return Err(PortMapError::Config("local port must be non-zero"));
    }
    match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => Err(PortMapError::Config(
            "local address must be the LAN IPv4 address, not 0.0.0.0",
        )),
        IpAddr::V4(ip) if ip.is_loopback() => Err(PortMapError::Config(
            "local address must not be loopback: a router cannot forward to 127.0.0.0/8",
        )),
        IpAddr::V4(ip) if ip.is_multicast() || ip.is_broadcast() => Err(PortMapError::Config(
            "local address must be a unicast LAN address",
        )),
        IpAddr::V4(_) => Ok(()),
        IpAddr::V6(_) => Err(PortMapError::Config("local address must be IPv4")),
    }
}

fn validate_lease(lease: Duration) -> Result<(), PortMapError> {
    if lease.as_secs() == 0 || lease.subsec_nanos() != 0 {
        return Err(PortMapError::Config(
            "lease must be a whole number of seconds greater than zero",
        ));
    }
    if lease.as_secs() > u64::from(u32::MAX) {
        return Err(PortMapError::Config(
            "lease exceeds the UPnP maximum of u32::MAX seconds",
        ));
    }
    Ok(())
}

fn default_renew_at(lease: Duration) -> Duration {
    let nanos = lease.as_nanos().saturating_mul(2) / 3;
    let nanos = u64::try_from(nanos).unwrap_or(u64::MAX);
    Duration::from_nanos(nanos.max(1))
}

/// Outcome of the port-mapping attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortMapStatus {
    /// A finite-lease UDP mapping exists at this public address.
    Mapped(SocketAddr),
    /// A mapping exists, but the gateway only accepts permanent leases, so the
    /// requested expiry and renewal could not be verified. The mapping is still
    /// removed on [`PortMapper::release`].
    MappedUnverified(SocketAddr),
    /// The gateway was found but the mapping could not be created.
    NotAvailable(String),
    /// The external address is CGNAT or private; a mapping cannot help and the
    /// session needs a relay.
    NeedsRelay(String),
}

impl PortMapStatus {
    /// Returns true when an external mapping is believed to exist.
    #[must_use]
    pub fn is_mapped(&self) -> bool {
        matches!(self, Self::Mapped(_) | Self::MappedUnverified(_))
    }

    /// The public address of an existing mapping.
    #[must_use]
    pub fn external_addr(&self) -> Option<SocketAddr> {
        match self {
            Self::Mapped(addr) | Self::MappedUnverified(addr) => Some(*addr),
            Self::NotAvailable(_) | Self::NeedsRelay(_) => None,
        }
    }

    /// The human-readable explanation for a non-mapped status.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Mapped(_) | Self::MappedUnverified(_) => None,
            Self::NotAvailable(reason) | Self::NeedsRelay(reason) => Some(reason),
        }
    }
}

impl fmt::Display for PortMapStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mapped(addr) => write!(f, "mapped {addr}"),
            Self::MappedUnverified(addr) => {
                write!(f, "mapped {addr} with a permanent lease (unverified)")
            }
            Self::NotAvailable(reason) => write!(f, "not available: {reason}"),
            Self::NeedsRelay(reason) => write!(f, "needs relay: {reason}"),
        }
    }
}

/// A running port-mapping session.
///
/// [`PortMapper::start`] discovers the gateway and establishes the mapping
/// before returning, so [`PortMapper::status`] is final for the startup attempt.
/// The renewal task keeps the mapping alive until [`PortMapper::release`] is
/// called.
#[derive(Debug)]
pub struct PortMapper {
    status: PortMapStatus,
    shutdown: watch::Sender<bool>,
    task: Option<JoinHandle<Result<(), GatewayError>>>,
}

impl PortMapper {
    /// Discovers a gateway, classifies its external address, and adds the
    /// mapping.
    ///
    /// Gateway failures do not produce `Err`; they are reported in the returned
    /// [`PortMapStatus`] so the caller can fall back to a relay or tell the user
    /// what happened.
    pub async fn start(discovery: Arc<dyn GatewayDiscovery>, config: PortMapConfig) -> Self {
        let (shutdown, shutdown_rx) = watch::channel(false);
        match establish(discovery.as_ref(), &config).await {
            Ok(Established {
                status,
                gateway,
                external_port,
                lease,
            }) => {
                let mut config = config;
                // UPnP error 725 downgrades the mapping to a permanent lease.
                config.lease = lease;
                let task = tokio::spawn(mapping_loop(gateway, config, external_port, shutdown_rx));
                Self {
                    status,
                    shutdown,
                    task: Some(task),
                }
            }
            Err(status) => {
                warn!(target: "gs_portmap", "UPnP port mapping unavailable: {status}");
                Self {
                    status,
                    shutdown,
                    task: None,
                }
            }
        }
    }

    /// The status of the startup attempt.
    #[must_use]
    pub fn status(&self) -> &PortMapStatus {
        &self.status
    }

    /// Signals the renewal task, deletes the mapping, and waits for completion.
    ///
    /// This is what the CLI must call on normal exit and on Ctrl+C. Dropping a
    /// `PortMapper` instead only aborts renewal; the mapping can then survive
    /// until the lease expires.
    ///
    /// # Errors
    ///
    /// Returns [`PortMapError::Gateway`] when `DeletePortMapping` fails, or
    /// [`PortMapError::Join`] when the renewal task panicked.
    pub async fn release(mut self) -> Result<(), PortMapError> {
        let Some(task) = self.task.take() else {
            return Ok(());
        };
        let _ = self.shutdown.send(true);
        match task.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(PortMapError::Gateway(err)),
            Err(err) => Err(PortMapError::Join(err)),
        }
    }
}

impl Drop for PortMapper {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            debug!(
                target: "gs_portmap",
                "port mapper dropped without release(); the mapping may persist until the lease expires"
            );
        }
    }
}

struct Established {
    status: PortMapStatus,
    gateway: Arc<dyn Gateway>,
    external_port: u16,
    lease: Duration,
}

async fn establish(
    discovery: &dyn GatewayDiscovery,
    config: &PortMapConfig,
) -> Result<Established, PortMapStatus> {
    let gateway = discovery
        .discover()
        .await
        .map_err(|err| PortMapStatus::NotAvailable(format!("gateway discovery failed: {err}")))?;
    debug!(
        target: "gs_portmap",
        gateway = %gateway.gateway_addr(),
        "discovered UPnP gateway"
    );

    let external_ip = gateway.external_ip().await.map_err(|err| {
        PortMapStatus::NotAvailable(format!("GetExternalIPAddress failed: {err}"))
    })?;
    let external_ip = match external_ip {
        IpAddr::V4(ip) => match classify_ip(ip) {
            IpClass::Public => ip,
            IpClass::CarrierGradeNat => {
                return Err(PortMapStatus::NeedsRelay(format!(
                    "external address {ip} is in 100.64.0.0/10 (CGNAT); inbound UDP cannot reach this host"
                )));
            }
            IpClass::Private => {
                return Err(PortMapStatus::NeedsRelay(format!(
                    "external address {ip} is private or otherwise not publicly routable"
                )));
            }
        },
        IpAddr::V6(ip) => {
            return Err(PortMapStatus::NotAvailable(format!(
                "gateway reported IPv6 external address {ip}; the IPv4 tunnel cannot be mapped"
            )));
        }
    };

    let mut external_port = config.external_port;
    let mut permanent = false;
    for attempt in 1..=config.max_port_attempts {
        let request = MappingRequest {
            protocol: Protocol::Udp,
            external_port,
            local_addr: config.local_addr,
            lease: if permanent {
                Duration::ZERO
            } else {
                config.lease
            },
            description: &config.description,
        };
        match gateway.add_mapping(request).await {
            Ok(()) => {
                return Ok(mapped(gateway, external_ip, external_port, request.lease));
            }
            Err(GatewayError::PortInUse) => {
                warn!(
                    target: "gs_portmap",
                    external_port,
                    attempt,
                    "UPnP error 718: the port is already mapped; trying the next external port"
                );
                external_port = next_port(external_port).ok_or_else(|| {
                    PortMapStatus::NotAvailable(
                        "UPnP error 718: no higher UDP port is available".to_owned(),
                    )
                })?;
            }
            Err(GatewayError::OnlyPermanentLeasesSupported) if !permanent => {
                warn!(
                    target: "gs_portmap",
                    external_port,
                    "UPnP error 725: the gateway only supports permanent leases; retrying with lease 0"
                );
                permanent = true;
                let permanent_request = MappingRequest {
                    lease: Duration::ZERO,
                    ..request
                };
                match gateway.add_mapping(permanent_request).await {
                    Ok(()) => {
                        return Ok(mapped(gateway, external_ip, external_port, Duration::ZERO));
                    }
                    Err(GatewayError::PortInUse) => {
                        warn!(
                            target: "gs_portmap",
                            external_port,
                            attempt,
                            "UPnP error 718 after the permanent-lease retry; trying the next external port"
                        );
                        external_port = next_port(external_port).ok_or_else(|| {
                            PortMapStatus::NotAvailable(
                                "UPnP error 718: no higher UDP port is available".to_owned(),
                            )
                        })?;
                    }
                    Err(err) => {
                        return Err(PortMapStatus::NotAvailable(format!(
                            "add UDP mapping {external_port} failed: {err}"
                        )));
                    }
                }
            }
            Err(GatewayError::ConflictWithOtherMechanisms) => {
                return Err(PortMapStatus::NotAvailable(
                    "UPnP error 729 (ConflictWithOtherMechanisms): another mechanism owns this mapping"
                        .to_owned(),
                ));
            }
            Err(err) => {
                return Err(PortMapStatus::NotAvailable(format!(
                    "add UDP mapping {external_port} failed: {err}"
                )));
            }
        }
    }

    Err(PortMapStatus::NotAvailable(format!(
        "could not map a UDP port after {} attempts (last tried {external_port})",
        config.max_port_attempts
    )))
}

fn mapped(
    gateway: Arc<dyn Gateway>,
    external_ip: std::net::Ipv4Addr,
    external_port: u16,
    lease: Duration,
) -> Established {
    let external_addr = SocketAddr::new(IpAddr::V4(external_ip), external_port);
    if lease.is_zero() {
        warn!(
            target: "gs_portmap",
            %external_addr,
            "UPnP mapping established with a permanent lease (renewal not needed)"
        );
        Established {
            status: PortMapStatus::MappedUnverified(external_addr),
            gateway,
            external_port,
            lease,
        }
    } else {
        info!(
            target: "gs_portmap",
            %external_addr,
            "UPnP mapping established"
        );
        Established {
            status: PortMapStatus::Mapped(external_addr),
            gateway,
            external_port,
            lease,
        }
    }
}

/// Renews the mapping until shutdown, then deletes it.
async fn mapping_loop(
    gateway: Arc<dyn Gateway>,
    config: PortMapConfig,
    external_port: u16,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), GatewayError> {
    let renew_at = config.renew_at;
    let finite = !config.lease.is_zero();
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            () = tokio::time::sleep(renew_at), if finite => {
                let request = MappingRequest {
                    protocol: Protocol::Udp,
                    external_port,
                    local_addr: config.local_addr,
                    lease: config.lease,
                    description: &config.description,
                };
                match gateway.add_mapping(request).await {
                    Ok(()) => {
                        debug!(target: "gs_portmap", external_port, "renewed UPnP mapping");
                    }
                    Err(err) => {
                        warn!(
                            target: "gs_portmap",
                            external_port,
                            "UPnP mapping renewal failed; will retry: {err}"
                        );
                    }
                }
            }
        }
    }
    gateway.remove_mapping(Protocol::Udp, external_port).await
}

fn next_port(port: u16) -> Option<u16> {
    port.checked_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan(port: u16) -> SocketAddr {
        SocketAddr::from(([192, 168, 1, 50], port))
    }

    #[test]
    fn config_defaults_follow_the_tunnel_port_and_lease() {
        let config = PortMapConfig::new(lan(27050), Duration::from_secs(3600)).unwrap();
        assert_eq!(config.local_addr(), lan(27050));
        assert_eq!(config.external_port(), 27050);
        assert_eq!(config.lease(), Duration::from_secs(3600));
        assert_eq!(config.renew_at(), Duration::from_secs(2400));
        assert_eq!(config.max_port_attempts(), DEFAULT_MAX_PORT_ATTEMPTS);
        assert_eq!(config.description(), DEFAULT_DESCRIPTION);
    }

    #[test]
    fn builders_override_the_defaults() {
        let config = PortMapConfig::new(lan(27050), Duration::from_secs(120))
            .unwrap()
            .with_external_port(40000)
            .unwrap()
            .with_renew_at(Duration::from_secs(60))
            .unwrap()
            .with_max_port_attempts(3)
            .unwrap()
            .with_description("cof coop");
        assert_eq!(config.external_port(), 40000);
        assert_eq!(config.renew_at(), Duration::from_secs(60));
        assert_eq!(config.max_port_attempts(), 3);
        assert_eq!(config.description(), "cof coop");
    }

    #[test]
    fn rejects_unusable_local_addresses() {
        let cases = [
            SocketAddr::from(([192, 168, 1, 50], 0)),
            SocketAddr::from(([0, 0, 0, 0], 27050)),
            SocketAddr::from(([127, 0, 0, 1], 27050)),
            SocketAddr::from(([224, 0, 0, 1], 27050)),
            SocketAddr::from(([255, 255, 255, 255], 27050)),
            "[::1]:27050".parse().unwrap(),
        ];
        for addr in cases {
            assert!(
                matches!(
                    PortMapConfig::new(addr, Duration::from_secs(60)),
                    Err(PortMapError::Config(_))
                ),
                "accepted {addr}"
            );
        }
    }

    #[test]
    fn rejects_invalid_leases_and_renewal_intervals() {
        for lease in [
            Duration::ZERO,
            Duration::from_millis(1500),
            Duration::from_secs(u64::from(u32::MAX) + 1),
        ] {
            assert!(
                matches!(
                    PortMapConfig::new(lan(27050), lease),
                    Err(PortMapError::Config(_))
                ),
                "accepted lease {lease:?}"
            );
        }

        let config = PortMapConfig::new(lan(27050), Duration::from_secs(60)).unwrap();
        assert!(matches!(
            config.clone().with_renew_at(Duration::ZERO),
            Err(PortMapError::Config(_))
        ));
        assert!(matches!(
            config.clone().with_renew_at(Duration::from_secs(60)),
            Err(PortMapError::Config(_))
        ));
        assert!(matches!(
            config.clone().with_external_port(0),
            Err(PortMapError::Config(_))
        ));
        assert!(matches!(
            config.with_max_port_attempts(0),
            Err(PortMapError::Config(_))
        ));
    }

    #[test]
    fn default_renewal_is_between_zero_and_the_lease() {
        for lease_secs in [1_u64, 2, 3, 30, 3600, u64::from(u32::MAX)] {
            let lease = Duration::from_secs(lease_secs);
            let renew_at = default_renew_at(lease);
            assert!(!renew_at.is_zero(), "lease {lease_secs}");
            assert!(renew_at < lease, "lease {lease_secs}");
        }
    }

    #[test]
    fn status_helpers_expose_the_mapped_address_or_reason() {
        let addr = SocketAddr::from(([203, 0, 113, 7], 27050));
        let mapped = PortMapStatus::Mapped(addr);
        assert!(mapped.is_mapped());
        assert_eq!(mapped.external_addr(), Some(addr));
        assert_eq!(mapped.reason(), None);

        let unverified = PortMapStatus::MappedUnverified(addr);
        assert!(unverified.is_mapped());
        assert_eq!(unverified.external_addr(), Some(addr));

        let unavailable = PortMapStatus::NotAvailable("no gateway".to_owned());
        assert!(!unavailable.is_mapped());
        assert_eq!(unavailable.external_addr(), None);
        assert_eq!(unavailable.reason(), Some("no gateway"));

        let relay = PortMapStatus::NeedsRelay("CGNAT".to_owned());
        assert!(!relay.is_mapped());
        assert_eq!(relay.reason(), Some("CGNAT"));
    }

    #[test]
    fn status_display_is_human_readable() {
        let addr = SocketAddr::from(([203, 0, 113, 7], 27050));
        assert_eq!(
            PortMapStatus::Mapped(addr).to_string(),
            format!("mapped {addr}")
        );
        assert_eq!(
            PortMapStatus::MappedUnverified(addr).to_string(),
            format!("mapped {addr} with a permanent lease (unverified)")
        );
        assert_eq!(
            PortMapStatus::NotAvailable("no gateway".to_owned()).to_string(),
            "not available: no gateway"
        );
        assert_eq!(
            PortMapStatus::NeedsRelay("CGNAT".to_owned()).to_string(),
            "needs relay: CGNAT"
        );
    }

    #[test]
    fn port_increment_stops_at_the_end_of_the_range() {
        assert_eq!(next_port(27050), Some(27051));
        assert_eq!(next_port(65535), None);
    }
}
