//! Concurrent fake-client traffic generator.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use gs_core::config::MAX_GOLDSRC_DATAGRAM_SIZE;
use tokio::net::UdpSocket;
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until, timeout};

use crate::error::TestkitError;

/// Correlation header prefixed to every generated datagram:
/// magic (`u16`), client id (`u16`), sequence number (`u32`), all little-endian.
pub const TRAFFIC_HEADER_LEN: usize = 8;

/// Smallest legal payload, which is exactly the correlation header.
pub const MIN_PAYLOAD_SIZE: usize = TRAFFIC_HEADER_LEN;

/// Largest legal payload, matching the GoldSrc datagram budget.
pub const MAX_PAYLOAD_SIZE: usize = MAX_GOLDSRC_DATAGRAM_SIZE;

/// Marker identifying traffic-generator payloads.
const MAGIC: u16 = 0xA55A;

/// Upper bound on fake clients per run.
const MAX_CLIENTS: usize = 256;

/// Replies are at most a GoldSrc datagram; a little slack avoids truncation.
const RECV_BUFFER_SIZE: usize = 2048;

/// How long a client keeps collecting late replies after it stops sending.
const DRAIN_WINDOW: Duration = Duration::from_millis(250);

/// When a client stops sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrafficLimit {
    /// Send exactly this many datagrams per client.
    PacketsPerClient(u64),
    /// Send at the configured rate for this long.
    Duration(Duration),
}

/// Configuration for one [`run_traffic`] call.
///
/// Construct with [`TrafficConfig::new`], which validates every field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrafficConfig {
    target: SocketAddr,
    clients: usize,
    packets_per_second_per_client: u32,
    payload_size: usize,
    limit: TrafficLimit,
}

impl TrafficConfig {
    /// Validates and builds a traffic configuration.
    pub fn new(
        target: SocketAddr,
        clients: usize,
        packets_per_second_per_client: u32,
        payload_size: usize,
        limit: TrafficLimit,
    ) -> Result<Self, TestkitError> {
        if target.ip().is_unspecified() || target.port() == 0 {
            return Err(TestkitError::InvalidTarget(target));
        }
        if clients == 0 {
            return Err(TestkitError::NoClients);
        }
        if clients > MAX_CLIENTS {
            return Err(TestkitError::TooManyClients {
                clients,
                max: MAX_CLIENTS,
            });
        }
        if packets_per_second_per_client == 0 {
            return Err(TestkitError::ZeroRate);
        }
        if !(MIN_PAYLOAD_SIZE..=MAX_PAYLOAD_SIZE).contains(&payload_size) {
            return Err(TestkitError::InvalidPayloadSize {
                size: payload_size,
                min: MIN_PAYLOAD_SIZE,
                max: MAX_PAYLOAD_SIZE,
            });
        }
        let empty_limit = match limit {
            TrafficLimit::PacketsPerClient(packets) => packets == 0,
            TrafficLimit::Duration(duration) => duration.is_zero(),
        };
        if empty_limit {
            return Err(TestkitError::EmptyLimit);
        }
        Ok(Self {
            target,
            clients,
            packets_per_second_per_client,
            payload_size,
            limit,
        })
    }

    /// Destination address of every fake client.
    #[must_use]
    pub fn target(&self) -> SocketAddr {
        self.target
    }

    /// Number of concurrent fake clients.
    #[must_use]
    pub fn clients(&self) -> usize {
        self.clients
    }

    /// Pacing rate of each individual client.
    #[must_use]
    pub fn packets_per_second_per_client(&self) -> u32 {
        self.packets_per_second_per_client
    }

    /// Total datagram size including [`TRAFFIC_HEADER_LEN`].
    #[must_use]
    pub fn payload_size(&self) -> usize {
        self.payload_size
    }

    /// Stop condition for each client.
    #[must_use]
    pub fn limit(&self) -> TrafficLimit {
        self.limit
    }
}

/// Outcome for one fake client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientReport {
    /// Zero-based client index, also embedded in every datagram it sent.
    pub client_id: u16,
    /// Ephemeral loopback address the client sent from.
    pub local_addr: SocketAddr,
    /// Datagrams successfully handed to the socket.
    pub sent: u64,
    /// Replies carrying this client's id.
    pub received: u64,
    /// Replies with the traffic magic but a different client id, or unparseable replies.
    pub foreign_received: u64,
    /// Wall time of the send phase, excluding the drain window.
    pub sending_elapsed: Duration,
}

/// Aggregated outcome of a traffic run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrafficReport {
    /// Longest per-client send phase, excluding drain time.
    pub elapsed: Duration,
    /// One entry per client, sorted by [`ClientReport::client_id`].
    pub clients: Vec<ClientReport>,
}

impl TrafficReport {
    /// Total datagrams sent by all clients.
    #[must_use]
    pub fn total_sent(&self) -> u64 {
        self.clients.iter().map(|client| client.sent).sum()
    }

    /// Total correctly correlated replies received by all clients.
    #[must_use]
    pub fn total_received(&self) -> u64 {
        self.clients.iter().map(|client| client.received).sum()
    }

    /// Replies that did not belong to the receiving client.
    #[must_use]
    pub fn total_foreign_received(&self) -> u64 {
        self.clients
            .iter()
            .map(|client| client.foreign_received)
            .sum()
    }

    /// Sent minus received; UDP may lose datagrams, so this is not necessarily an error.
    #[must_use]
    pub fn total_lost(&self) -> u64 {
        self.total_sent().saturating_sub(self.total_received())
    }

