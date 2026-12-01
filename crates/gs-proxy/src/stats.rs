//! Proxy statistics.
//!
//! The proxy records one set of counters per direction (game to tunnel and
//! tunnel to game) plus a fixed size histogram. `--stats` in the CLI only needs
//! [`StatsReporter::spawn`]; this module is a library feature so tests and the
//! future engine can use the same numbers without printing them.
//!
//! Counters are plain atomics: they are diagnostic state, not routing state, so
//! they do not violate the "one owner for peer state" rule.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

/// Number of fixed histogram buckets.
pub const HISTOGRAM_BUCKETS: usize = 6;

/// Fixed datagram size buckets used by `--stats`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SizeBucket {
    /// 0 to 128 bytes inclusive.
    UpTo128,
    /// 129 to 512 bytes inclusive.
    UpTo512,
    /// 513 to 1024 bytes inclusive.
    UpTo1024,
    /// 1025 to 1200 bytes inclusive.
    UpTo1200,
    /// 1201 to 1400 bytes inclusive.
    UpTo1400,
    /// Larger than 1400 bytes.
    Over1400,
}

impl SizeBucket {
    /// Every bucket in ascending order.
    pub const ALL: [Self; HISTOGRAM_BUCKETS] = [
        Self::UpTo128,
        Self::UpTo512,
        Self::UpTo1024,
        Self::UpTo1200,
        Self::UpTo1400,
        Self::Over1400,
    ];

    /// Bucket for a datagram of `size` bytes.
    #[must_use]
    pub const fn of(size: usize) -> Self {
        if size <= 128 {
            Self::UpTo128
        } else if size <= 512 {
            Self::UpTo512
        } else if size <= 1024 {
            Self::UpTo1024
        } else if size <= 1200 {
            Self::UpTo1200
        } else if size <= 1400 {
            Self::UpTo1400
        } else {
            Self::Over1400
        }
    }

    /// Index into the histogram array.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::UpTo128 => 0,
            Self::UpTo512 => 1,
            Self::UpTo1024 => 2,
            Self::UpTo1200 => 3,
            Self::UpTo1400 => 4,
            Self::Over1400 => 5,
        }
    }

    /// Human-readable range, matching the documented `--stats` buckets.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::UpTo128 => "0-128",
            Self::UpTo512 => "129-512",
            Self::UpTo1024 => "513-1024",
            Self::UpTo1200 => "1025-1200",
            Self::UpTo1400 => "1201-1400",
            Self::Over1400 => ">1400",
        }
    }
}

/// Direction of a datagram through the proxy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// From the local game to the tunnel.
    GameToTunnel,
    /// From the tunnel to the local game.
    TunnelToGame,
}

impl Direction {
    /// Both directions.
    pub const ALL: [Self; 2] = [Self::GameToTunnel, Self::TunnelToGame];

    const fn index(self) -> usize {
        match self {
            Self::GameToTunnel => 0,
            Self::TunnelToGame => 1,
        }
    }

    /// Short label used in the stats line.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::GameToTunnel => "game->tunnel",
            Self::TunnelToGame => "tunnel->game",
        }
    }
}

#[derive(Debug, Default)]
struct DirectionCounters {
    packets: AtomicU64,
    bytes: AtomicU64,
    max_size: AtomicUsize,
    histogram: [AtomicU64; HISTOGRAM_BUCKETS],
    oversize_dropped: AtomicU64,
    oversize_logged: [AtomicBool; HISTOGRAM_BUCKETS],
}

impl DirectionCounters {
    fn record(&self, size: usize) {
        self.packets.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(size as u64, Ordering::Relaxed);
        self.max_size.fetch_max(size, Ordering::Relaxed);
        let bucket = SizeBucket::of(size).index();
        self.histogram[bucket].fetch_add(1, Ordering::Relaxed);
    }

    /// Records a dropped oversized datagram; returns `true` the first time a
    /// datagram of this bucket is seen, which is when the caller should log.
    fn record_oversize(&self, size: usize) -> bool {
        self.oversize_dropped.fetch_add(1, Ordering::Relaxed);
        let bucket = SizeBucket::of(size).index();
        !self.oversize_logged[bucket].swap(true, Ordering::Relaxed)
    }

