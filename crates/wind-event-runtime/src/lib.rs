//! Durable event runtime (G02-07, P10 bridge).
//!
//! `EventBus`, `EventSubscription` and `EventPointer` are platform messaging
//! primitives since P10 (`wind_platform::messaging`). This crate keeps durable
//! event persistence (append + sequence + replay) and the old import paths.

pub mod error;
pub mod store;

pub use error::EventRuntimeError;
pub use store::{EventDraft, EventStore};
pub use wind_platform::messaging::{EventBus, EventPointer, EventSubscription};

/// Compatibility module path for `wind_event_runtime::bus::*`.
pub mod bus {
    pub use wind_platform::messaging::{EventBus, EventSubscription};
}
