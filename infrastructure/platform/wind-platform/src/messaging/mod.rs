//! Messaging primitives (P10): the post-commit notification bus.
//!
//! Message definitions still belong to their capability (P11); this module
//! only owns the transport mechanics — fan-out, bounded buffers and lag.

pub mod bus;
pub mod pointer;

pub use bus::{EventBus, EventSubscription};
pub use pointer::EventPointer;