    fn snapshot(&self) -> DirectionSnapshot {
        let mut histogram = [0_u64; HISTOGRAM_BUCKETS];
        for (slot, counter) in histogram.iter_mut().zip(&self.histogram) {
            *slot = counter.load(Ordering::Relaxed);
        }
        DirectionSnapshot {
            packets: self.packets.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
            max_datagram_size: self.max_size.load(Ordering::Relaxed),
            histogram,
            oversize_dropped: self.oversize_dropped.load(Ordering::Relaxed),
        }
    }
}

/// Per-direction counters for one proxy instance.
#[derive(Debug, Default)]
pub struct Stats {
    directions: [DirectionCounters; 2],
    active_peers: AtomicU64,
    peers_closed: AtomicU64,
}

impl Stats {
    /// Creates empty statistics.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn counters(&self, direction: Direction) -> &DirectionCounters {
        &self.directions[direction.index()]
    }

    /// Records one datagram that was received in `direction`.
    pub fn record_datagram(&self, direction: Direction, size: usize) {
        self.counters(direction).record(size);
    }

    /// Records one datagram dropped because it exceeded the transport maximum.
    ///
    /// Returns `true` the first time an oversized datagram in this size bucket
    /// is seen, so the caller can log once per bucket instead of per packet.
    pub fn record_oversize(&self, direction: Direction, size: usize) -> bool {
        self.counters(direction).record_oversize(size)
    }

    /// Sets the number of active tunnel peers.
    pub fn set_active_peers(&self, peers: usize) {
        self.active_peers
            .store(u64::try_from(peers).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    /// Increments the number of peers that were torn down.
    pub fn record_peer_closed(&self) {
        self.peers_closed.fetch_add(1, Ordering::Relaxed);
    }

    /// Consistent-enough copy of the counters for printing or asserting.
    #[must_use]
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            game_to_tunnel: self.counters(Direction::GameToTunnel).snapshot(),
            tunnel_to_game: self.counters(Direction::TunnelToGame).snapshot(),
            active_peers: self.active_peers.load(Ordering::Relaxed),
            peers_closed: self.peers_closed.load(Ordering::Relaxed),
        }
    }
}

/// One direction at the time of a snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirectionSnapshot {
    /// Datagrams observed in this direction.
    pub packets: u64,
    /// Total payload bytes observed in this direction.
    pub bytes: u64,
    /// Largest datagram observed in this direction.
    pub max_datagram_size: usize,
    /// Counts per [`SizeBucket`], indexed by [`SizeBucket::index`].
    pub histogram: [u64; HISTOGRAM_BUCKETS],
    /// Datagrams dropped because they exceeded the transport maximum.
    pub oversize_dropped: u64,
}

impl DirectionSnapshot {
    /// Count for one bucket.
    #[must_use]
    pub fn bucket(&self, bucket: SizeBucket) -> u64 {
        self.histogram[bucket.index()]
    }
}

/// All counters at one instant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatsSnapshot {
    /// Traffic from the local game into the tunnel.
    pub game_to_tunnel: DirectionSnapshot,
    /// Traffic from the tunnel to the local game.
    pub tunnel_to_game: DirectionSnapshot,
    /// Tunnel peers with an upstream socket right now.
    pub active_peers: u64,
    /// Tunnel peers torn down since start.
    pub peers_closed: u64,
}

impl fmt::Display for StatsSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (direction, snapshot) in [
            (Direction::GameToTunnel, &self.game_to_tunnel),
            (Direction::TunnelToGame, &self.tunnel_to_game),
        ] {
            write!(
                f,
                "{} pkts={} bytes={} max={} oversize_dropped={} hist=",
                direction.label(),
                snapshot.packets,
                snapshot.bytes,
                snapshot.max_datagram_size,
                snapshot.oversize_dropped
            )?;
            for (index, bucket) in SizeBucket::ALL.into_iter().enumerate() {
                if index > 0 {
                    f.write_str(",")?;
                }
                write!(f, "{}:{}", bucket.label(), snapshot.bucket(bucket))?;
            }
            f.write_str("\n")?;
        }
        write!(
            f,
            "peers active={} closed={}",
            self.active_peers, self.peers_closed
        )
    }
}

