//! Bounded event queue with drop-oldest overload behaviour.
//!
//! This mirrors `gs-transport-udp::events` (that module is crate-private); the
//! contract comes from [`gs_core::Transport`]: datagrams may be shed oldest
//! first under overload, lifecycle events never are.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use gs_core::{TransportError, TransportEvent};
use tokio::sync::Notify;

#[derive(Debug, Default)]
struct Inner {
    events: VecDeque<TransportEvent>,
    closed: bool,
}

#[derive(Debug)]
pub(crate) struct EventQueue {
    capacity: usize,
    inner: Mutex<Inner>,
    notify: Notify,
}

impl EventQueue {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            inner: Mutex::new(Inner::default()),
            notify: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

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
                        return;
                    }
                }
            }
        }
        inner.events.push_back(event);
        drop(inner);
        self.notify.notify_one();
    }

    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.notify.notify_one();
    }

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
    use gs_core::PeerId;

    fn datagram(tag: u8) -> TransportEvent {
        TransportEvent::Datagram {
            peer: PeerId::new(1),
            payload: Bytes::from(vec![tag]),
        }
    }

    #[tokio::test]
    async fn overflow_drops_the_oldest_datagram_but_keeps_lifecycle_events() {
        let queue = EventQueue::new(3);
        queue.push(TransportEvent::PeerUp {
            peer: PeerId::new(1),
        });
        queue.push(datagram(1));
        queue.push(datagram(2));
        queue.push(datagram(3));
        assert!(matches!(
            queue.recv().await,
            Ok(TransportEvent::PeerUp { .. })
        ));
        for expected in [2, 3] {
            match queue.recv().await {
                Ok(TransportEvent::Datagram { payload, .. }) => {
                    assert_eq!(payload[0], expected);
                }
                other => panic!("expected datagram, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn close_drains_then_reports_closed() {
        let queue = EventQueue::new(4);
        queue.push(datagram(9));
        queue.close();
        assert!(queue.recv().await.is_ok());
        assert!(matches!(queue.recv().await, Err(TransportError::Closed)));
    }
}
