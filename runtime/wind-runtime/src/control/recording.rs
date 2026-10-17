//! Recording control handlers (desktop/10-film-recording).
//!
//! These are thin typed façades over [`crate::IntegrationRuntime`]: they map a
//! `recording_*` control request onto the capture plugin's published tools
//! (`capture.start` / `pause` / `resume` / `stop` / `status` / `export`) and run
//! them through `integration_dispatch`'s machinery — the production gate, the
//! durable operation and the plugin process — never a second side channel.
//!
//! One thing is not a pass-through: `holder`. `capture.start` is
//! `EffectClass::LongRunning`, so the gate retains the `screen:<target>` and
//! `recording:<id>` leases after the call returns
//! (`wind-integration-sdk/src/effect.rs:143-150`). Every later call of the same
//! recording must present the *same* holder, because the arbiter admits a
//! re-acquire by the holder that already owns the key and refuses everyone else
//! (`wind-workspace/src/resources/lease.rs:164-179`). The recording id is that
//! holder: a stable, caller-visible identity that cannot act on another
//! recording.

use serde_json::{Map, Value};

use crate::control::contract::{error, malformed};
use crate::control::integration::dispatch_tool;
use crate::WindRuntime;
use wind_kernel::{ErrorCode, RuntimeError};
use wind_protocol::control::{ControlMethod, ControlRequest};

/// The capture plugin's published tools, by control method.
const CAPTURE_START: &str = "capture.start";
/// The default target `capture.start` applies to an absent `target_id`
/// (`wind-capture/src/adapter.rs:159`). The gate resolves the tool's
/// `screen:{{target_id}}` resource from the arguments *before* the plugin can
/// apply a default, and refuses an unrenderable template
/// (`integration_runtime failure: resource template {{target_id}} requires a
/// non-empty string argument`), so the runtime must send the same default.
const DEFAULT_TARGET_ID: &str = "monitor-1";
/// The one live recording's tool namespace.
const CAPTURE_PAUSE: &str = "capture.pause";
const CAPTURE_RESUME: &str = "capture.resume";
const CAPTURE_STOP: &str = "capture.stop";
const CAPTURE_STATUS: &str = "capture.status";
const CAPTURE_EXPORT: &str = "capture.export";

/// Dispatch one recording method to the capture plugin.
pub(crate) fn dispatch(
    runtime: &WindRuntime,
    generation: u64,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    match request.method {
        ControlMethod::RecordingStart => start(runtime, generation, request),
        ControlMethod::RecordingPause => control(runtime, generation, request, CAPTURE_PAUSE),
        ControlMethod::RecordingResume => control(runtime, generation, request, CAPTURE_RESUME),
        ControlMethod::RecordingStop => {
            control(runtime, generation, request, CAPTURE_STOP).map(hoist_segments)
        }
        ControlMethod::RecordingStatus => {
            let recording_id = required_string(request, "recording_id")?;
            let mut arguments = Map::new();
            arguments.insert("recording_id".into(), Value::String(recording_id.clone()));
            let view = dispatch_tool(
                runtime,
                request,
                CAPTURE_STATUS.to_string(),
                1,
                Value::Object(arguments),
                generation,
                Some(recording_id),
                operation_id(request),
                None,
            )?;
            Ok(hoist_segments(view))
        }
        ControlMethod::RecordingExport => export(runtime, generation, request),
        // The dispatch arm in `handler.rs` routes only recording methods here.
        other => Err(error(
            request,
            ErrorCode::InvalidCommand,
            format!("{} is not a recording method", other.as_str()),
        )),
    }
}