/// Periodically logs [`StatsSnapshot`] at `info` level (the `--stats` feature).
///
/// The task stops when the reporter is dropped.
#[derive(Debug)]
pub struct StatsReporter {
    task: JoinHandle<()>,
}

impl StatsReporter {
    /// Starts a reporter logging every `interval` (clamped to at least 1 ms).
    #[must_use]
    pub fn spawn(stats: Arc<Stats>, interval: Duration) -> Self {
        let period = interval.max(Duration::from_millis(1));
        let task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(period);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
            // The first tick completes immediately; skip it so the first line is
            // printed one full interval after startup.
            ticker.tick().await;
            loop {
                ticker.tick().await;
                tracing::info!(target: "gs_proxy::stats", "{}", stats.snapshot());
            }
        });
        Self { task }
    }
}

impl Drop for StatsReporter {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_boundaries_are_inclusive() {
        let cases = [
            (0, SizeBucket::UpTo128),
            (128, SizeBucket::UpTo128),
            (129, SizeBucket::UpTo512),
            (512, SizeBucket::UpTo512),
            (513, SizeBucket::UpTo1024),
            (1024, SizeBucket::UpTo1024),
            (1025, SizeBucket::UpTo1200),
            (1200, SizeBucket::UpTo1200),
            (1201, SizeBucket::UpTo1400),
            (1400, SizeBucket::UpTo1400),
            (1401, SizeBucket::Over1400),
            (65_507, SizeBucket::Over1400),
        ];
        for (size, expected) in cases {
            assert_eq!(SizeBucket::of(size), expected, "size {size}");
        }
        for bucket in SizeBucket::ALL {
            assert_eq!(SizeBucket::ALL[bucket.index()], bucket);
        }
    }

    #[test]
    fn records_counts_bytes_max_and_histogram_per_direction() {
        let stats = Stats::new();
        stats.record_datagram(Direction::GameToTunnel, 64);
        stats.record_datagram(Direction::GameToTunnel, 1300);
        stats.record_datagram(Direction::TunnelToGame, 20);

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.game_to_tunnel.packets, 2);
        assert_eq!(snapshot.game_to_tunnel.bytes, 1364);
        assert_eq!(snapshot.game_to_tunnel.max_datagram_size, 1300);
        assert_eq!(snapshot.game_to_tunnel.bucket(SizeBucket::UpTo128), 1);
        assert_eq!(snapshot.game_to_tunnel.bucket(SizeBucket::UpTo1400), 1);

        assert_eq!(snapshot.tunnel_to_game.packets, 1);
        assert_eq!(snapshot.tunnel_to_game.bytes, 20);
        assert_eq!(snapshot.tunnel_to_game.max_datagram_size, 20);
    }

    #[test]
    fn oversize_is_reported_once_per_bucket() {
        let stats = Stats::new();
        assert!(stats.record_oversize(Direction::GameToTunnel, 1500));
        assert!(!stats.record_oversize(Direction::GameToTunnel, 1600));
        assert!(!stats.record_oversize(Direction::GameToTunnel, 9000));
        assert_eq!(stats.snapshot().game_to_tunnel.oversize_dropped, 3);
        assert!(stats.record_oversize(Direction::TunnelToGame, 200));
        assert!(!stats.record_oversize(Direction::TunnelToGame, 300));
    }

    #[test]
    fn peer_counters_are_tracked() {
        let stats = Stats::new();
        stats.set_active_peers(4);
        stats.record_peer_closed();
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.active_peers, 4);
        assert_eq!(snapshot.peers_closed, 1);
    }

    #[test]
    fn snapshot_display_contains_all_buckets_and_totals() {
        let stats = Stats::new();
        stats.record_datagram(Direction::GameToTunnel, 64);
        stats.record_datagram(Direction::TunnelToGame, 2000);
        stats.set_active_peers(2);
        let text = stats.snapshot().to_string();

        assert!(text.contains("game->tunnel pkts=1 bytes=64 max=64"));
        assert!(text.contains("tunnel->game pkts=1 bytes=2000 max=2000"));
        assert!(text.contains("0-128:1"));
        assert!(text.contains(">1400:1"));
        assert!(text.contains("peers active=2 closed=0"));
    }
}
