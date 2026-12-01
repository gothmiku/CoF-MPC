//! Tunnel-layer fragmentation for datagrams above iroh's live QUIC budget.
//!
//! iroh does not guarantee a fixed datagram size: `max_datagram_size` changes
//! with the path-MTU estimate, which moves when a connection migrates from the
//! relay to a direct path. Rather than tracking that on every packet, the
//! transport carries an envelope:
//!
//! * one unfragmented datagram: `0x00 || payload`
//! * one fragment: `0x01 || packet_id(u32 LE) || index(u16 LE) ||
//!   count(u16 LE) || total_len(u32 LE) || chunk`
//!
//! Losing a fragment loses one application datagram, which is exactly what
//! GoldSrc already tolerates; a reliable stream would head-of-line block the
//! whole tunnel behind one loss.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use gs_core::PeerId;

use crate::config::MAX_FRAGMENTS;

/// Envelope kind for a datagram that fits in one QUIC datagram.
pub(crate) const KIND_UNFRAGMENTED: u8 = 0;
/// Envelope kind for one fragment.
pub(crate) const KIND_FRAGMENT: u8 = 1;
/// Bytes of a fragment envelope before its chunk.
pub(crate) const FRAGMENT_HEADER_LEN: usize = 13;

/// Wraps a payload that fits in the live datagram budget.
pub(crate) fn frame_unfragmented(payload: &[u8]) -> Bytes {
    let mut out = Vec::with_capacity(payload.len() + 1);
    out.push(KIND_UNFRAGMENTED);
    out.extend_from_slice(payload);
    Bytes::from(out)
}

/// One parsed fragment header.
struct Fragment<'a> {
    packet_id: u32,
    index: u16,
    count: u16,
    total_len: u32,
    chunk: &'a [u8],
}

fn parse_fragment(bytes: &[u8]) -> Option<Fragment<'_>> {
    if bytes.len() <= FRAGMENT_HEADER_LEN {
        return None;
    }
    let packet_id = u32::from_le_bytes(bytes[1..5].try_into().ok()?);
    let index = u16::from_le_bytes(bytes[5..7].try_into().ok()?);
    let count = u16::from_le_bytes(bytes[7..9].try_into().ok()?);
    let total_len = u32::from_le_bytes(bytes[9..13].try_into().ok()?);
    let chunk = &bytes[FRAGMENT_HEADER_LEN..];
    if !(2..=MAX_FRAGMENTS).contains(&count) || index >= count {
        return None;
    }
    if total_len == 0 || total_len as usize > gs_core::config::MAX_TUNNEL_DATAGRAM_SIZE {
        return None;
    }
    Some(Fragment {
        packet_id,
        index,
        count,
        total_len,
        chunk,
    })
}

