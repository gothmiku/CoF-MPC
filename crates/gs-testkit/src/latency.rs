//! Latency bench: round-trip time through the full proxy path.
//!
//! The bench drives one client socket at a configured packet rate, embeds a
//! sequence number in every datagram, and timestamps it locally. Because the
//! fake server echoes the payload, a reply identifies its request without any
//! clock synchronization. The measured value is therefore the **round trip**
//! from the bench socket back to itself, including both proxies and the tunnel
//! transport.
//!
//! `examples/latency_bench.rs` wires up the real path:
//! bench -> client proxy -> UDP transport -> host proxy -> fake server and back.

use std::collections::HashMap;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use gs_core::config::MAX_GOLDSRC_DATAGRAM_SIZE;
use tokio::net::UdpSocket;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until, timeout};

use crate::error::TestkitError;

/// Benchmark payload header: magic (`u16`), reserved (`u16`), sequence (`u32`).
pub const LATENCY_HEADER_LEN: usize = 8;

/// Smallest accepted payload size.
pub const MIN_LATENCY_PAYLOAD: usize = LATENCY_HEADER_LEN;

/// Marker identifying bench payloads.
const BENCH_MAGIC: u16 = 0xB3C4;

/// How long late replies are still collected after the send phase.
pub const DEFAULT_DRAIN_WINDOW: Duration = Duration::from_millis(500);

/// Bench settings.
///
/// One bench socket sends and receives; `packets_per_second` is the total rate,
/// not a per-client rate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatencyBenchConfig {
    target: SocketAddr,
    packets_per_second: u32,
    duration: Duration,
    payload_size: usize,
    drain_window: Duration,
}

impl LatencyBenchConfig {
    /// Validates and builds a bench configuration.
    pub fn new(
        target: SocketAddr,
        packets_per_second: u32,
        duration: Duration,
        payload_size: usize,
    ) -> Result<Self, TestkitError> {
        if target.ip().is_unspecified() || target.port() == 0 {
            return Err(TestkitError::InvalidTarget(target));
        }
        if packets_per_second == 0 {
            return Err(TestkitError::ZeroRate);
        }
        if duration.is_zero() {
            return Err(TestkitError::EmptyLimit);
        }
        if !(MIN_LATENCY_PAYLOAD..=MAX_GOLDSRC_DATAGRAM_SIZE).contains(&payload_size) {
            return Err(TestkitError::InvalidPayloadSize {
                size: payload_size,
                min: MIN_LATENCY_PAYLOAD,
                max: MAX_GOLDSRC_DATAGRAM_SIZE,
            });
        }
        Ok(Self {
            target,
            packets_per_second,
            duration,
            payload_size,
            drain_window: DEFAULT_DRAIN_WINDOW,
        })
    }

    /// Overrides how long late replies are collected after the send phase.
    pub fn with_drain_window(mut self, drain_window: Duration) -> Result<Self, TestkitError> {
        if drain_window.is_zero() {
            return Err(TestkitError::ZeroDrainWindow);
        }
        self.drain_window = drain_window;
        Ok(self)
    }

    /// Destination address (usually the client proxy's loopback listener).
    #[must_use]
    pub fn target(&self) -> SocketAddr {
        self.target
    }

    /// Total datagrams per second.
    #[must_use]
    pub fn packets_per_second(&self) -> u32 {
        self.packets_per_second
    }

    /// How long the send phase runs.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// Datagram size, including [`LATENCY_HEADER_LEN`].
    #[must_use]
    pub fn payload_size(&self) -> usize {
        self.payload_size
    }

    /// Drain window for replies still in flight when the send phase ends.
    #[must_use]
    pub fn drain_window(&self) -> Duration {
        self.drain_window
    }
}

/// Measured outcome of one bench run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatencyReport {
    /// Datagrams handed to the socket.
    pub sent: u64,
    /// Echoed datagrams whose sequence number matched a request.
    pub received: u64,
    /// Wall time of the send phase, excluding the drain window.
    pub elapsed: Duration,
    /// Fastest round trip observed, or zero when nothing came back.
    pub rtt_min: Duration,
    /// Median round trip (nearest rank).
    pub rtt_p50: Duration,
    /// 95th percentile round trip (nearest rank).
    pub rtt_p95: Duration,
    /// 99th percentile round trip (nearest rank).
    pub rtt_p99: Duration,
    /// Slowest round trip observed, or zero when nothing came back.
    pub rtt_max: Duration,
}

impl LatencyReport {
    /// Datagrams without a correlated reply.
    #[must_use]
    pub fn lost(&self) -> u64 {
        self.sent.saturating_sub(self.received)
    }

