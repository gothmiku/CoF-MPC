//! Bounded event queue with drop-oldest overload behaviour.
//!
//! `tokio::sync::mpsc` cannot discard the oldest queued item from the sender
//! side, so the transport uses a small queue of its own. It is bounded for
//! datagrams (the item that aged worst is dropped first) while lifecycle events
//! are always retained, as required by the [`gs_core::Transport`] contract.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use gs_core::{TransportError, TransportEvent};
use tokio::sync::Notify;

#[derive(Debug, Default)]
struct Inner {
    events: VecDeque<TransportEvent>,
    closed: bool,
}

/// A single-consumer queue of transport events.
#[derive(Debug)]
pub(crate) struct EventQueue {
    capacity: usize,
    inner: Mutex<Inner>,
    notify: Notify,
}

impl EventQueue {
    /// Creates a queue that keeps at most `capacity` datagrams buffered.
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            inner: Mutex::new(Inner::default()),
            notify: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Appends an event, shedding the oldest queued datagram when full.
    ///
    /// Lifecycle events are never dropped; if the queue is full of lifecycle
    /// events (practically impossible with a sane capacity) the queue is allowed
    /// to grow rather than reorder or lose a `PeerUp`/`PeerDown`.
    pub(crate) fn push(&self, event: TransportEvent) {
        let mut inner = self.lock();
        if inner.closed {
            return;
        }
        if inner.events.len() >= self.capacity {
            let oldest_datagram = inner
                .events
                .iter()
                .position(|queued| matches!(queued, TransportEvent::Datagram { .. }));
            match oldest_datagram {
                Some(index) => {
                    inner.events.remove(index);
                }
                None => {
                    if matches!(event, TransportEvent::Datagram { .. }) {
                        // Nothing but lifecycle events queued: drop the new datagram.
                        return;
                    }
                }
            }
        }
        inner.events.push_back(event);
        drop(inner);
        self.notify.notify_one();
    }

    /// Closes the queue. Queued events are still delivered before
    /// [`TransportError::Closed`] is returned.
    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.notify.notify_one();
    }

    /// Waits for the next event.
    ///
    /// Cancellation-safe: a cancelled call leaves the queue unchanged, so it can
    /// be used directly as a `select!` branch.
    pub(crate) async fn recv(&self) -> Result<TransportEvent, TransportError> {
        loop {
            {
                let mut inner = self.lock();
                if let Some(event) = inner.events.pop_front() {
                    return Ok(event);
                }
                if inner.closed {
                    return Err(TransportError::Closed);
                }
            }
            self.notify.notified().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use gs_core::{PeerDownReason, PeerId};

    fn datagram(peer: u64, tag: u8) -> TransportEvent {
        TransportEvent::Datagram {
            peer: PeerId::new(peer),
            payload: Bytes::from(vec![tag]),
        }
    }

    #[tokio::test]
    async fn delivers_events_in_order() {
        let queue = EventQueue::new(8);
        queue.push(TransportEvent::PeerUp {
            peer: PeerId::new(1),
        });
        queue.push(datagram(1, 7));
        assert!(matches!(
            queue.recv().await,
            Ok(TransportEvent::PeerUp { .. })
        ));
        assert_eq!(queue.recv().await.unwrap(), datagram(1, 7));
    }

    #[tokio::test]
    async fn overflow_drops_the_oldest_datagram() {
        let queue = EventQueue::new(3);
        queue.push(datagram(1, 1));
        queue.push(datagram(1, 2));
        queue.push(datagram(1, 3));
        queue.push(datagram(1, 4));

        let mut tags = Vec::new();
        for _ in 0..3 {
            match queue.recv().await {
                Ok(TransportEvent::Datagram { payload, .. }) => tags.push(payload[0]),
                other => panic!("expected datagram, got {other:?}"),
            }
        }
        assert_eq!(tags, vec![2, 3, 4]);
    }

    #[tokio::test]
    async fn overflow_never_drops_lifecycle_events() {
        let queue = EventQueue::new(3);
        queue.push(TransportEvent::PeerUp {
            peer: PeerId::new(1),
        });
        queue.push(TransportEvent::PeerDown {
            peer: PeerId::new(1),
            reason: PeerDownReason::Closed,
        });
        queue.push(datagram(1, 1));
        queue.push(datagram(1, 2));

        assert!(matches!(
            queue.recv().await,
            Ok(TransportEvent::PeerUp { .. })
        ));
        assert!(matches!(
            queue.recv().await,
            Ok(TransportEvent::PeerDown {
                reason: PeerDownReason::Closed,
                ..
            })
        ));
        assert_eq!(queue.recv().await.unwrap(), datagram(1, 2));
    }

    #[tokio::test]
    async fn close_drains_then_reports_closed() {
        let queue = EventQueue::new(4);
        queue.push(datagram(1, 9));
        queue.close();
        assert_eq!(queue.recv().await.unwrap(), datagram(1, 9));
        assert!(matches!(queue.recv().await, Err(TransportError::Closed)));
        queue.push(datagram(1, 10));
        assert!(matches!(queue.recv().await, Err(TransportError::Closed)));
    }
}
