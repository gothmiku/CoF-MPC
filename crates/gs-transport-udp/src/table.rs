//! Peer bookkeeping shared by the transport's receive, keepalive, and sweep tasks.
//!
//! All access is short and never holds the lock across an `.await`, so a
//! `std::sync::Mutex` is sufficient and keeps the hot path allocation-free.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use gs_core::PeerId;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy)]
struct PeerEntry {
    id: PeerId,
    last_seen: Instant,
    rtt: Option<Duration>,
}

/// Bidirectional map between peer ids and socket addresses.
#[derive(Debug, Default)]
pub(crate) struct PeerTable {
    next_raw: u64,
    by_addr: HashMap<SocketAddr, PeerEntry>,
    by_id: HashMap<PeerId, SocketAddr>,
}

/// Locked handle to a [`PeerTable`].
#[derive(Clone, Debug)]
pub(crate) struct PeerTableHandle {
    inner: Arc<Mutex<PeerTable>>,
}

impl PeerTableHandle {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(PeerTable::default())),
        }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, PeerTable> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl PeerTable {
    /// Returns the peer for `addr`, creating it (with a fresh id) if unknown.
    ///
    /// The `bool` is `true` when the peer was newly created, which means the
    /// caller must emit `PeerUp` before any datagram for it.
    pub(crate) fn get_or_insert(&mut self, addr: SocketAddr, now: Instant) -> (PeerId, bool) {
        if let Some(entry) = self.by_addr.get_mut(&addr) {
            entry.last_seen = now;
            return (entry.id, false);
        }
        self.next_raw = self.next_raw.saturating_add(1);
        let id = PeerId::new(self.next_raw);
        self.by_addr.insert(
            addr,
            PeerEntry {
                id,
                last_seen: now,
                rtt: None,
            },
        );
        self.by_id.insert(id, addr);
        (id, true)
    }

    /// Stores the latest round-trip sample for an active peer.
    pub(crate) fn set_rtt(&mut self, peer: PeerId, rtt: Duration) {
        if let Some(addr) = self.by_id.get(&peer)
            && let Some(entry) = self.by_addr.get_mut(addr)
        {
            entry.rtt = Some(rtt);
        }
    }

    /// Latest round-trip sample for an active peer, if one was measured.
    pub(crate) fn rtt(&self, peer: PeerId) -> Option<Duration> {
        let addr = self.by_id.get(&peer)?;
        self.by_addr.get(addr)?.rtt
    }

    /// Address for an active peer.
    pub(crate) fn addr(&self, peer: PeerId) -> Option<SocketAddr> {
        self.by_id.get(&peer).copied()
    }

    /// Removes the peer at `addr`, returning its id if it existed.
    pub(crate) fn remove_addr(&mut self, addr: SocketAddr) -> Option<PeerId> {
        let entry = self.by_addr.remove(&addr)?;
        self.by_id.remove(&entry.id);
        Some(entry.id)
    }

    /// Removes and returns every peer idle for at least `timeout`.
    pub(crate) fn expire(&mut self, now: Instant, timeout: Duration) -> Vec<PeerId> {
        let expired: Vec<SocketAddr> = self
            .by_addr
            .iter()
            .filter(|(_, entry)| now.saturating_duration_since(entry.last_seen) >= timeout)
            .map(|(addr, _)| *addr)
            .collect();
        expired
            .into_iter()
            .filter_map(|addr| self.remove_addr(addr))
            .collect()
    }

    /// Removes every peer and returns their ids.
    pub(crate) fn clear(&mut self) -> Vec<PeerId> {
        let ids: Vec<PeerId> = self.by_id.keys().copied().collect();
        self.by_addr.clear();
        self.by_id.clear();
        ids
    }

    /// All active peers and their addresses.
    pub(crate) fn peers(&self) -> Vec<(PeerId, SocketAddr)> {
        self.by_addr
            .iter()
            .map(|(addr, entry)| (entry.id, *addr))
            .collect()
    }

    /// Number of active peers.
    pub(crate) fn len(&self) -> usize {
        self.by_addr.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(last: u8) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, last], 1234))
    }

    #[test]
    fn assigns_stable_ids_and_reports_novelty() {
        let mut table = PeerTable::default();
        let now = Instant::now();
        let (first, is_new) = table.get_or_insert(addr(2), now);
        assert!(is_new);
        let (again, is_new) = table.get_or_insert(addr(2), now);
        assert!(!is_new);
        assert_eq!(first, again);
        let (other, is_new) = table.get_or_insert(addr(3), now);
        assert!(is_new);
        assert_ne!(first, other);
        assert_eq!(table.len(), 2);
    }

    #[test]
    fn expires_only_idle_peers() {
        let mut table = PeerTable::default();
        let start = Instant::now();
        let (idle, _) = table.get_or_insert(addr(2), start);
        let (busy, _) = table.get_or_insert(addr(3), start);
        let later = start + Duration::from_millis(100);
        table.get_or_insert(addr(3), later);
        let expired = table.expire(
            start + Duration::from_millis(250),
            Duration::from_millis(200),
        );
        assert_eq!(expired, vec![idle]);
        assert_eq!(table.addr(busy), Some(addr(3)));
        assert_eq!(table.addr(idle), None);
    }

    #[test]
    fn remove_and_clear_update_both_directions() {
        let mut table = PeerTable::default();
        let now = Instant::now();
        let (peer, _) = table.get_or_insert(addr(2), now);
        assert_eq!(table.remove_addr(addr(2)), Some(peer));
        assert_eq!(table.addr(peer), None);
        assert!(table.peers().is_empty());

        let (a, _) = table.get_or_insert(addr(2), now);
        let (b, _) = table.get_or_insert(addr(3), now);
        let mut cleared = table.clear();
        cleared.sort();
        assert_eq!(cleared, vec![a, b]);
        assert_eq!(table.len(), 0);
    }

    #[test]
    fn rtt_is_per_peer_and_cleared_with_the_peer() {
        let mut table = PeerTable::default();
        let now = Instant::now();
        let (peer, _) = table.get_or_insert(addr(2), now);
        let (other, _) = table.get_or_insert(addr(3), now);
        assert_eq!(table.rtt(peer), None);

        table.set_rtt(peer, Duration::from_millis(42));
        assert_eq!(table.rtt(peer), Some(Duration::from_millis(42)));
        assert_eq!(table.rtt(other), None);

        assert_eq!(table.remove_addr(addr(2)), Some(peer));
        assert_eq!(table.rtt(peer), None);
    }
}