    /// Fraction of datagrams without a correlated reply, in `0.0..=1.0`.
    #[must_use]
    pub fn loss_ratio(&self) -> f64 {
        if self.sent == 0 {
            0.0
        } else {
            self.lost() as f64 / self.sent as f64
        }
    }

    /// Measured send rate over [`LatencyReport::elapsed`].
    #[must_use]
    pub fn achieved_packets_per_second(&self) -> f64 {
        let seconds = self.elapsed.as_secs_f64();
        if seconds <= 0.0 {
            0.0
        } else {
            self.sent as f64 / seconds
        }
    }
}

impl fmt::Display for LatencyReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "latency bench: sent={} received={} lost={} loss={:.4}% elapsed={:.3}s achieved={:.2} pps",
            self.sent,
            self.received,
            self.lost(),
            self.loss_ratio() * 100.0,
            self.elapsed.as_secs_f64(),
            self.achieved_packets_per_second()
        )?;
        write!(
            f,
            "rtt ms: min={:.3} p50={:.3} p95={:.3} p99={:.3} max={:.3}",
            self.rtt_min.as_secs_f64() * 1000.0,
            self.rtt_p50.as_secs_f64() * 1000.0,
            self.rtt_p95.as_secs_f64() * 1000.0,
            self.rtt_p99.as_secs_f64() * 1000.0,
            self.rtt_max.as_secs_f64() * 1000.0
        )
    }
}

/// Runs one latency measurement at `config.packets_per_second`.
///
/// The interval uses `MissedTickBehavior::Burst`, so a coarse OS timer catches
/// up and the long-run rate still matches the configured rate. `elapsed` and
/// `achieved_packets_per_second` report what actually happened.
pub async fn run_latency_bench(config: &LatencyBenchConfig) -> Result<LatencyReport, TestkitError> {
    let socket = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
    socket.connect(config.target).await?;

    let period = Duration::from_secs_f64(1.0 / f64::from(config.packets_per_second));
    let mut ticker = interval(period);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Burst);
    ticker.tick().await; // interval's first tick fires immediately

    let mut send_buffer = vec![0_u8; config.payload_size];
    let mut recv_buffer = vec![0_u8; MAX_GOLDSRC_DATAGRAM_SIZE];
    let mut pending: HashMap<u32, Instant> = HashMap::new();
    let mut rtts_nanos: Vec<u64> = Vec::new();
    let mut sent: u64 = 0;
    let mut received: u64 = 0;

    let started = Instant::now();
    let deadline = started + config.duration;
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                if Instant::now() >= deadline {
                    break;
                }
                let sequence = sent as u32;
                write_payload(&mut send_buffer, sequence);
                pending.insert(sequence, Instant::now());
                socket.send(&send_buffer).await?;
                sent += 1;
            }
            result = socket.recv(&mut recv_buffer) => {
                let len = result?;
                record_reply(&recv_buffer[..len], &mut pending, &mut rtts_nanos, &mut received);
            }
            _ = sleep_until(deadline) => break,
        }
    }
    let elapsed = started.elapsed();

    let drain_until = Instant::now() + config.drain_window;
    loop {
        let remaining = drain_until.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match timeout(remaining, socket.recv(&mut recv_buffer)).await {
            Ok(Ok(len)) => {
                record_reply(
                    &recv_buffer[..len],
                    &mut pending,
                    &mut rtts_nanos,
                    &mut received,
                );
            }
            Ok(Err(error)) => return Err(error.into()),
            Err(_) => break,
        }
    }

    rtts_nanos.sort_unstable();
    Ok(LatencyReport {
        sent,
        received,
        elapsed,
        rtt_min: duration_from_nanos(rtts_nanos.first().copied().unwrap_or(0)),
        rtt_p50: duration_from_nanos(percentile_nanos(&rtts_nanos, 50)),
        rtt_p95: duration_from_nanos(percentile_nanos(&rtts_nanos, 95)),
        rtt_p99: duration_from_nanos(percentile_nanos(&rtts_nanos, 99)),
        rtt_max: duration_from_nanos(rtts_nanos.last().copied().unwrap_or(0)),
    })
}

fn record_reply(
    datagram: &[u8],
    pending: &mut HashMap<u32, Instant>,
    rtts_nanos: &mut Vec<u64>,
    received: &mut u64,
) {
    if let Some(sequence) = parse_sequence(datagram)
        && let Some(sent_at) = pending.remove(&sequence)
    {
        let rtt = Instant::now().saturating_duration_since(sent_at);
        rtts_nanos.push(u64::try_from(rtt.as_nanos()).unwrap_or(u64::MAX));
        *received += 1;
    }
}

