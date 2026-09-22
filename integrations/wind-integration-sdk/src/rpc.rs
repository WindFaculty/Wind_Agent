//! Versioned framed-RPC vocabulary for integration plugin processes (P03).
//!
//! The host and a plugin process exchange exactly four message kinds over a
//! bounded length-prefixed frame:
//!
//! ```text
//! describe   -> tool definitions + handshake the plugin serves
//! invoke     -> execute one AdapterCall, return outcome + verification
//! reconcile  -> re-derive the effect state of an interrupted call (no re-run)
//! health     -> liveness/health probe that never mutates
//! ```
//!
//! Every message carries the [`RPC_SCHEMA_VERSION`] and the correlation id. The
//! host rejects a reply whose schema version or correlation id does not match
//! the request it sent, so a stale or forged reply is never paired with another
//! operation. Plugin-supplied error text is untrusted: the host bounds and
//! redacts it before it reaches a receipt.

use serde::{Deserialize, Serialize};

use crate::adapter::{AdapterCall, AdapterOutcome, VerificationResult};
use crate::contract::ToolDefinition;
use crate::handshake::{Health, IntegrationHandshake};

/// Version of the request/reply envelope. Bumped when a field changes meaning.
pub const RPC_SCHEMA_VERSION: u32 = 1;

/// Largest encoded request/reply payload accepted by either side (256 KiB).
/// The framed transport additionally enforces its own byte limit.
pub const MAX_RPC_PAYLOAD_BYTES: usize = 256 * 1024;

/// A typed wire error. `message` is untrusted text from the failing side and
/// must be bounded/redacted by the receiver before use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl RpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Host -> plugin messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RpcMessage {
    Describe {
        schema_version: u32,
        correlation_id: u64,
    },
    Invoke {
        schema_version: u32,
        correlation_id: u64,
        call: AdapterCall,
    },
    Reconcile {
        schema_version: u32,
        correlation_id: u64,
        call: AdapterCall,
    },
    Health {
        schema_version: u32,
        correlation_id: u64,
    },
    Shutdown {
        schema_version: u32,
        correlation_id: u64,
    },
}

impl RpcMessage {
    pub fn describe(correlation_id: u64) -> Self {
        Self::Describe {
            schema_version: RPC_SCHEMA_VERSION,
            correlation_id,
        }
    }

    pub fn invoke(correlation_id: u64, call: AdapterCall) -> Self {
        Self::Invoke {
            schema_version: RPC_SCHEMA_VERSION,
            correlation_id,
            call,
        }
    }

    pub fn reconcile(correlation_id: u64, call: AdapterCall) -> Self {
        Self::Reconcile {
            schema_version: RPC_SCHEMA_VERSION,
            correlation_id,
            call,
        }
    }

    pub fn health(correlation_id: u64) -> Self {
        Self::Health {
            schema_version: RPC_SCHEMA_VERSION,
            correlation_id,
        }
    }

    pub fn shutdown(correlation_id: u64) -> Self {
        Self::Shutdown {
            schema_version: RPC_SCHEMA_VERSION,
            correlation_id,
        }
    }

    pub fn correlation_id(&self) -> u64 {
        match self {
            RpcMessage::Describe { correlation_id, .. }
            | RpcMessage::Invoke { correlation_id, .. }
            | RpcMessage::Reconcile { correlation_id, .. }
            | RpcMessage::Health { correlation_id, .. }
            | RpcMessage::Shutdown { correlation_id, .. } => *correlation_id,
        }
    }

    pub fn schema_version(&self) -> u32 {
        match self {
            RpcMessage::Describe { schema_version, .. }
            | RpcMessage::Invoke { schema_version, .. }
            | RpcMessage::Reconcile { schema_version, .. }
            | RpcMessage::Health { schema_version, .. }
            | RpcMessage::Shutdown { schema_version, .. } => *schema_version,
        }
    }

    /// Whether this message can cause an external effect. Only `invoke` does;
    /// everything else is a probe and is safe to retry after a reconnect.
    pub fn mutates(&self) -> bool {
        matches!(self, RpcMessage::Invoke { .. })
    }
}

