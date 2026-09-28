//! Event publication port. Durable event appending happens inside the
//! repository transactions; this port only publishes committed pointers after
//! `COMMIT`.
//!
//! Small on purpose: it has no request type and no failure mode, because
//! nothing can fail here that the repository did not already report. Held by
//! [`AgentRuntime`](crate::facade::AgentRuntime), not by the coding loop.

use crate::events::EventPointer;

/// Port implemented by the composition root's event transport.
pub trait EventPublisher: Send + Sync {
    fn publish(&self, pointers: &[EventPointer]);
}
