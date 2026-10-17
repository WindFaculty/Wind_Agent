//! `grants_decide`: record an approval decision over the control plane.
//!
//! `grants_get` could list a pending approval and nothing could resolve it, so
//! an effectful tool call left the turn in `WAITING_APPROVAL` until the TTL
//! expired, with the desktop renderer having no button to press. The decision
//! itself was never missing -- [`wind_security::ApprovalService::decide`] owns
//! the CAS transition, the expiry check and the principal check -- so this
//! module is the wire path to it and nothing more.
//!
//! ponytail: `decide_approval` erases `ApprovalError` into `AppError::Internal`
//! at the facade boundary, so a not-found or expired approval reports
//! `Internal` with the reason in the message. Map the codes properly if a
//! caller ever needs to branch on them.

use serde_json::{json, Value};

use crate::control::contract::malformed;
use crate::control::handler::request_support::map_app;
use crate::WindRuntime;
use wind_kernel::RuntimeError;
use wind_protocol::control::ControlRequest;

/// `grants_decide`: approve or deny one pending approval.
///
/// `approved` is read as a JSON boolean, so `"true"` is refused rather than
/// coerced -- a decision is not something to guess at. The response echoes the
/// durable decision, never the tool arguments the approval would authorize.
pub(crate) fn decide(
    runtime: &WindRuntime,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let approval_id = request
        .payload
        .get("approval_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| malformed(request, "approval_id must be a non-empty string"))?;
    let approved = request
        .payload
        .get("approved")
        .and_then(Value::as_bool)
        .ok_or_else(|| malformed(request, "approved must be a boolean"))?;
    let reason = request.payload.get("reason").and_then(Value::as_str);
    let decision = runtime
        .tools
        .decide_approval(approval_id, approved, reason)
        .map_err(|app| map_app(request, app))?;
    Ok(json!({
        "approval_id": decision.approval_id,
        "approved": decision.approved,
        "reason": decision.reason,
        "decided_at": decision.decided_at.to_rfc3339_utc(),
    }))
}