    /// Fraction of datagrams without a correlated reply, in `0.0..=1.0`.
    #[must_use]
    pub fn loss_ratio(&self) -> f64 {
        let sent = self.total_sent();
        if sent == 0 {
            0.0
        } else {
            self.total_lost() as f64 / sent as f64
        }
    }

    /// Measured aggregate send rate over [`TrafficReport::elapsed`].
    #[must_use]
    pub fn achieved_packets_per_second(&self) -> f64 {
        let seconds = self.elapsed.as_secs_f64();
        if seconds <= 0.0 {
            0.0
        } else {
            self.total_sent() as f64 / seconds
        }
    }
}

/// Runs `config.clients` concurrent fake clients and waits for all of them.
///
/// Each client binds its own `127.0.0.1:0` socket, so the receiving end sees a
/// distinct source tuple per client. Replies are correlated by the embedded
/// client id, which makes cross-talk visible via
/// [`TrafficReport::total_foreign_received`].
pub async fn run_traffic(config: &TrafficConfig) -> Result<TrafficReport, TestkitError> {
    let mut tasks = JoinSet::new();
    for index in 0..config.clients {
        let client_id = u16::try_from(index).map_err(|_| TestkitError::TooManyClients {
            clients: config.clients,
            max: MAX_CLIENTS,
        })?;
        let client_config = config.clone();
        tasks.spawn(async move { run_client(client_id, &client_config).await });
    }

    let mut clients = Vec::with_capacity(config.clients);
    while let Some(result) = tasks.join_next().await {
        clients.push(result??);
    }
    clients.sort_by_key(|client| client.client_id);
    let elapsed = clients
        .iter()
        .map(|client| client.sending_elapsed)
        .max()
        .unwrap_or_default();
    Ok(TrafficReport { elapsed, clients })
}

async fn run_client(client_id: u16, config: &TrafficConfig) -> Result<ClientReport, TestkitError> {
    let socket = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
    let local_addr = socket.local_addr()?;
    let period = Duration::from_secs_f64(1.0 / f64::from(config.packets_per_second_per_client));
    let mut ticker = interval(period);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

    let started = Instant::now();
    let deadline = match config.limit {
        TrafficLimit::Duration(duration) => Some(started + duration),
        TrafficLimit::PacketsPerClient(_) => None,
    };
    let budget = match config.limit {
        TrafficLimit::PacketsPerClient(packets) => Some(packets),
        TrafficLimit::Duration(_) => None,
    };
    let deadline_reached = async move {
        match deadline {
            Some(deadline) => sleep_until(deadline).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(deadline_reached);

    let mut send_buffer = vec![0_u8; config.payload_size];
    let mut recv_buffer = vec![0_u8; RECV_BUFFER_SIZE];
    let mut counters = Counters::default();

    loop {
        if budget.is_some_and(|budget| counters.sent >= budget) {
            break;
        }
        tokio::select! {
            _ = ticker.tick() => {
                write_payload(&mut send_buffer, client_id, counters.sequence);
                socket.send_to(&send_buffer, config.target).await?;
                counters.sent += 1;
                counters.sequence = counters.sequence.wrapping_add(1);
            }
            result = socket.recv_from(&mut recv_buffer) => {
                let (len, _from) = result?;
                counters.record_reply(&recv_buffer[..len], client_id);
            }
            () = &mut deadline_reached => break,
        }
    }

    let sending_elapsed = started.elapsed();

    // Collect replies that were still in flight when the send phase ended.
    let drain_until = Instant::now() + DRAIN_WINDOW;
    loop {
        let remaining = drain_until.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match timeout(remaining, socket.recv_from(&mut recv_buffer)).await {
            Ok(result) => {
                let (len, _from) = result?;
                counters.record_reply(&recv_buffer[..len], client_id);
            }
            Err(_) => break,
        }
    }

    Ok(ClientReport {
        client_id,
        local_addr,
        sent: counters.sent,
        received: counters.received,
        foreign_received: counters.foreign,
        sending_elapsed,
    })
}

#[derive(Debug, Default)]
struct Counters {
    sent: u64,
    received: u64,
    foreign: u64,
    sequence: u32,
}

impl Counters {
    fn record_reply(&mut self, datagram: &[u8], client_id: u16) {
        match parse_header(datagram) {
            Some(reply) if reply.client_id == client_id => self.received += 1,
            _ => self.foreign += 1,
        }
    }
}

struct ReplyHeader {
    client_id: u16,
}

fn parse_header(datagram: &[u8]) -> Option<ReplyHeader> {
    if datagram.len() < TRAFFIC_HEADER_LEN {
        return None;
    }
    let magic = u16::from_le_bytes([datagram[0], datagram[1]]);
    if magic != MAGIC {
        return None;
    }
    Some(ReplyHeader {
        client_id: u16::from_le_bytes([datagram[2], datagram[3]]),
    })
}

fn write_payload(buffer: &mut [u8], client_id: u16, sequence: u32) {
    buffer[0..2].copy_from_slice(&MAGIC.to_le_bytes());
    buffer[2..4].copy_from_slice(&client_id.to_le_bytes());
    buffer[4..8].copy_from_slice(&sequence.to_le_bytes());
    for (index, byte) in buffer[TRAFFIC_HEADER_LEN..].iter_mut().enumerate() {
        *byte = (sequence.wrapping_add(index as u32) & 0xFF) as u8;
    }
}
