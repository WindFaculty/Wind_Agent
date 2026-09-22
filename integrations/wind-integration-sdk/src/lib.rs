//! `wind-integration-sdk` — the WA05 integration contract kit.
//!
//! This crate is *contracts only*: no business policy, no I/O, no orchestrator
//! coupling. It defines the vocabulary every integration shares — tool
//! definitions, handshakes, receipts, catalog discovery with version pinning,
//! the effect-class replay matrix, adapter call/outcome types and the reusable
//! conformance harness. `wind-tooling` still owns the business `ToolDefinition`
//! and `Receipt`; this SDK is the integration-facing contract.
//!
//! See `README.md` for the routing table and `ARCHITECTURE.md` for authority.

#![allow(clippy::result_large_err)]

pub mod adapter;
pub mod catalog;
pub mod conformance;
pub mod contract;
pub mod effect;
pub mod error;
pub mod fixtures;
pub mod handshake;
pub mod receipt;
pub mod rpc;
pub mod schema;

pub use adapter::{
    AdapterCall, AdapterError, AdapterObservation, AdapterOutcome, IntegrationAdapter,
    VerificationResult,
};
pub use catalog::{CatalogEntry, PinnedTool, ToolCatalog};
pub use conformance::{
    check_definition, check_fault_vocabulary, check_handshake, check_receipt, check_schema_roundtrip,
    ConformanceIssue,
};
pub use contract::{
    CompensationSpec, IdempotencySpec, PermissionSpec, ResourceRequirement, ResourceScope,
    ToolDefinition, VerificationKind, VerificationSpec, TOOL_SCHEMA_VERSION,
};
pub use effect::{plan_replay, EffectClass, ReplayDecision, ReplayRule};
pub use error::IntegrationError;
pub use handshake::{
    Health, HandshakeError, HandshakeRequirements, IntegrationHandshake, PROTOCOL_VERSION,
};
pub use receipt::{
    ArtifactRef, EffectStatus, Receipt, ReceiptStatus, SafeDiagnostics,
};
pub use rpc::{
    decode_message, decode_reply, encode_message, now_utc, safe_diagnostic, RpcContractError,
    RpcError, RpcMessage, RpcReply, MAX_RPC_PAYLOAD_BYTES, RPC_SCHEMA_VERSION,
};
pub use schema::{is_usable_schema, validate_arguments};
