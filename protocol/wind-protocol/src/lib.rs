//! External wire protocol for WindAgent (P11).
//!
//! This crate owns the serialization contract that crosses the process
//! boundary: the `CommandEnvelope`/`EventEnvelope`/`CommandReceipt` shapes, the
//! typed `ContractError` returned before any mutation happens and the
//! deterministic JSON Schema generator whose artifacts live in `schemas/`.
//!
//! It never contains a business service, repository, state machine or routing
//! policy. Capability semantics (what a command *means*) stay in the owning
//! capability crate; this crate only freezes the wire vocabulary.
//!
//! Moved from `wind-contracts` at P11; `wind-contracts` re-exports these items
//! explicitly as a compatibility bridge until P13.

pub mod command;
pub mod error;
pub mod event;
pub mod receipt;
pub mod schema;

pub use command::{CommandEnvelope, CommandKind, Principal, PrincipalKindValue};
pub use error::ContractError;
pub use event::{Durability, EventEnvelope, EventKind};
pub use receipt::{CommandReceipt, EventCursor, ReceiptDisposition};

/// Current contract versions shipped by this crate.
pub const SCHEMA_VERSION: u32 = wind_domain::CURRENT_SCHEMA_VERSION;
pub const PROTOCOL_VERSION: u32 = wind_domain::CURRENT_PROTOCOL_VERSION;