/// Builds one fragment envelope.
pub(crate) fn frame_fragment(
    packet_id: u32,
    index: u16,
    count: u16,
    total_len: usize,
    chunk: &[u8],
) -> Bytes {
    let mut out = Vec::with_capacity(FRAGMENT_HEADER_LEN + chunk.len());
    out.push(KIND_FRAGMENT);
    out.extend_from_slice(&packet_id.to_le_bytes());
    out.extend_from_slice(&index.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());
    out.extend_from_slice(chunk);
    Bytes::from(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    peer: PeerId,
    packet: u32,
}

struct Entry {
    parts: Vec<Option<Bytes>>,
    total_len: usize,
    received: usize,
    first_seen: Instant,
}

/// Bounded, peer-scoped reassembly table.
pub(crate) struct Reassembler {
    capacity: usize,
    timeout: Duration,
    entries: Mutex<HashMap<Key, Entry>>,
    completed: AtomicU64,
    dropped: AtomicU64,
    timed_out: AtomicU64,
}

impl Reassembler {
    pub(crate) fn new(capacity: usize, timeout: Duration) -> Self {
        Self {
            capacity: capacity.max(1),
            timeout,
            entries: Mutex::new(HashMap::new()),
            completed: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            timed_out: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Key, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Consumes one received envelope.
    ///
    /// Returns the application payload once every fragment has arrived.
    pub(crate) fn accept(&self, peer: PeerId, bytes: Bytes) -> Option<Bytes> {
        match bytes.first().copied() {
            Some(KIND_UNFRAGMENTED) => Some(bytes.slice(1..)),
            Some(KIND_FRAGMENT) => self.accept_fragment(peer, &bytes),
            _ => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    fn accept_fragment(&self, peer: PeerId, bytes: &Bytes) -> Option<Bytes> {
        let fragment = match parse_fragment(bytes) {
            Some(fragment) => fragment,
            None => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return None;
            }
        };
        let key = Key {
            peer,
            packet: fragment.packet_id,
        };
        let mut entries = self.lock();

        if !entries.contains_key(&key) && entries.len() >= self.capacity {
            let oldest = entries
                .iter()
                .min_by_key(|(_, entry)| entry.first_seen)
                .map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                entries.remove(&oldest);
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }

        let entry = entries.entry(key).or_insert_with(|| Entry {
            parts: vec![None; fragment.count as usize],
            total_len: fragment.total_len as usize,
            received: 0,
            first_seen: Instant::now(),
        });

        if entry.parts.len() != fragment.count as usize
            || entry.total_len != fragment.total_len as usize
        {
            entries.remove(&key);
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        if entry.parts[fragment.index as usize].is_some() {
            return None;
        }
        entry.parts[fragment.index as usize] = Some(Bytes::copy_from_slice(fragment.chunk));
        entry.received += 1;
        if entry.received < entry.parts.len() {
            return None;
        }

        let entry = entries.remove(&key)?;
        let assembled_len: usize = entry
            .parts
            .iter()
            .filter_map(|part| part.as_ref().map(Bytes::len))
            .sum();
        if assembled_len != entry.total_len {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let mut out = Vec::with_capacity(entry.total_len);
        for part in entry.parts {
            out.extend_from_slice(part?.as_ref());
        }
        self.completed.fetch_add(1, Ordering::Relaxed);
        Some(Bytes::from(out))
    }

    /// Drops partial reassemblies older than the timeout.
    pub(crate) fn sweep(&self) {
        let mut entries = self.lock();
        let timeout = self.timeout;
        let before = entries.len();
        entries.retain(|_, entry| entry.first_seen.elapsed() < timeout);
        let expired = before - entries.len();
        if expired > 0 {
            self.timed_out.fetch_add(expired as u64, Ordering::Relaxed);
        }
    }

    /// Removes every partial reassembly for `peer` (the peer went away).
    pub(crate) fn forget_peer(&self, peer: PeerId) {
        self.lock().retain(|key, _| key.peer != peer);
    }

    pub(crate) fn completed(&self) -> u64 {
        self.completed.load(Ordering::Relaxed)
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub(crate) fn timed_out(&self) -> u64 {
        self.timed_out.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(payload: &[u8], chunk: usize, id: u32) -> Vec<Bytes> {
        let count = payload.len().div_ceil(chunk) as u16;
        (0..count)
            .map(|index| {
                let start = index as usize * chunk;
                let end = (start + chunk).min(payload.len());
                frame_fragment(id, index, count, payload.len(), &payload[start..end])
            })
            .collect()
    }

    #[test]
    fn unfragmented_envelope_round_trips() {
        let payload = Bytes::from_static(b"hello");
        let framed = frame_unfragmented(&payload);
        let reassembler = Reassembler::new(4, Duration::from_secs(1));
        assert_eq!(reassembler.accept(PeerId::new(1), framed).unwrap(), payload);
    }

    #[test]
    fn fragmented_payload_reassembles_out_of_order() {
        let payload: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let mut frames = split(&payload, 700, 9);
        frames.reverse();
        let reassembler = Reassembler::new(4, Duration::from_secs(1));
        let mut result = None;
        for frame in frames {
            if let Some(done) = reassembler.accept(PeerId::new(2), frame) {
                result = Some(done);
            }
        }
        assert_eq!(result.unwrap().as_ref(), payload.as_slice());
        assert_eq!(reassembler.completed(), 1);
    }

    #[test]
    fn duplicate_fragments_do_not_corrupt_the_result() {
        let payload = vec![7u8; 3000];
        // 3000 / 900 rounds up to 4 fragments.
        let frames = split(&payload, 900, 3);
        let reassembler = Reassembler::new(4, Duration::from_secs(1));
        assert!(
            reassembler
                .accept(PeerId::new(1), frames[0].clone())
                .is_none()
        );
        // A repeated fragment must be ignored, not counted twice.
        assert!(
            reassembler
                .accept(PeerId::new(1), frames[0].clone())
                .is_none()
        );
        assert!(
            reassembler
                .accept(PeerId::new(1), frames[1].clone())
                .is_none()
        );
        assert!(
            reassembler
                .accept(PeerId::new(1), frames[2].clone())
                .is_none()
        );
        let done = reassembler
            .accept(PeerId::new(1), frames[3].clone())
            .unwrap();
        assert_eq!(done.len(), 3000);
        assert_eq!(done.as_ref(), payload.as_slice());
    }

    #[test]
    fn peers_are_isolated() {
        let payload = vec![1u8; 2000];
        // 2000 / 1000 is exactly 2 fragments.
        let frames = split(&payload, 1000, 5);
        let reassembler = Reassembler::new(4, Duration::from_secs(1));
        assert!(
            reassembler
                .accept(PeerId::new(1), frames[0].clone())
                .is_none()
        );
        // The same packet id from another peer must not complete peer 1's entry.
        assert!(
            reassembler
                .accept(PeerId::new(2), frames[1].clone())
                .is_none()
        );
        assert!(
            reassembler
                .accept(PeerId::new(1), frames[1].clone())
                .is_some()
        );
    }

    #[test]
    fn malformed_headers_are_dropped() {
        let reassembler = Reassembler::new(4, Duration::from_secs(1));
        assert!(reassembler.accept(PeerId::new(1), Bytes::new()).is_none());
        assert!(
            reassembler
                .accept(PeerId::new(1), Bytes::from_static(&[9, 9, 9]))
                .is_none()
        );
        let mut bad = vec![KIND_FRAGMENT];
        bad.extend_from_slice(&1u32.to_le_bytes());
        bad.extend_from_slice(&5u16.to_le_bytes()); // index >= count
        bad.extend_from_slice(&2u16.to_le_bytes());
        bad.extend_from_slice(&100u32.to_le_bytes());
        bad.extend_from_slice(b"data");
        assert!(
            reassembler
                .accept(PeerId::new(1), Bytes::from(bad))
                .is_none()
        );
        assert_eq!(reassembler.dropped(), 3);
    }

    #[test]
    fn partial_reassemblies_time_out_and_are_bounded() {
        let reassembler = Reassembler::new(1, Duration::from_millis(10));
        let payload = vec![0u8; 2000];
        let frames = split(&payload, 900, 1);
        assert!(
            reassembler
                .accept(PeerId::new(1), frames[0].clone())
                .is_none()
        );
        std::thread::sleep(Duration::from_millis(20));
        reassembler.sweep();
        assert_eq!(reassembler.timed_out(), 1);

        // Capacity 1: a second peer evicts the first partial assembly.
        assert!(
            reassembler
                .accept(PeerId::new(1), frames[0].clone())
                .is_none()
        );
        assert!(
            reassembler
                .accept(PeerId::new(2), frames[0].clone())
                .is_none()
        );
        assert!(
            reassembler
                .accept(PeerId::new(1), frames[1].clone())
                .is_none()
        );
        assert_eq!(reassembler.completed(), 0);
    }
}