/// Plugin -> host replies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RpcReply {
    /// The plugin's contract surface. The host validates every definition and
    /// the handshake before it registers anything in the catalog.
    Description {
        schema_version: u32,
        correlation_id: u64,
        handshake: IntegrationHandshake,
        tools: Vec<ToolDefinition>,
    },
    /// The outcome of an `invoke`/`reconcile` call plus its postcondition
    /// verification, decided by the plugin that owns the mechanics.
    Outcome {
        schema_version: u32,
        correlation_id: u64,
        outcome: AdapterOutcome,
        verification: VerificationResult,
    },
    Health {
        schema_version: u32,
        correlation_id: u64,
        health: Health,
        detail: String,
    },
    /// Acknowledgement of a `shutdown` (the plugin exits afterwards).
    Ack {
        schema_version: u32,
        correlation_id: u64,
    },
    Error {
        schema_version: u32,
        correlation_id: u64,
        error: RpcError,
    },
}

impl RpcReply {
    pub fn description(
        correlation_id: u64,
        handshake: IntegrationHandshake,
        tools: Vec<ToolDefinition>,
    ) -> Self {
        Self::Description {
            schema_version: RPC_SCHEMA_VERSION,
            correlation_id,
            handshake,
            tools,
        }
    }

    pub fn outcome(
        correlation_id: u64,
        outcome: AdapterOutcome,
        verification: VerificationResult,
    ) -> Self {
        Self::Outcome {
            schema_version: RPC_SCHEMA_VERSION,
            correlation_id,
            outcome,
            verification,
        }
    }

    pub fn health(correlation_id: u64, health: Health, detail: impl Into<String>) -> Self {
        Self::Health {
            schema_version: RPC_SCHEMA_VERSION,
            correlation_id,
            health,
            detail: detail.into(),
        }
    }

    pub fn ack(correlation_id: u64) -> Self {
        Self::Ack {
            schema_version: RPC_SCHEMA_VERSION,
            correlation_id,
        }
    }

    pub fn error(correlation_id: u64, error: RpcError) -> Self {
        Self::Error {
            schema_version: RPC_SCHEMA_VERSION,
            correlation_id,
            error,
        }
    }

    pub fn correlation_id(&self) -> u64 {
        match self {
            RpcReply::Description { correlation_id, .. }
            | RpcReply::Outcome { correlation_id, .. }
            | RpcReply::Health { correlation_id, .. }
            | RpcReply::Ack { correlation_id, .. }
            | RpcReply::Error { correlation_id, .. } => *correlation_id,
        }
    }

    pub fn schema_version(&self) -> u32 {
        match self {
            RpcReply::Description { schema_version, .. }
            | RpcReply::Outcome { schema_version, .. }
            | RpcReply::Health { schema_version, .. }
            | RpcReply::Ack { schema_version, .. }
            | RpcReply::Error { schema_version, .. } => *schema_version,
        }
    }
}

/// RPC contract failure. Distinct from a plugin-reported [`RpcError`]: this is
/// the envelope being unusable, not the operation failing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RpcContractError {
    #[error("rpc payload of {size} bytes exceeds the {max}-byte limit")]
    Oversize { size: usize, max: usize },
    #[error("rpc payload is not valid JSON: {0}")]
    Malformed(String),
    #[error("rpc schema version {found} is not supported (want {want})")]
    SchemaMismatch { found: u32, want: u32 },
    #[error("rpc reply correlation {found} does not match request {want}")]
    CorrelationMismatch { found: u64, want: u64 },
}

/// Encode a request/reply with the payload bound enforced before any write.
pub fn encode_message<T: Serialize>(message: &T) -> Result<Vec<u8>, RpcContractError> {
    let bytes = serde_json::to_vec(message)
        .map_err(|error| RpcContractError::Malformed(error.to_string()))?;
    if bytes.len() > MAX_RPC_PAYLOAD_BYTES {
        return Err(RpcContractError::Oversize {
            size: bytes.len(),
            max: MAX_RPC_PAYLOAD_BYTES,
        });
    }
    Ok(bytes)
}

/// Decode a message and prove it answers `request` (schema + correlation).
pub fn decode_reply(
    bytes: &[u8],
    request: &RpcMessage,
) -> Result<RpcReply, RpcContractError> {
    if bytes.len() > MAX_RPC_PAYLOAD_BYTES {
        return Err(RpcContractError::Oversize {
            size: bytes.len(),
            max: MAX_RPC_PAYLOAD_BYTES,
        });
    }
    let reply: RpcReply = serde_json::from_slice(bytes)
        .map_err(|error| RpcContractError::Malformed(error.to_string()))?;
    if reply.schema_version() != RPC_SCHEMA_VERSION {
        return Err(RpcContractError::SchemaMismatch {
            found: reply.schema_version(),
            want: RPC_SCHEMA_VERSION,
        });
    }
    if reply.correlation_id() != request.correlation_id() {
        return Err(RpcContractError::CorrelationMismatch {
            found: reply.correlation_id(),
            want: request.correlation_id(),
        });
    }
    Ok(reply)
}

