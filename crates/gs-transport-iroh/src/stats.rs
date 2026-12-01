//! Counters for the iroh transport.
//!
//! All fields are atomics so the receive and path tasks can update them without
//! a lock; [`IrohStats`] is the immutable snapshot handed to the CLI/UI.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Atomic counters behind [`IrohStats`].
#[derive(Debug, Default)]
pub(crate) struct Counters {
    pub(crate) packets_sent: AtomicU64,
    pub(crate) bytes_sent: AtomicU64,
    pub(crate) packets_received: AtomicU64,
    pub(crate) bytes_received: AtomicU64,
    pub(crate) fragments_sent: AtomicU64,
    pub(crate) fragments_received: AtomicU64,
    pub(crate) send_errors: AtomicU64,
    pub(crate) too_large: AtomicU64,
    pub(crate) path_changes: AtomicU64,
    pub(crate) direct: AtomicBool,
    pub(crate) direct_millis: AtomicU64,
}

impl Counters {
    pub(crate) fn add(counter: &AtomicU64, value: u64) {
        counter.fetch_add(value, Ordering::Relaxed);
    }
}

/// A point-in-time view of the transport's counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IrohStats {
    /// Application datagrams accepted by [`gs_core::Transport::send`].
    pub packets_sent: u64,
    /// Application payload bytes sent (fragmentation overhead excluded).
    pub bytes_sent: u64,
    /// QUIC datagrams received from peers.
    pub packets_received: u64,
    /// Envelope bytes received (fragmentation overhead included).
    pub bytes_received: u64,
    /// Fragments transmitted.
    pub fragments_sent: u64,
    /// Fragments received.
    pub fragments_received: u64,
    /// Reassembled datagrams.
    pub reassembled: u64,
    /// Partial reassemblies abandoned because fragments were missing.
    pub reassembly_timeouts: u64,
    /// Malformed or inconsistent envelopes dropped.
    pub reassembly_dropped: u64,
    /// `send_datagram` failures other than `TooLarge`.
    pub send_errors: u64,
    /// `TooLarge` rejections retried with a smaller fragment size.
    pub too_large: u64,
    /// Times the selected path changed relay/direct.
    pub path_changes: u64,
    /// True when the selected path is currently direct.
    pub direct: bool,
    /// Milliseconds from transport start to the first direct path.
    pub direct_after_ms: Option<u64>,
    /// Peers currently known to the transport.
    pub peers: u64,
}

impl Counters {
    pub(crate) fn snapshot(
        &self,
        peers: u64,
        reassembled: u64,
        reassembly_timeouts: u64,
        reassembly_dropped: u64,
    ) -> IrohStats {
        let direct = self.direct.load(Ordering::Relaxed);
        let direct_millis = self.direct_millis.load(Ordering::Relaxed);
        IrohStats {
            packets_sent: self.packets_sent.load(Ordering::Relaxed),
            bytes_sent: self.bytes_sent.load(Ordering::Relaxed),
            packets_received: self.packets_received.load(Ordering::Relaxed),
            bytes_received: self.bytes_received.load(Ordering::Relaxed),
            fragments_sent: self.fragments_sent.load(Ordering::Relaxed),
            fragments_received: self.fragments_received.load(Ordering::Relaxed),
            reassembled,
            reassembly_timeouts,
            reassembly_dropped,
            send_errors: self.send_errors.load(Ordering::Relaxed),
            too_large: self.too_large.load(Ordering::Relaxed),
            path_changes: self.path_changes.load(Ordering::Relaxed),
            direct,
            direct_after_ms: if direct_millis == 0 {
                None
            } else {
                Some(direct_millis)
            },
            peers,
        }
    }
}
