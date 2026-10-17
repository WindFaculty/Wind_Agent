//! Integration control handlers (P03).
//!
//! These are thin protocol adapters over [`crate::IntegrationRuntime`]: they
//! validate the payload, call the production gate and render the durable
//! operation/receipt. They never own the plugin process or the gate store.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::control::contract::{error, malformed};
use crate::{IntegrationRuntimeError, WindRuntime};
use wind_kernel::{ErrorCode, RuntimeError};
use wind_protocol::control::ControlRequest;

/// `integration_status`: every configured capability with its real
/// installed/configured/healthy state. A missing backend is UNAVAILABLE, never
/// silently replaced by a fixture.
pub(crate) fn status(
    runtime: &WindRuntime,
    generation: u64,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let filter = request
        .payload
        .get("integration_id")
        .and_then(Value::as_str);
    let capabilities: Vec<Value> = runtime
        .integrations
        .status()
        .iter()
        .filter(|view| filter.map(|id| view.integration_id == id).unwrap_or(true))
        .map(|view| view.to_json())
        .collect();
    Ok(json!({
        "host_generation": generation,
        "capabilities": capabilities,
    }))
}

/// `integration_dispatch`: run one integration tool through the production
/// gate. The operation is persisted before the effect and the receipt after it;
/// a timeout/crash leaves an OUTCOME_UNKNOWN receipt that reconciliation (never
/// a blind replay) resolves.
pub(crate) fn dispatch(
    runtime: &WindRuntime,
    generation: u64,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let tool = request
        .payload
        .get("tool")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|tool| !tool.is_empty())
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::InvalidCommand,
                "integration_dispatch requires a non-empty tool",
            )
        })?
        .to_string();
    let arguments = request
        .payload
        .get("arguments")
        .cloned()
        .ok_or_else(|| malformed(request, "arguments must be present"))?;
    if !arguments.is_object() {
        return Err(malformed(request, "arguments must be a JSON object"));
    }
    let version = request
        .payload
        .get("version")
        .and_then(Value::as_u64)
        .unwrap_or(1) as u32;
    let generation = request
        .payload
        .get("generation")
        .and_then(Value::as_u64)
        .unwrap_or(generation)
        .max(1);
    let key = request
        .idempotency_key
        .as_ref()
        .map(|key| key.as_str())
        .unwrap_or_default();
    let operation_id = request
        .payload
        .get("operation_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("iop_{}", &digest_hex(key)[..24]));
    let attempt_id = request
        .payload
        .get("attempt_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            format!(
                "att_{}",
                &digest_hex(&format!("{operation_id}|{generation}"))[..16]
            )
        });
    let holder = request
        .payload
        .get("holder")
        .and_then(Value::as_str)
        .map(str::to_string);
    dispatch_tool(
        runtime,
        request,
        tool,
        version,
        arguments,
        generation,
        holder,
        Some(operation_id),
        Some(attempt_id),
    )
}

/// Run one tool through the production gate and render the durable receipt.
///
/// Shared by the `integration_dispatch` handler and the typed recording and
/// film commands (`control/recording.rs`, `control/film.rs`): those are typed
/// façades over this same machinery, never a second side channel. The execution
/// path — capability check, generation fence, durable operation, receipts — is
/// byte-for-byte the one `integration_dispatch` uses.
#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_tool(
    runtime: &WindRuntime,
    request: &ControlRequest,
    tool: String,
    version: u32,
    arguments: Value,
    generation: u64,
    holder: Option<String>,
    operation_id: Option<String>,
    attempt_id: Option<String>,
) -> Result<Value, RuntimeError> {
    let generation = generation.max(1);
    let operation_id = operation_id.unwrap_or_else(|| {
        format!(
            "iop_{}",
            &digest_hex(&format!(
                "{}|{}",
                request.method.as_str(),
                request.request_id
            ))[..24]
        )
    });
    let attempt_id = attempt_id.unwrap_or_else(|| {
        format!(
            "att_{}",
            &digest_hex(&format!("{operation_id}|{generation}"))[..16]
        )
    });
    let command = crate::composition::DispatchCommand {
        tool,
        version,
        arguments,
        operation_id,
        attempt_id,
        generation,
        holder,
    };
    let outcome = runtime
        .integrations
        .dispatch(&command)
        .map_err(|integration| integration_error(request, integration))?;
    Ok(json!({
        "operation_id": outcome.receipt.operation_id,
        "attempt_id": outcome.receipt.attempt_id,
        "status": outcome.receipt.status.as_str(),
        "effect_status": outcome.receipt.effect_status.as_str(),
        "deduplicated": outcome.deduplicated,
        "external_operation_id": outcome.receipt.external_operation_id,
        "revisions": outcome.receipt.revisions,
        "artifacts": outcome.receipt.artifacts,
        "diagnostics": outcome.receipt.diagnostics,
        "output": outcome.output,
    }))
}