/// Decode a plugin-bound message. The plugin validates the same way the host
/// does, so a malformed or stale request never reaches an effect.
pub fn decode_message(bytes: &[u8]) -> Result<RpcMessage, RpcContractError> {
    if bytes.len() > MAX_RPC_PAYLOAD_BYTES {
        return Err(RpcContractError::Oversize {
            size: bytes.len(),
            max: MAX_RPC_PAYLOAD_BYTES,
        });
    }
    let message: RpcMessage = serde_json::from_slice(bytes)
        .map_err(|error| RpcContractError::Malformed(error.to_string()))?;
    if message.schema_version() != RPC_SCHEMA_VERSION {
        return Err(RpcContractError::SchemaMismatch {
            found: message.schema_version(),
            want: RPC_SCHEMA_VERSION,
        });
    }
    Ok(message)
}

/// Current UTC timestamp for adapter observations. Plugins use this instead of
/// depending on the kernel crate directly.
pub fn now_utc() -> wind_kernel::Timestamp {
    wind_kernel::Timestamp::now_utc()
}

/// Bound and redact untrusted plugin error text before it is stored anywhere.
pub fn safe_diagnostic(message: &str, limit: usize) -> String {    const SECRET_MARKERS: &[&str] = &[
        "api_key",
        "apikey",
        "authorization",
        "bearer ",
        "password",
        "secret",
        "token",
    ];
    let mut bounded: String = message.chars().take(limit).collect();
    let lower = bounded.to_ascii_lowercase();
    if SECRET_MARKERS.iter().any(|marker| lower.contains(marker)) {
        bounded = "plugin error text redacted (secret-shaped content)".to_string();
    }
    bounded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::AdapterOutcome;
    use crate::fixtures;
    use serde_json::json;

    fn call() -> AdapterCall {
        AdapterCall {
            operation_id: "op_1".to_string(),
            attempt_id: "att_1".to_string(),
            tool: "blender.inspect_scene".to_string(),
            tool_version: 1,
            arguments: json!({"blend_path": "C:/a.blend"}),
        }
    }

    #[test]
    fn an_invoke_roundtrips_and_pairs_by_correlation() {
        let request = RpcMessage::invoke(7, call());
        let bytes = encode_message(&request).unwrap();
        let decoded = decode_message(&bytes).unwrap();
        assert_eq!(decoded.correlation_id(), 7);
        assert!(decoded.mutates());

        let reply = RpcReply::outcome(
            7,
            AdapterOutcome::NoEffect {
                observed_at: fixtures::fixed_time(),
            },
            VerificationResult::Satisfied,
        );
        let reply_bytes = encode_message(&reply).unwrap();
        let paired = decode_reply(&reply_bytes, &request).unwrap();
        assert_eq!(paired.correlation_id(), 7);
    }

    #[test]
    fn a_stale_correlation_is_rejected() {
        let request = RpcMessage::invoke(7, call());
        let reply = RpcReply::ack(8);
        let bytes = encode_message(&reply).unwrap();
        assert_eq!(
            decode_reply(&bytes, &request),
            Err(RpcContractError::CorrelationMismatch { found: 8, want: 7 })
        );
    }

    #[test]
    fn a_wrong_schema_version_is_rejected() {
        let request = RpcMessage::describe(1);
        let mut reply = RpcReply::ack(1);
        if let RpcReply::Ack { schema_version, .. } = &mut reply {
            *schema_version = 999;
        }
        let bytes = encode_message(&reply).unwrap();
        assert_eq!(
            decode_reply(&bytes, &request),
            Err(RpcContractError::SchemaMismatch {
                found: 999,
                want: RPC_SCHEMA_VERSION
            })
        );
    }

    #[test]
    fn oversize_and_malformed_payloads_are_typed_errors() {
        let big = vec![b'x'; MAX_RPC_PAYLOAD_BYTES + 1];
        assert!(matches!(
            decode_message(&big),
            Err(RpcContractError::Oversize { .. })
        ));
        assert!(matches!(
            decode_message(b"not json"),
            Err(RpcContractError::Malformed(_))
        ));
    }

    #[test]
    fn secret_shaped_diagnostics_are_redacted() {
        let redacted = safe_diagnostic("failed with Authorization: Bearer abc", 200);
        assert!(!redacted.contains("abc"));
        let bounded = safe_diagnostic(&"x".repeat(500), 64);
        assert_eq!(bounded.len(), 64);
    }
}
