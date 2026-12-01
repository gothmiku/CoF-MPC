//! The real `igd-next` adapter.
//!
//! Everything here is a thin translation layer: no retry or classification
//! policy lives in this module. The pure helpers are unit-tested directly so
//! the UPnP error handling can be verified without a router.

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use igd_next::aio::Gateway as AioGateway;
use igd_next::aio::tokio::{self as aio_tokio, Tokio};
use igd_next::{
    AddPortError, GetExternalIpError, PortMappingProtocol, RemovePortError, RequestError,
    SearchError, SearchOptions,
};

use crate::error::GatewayError;
use crate::gateway::{Gateway, GatewayDiscovery, GatewayFuture, MappingRequest, Protocol};

/// How long SSDP discovery is allowed to run by default.
pub const DEFAULT_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

/// Upper bound for one SSDP response, so a chatty network cannot stretch the
/// overall discovery timeout.
const MAX_SINGLE_SEARCH_TIMEOUT: Duration = Duration::from_secs(2);

/// Discovers the UPnP gateway on the local network with `igd-next`.
#[derive(Clone, Debug)]
pub struct IgdDiscovery {
    timeout: Duration,
}

impl Default for IgdDiscovery {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_DISCOVERY_TIMEOUT,
        }
    }
}

impl IgdDiscovery {
    /// Creates a discovery handle with the default timeout.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Overrides the overall discovery timeout.
    ///
    /// A zero timeout is rejected by [`GatewayDiscovery::discover`]; it would
    /// make SSDP fail without sending a search.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The configured discovery timeout.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }
}

impl GatewayDiscovery for IgdDiscovery {
    fn discover(&self) -> GatewayFuture<'_, Arc<dyn Gateway>> {
        let timeout = self.timeout;
        Box::pin(async move {
            if timeout.is_zero() {
                return Err(GatewayError::Discovery(
                    "discovery timeout must be greater than zero".to_owned(),
                ));
            }

            let mut options = SearchOptions::default();
            options.timeout = Some(timeout);
            options.single_search_timeout = Some(timeout.min(MAX_SINGLE_SEARCH_TIMEOUT));

            let gateway = aio_tokio::search_gateway(options)
                .await
                .map_err(search_error)?;
            tracing::debug!(
                target: "gs_portmap",
                gateway = %gateway.addr,
                "discovered UPnP gateway"
            );
            Ok(Arc::new(IgdGateway { inner: gateway }) as Arc<dyn Gateway>)
        })
    }
}

/// Wrapper around an `igd-next` gateway.
struct IgdGateway {
    inner: AioGateway<Tokio>,
}

impl fmt::Debug for IgdGateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IgdGateway")
            .field("addr", &self.inner.addr)
            .finish()
    }
}

impl Gateway for IgdGateway {
    fn gateway_addr(&self) -> SocketAddr {
        self.inner.addr
    }

    fn external_ip(&self) -> GatewayFuture<'_, IpAddr> {
        Box::pin(async move {
            self.inner.get_external_ip().await.map_err(|err| match err {
                GetExternalIpError::ActionNotAuthorized => GatewayError::ActionNotAuthorized,
                GetExternalIpError::RequestError(err) => {
                    GatewayError::ExternalIp(request_error(err).to_string())
                }
            })
        })
    }

    fn add_mapping<'a>(&'a self, request: MappingRequest<'a>) -> GatewayFuture<'a, ()> {
        Box::pin(async move {
            self.inner
                .add_port(
                    to_igd_protocol(request.protocol),
                    request.external_port,
                    request.local_addr,
                    lease_seconds(request.lease),
                    request.description,
                )
                .await
                .map_err(add_port_error)
        })
    }

    fn remove_mapping(&self, protocol: Protocol, external_port: u16) -> GatewayFuture<'_, ()> {
        Box::pin(async move {
            self.inner
                .remove_port(to_igd_protocol(protocol), external_port)
                .await
                .map_err(remove_port_error)
        })
    }
}

const fn to_igd_protocol(protocol: Protocol) -> PortMappingProtocol {
    match protocol {
        Protocol::Udp => PortMappingProtocol::UDP,
        Protocol::Tcp => PortMappingProtocol::TCP,
    }
}