/// `integration_get`: durable operation + receipt read-back.
pub(crate) fn get(runtime: &WindRuntime, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let operation_id = request
        .payload
        .get("operation_id")
        .and_then(Value::as_str)
        .ok_or_else(|| malformed(request, "operation_id must be a string"))?;
    let view = runtime
        .integrations
        .operation(operation_id)
        .map_err(|integration| integration_error(request, integration))?
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::NotFound,
                format!("integration operation {operation_id} was not found"),
            )
        })?;
    let operation = &view.operation;
    Ok(json!({
        "operation": {
            "operation_id": operation.operation_id,
            "attempt_id": operation.attempt_id,
            "tool": operation.tool,
            "tool_version": operation.tool_version,
            "integration_id": operation.integration_id,
            "holder": operation.holder,
            "generation": operation.generation,
            "phase": operation.phase.as_str(),
            "arguments": operation.arguments,
            "resources": operation.resources,
            "started_at_ms": operation.started_at_ms,
            "updated_at_ms": operation.updated_at_ms,
        },
        "receipt": view.receipt.as_ref().map(receipt_json),
    }))
}

/// `integration_reconcile`: prove or disprove the effect of an interrupted
/// operation from durable evidence. The effect is never re-run.
pub(crate) fn reconcile(
    runtime: &WindRuntime,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let operation_id = request
        .payload
        .get("operation_id")
        .and_then(Value::as_str)
        .ok_or_else(|| malformed(request, "operation_id must be a string"))?;
    let receipts = runtime
        .integrations
        .reconcile(Some(operation_id))
        .map_err(|integration| integration_error(request, integration))?;
    let receipt = receipts.first().ok_or_else(|| {
        error(
            request,
            ErrorCode::NotFound,
            format!("integration operation {operation_id} was not found"),
        )
    })?;
    Ok(json!({
        "operation_id": receipt.operation_id,
        "decision": if receipt.status == wind_integration_sdk::ReceiptStatus::Succeeded {
            "reconciled"
        } else {
            "needs_attention"
        },
        "receipt": receipt_json(receipt),
    }))
}

/// Deterministic identity digest used to derive operation/attempt ids from the
/// idempotency key.
fn digest_hex(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Durable receipt rendered for the control plane.
fn receipt_json(receipt: &wind_integration_sdk::Receipt) -> Value {
    json!({
        "operation_id": receipt.operation_id,
        "attempt_id": receipt.attempt_id,
        "adapter_version": receipt.adapter_version,
        "external_operation_id": receipt.external_operation_id,
        "revisions": receipt.revisions,
        "effect_status": receipt.effect_status.as_str(),
        "status": receipt.status.as_str(),
        "artifacts": receipt.artifacts,
        "observed_at": receipt.observed_at.to_rfc3339_utc(),
        "diagnostics": receipt.diagnostics,
    })
}

pub(crate) fn integration_error(
    request: &ControlRequest,
    error: IntegrationRuntimeError,
) -> RuntimeError {
    let code = match &error {
        IntegrationRuntimeError::Unavailable { .. } => ErrorCode::CapabilityUnsupported,
        IntegrationRuntimeError::UnknownTool { .. } => ErrorCode::NotFound,
        IntegrationRuntimeError::Denied(_) => ErrorCode::PolicyDenied,
        IntegrationRuntimeError::Conflict(_) => ErrorCode::VersionConflict,
        IntegrationRuntimeError::Timeout(_) => ErrorCode::EffectUnknownRequiresReconcile,
        IntegrationRuntimeError::Failed(_) => ErrorCode::Internal,
        IntegrationRuntimeError::Store(_) => ErrorCode::StorageError,
        IntegrationRuntimeError::Internal(_) => ErrorCode::Internal,
    };
    RuntimeError::new(code, error.to_string(), request.request_id.as_str())
}
