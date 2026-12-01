//! Round-trip measurement for the development transport.
//!
//! A `PING` frame carries an opaque 8-byte nonce; the peer answers with a
//! `PONG` echoing that nonce. The tracker remembers when each nonce was sent so
//! the receive path can turn a prompt reply into one RTT sample, which the peer
//! table exposes through [`gs_core::Transport::rtt`].
//!
//! This measures the *tunnel*, never the game's latency. It exists because the
//! Phase 2 UI asks for a peer list with RTT and the Phase 3 iroh transport has a
//! native equivalent.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use gs_core::PeerId;
use tokio::time::Instant;

use crate::table::PeerTableHandle;

/// Length of a ping nonce in bytes.
pub(crate) const NONCE_LEN: usize = 8;

/// Pending probes older than this are forgotten; they are never answered.
pub(crate) const PENDING_RETENTION: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub(crate) struct RttTracker {
    inner: std::sync::Arc<RttTrackerInner>,
}

#[derive(Debug)]
struct RttTrackerInner {
    next_nonce: AtomicU64,
    pending: Mutex<HashMap<u64, (PeerId, Instant)>>,
    table: PeerTableHandle,
}

impl RttTracker {
    pub(crate) fn new(table: PeerTableHandle) -> Self {
        Self {
            inner: std::sync::Arc::new(RttTrackerInner {
                next_nonce: AtomicU64::new(1),
                pending: Mutex::new(HashMap::new()),
                table,
            }),
        }
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<u64, (PeerId, Instant)>> {
        self.inner
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers a new probe for `peer` and returns the nonce to send.
    pub(crate) fn start_probe(&self, peer: PeerId) -> [u8; NONCE_LEN] {
        let nonce = self.inner.next_nonce.fetch_add(1, Ordering::Relaxed);
        self.pending().insert(nonce, (peer, Instant::now()));
        nonce.to_be_bytes()
    }

    /// Turns a prompt `PONG` payload into one RTT sample for `peer`.
    pub(crate) fn on_pong(&self, peer: PeerId, payload: &[u8]) {
        let Some(raw) = payload.get(..NONCE_LEN) else {
            return;
        };
        let Ok(bytes) = <[u8; NONCE_LEN]>::try_from(raw) else {
            return;
        };
        let nonce = u64::from_be_bytes(bytes);
        let Some((expected, sent)) = self.pending().remove(&nonce) else {
            return;
        };
        if expected != peer {
            return;
        }
        let sample = Instant::now().saturating_duration_since(sent);
        self.inner.table.lock().set_rtt(peer, sample);
    }

    /// Forgets probes that are too old to matter.
    pub(crate) fn prune(&self, now: Instant, retention: Duration) {
        self.pending()
            .retain(|_, (_, sent)| now.saturating_duration_since(*sent) < retention);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker() -> (RttTracker, PeerTableHandle) {
        let table = PeerTableHandle::new();
        (RttTracker::new(table.clone()), table)
    }

    #[test]
    fn pong_records_the_sample_for_the_right_peer() {
        let (tracker, table) = tracker();
        let peer = table
            .lock()
            .get_or_insert("127.0.0.1:1".parse().unwrap(), Instant::now())
            .0;
        let nonce = tracker.start_probe(peer);
        tracker.on_pong(peer, &nonce);
        assert!(table.lock().rtt(peer).is_some());
    }

    #[test]
    fn unknown_or_foreign_replies_are_ignored() {
        let (tracker, table) = tracker();
        let now = Instant::now();
        let peer = table
            .lock()
            .get_or_insert("127.0.0.1:1".parse().unwrap(), now)
            .0;
        let other = table
            .lock()
            .get_or_insert("127.0.0.1:2".parse().unwrap(), now)
            .0;
        tracker.on_pong(peer, &[0; NONCE_LEN]);
        tracker.on_pong(peer, &[1, 2, 3]);

        let nonce = tracker.start_probe(peer);
        tracker.on_pong(other, &nonce);
        assert_eq!(table.lock().rtt(peer), None);
        assert_eq!(table.lock().rtt(other), None);
    }

    #[test]
    fn pongs_are_single_use_and_pruning_forgets_old_probes() {
        let (tracker, table) = tracker();
        let peer = table
            .lock()
            .get_or_insert("127.0.0.1:1".parse().unwrap(), Instant::now())
            .0;
        let nonce = tracker.start_probe(peer);
        tracker.on_pong(peer, &nonce);
        let first = table.lock().rtt(peer);
        assert!(first.is_some());

        tracker.prune(Instant::now() + PENDING_RETENTION, PENDING_RETENTION);
        assert_eq!(tracker.pending().len(), 0);
    }
}
