#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

//! Shared mock gateway for the `gs-portmap` integration tests.
//!
//! Nothing here opens a socket or touches a router: every gateway operation is
//! scripted and recorded.

use std::collections::VecDeque;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use gs_portmap::{
    Gateway, GatewayDiscovery, GatewayError, GatewayFuture, MappingRequest, PortMapConfig, Protocol,
};

/// One recorded `AddPortMapping` attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedMapping {
    /// Protocol requested.
    pub protocol: Protocol,
    /// External port requested.
    pub external_port: u16,
    /// Internal client address requested.
    pub local_addr: SocketAddr,
    /// Requested lease; zero means permanent.
    pub lease: Duration,
    /// Description requested.
    pub description: String,
}

/// A scripted UPnP gateway.
#[derive(Debug)]
pub struct MockGateway {
    addr: SocketAddr,
    external_ip: Result<IpAddr, GatewayError>,
    add_results: Mutex<VecDeque<Result<(), GatewayError>>>,
    remove_results: Mutex<VecDeque<Result<(), GatewayError>>>,
    adds: Mutex<Vec<RecordedMapping>>,
    removes: Mutex<Vec<(Protocol, u16)>>,
    external_ip_calls: AtomicUsize,
}

impl MockGateway {
    /// Creates a gateway that reports `external_ip`.
    #[must_use]
    pub fn new(external_ip: Result<IpAddr, GatewayError>) -> Arc<Self> {
        Arc::new(Self {
            addr: SocketAddr::from(([192, 168, 1, 1], 5000)),
            external_ip,
            add_results: Mutex::new(VecDeque::new()),
            remove_results: Mutex::new(VecDeque::new()),
            adds: Mutex::new(Vec::new()),
            removes: Mutex::new(Vec::new()),
            external_ip_calls: AtomicUsize::new(0),
        })
    }

    /// Scripts the results of the next `add_mapping` calls. Once the script is
    /// empty, calls succeed.
    #[must_use]
    pub fn with_add_results(
        self: &Arc<Self>,
        results: impl IntoIterator<Item = Result<(), GatewayError>>,
    ) -> Arc<Self> {
        self.add_results.lock().unwrap().extend(results);
        Arc::clone(self)
    }

    /// Scripts the results of the next `remove_mapping` calls.
    #[must_use]
    pub fn with_remove_results(
        self: &Arc<Self>,
        results: impl IntoIterator<Item = Result<(), GatewayError>>,
    ) -> Arc<Self> {
        self.remove_results.lock().unwrap().extend(results);
        Arc::clone(self)
    }

    /// Every recorded `add_mapping` attempt, in order.
    #[must_use]
    pub fn adds(&self) -> Vec<RecordedMapping> {
        lock(&self.adds).clone()
    }

    /// Every recorded `remove_mapping` call, in order.
    #[must_use]
    pub fn remove_calls(&self) -> Vec<(Protocol, u16)> {
        lock(&self.removes).clone()
    }

    /// How many times `GetExternalIPAddress` was called.
    #[must_use]
    pub fn external_ip_calls(&self) -> usize {
        self.external_ip_calls.load(Ordering::SeqCst)
    }
}

impl Gateway for MockGateway {
    fn gateway_addr(&self) -> SocketAddr {
        self.addr
    }

    fn external_ip(&self) -> GatewayFuture<'_, IpAddr> {
        self.external_ip_calls.fetch_add(1, Ordering::SeqCst);
        let result = self.external_ip.clone();
        Box::pin(async move { result })
    }

    fn add_mapping<'a>(&'a self, request: MappingRequest<'a>) -> GatewayFuture<'a, ()> {
        lock(&self.adds).push(RecordedMapping {
            protocol: request.protocol,
            external_port: request.external_port,
            local_addr: request.local_addr,
            lease: request.lease,
            description: request.description.to_owned(),
        });
        let result = lock(&self.add_results).pop_front().unwrap_or(Ok(()));
        Box::pin(async move { result })
    }

    fn remove_mapping(&self, protocol: Protocol, external_port: u16) -> GatewayFuture<'_, ()> {
        lock(&self.removes).push((protocol, external_port));
        let result = lock(&self.remove_results).pop_front().unwrap_or(Ok(()));
        Box::pin(async move { result })
    }
}

/// A discovery implementation that returns one scripted result.
#[derive(Debug)]
pub struct MockDiscovery {
    result: Mutex<Option<Result<Arc<dyn Gateway>, GatewayError>>>,
    calls: AtomicUsize,
}

impl MockDiscovery {
    /// Discovers the supplied gateway.
    #[must_use]
    pub fn new(gateway: Arc<dyn Gateway>) -> Arc<Self> {
        Self::with_result(Ok(gateway))
    }

    /// Fails discovery with `error`.
    #[must_use]
    pub fn failing(error: GatewayError) -> Arc<Self> {
        Self::with_result(Err(error))
    }

    /// Uses a scripted result.
    #[must_use]
    pub fn with_result(result: Result<Arc<dyn Gateway>, GatewayError>) -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(Some(result)),
            calls: AtomicUsize::new(0),
        })
    }

    /// How many times discovery was called.
    #[must_use]
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl GatewayDiscovery for MockDiscovery {
    fn discover(&self) -> GatewayFuture<'_, Arc<dyn Gateway>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let result = lock(&self.result).take().unwrap_or_else(|| {
            Err(GatewayError::Discovery(
                "mock discovery called more than once".to_owned(),
            ))
        });
        Box::pin(async move { result })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A documentation-range address is deliberately not used here: it classifies
/// as private, and these tests need a public external address.
pub fn public_ip() -> IpAddr {
    "81.2.3.4".parse().unwrap()
}

/// The LAN address and tunnel port used by the tests.
pub fn lan(port: u16) -> SocketAddr {
    SocketAddr::from(([192, 168, 1, 50], port))
}

/// Standard test configuration: tunnel port 27050, 60 s lease, renew after 1 s.
pub fn config() -> PortMapConfig {
    config_with(60, 1)
}

/// Configuration with explicit lease and renewal intervals.
pub fn config_with(lease_secs: u64, renew_secs: u64) -> PortMapConfig {
    PortMapConfig::new(lan(27050), Duration::from_secs(lease_secs))
        .unwrap()
        .with_renew_at(Duration::from_secs(renew_secs))
        .unwrap()
}

/// Lets the renewal task run until it blocks again under paused time.
pub async fn settle() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

impl fmt::Display for RecordedMapping {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} <- {} lease={:?}",
            self.protocol.label(),
            self.external_port,
            self.local_addr,
            self.lease
        )
    }
}