/// Nearest-rank percentile over ascending `nanos`; zero for an empty sample.
fn percentile_nanos(sorted: &[u64], percentile: u32) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (sorted.len() as u128 * u128::from(percentile)).div_ceil(100);
    let index = usize::try_from(rank.saturating_sub(1))
        .unwrap_or(0)
        .min(sorted.len() - 1);
    sorted[index]
}

fn duration_from_nanos(nanos: u64) -> Duration {
    Duration::from_nanos(nanos)
}

fn write_payload(buffer: &mut [u8], sequence: u32) {
    buffer[0..2].copy_from_slice(&BENCH_MAGIC.to_le_bytes());
    buffer[2..4].copy_from_slice(&0_u16.to_le_bytes());
    buffer[4..8].copy_from_slice(&sequence.to_le_bytes());
    for (index, byte) in buffer[LATENCY_HEADER_LEN..].iter_mut().enumerate() {
        *byte = (sequence.wrapping_add(index as u32) & 0xFF) as u8;
    }
}

fn parse_sequence(datagram: &[u8]) -> Option<u32> {
    if datagram.len() < LATENCY_HEADER_LEN {
        return None;
    }
    let magic = u16::from_le_bytes([datagram[0], datagram[1]]);
    if magic != BENCH_MAGIC {
        return None;
    }
    Some(u32::from_le_bytes([
        datagram[4],
        datagram[5],
        datagram[6],
        datagram[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FakeGameServer, FakeServerConfig};

    #[test]
    fn config_validates_every_field() {
        let target = SocketAddr::from((Ipv4Addr::LOCALHOST, 27016));
        assert!(LatencyBenchConfig::new(target, 0, Duration::from_secs(1), 64).is_err());
        assert!(LatencyBenchConfig::new(target, 1000, Duration::ZERO, 64).is_err());
        assert!(LatencyBenchConfig::new(target, 1000, Duration::from_secs(1), 7).is_err());
        assert!(LatencyBenchConfig::new(target, 1000, Duration::from_secs(1), 1401).is_err());
        assert!(
            LatencyBenchConfig::new(
                "0.0.0.0:27016".parse().unwrap(),
                1000,
                Duration::from_secs(1),
                64
            )
            .is_err()
        );

        let config = LatencyBenchConfig::new(target, 1000, Duration::from_secs(1), 64).unwrap();
        assert_eq!(config.target(), target);
        assert_eq!(config.packets_per_second(), 1000);
        assert_eq!(config.payload_size(), 64);
        assert_eq!(config.drain_window(), DEFAULT_DRAIN_WINDOW);
        assert!(config.clone().with_drain_window(Duration::ZERO).is_err());
        assert_eq!(
            config
                .with_drain_window(Duration::from_millis(10))
                .unwrap()
                .drain_window(),
            Duration::from_millis(10)
        );
    }

    #[test]
    fn percentile_uses_nearest_rank() {
        let samples: Vec<u64> = (1..=100).collect();
        assert_eq!(percentile_nanos(&[], 50), 0);
        assert_eq!(percentile_nanos(&[7], 99), 7);
        assert_eq!(percentile_nanos(&samples, 50), 50);
        assert_eq!(percentile_nanos(&samples, 95), 95);
        assert_eq!(percentile_nanos(&samples, 99), 99);
        assert_eq!(percentile_nanos(&samples, 100), 100);
    }

    #[test]
    fn payload_round_trips_the_sequence() {
        let mut buffer = vec![0_u8; 64];
        write_payload(&mut buffer, 42);
        assert_eq!(parse_sequence(&buffer), Some(42));
        assert_eq!(parse_sequence(&buffer[..7]), None);

        let mut corrupted = buffer.clone();
        corrupted[0] ^= 0xFF;
        assert_eq!(parse_sequence(&corrupted), None);
    }

    #[tokio::test]
    async fn measures_echo_round_trips() {
        let server = FakeGameServer::start(FakeServerConfig::new())
            .await
            .expect("fake server should start");
        let config =
            LatencyBenchConfig::new(server.local_addr(), 200, Duration::from_millis(300), 64)
                .expect("config should validate")
                .with_drain_window(Duration::from_millis(200))
                .expect("drain window should validate");

        let report = run_latency_bench(&config).await.expect("bench should run");
        assert!(report.sent > 0, "nothing was sent");
        assert!(report.received > 0, "no echo came back");
        assert_eq!(
            report.sent, report.received,
            "loopback echo should not lose"
        );
        assert!(report.loss_ratio() < 0.1);
        assert!(report.rtt_p50 <= report.rtt_p99);
        assert!(report.rtt_p99 <= report.rtt_max);
        assert!(report.achieved_packets_per_second() > 0.0);
        assert!(report.to_string().contains("rtt ms:"));
        server.shutdown().await;
    }
}