fn start(
    runtime: &WindRuntime,
    generation: u64,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let recording_id = required_string(request, "recording_id")?;
    let mut arguments = Map::new();
    arguments.insert(
        "request_id".into(),
        Value::String(plugin_request_id(request)),
    );
    arguments.insert("recording_id".into(), Value::String(recording_id.clone()));
    let target_id =
        optional_string(request, "target_id")?.unwrap_or_else(|| DEFAULT_TARGET_ID.to_string());
    arguments.insert("target_id".into(), Value::String(target_id));
    for field in ["target_kind", "title", "profile", "approval_id"] {
        if let Some(value) = optional_string(request, field)? {
            arguments.insert(field.into(), Value::String(value));
        }
    }
    dispatch_tool(
        runtime,
        request,
        CAPTURE_START.to_string(),
        1,
        Value::Object(arguments),
        generation,
        Some(recording_id),
        operation_id(request),
        attempt_id(request),
    )
}

fn control(
    runtime: &WindRuntime,
    generation: u64,
    request: &ControlRequest,
    tool: &str,
) -> Result<Value, RuntimeError> {
    let recording_id = required_string(request, "recording_id")?;
    let mut arguments = Map::new();
    arguments.insert(
        "request_id".into(),
        Value::String(plugin_request_id(request)),
    );
    arguments.insert("recording_id".into(), Value::String(recording_id.clone()));
    dispatch_tool(
        runtime,
        request,
        tool.to_string(),
        1,
        Value::Object(arguments),
        generation,
        Some(recording_id),
        operation_id(request),
        attempt_id(request),
    )
}

fn export(
    runtime: &WindRuntime,
    generation: u64,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let recording_id = required_string(request, "recording_id")?;
    let export_id = required_string(request, "export_id")?;
    let mut arguments = Map::new();
    arguments.insert(
        "request_id".into(),
        Value::String(plugin_request_id(request)),
    );
    arguments.insert("recording_id".into(), Value::String(recording_id.clone()));
    arguments.insert("export_id".into(), Value::String(export_id));
    if let Some(segment_ids) = request.payload.get("segment_ids") {
        let ids = segment_ids
            .as_array()
            .ok_or_else(|| malformed(request, "segment_ids must be an array of strings"))?;
        if !ids.iter().all(Value::is_string) {
            return Err(malformed(
                request,
                "segment_ids must be an array of strings",
            ));
        }
        arguments.insert("segment_ids".into(), segment_ids.clone());
    }
    dispatch_tool(
        runtime,
        request,
        CAPTURE_EXPORT.to_string(),
        1,
        Value::Object(arguments),
        generation,
        Some(recording_id),
        operation_id(request),
        attempt_id(request),
    )
}

/// The tool output already carries `segment_records`; hoist the same list to
/// the top level so a caller reads the segments a `stop`/`status` produced
/// without walking into the integration envelope. Absent records stay absent.
fn hoist_segments(mut view: Value) -> Value {
    let records = view
        .get("output")
        .and_then(|output| output.get("segment_records"))
        .cloned();
    if let (Some(records), Some(object)) = (records, view.as_object_mut()) {
        object.insert("segments".into(), records);
    }
    view
}

/// A mutating recording call replays through the control idempotency cache, so
/// the integration operation id is derived from the idempotency key: the same
/// key reaches the gate as the same operation, and a different payload under
/// the same key is already refused one layer up (`handler.rs`).
///
/// The token is the key itself, reduced to `[A-Za-z0-9_-]`: the ids travel in
/// durable receipts an operator reads, and the key is already unique per
/// producer (`AppCore::next_key`), so a digest would only hide it.
fn operation_id(request: &ControlRequest) -> Option<String> {
    request
        .idempotency_key
        .as_ref()
        .map(|_| format!("iop_{}", token(request)))
}

/// The plugin keys its own idempotency ledger by this value, so it must be
/// stable across a replay of the same control request and distinct between
/// requests.
fn plugin_request_id(request: &ControlRequest) -> String {
    format!("req_{}", token(request))
}

/// The attempt id the gate and the approval digest bind, derived the same way
/// as the operation id so both are stable per request.
fn attempt_id(request: &ControlRequest) -> Option<String> {
    request
        .idempotency_key
        .as_ref()
        .map(|_| format!("att_{}", token(request)))
}

