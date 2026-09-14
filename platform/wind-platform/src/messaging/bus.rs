//! Post-commit notification bus (G02-07).
//!
//! Semantics:
//! * publish happens strictly after the database commit;
//! * delivery is at-least-once and may duplicate — consumers dedup by event
//!   identity/sequence, no exactly-once claim is made;
//! * a slow subscriber never blocks the writer: its bounded buffer overflows
//!   into a lag counter, and the consumer resyncs from its persisted cursor.

use super::pointer::EventPointer;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug)]
struct Subscriber {
    sender: SyncSender<EventPointer>,
    lagged: Arc<AtomicU64>,
}

/// Fan-out notification hub. Cheap to clone via `Arc`.
#[derive(Debug, Default)]
pub struct EventBus {
    inner: Mutex<Vec<Subscriber>>,
    next_id: AtomicU64,
    published: AtomicU64,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Subscribe with a bounded buffer. Overflow increments the subscription's
    /// lag counter instead of blocking the publisher.
    pub fn subscribe(&self, capacity: usize) -> EventSubscription {
        let (sender, receiver) = std::sync::mpsc::sync_channel(capacity.max(1));
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let lagged = Arc::new(AtomicU64::new(0));
        self.inner
            .lock()
            .expect("event bus poisoned")
            .push(Subscriber {
                sender,
                lagged: Arc::clone(&lagged),
            });
        EventSubscription {
            id,
            receiver,
            lagged,
            disconnected: false,
        }
    }

    /// Publish committed event pointers. Never blocks.
    pub fn publish(&self, pointers: &[EventPointer]) {
        if pointers.is_empty() {
            return;
        }
        self.published
            .fetch_add(pointers.len() as u64, Ordering::Relaxed);
        let mut subscribers = self.inner.lock().expect("event bus poisoned");
        for subscriber in subscribers.iter_mut() {
            for pointer in pointers {
                if subscriber.sender.try_send(pointer.clone()).is_err() {
                    subscriber.lagged.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    pub fn published_count(&self) -> u64 {
        self.published.load(Ordering::Relaxed)
    }

    pub fn subscriber_count(&self) -> usize {
        self.inner.lock().expect("event bus poisoned").len()
    }
}

/// Bounded subscription handle.
#[derive(Debug)]
pub struct EventSubscription {
    id: u64,
    receiver: Receiver<EventPointer>,
    lagged: Arc<AtomicU64>,
    disconnected: bool,
}

impl EventSubscription {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn try_next(&self) -> Option<EventPointer> {
        match self.receiver.try_recv() {
            Ok(pointer) => Some(pointer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => None,
        }
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<EventPointer> {
        match self.receiver.recv_timeout(timeout) {
            Ok(pointer) => Some(pointer),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => None,
        }
    }

    /// Drain everything currently buffered.
    pub fn drain(&self) -> Vec<EventPointer> {
        let mut out = Vec::new();
        while let Some(pointer) = self.try_next() {
            out.push(pointer);
        }
        out
    }

    /// Number of events dropped because this subscriber was too slow.
    pub fn lagged_count(&self) -> u64 {
        self.lagged.load(Ordering::Relaxed)
    }

    /// Mark the subscription as closed (used by consumers that resync).
    pub fn disconnect(&mut self) {
        self.disconnected = true;
    }

    pub fn is_disconnected(&self) -> bool {
        self.disconnected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_kernel::{EventId, SessionId};

    fn pointer(sequence: u64) -> EventPointer {
        EventPointer {
            event_id: EventId::new(format!("evt_{sequence:026}")).unwrap(),
            session_id: SessionId::new("ses_bus").unwrap(),
            sequence,
        }
    }

    #[test]
    fn publishes_to_subscribers_without_blocking() {
        let bus = EventBus::new();
        let subscription = bus.subscribe(4);
        bus.publish(&[pointer(1), pointer(2)]);
        let received = subscription.drain();
        assert_eq!(received.len(), 2);
        assert_eq!(bus.published_count(), 2);
    }

    #[test]
    fn slow_subscriber_overflows_into_lag_instead_of_blocking() {
        let bus = EventBus::new();
        let subscription = bus.subscribe(1);
        for sequence in 1..=10 {
            bus.publish(&[pointer(sequence)]);
        }
        assert!(subscription.lagged_count() >= 9);
        assert_eq!(subscription.try_next().map(|p| p.sequence), Some(1));
    }

    #[test]
    fn duplicate_delivery_is_possible_and_consumer_dedups() {
        let bus = EventBus::new();
        let subscription = bus.subscribe(8);
        let event = pointer(7);
        bus.publish(std::slice::from_ref(&event));
        bus.publish(std::slice::from_ref(&event));
        let received = subscription.drain();
        assert_eq!(received.len(), 2);
        let mut seen = Vec::new();
        let mut applied = 0;
        for pointer in received {
            if !seen.contains(&pointer.sequence) {
                seen.push(pointer.sequence);
                applied += 1;
            }
        }
        assert_eq!(applied, 1, "projection must not double-apply a sequence");
    }
}