/// Converts a lease to the whole-second `u32` that UPnP expects.
///
/// Zero means permanent. The configuration rejects longer leases; `u32::MAX`
/// is a defensive saturation for callers that use the trait directly.
fn lease_seconds(lease: Duration) -> u32 {
    u32::try_from(lease.as_secs()).unwrap_or(u32::MAX)
}

fn search_error(err: SearchError) -> GatewayError {
    GatewayError::Discovery(err.to_string())
}

fn request_error(err: RequestError) -> GatewayError {
    match err {
        RequestError::ErrorCode(code, description) => classify_upnp_code(code, &description),
        other => GatewayError::Request(other.to_string()),
    }
}

fn add_port_error(err: AddPortError) -> GatewayError {
    match err {
        AddPortError::ActionNotAuthorized => GatewayError::ActionNotAuthorized,
        AddPortError::InternalPortZeroInvalid => GatewayError::InternalPortZeroInvalid,
        AddPortError::ExternalPortZeroInvalid => GatewayError::ExternalPortZeroInvalid,
        AddPortError::PortInUse => GatewayError::PortInUse,
        AddPortError::SamePortValuesRequired => GatewayError::SamePortValuesRequired,
        AddPortError::OnlyPermanentLeasesSupported => GatewayError::OnlyPermanentLeasesSupported,
        AddPortError::DescriptionTooLong => GatewayError::DescriptionTooLong,
        AddPortError::RequestError(err) => request_error(err),
    }
}

fn remove_port_error(err: RemovePortError) -> GatewayError {
    match err {
        RemovePortError::ActionNotAuthorized => GatewayError::ActionNotAuthorized,
        RemovePortError::NoSuchPortMapping => GatewayError::NoSuchMapping,
        RemovePortError::RequestError(err) => request_error(err),
    }
}

/// Maps a raw UPnP error code to a policy-relevant [`GatewayError`].
///
/// `igd-next` 0.18.0 maps 718 and 725 to typed `AddPortError` variants but
/// leaves 729 as `RequestError::ErrorCode`, so this function is the single
/// place that defines the code-level policy. Unknown codes are preserved
/// verbatim in [`GatewayError::Upnp`].
fn classify_upnp_code(code: u16, description: &str) -> GatewayError {
    match code {
        605 => GatewayError::DescriptionTooLong,
        606 => GatewayError::ActionNotAuthorized,
        714 => GatewayError::NoSuchMapping,
        718 => GatewayError::PortInUse,
        724 => GatewayError::SamePortValuesRequired,
        725 => GatewayError::OnlyPermanentLeasesSupported,
        728 => GatewayError::NoPortsAvailable,
        729 => GatewayError::ConflictWithOtherMechanisms,
        _ => GatewayError::Upnp {
            code,
            description: description.to_owned(),
        },
    }
}

