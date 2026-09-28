//! Model usage control handlers.
//!
//! `usage_get` exists because the usage aggregate was durable but unreachable:
//! [`crate::ModelFacade::usage_totals`] reads the `model_usage` table, yet the
//! only callers in the repo were the CLI (which embeds the host) and tests. A
//! separate process -- the Tauri desktop shell -- had no control method for it,
//! so its Router tab could only render usage as "not exposed". The facade was
//! already one field access away from the handler, so the method was the missing
//! link, not a new capability.
//!
//! Two independent sources are returned, and they are NOT interchangeable:
//!
//! - `usage` is the **durable** aggregate: one row per committed model request
//!   in SQLite. It survives a host restart and is scoped by `task_id`.
//! - `gateway` is **process-local** `AtomicU64` counters plus a time-to-first-
//!   token average. Error counts and TTFT exist nowhere else, so a renderer that
//!   needs them has to read them here and must not present them as durable.

use serde_json::Value;

use crate::control::contract::malformed;
use crate::control::handler::request_support::{map_app, to_value};
use crate::WindRuntime;
use wind_kernel::{RuntimeError, SessionId};
use wind_protocol::control::ControlRequest;

/// `usage_get`: durable token/cost totals plus live gateway counters.
///
/// `task_id` is optional; absent means every session. It is the canonical
/// `SessionId` on the wire (validated at `control.rs:343`), which is the same
/// spelling `grants_get` and the task lifecycle use.
pub(crate) fn totals(
    runtime: &WindRuntime,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let session = match request.payload.get("task_id").and_then(Value::as_str) {
        Some(raw) => Some(
            SessionId::new(raw)
                .map_err(|_| malformed(request, "task_id is not a canonical session id"))?,
        ),
        None => None,
    };
    let usage = runtime
        .models
        .usage_totals(session.as_ref())
        .map_err(|app| map_app(request, app))?;
    Ok(json_merge(
        to_value(request, &usage)?,
        runtime.models.gateway_metrics().snapshot(),
    ))
}

/// `to_value` of a durable struct plus the gateway counters, without the
/// borrow dance a `json!` literal would need. `gateway` wins on a key clash:
/// it is the live reading, and the durable aggregate has no field by those
/// names today, so a clash would mean a future rename rather than a live bug.
fn json_merge(usage: Value, gateway: Value) -> Value {
    let Value::Object(mut fields) = usage else {
        return gateway;
    };
    if let Value::Object(counters) = gateway {
        fields.extend(counters);
    }
    Value::Object(fields)
}
