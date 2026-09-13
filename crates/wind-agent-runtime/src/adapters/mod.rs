//! Concrete adapters that implement the `wind-agent` ports over the existing
//! storage, gateway, context and event infrastructure.

pub mod caller_tx;
pub mod context;
pub mod events;
pub mod model;
pub mod repository;
pub mod sessions;
