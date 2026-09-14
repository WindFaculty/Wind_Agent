//! Compatibility bridge (P11) for the dissolved `wind-contracts` surface.
//!
//! P11 moved every owner symbol to its capability:
//!
//! ```text
//! CommandEnvelope / EventEnvelope / CommandReceipt / ContractError / schema
//!     -> wind-protocol
//! ChatMessage / ModelRequest / CancelToken / model protocol
//!     -> wind-model::domain
//! CanonicalToolCall / ToolResult / ToolOperation / ToolExecutionReceipt
//!     -> wind-tooling::domain
//! PolicyInput / PolicyDecision / ApprovalRequest / ApprovalDecision
//!     -> wind-security::{policy,approval}
//! VerificationRequest / VerificationResult
//!     -> wind-agent::verification
//! Clock / IdKind / IdSource
//!     -> wind-kernel
//! Deterministic fixtures
//!     -> wind-fixtures
//! ```
//!
//! Every item below is an explicit re-export (no glob, no logic); the only
//! compatibility code kept here is the old `canonical_arguments` /
//! `arguments_hash` error mapping and the composed `schema::generate_all`.
//! Existing callers keep compiling until P13 deletes this crate.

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

pub use command::{CommandEnvelope, CommandKind, Principal, PrincipalKindValue};
pub use dto::{
    CanonicalToolCall, ChatMessage, ChatRole, ContentBlock, EffectStatus, ExecutionOutcome,
    ToolCallScope, ToolEvidence, ToolOutput, ToolResult, ToolSchema,
};
pub use error::ContractError;
pub use event::{Durability, EventEnvelope, EventKind};
pub use ports::{Clock, IdKind, IdSource, SystemClock};
pub use receipt::{CommandReceipt, EventCursor, ReceiptDisposition};

/// Current contract versions shipped by the protocol owner.
pub const SCHEMA_VERSION: u32 = wind_protocol::SCHEMA_VERSION;
pub const PROTOCOL_VERSION: u32 = wind_protocol::PROTOCOL_VERSION;
