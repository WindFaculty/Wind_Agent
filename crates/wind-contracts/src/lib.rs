//! Canonical contracts for WindAgent (G00-03, `docs/architecture/protocol-v1.md`).
//!
//! This crate owns the command/event envelopes, the shared DTOs, the foundation
//! ports and the deterministic JSON Schema generator. Schemas are derived from
//! these Rust definitions; Python and future clients consume the generated
//! artifacts instead of maintaining parallel DTO definitions.

pub mod command;
pub mod dto;
pub mod error;
pub mod event;
pub mod model;
pub mod policy;
pub mod ports;
pub mod receipt;
pub mod schema;
pub mod tool;

#[cfg(feature = "fixtures")]
pub mod fixtures;

pub use command::{CommandEnvelope, CommandKind, Principal, PrincipalKindValue};
pub use dto::{
    CanonicalToolCall, ChatMessage, ChatRole, ContentBlock, EffectStatus, ExecutionOutcome,
    FinishReason, ModelBudget, ModelRef, ModelRequest, ModelResult, ModelUsage, ToolEvidence,
    ToolOutput, ToolResult, ToolSchema,
};
pub use error::ContractError;
pub use event::{Durability, EventEnvelope, EventKind};
pub use ports::{Clock, IdKind, IdSource, ModelGateway, SystemClock, ToolExecutor, WorkerClient};
pub use receipt::{CommandReceipt, EventCursor, ReceiptDisposition};

/// Current contract versions shipped by this crate.
pub const SCHEMA_VERSION: u32 = wind_domain::CURRENT_SCHEMA_VERSION;
pub const PROTOCOL_VERSION: u32 = wind_domain::CURRENT_PROTOCOL_VERSION;
