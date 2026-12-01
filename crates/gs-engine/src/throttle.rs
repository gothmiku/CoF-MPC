//! Snapshot emission throttling.
//!
//! The UI is on the other side of a process boundary, so the engine never
//! streams per-packet updates. Periodic refreshes happen at most once per
//! interval; genuine state changes are emitted immediately so the panels do not
//! lag a second behind a button press.

use std::time::Duration;

use tokio::time::Instant;

/// Decides when a snapshot may be sent.
#[derive(Debug)]
pub struct SnapshotThrottle {
    interval: Duration,
    last: Option<Instant>,
}

impl SnapshotThrottle {
    /// Creates a throttle with the given minimum interval (clamped to 1 ms).
    #[must_use]
    pub fn new(interval: Duration) -> Self {
        Self {
            interval: interval.max(Duration::from_millis(1)),
            last: None,
        }
    }

    /// Minimum interval between periodic emissions.
    #[must_use]
    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Returns `true` when the caller should emit now.
    ///
    /// `urgent` bypasses the interval; it is for session state changes.
    pub fn should_emit(&mut self, now: Instant, urgent: bool) -> bool {
        let due = urgent
            || match self.last {
                None => true,
                Some(last) => now.saturating_duration_since(last) >= self.interval,
            };
        if due {
            self.last = Some(now);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_snapshot_is_immediate() {
        let mut throttle = SnapshotThrottle::new(Duration::from_secs(1));
        let now = Instant::now();
        assert!(throttle.should_emit(now, false));
        assert!(!throttle.should_emit(now + Duration::from_millis(999), false));
        assert!(throttle.should_emit(now + Duration::from_secs(1), false));
    }

    #[test]
    fn urgent_snapshots_bypass_the_interval() {
        let mut throttle = SnapshotThrottle::new(Duration::from_secs(1));
        let now = Instant::now();
        assert!(throttle.should_emit(now, false));
        assert!(throttle.should_emit(now + Duration::from_millis(1), true));
        // The urgent emit also resets the window.
        assert!(!throttle.should_emit(now + Duration::from_millis(900), false));
    }

    #[test]
    fn zero_interval_is_clamped() {
        let mut throttle = SnapshotThrottle::new(Duration::ZERO);
        assert_eq!(throttle.interval(), Duration::from_millis(1));
        let now = Instant::now();
        assert!(throttle.should_emit(now, false));
        assert!(!throttle.should_emit(now, false));
        assert!(throttle.should_emit(now + Duration::from_millis(1), false));
    }
}
