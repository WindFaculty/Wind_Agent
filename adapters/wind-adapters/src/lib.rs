//! Persistence adapters (P10).
//!
//! Implements the durable side of every capability on top of
//! `wind-platform::database` mechanics. Repositories own SQL and row mapping;
//! they never own business validity or transaction boundaries.

pub mod persistence;
