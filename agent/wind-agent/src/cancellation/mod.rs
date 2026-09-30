//! Cancellation: in-process registry, the durable `turn.cancel` path, and the
//! watcher that stops a stream already in flight.

pub mod durable;
pub(crate) mod in_flight;
pub mod registry;