fn token(request: &ControlRequest) -> String {
    let raw = match request.idempotency_key.as_ref() {
        Some(key) => key.as_str().to_string(),
        None => request.request_id.as_str().to_string(),
    };
    let mut token = String::with_capacity(raw.len().min(48));
    for ch in raw.chars() {
        if token.len() >= 48 {
            break;
        }
        token.push(if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            ch
        } else {
            '_'
        });
    }
    if token.is_empty() {
        "req".to_string()
    } else {
        token
    }
}

fn required_string(request: &ControlRequest, field: &str) -> Result<String, RuntimeError> {
    request
        .payload
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| malformed(request, format!("{field} must be a non-empty string")))
}

fn optional_string(request: &ControlRequest, field: &str) -> Result<Option<String>, RuntimeError> {
    match request.payload.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => {
            let value = value.trim();
            if value.is_empty() {
                Err(malformed(
                    request,
                    format!("{field} must be a non-empty string"),
                ))
            } else {
                Ok(Some(value.to_string()))
            }
        }
        Some(_) => Err(malformed(request, format!("{field} must be a string"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wind_kernel::RequestId;

    fn request(method: ControlMethod, payload: Value) -> ControlRequest {
        ControlRequest {
            request_id: RequestId::new("req-test").unwrap(),
            protocol_version: wind_protocol::control::CURRENT_CONTROL_PROTOCOL_VERSION,
            deadline_ms: None,
            idempotency_key: None,
            method,
            payload: payload.as_object().cloned().unwrap_or_default(),
        }
    }

    #[test]
    fn required_and_optional_fields_are_typed() {
        let missing = request(ControlMethod::RecordingStop, json!({}));
        assert!(required_string(&missing, "recording_id").is_err());

        let blank = request(ControlMethod::RecordingStop, json!({"recording_id": " "}));
        assert!(required_string(&blank, "recording_id").is_err());

        let typed = request(ControlMethod::RecordingStart, json!({"title": 3}));
        assert!(optional_string(&typed, "title").is_err());
        let absent = request(ControlMethod::RecordingStart, json!({}));
        assert_eq!(optional_string(&absent, "title").unwrap(), None);
    }

    /// The same key answers with the same plugin request id and operation id;
    /// a different key answers differently. A replay must reach the plugin's
    /// own idempotency ledger, not a second recording.
    #[test]
    fn plugin_request_and_operation_ids_are_stable_per_key() {
        let mut first = request(
            ControlMethod::RecordingStart,
            json!({"recording_id": "rec_1"}),
        );
        first.idempotency_key = Some(wind_protocol::version::IdempotencyKey::new("k1").unwrap());
        let mut same = first.clone();
        same.request_id = RequestId::new("req-other").unwrap();
        let mut other = first.clone();
        other.idempotency_key = Some(wind_protocol::version::IdempotencyKey::new("k2").unwrap());

        assert_eq!(plugin_request_id(&first), plugin_request_id(&same));
        assert_eq!(operation_id(&first), operation_id(&same));
        assert_eq!(attempt_id(&first), attempt_id(&same));
        assert_ne!(plugin_request_id(&first), plugin_request_id(&other));
        assert_ne!(operation_id(&first), operation_id(&other));
        // The ids are readable and predictable because an operator reads them
        // in receipts and the approval digest binds them.
        assert_eq!(operation_id(&first).as_deref(), Some("iop_k1"));
        assert_eq!(attempt_id(&first).as_deref(), Some("att_k1"));
        assert_eq!(plugin_request_id(&first), "req_k1");
        assert!(operation_id(&request(ControlMethod::RecordingStatus, json!({}))).is_none());
        // A read has no key, so its request id is the seed instead.
        assert_eq!(
            plugin_request_id(&request(ControlMethod::RecordingStatus, json!({}))),
            "req_req-test",
            "a read's plugin request id comes from the control request id"
        );
    }
}
