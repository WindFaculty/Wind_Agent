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
//! Moved from `wind-contracts` at P11; the `wind-contracts` compatibility
//! bridge was removed at P13. P13 also moved the version value objects
//! (`SchemaVersion`, `ProtocolVersion`, ...) and `EventDraft` here from
//! `wind-domain`.

pub mod command;
pub mod control;
pub mod error;
pub mod event;
pub mod receipt;
pub mod schema;
pub mod version;

pub use command::{CommandEnvelope, CommandKind, Principal, PrincipalKindValue};
pub use control::{
    ControlEvent, ControlMethod, ControlRequest, ControlResponse, EventTail, SnapshotWatermark,
    CURRENT_CONTROL_PROTOCOL_VERSION, MAX_CONTROL_DEADLINE_MS, MAX_CONTROL_MESSAGE_BYTES,
    MIN_CONTROL_PROTOCOL_VERSION,
};
pub use error::ContractError;
pub use event::{Durability, EventDraft, EventEnvelope, EventKind};
pub use receipt::{CommandReceipt, EventCursor, ReceiptDisposition};
pub use version::{
    IdempotencyKey, ProtocolVersion, ResourceVersion, SchemaVersion, CURRENT_PROTOCOL_VERSION,
    CURRENT_SCHEMA_VERSION, MAX_IDEMPOTENCY_KEY_LEN,
};

/// Current contract versions shipped by this crate.
pub const SCHEMA_VERSION: u32 = CURRENT_SCHEMA_VERSION;
pub const PROTOCOL_VERSION: u32 = CURRENT_PROTOCOL_VERSION;