/// Finds the local IPv4 address the operating system would use to reach
/// `remote`.
///
/// The socket is connected but sends nothing. This is the address to use as the
/// internal client in an `AddPortMapping` request: `0.0.0.0` is not a valid
/// internal client, and `127.0.0.1` is unreachable from a router.
///
/// # Errors
///
/// Returns an I/O error if no IPv4 socket can be bound or the route resolves to
/// an IPv6 local address.
pub async fn detect_local_ipv4(remote: SocketAddr) -> io::Result<Ipv4Addr> {
    if remote.is_ipv6() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "remote address must be IPv4",
        ));
    }
    let socket = tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.connect(remote).await?;
    match socket.local_addr()?.ip() {
        IpAddr::V4(local) => Ok(local),
        IpAddr::V6(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected an IPv4 local address",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upnp_codes_are_mapped_explicitly() {
        assert_eq!(
            classify_upnp_code(718, "ConflictInMappingEntry"),
            GatewayError::PortInUse
        );
        assert_eq!(
            classify_upnp_code(725, "OnlyPermanentLeasesSupported"),
            GatewayError::OnlyPermanentLeasesSupported
        );
        assert_eq!(
            classify_upnp_code(729, "ConflictWithOtherMechanisms"),
            GatewayError::ConflictWithOtherMechanisms
        );
        assert_eq!(
            classify_upnp_code(606, "Action not authorized"),
            GatewayError::ActionNotAuthorized
        );
        assert_eq!(
            classify_upnp_code(714, "NoSuchEntryInArray"),
            GatewayError::NoSuchMapping
        );
        assert_eq!(
            classify_upnp_code(728, "NoPortMapsAvailable"),
            GatewayError::NoPortsAvailable
        );
        assert_eq!(
            classify_upnp_code(724, "SamePortValuesRequired"),
            GatewayError::SamePortValuesRequired
        );
        assert_eq!(
            classify_upnp_code(605, "Description too long"),
            GatewayError::DescriptionTooLong
        );
        assert_eq!(
            classify_upnp_code(777, "router-specific"),
            GatewayError::Upnp {
                code: 777,
                description: "router-specific".to_owned(),
            }
        );
    }

    #[test]
    fn typed_add_port_errors_keep_their_meaning() {
        assert_eq!(
            add_port_error(AddPortError::PortInUse),
            GatewayError::PortInUse
        );
        assert_eq!(
            add_port_error(AddPortError::OnlyPermanentLeasesSupported),
            GatewayError::OnlyPermanentLeasesSupported
        );
        assert_eq!(
            add_port_error(AddPortError::RequestError(RequestError::ErrorCode(
                729,
                "ConflictWithOtherMechanisms".to_owned(),
            ))),
            GatewayError::ConflictWithOtherMechanisms
        );
        assert_eq!(
            add_port_error(AddPortError::ActionNotAuthorized),
            GatewayError::ActionNotAuthorized
        );
        assert_eq!(
            add_port_error(AddPortError::ExternalPortZeroInvalid),
            GatewayError::ExternalPortZeroInvalid
        );
        assert_eq!(
            add_port_error(AddPortError::InternalPortZeroInvalid),
            GatewayError::InternalPortZeroInvalid
        );
        assert_eq!(
            add_port_error(AddPortError::SamePortValuesRequired),
            GatewayError::SamePortValuesRequired
        );
        assert_eq!(
            add_port_error(AddPortError::DescriptionTooLong),
            GatewayError::DescriptionTooLong
        );
    }

    #[test]
    fn error_display_contains_the_upnp_code() {
        for (code, text) in [(718, "718"), (725, "725"), (729, "729"), (777, "777")] {
            let error = classify_upnp_code(code, "test");
            assert!(error.to_string().contains(text), "{error}");
        }
    }

    #[test]
    fn remove_port_errors_are_normalized() {
        assert_eq!(
            remove_port_error(RemovePortError::NoSuchPortMapping),
            GatewayError::NoSuchMapping
        );
        assert_eq!(
            remove_port_error(RemovePortError::ActionNotAuthorized),
            GatewayError::ActionNotAuthorized
        );
        assert_eq!(
            remove_port_error(RemovePortError::RequestError(RequestError::ErrorCode(
                729,
                "ConflictWithOtherMechanisms".to_owned(),
            ))),
            GatewayError::ConflictWithOtherMechanisms
        );
    }

    #[test]
    fn lease_is_converted_to_whole_seconds() {
        assert_eq!(lease_seconds(Duration::ZERO), 0);
        assert_eq!(lease_seconds(Duration::from_secs(1)), 1);
        assert_eq!(lease_seconds(Duration::from_secs(3600)), 3600);
        assert_eq!(
            lease_seconds(Duration::from_secs(u64::from(u32::MAX))),
            u32::MAX
        );
        assert_eq!(
            lease_seconds(Duration::from_secs(u64::from(u32::MAX) + 1)),
            u32::MAX
        );
    }

    #[test]
    fn protocol_conversion_uses_the_igd_names() {
        assert_eq!(to_igd_protocol(Protocol::Udp), PortMappingProtocol::UDP);
        assert_eq!(to_igd_protocol(Protocol::Tcp), PortMappingProtocol::TCP);
    }

    #[tokio::test]
    async fn detects_the_local_ipv4_address_towards_loopback() {
        let local = detect_local_ipv4("127.0.0.1:9".parse().unwrap())
            .await
            .unwrap();
        assert!(local.is_loopback(), "unexpected local address {local}");
    }

    #[tokio::test]
    async fn discovery_rejects_a_zero_timeout_without_touching_the_network() {
        let discovery = IgdDiscovery::new().with_timeout(Duration::ZERO);
        let error = discovery.discover().await.unwrap_err();
        assert!(
            matches!(error, GatewayError::Discovery(reason) if reason.contains("greater than zero"))
        );
    }
}
