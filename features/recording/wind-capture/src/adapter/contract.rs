//! The published tool contract: operation names, argument/reply schemas and
//! the `ToolDefinition` factory.
//!
//! Everything here is what the gate holds *before* a call is admitted. The
//! adapter itself is mechanics and never widens a grant, so the declarations
//! live apart from the state machine in the parent module: a schema is a
//! promise about the wire, and changing it must not require reading a
//! recording's field list.

use serde_json::{json, Value};

use wind_integration_sdk::{
    EffectClass, IdempotencySpec, PermissionSpec, ResourceRequirement, ToolDefinition,
    VerificationKind, VerificationSpec,
};

/// The operations this adapter publishes. The handshake advertises exactly
/// this list, and every entry is a tool the gate can dispatch.
pub const CAPTURE_OPERATIONS: &[&str] = &[
    "capture.start",
    "capture.pause",
    "capture.resume",
    "capture.stop",
    "capture.status",
    "capture.marker",
    // Merge finalized segments into a new artifact (desktop/10-film-recording:
    // the film UI's export action). Added after the original six so existing
    // handshakes keep their order; the tool list is compared as a set.
    "capture.export",
];

fn object_schema(required: &[&str], properties: Value) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": required,
        "properties": properties,
    })
}

/// The gate validates arguments against `input_schema` before it calls `invoke`,
/// so this must name every field `run` reads. An absent optional field takes
/// the default documented in `start_spec`; a field that is present but outside
/// its enum is refused there, never defaulted.
fn input_schema(tool: &str) -> Value {
    let required = match tool {
        "capture.start" => vec!["request_id", "recording_id"],
        "capture.marker" => vec!["request_id", "recording_id", "marker_id"],
        // A read: the gate keys every operation, the adapter reads no request id.
        "capture.status" => vec!["recording_id"],
        "capture.export" => vec!["request_id", "recording_id", "export_id"],
        _ => vec!["request_id", "recording_id"],
    };
    let properties = match tool {
        "capture.start" => json!({
            "request_id": {"type": "string", "minLength": 1},
            "recording_id": {"type": "string", "minLength": 1},
            "target_id": {"type": "string", "minLength": 1},
            "target_kind": {"type": "string", "enum": ["monitor", "window", "region"]},
            "title": {"type": "string", "minLength": 1},
            "profile": {"type": "string", "enum": ["efficient", "balanced", "quality"]},
            // Screen capture is a `High` risk capability and is approval-gated by
            // the broker. The token is read from the call arguments, so the
            // schema must accept it — otherwise `additionalProperties: false`
            // makes the approval impossible to present and no capture can ever
            // start. The adapter itself does not read this field.
            "approval_id": {"type": "string", "minLength": 1},
        }),
        "capture.marker" => json!({
            "request_id": {"type": "string", "minLength": 1},
            "recording_id": {"type": "string", "minLength": 1},
            "marker_id": {"type": "string", "minLength": 1},
            "label": {"type": "string", "minLength": 1},
        }),
        "capture.export" => json!({
            "request_id": {"type": "string", "minLength": 1},
            "recording_id": {"type": "string", "minLength": 1},
            "export_id": {"type": "string", "minLength": 1},
            // Absent means "every finalized, non-recovery segment".
            "segment_ids": {"type": "array", "items": {"type": "string", "minLength": 1}},
        }),
        _ => json!({
            "request_id": {"type": "string", "minLength": 1},
            "recording_id": {"type": "string", "minLength": 1},
        }),
    };
    object_schema(&required, properties)
}

/// The gate publishes `observation.payload` as the tool output, so this is the
/// shape a caller reads back: the control receipt, or a status read.
fn output_schema(tool: &str) -> Value {
    let state = json!({"type": "string", "enum": ["idle", "recording", "paused", "stopped"]});
    if tool == "capture.status" {
        return object_schema(
            &["state"],
            json!({
                "state": state,
                "total_frames": {"type": "integer"},
                "dropped_frames": {"type": "integer"},
                "segments": {"type": "integer"},
                // The full records behind the count, so a caller never has to
                // treat `segments` as a number it cannot resolve to ids.
                "segment_records": {"type": "array"},
            }),
        );
    }
    if tool == "capture.export" {
        return object_schema(
            &[
                "recording_id",
                "export_id",
                "artifact_id",
                "merged",
                "sources",
            ],
            json!({
                "recording_id": {"type": "string"},
                "export_id": {"type": "string"},
                "artifact_id": {"type": "string"},
                // True when the bytes were joined into one artifact; a real
                // recording is joined by the pinned FFmpeg remuxer.
                "merged": {"type": "boolean"},
                "sources": {"type": "array"},
                "byte_len": {"type": "integer"},
                "sha256": {"type": "string"},
                "path": {"type": ["string", "null"]},
                "duration_ms": {"type": ["integer", "null"]},
                "frame_count": {"type": ["integer", "null"]},
                "container": {"type": ["string", "null"]},
            }),
        );
    }
    let mut schema = json!({
        "recording_id": {"type": "string"},
        "operation": {"type": "string"},
        "state": state,
        "applied": {"type": "boolean"},
        "replayed": {"type": "boolean"},
        "detail": {"type": ["string", "null"]},
    });
    if tool == "capture.stop" {
        // A stop reports every segment the session produced, not just the one
        // it finalized: that is the list the caller attaches as take artifacts.
        schema["segment_records"] = json!({"type": "array"});
    }
    object_schema(
        &["recording_id", "operation", "state", "applied", "replayed"],
        schema,
    )
}

/// One published tool, with the schemas the gate validates against.
pub(super) fn tool(
    name: &str,
    description: &str,
    effect_class: EffectClass,
    resources: Vec<ResourceRequirement>,
    keyed: bool,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        version: 1,
        description: description.to_string(),
        input_schema: input_schema(name),
        output_schema: output_schema(name),
        effect_class,
        resources,
        timeout_ms: 10_000,
        cancelable: true,
        idempotency: if keyed {
            IdempotencySpec::keyed("request_id")
        } else {
            IdempotencySpec::none()
        },
        verification: VerificationSpec::new(VerificationKind::Postcondition, name),
        compensation: None,
        permissions: PermissionSpec::new(&["capture.control"]),
    }
}
