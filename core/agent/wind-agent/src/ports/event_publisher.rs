//! Event publication port. Durable event appending happens inside the
//! repository transactions; this port only publishes committed pointers after
//! `COMMIT`.

use crate::events::EventPointer;

/// Port implemented by the composition root's event transport.
pub trait EventPublisher: Send + Sync {
    fn publish(&self, pointers: &[EventPointer]);
}
