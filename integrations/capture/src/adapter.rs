//! Capture integration adapter (WA06.P1.T3).
//!
//! Maps the SDK tool contract onto the capture worker's idempotent recording
//! commands. The gate authorizes before `invoke`; the adapter is mechanics and
//! never widens a grant. Real media backends live behind the worker's ports,
//! so this adapter is transport-neutral.

use serde_json::{json, Value};

use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterOutcome, EffectClass, IdempotencySpec, IntegrationAdapter,
    IntegrationHandshake, PermissionSpec, ResourceRequirement, ResourceScope, ToolDefinition,
    VerificationKind, VerificationResult, VerificationSpec, PROTOCOL_VERSION,
};
use wind_security::grants::GrantSet;

use crate::control::{CaptureTarget, RecordingSpec, TargetKind};
use crate::error::CaptureError;
use crate::profile::QualityProfile;
use crate::segments::InMemorySegmentStore;
use crate::worker::{CaptureConfig, CaptureWorker};

pub const CAPTURE_OPERATIONS: &[&str] = &[
    "capture.start",
    "capture.pause",
    "capture.resume",
    "capture.stop",
    "capture.status",
    "capture.marker",
];

fn object_schema(required: &[&str], properties: Value) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": required,
        "properties": properties,
    })
}

fn tool(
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
        input_schema: object_schema(
            &["request_id"],
            json!({
                "request_id": {"type": "string"},
                "recording_id": {"type": "string"},
            }),
        ),
        output_schema: object_schema(&[], json!({})),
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

/// The capture adapter: a set of tools over one configured worker.
pub struct CaptureAdapter {
    worker: CaptureWorker,
    store: InMemorySegmentStore,
    grants: GrantSet,
    handshake: IntegrationHandshake,
}

impl CaptureAdapter {
    pub fn new(config: CaptureConfig, grants: GrantSet) -> Result<Self, CaptureError> {
        let worker = CaptureWorker::new(config)?;
        Ok(Self {
            worker,
            store: InMemorySegmentStore::new(),
            grants,
            handshake: IntegrationHandshake {
                integration_id: "capture".to_string(),
                integration_version: "1.0.0".to_string(),
                protocol_version: PROTOCOL_VERSION,
                application_version: Some("windows-baseline".to_string()),
                instance_id: "ins_capture".to_string(),
                supported_operations: CAPTURE_OPERATIONS.iter().map(|op| op.to_string()).collect(),
                permissions: vec!["capture.control".to_string()],
                resource_model: vec!["screen".to_string(), "audio".to_string()],
                health: wind_integration_sdk::Health::Healthy,
            },
        })
    }

    pub fn store(&self) -> &InMemorySegmentStore {
        &self.store
    }

    fn recording_id<'a>(&self, call: &'a AdapterCall) -> Result<&'a str, AdapterError> {
        call.arguments
            .get("recording_id")
            .and_then(Value::as_str)
            .ok_or_else(|| AdapterError::Invalid("recording_id is required".to_string()))
    }

    fn request_id<'a>(&self, call: &'a AdapterCall) -> Result<&'a str, AdapterError> {
        call.arguments
            .get("request_id")
            .and_then(Value::as_str)
            .ok_or_else(|| AdapterError::Invalid("request_id is required".to_string()))
    }

    fn start_spec(&self, call: &AdapterCall) -> Result<RecordingSpec, AdapterError> {
        let recording_id = self.recording_id(call)?;
        let target_id = call
            .arguments
            .get("target_id")
            .and_then(Value::as_str)
            .unwrap_or("monitor-1");
        let kind = match call
            .arguments
            .get("target_kind")
            .and_then(Value::as_str)
            .unwrap_or("monitor")
        {
            "window" => TargetKind::Window,
            "region" => TargetKind::Region,
            _ => TargetKind::Monitor,
        };
        let title = call
            .arguments
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Capture");
        let profile = match call
            .arguments
            .get("profile")
            .and_then(Value::as_str)
            .unwrap_or("efficient")
        {
            "balanced" => QualityProfile::balanced(),
            "quality" => QualityProfile::quality(),
            _ => QualityProfile::efficient(),
        };
        Ok(RecordingSpec::new(
            recording_id,
            CaptureTarget::new(target_id, kind, title),
            profile,
        ))
    }

    fn run(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, CaptureError> {
        let observed_at = wind_integration_sdk::fixtures::fixed_time();
        match call.tool.as_str() {
            "capture.start" => {
                let spec = self.start_spec(call).map_err(to_capture_error)?;
                let request_id = self.request_id(call).map_err(to_capture_error)?;
                let receipt =
                    self.worker
                        .start(&mut self.store, &spec, &self.grants, request_id, 0)?;
                Ok(capture_outcome(receipt, observed_at))
            }
            "capture.pause" => {
                let recording_id = self
                    .recording_id(call)
                    .map_err(to_capture_error)?
                    .to_string();
                let request_id = self.request_id(call).map_err(to_capture_error)?.to_string();
                let receipt = self.worker.pause(&recording_id, &request_id, 0)?;
                Ok(capture_outcome(receipt, observed_at))
            }
            "capture.resume" => {
                let recording_id = self
                    .recording_id(call)
                    .map_err(to_capture_error)?
                    .to_string();
                let request_id = self.request_id(call).map_err(to_capture_error)?.to_string();
                let receipt = self.worker.resume(&recording_id, &request_id, 0)?;
                Ok(capture_outcome(receipt, observed_at))
            }
            "capture.stop" => {
                let recording_id = self
                    .recording_id(call)
                    .map_err(to_capture_error)?
                    .to_string();
                let request_id = self.request_id(call).map_err(to_capture_error)?.to_string();
                let receipt = self.worker.stop(
                    &mut self.store,
                    &recording_id,
                    crate::control::StopReason::Requested,
                    &request_id,
                    0,
                )?;
                Ok(capture_outcome(receipt, observed_at))
            }
            "capture.status" => {
                let recording_id = self
                    .recording_id(call)
                    .map_err(to_capture_error)?
                    .to_string();
                let status = self.worker.status(&recording_id, 0)?;
                Ok(AdapterOutcome::Completed {
                    observation: observation(
                        observed_at,
                        json!({
                            "state": status.state.as_str(),
                            "total_frames": status.total_frames,
                            "dropped_frames": status.dropped_frames,
                            "segments": status.segments.len(),
                        }),
                    ),
                })
            }
            "capture.marker" => {
                let recording_id = self
                    .recording_id(call)
                    .map_err(to_capture_error)?
                    .to_string();
                let request_id = self.request_id(call).map_err(to_capture_error)?.to_string();
                let marker_id = call
                    .arguments
                    .get("marker_id")
                    .and_then(Value::as_str)
                    .unwrap_or("marker");
                let label = call
                    .arguments
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or(marker_id);
                let receipt =
                    self.worker
                        .marker(&recording_id, marker_id, label, &request_id, 0)?;
                Ok(capture_outcome(receipt, observed_at))
            }
            other => Err(CaptureError::InvalidRequest(format!(
                "unsupported capture operation {other:?}"
            ))),
        }
    }
}

fn capture_outcome(
    receipt: crate::control::ControlReceipt,
    observed_at: wind_kernel::Timestamp,
) -> AdapterOutcome {
    if receipt.applied {
        AdapterOutcome::NoEffect { observed_at }
    } else {
        AdapterOutcome::Completed {
            observation: observation(
                observed_at,
                json!({"replayed": true, "operation": receipt.operation}),
            ),
        }
    }
}

fn observation(
    observed_at: wind_kernel::Timestamp,
    payload: Value,
) -> wind_integration_sdk::AdapterObservation {
    let mut base = wind_integration_sdk::AdapterObservation::new(observed_at);
    base.payload = payload;
    base
}

fn to_capture_error(error: AdapterError) -> CaptureError {
    CaptureError::InvalidRequest(error.to_string())
}

impl IntegrationAdapter for CaptureAdapter {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }

    fn capability(&self) -> &str {
        "capture"
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        vec![
            tool(
                "capture.start",
                "start a recording",
                EffectClass::LongRunning,
                vec![ResourceRequirement::new(
                    "screen",
                    "selected",
                    ResourceScope::Shared,
                )],
                false,
            ),
            tool(
                "capture.pause",
                "pause the recording timeline",
                EffectClass::IdempotentWrite,
                vec![],
                true,
            ),
            tool(
                "capture.resume",
                "resume the recording timeline",
                EffectClass::IdempotentWrite,
                vec![],
                true,
            ),
            tool(
                "capture.stop",
                "finalize and stop the recording",
                EffectClass::IdempotentWrite,
                vec![],
                true,
            ),
            tool(
                "capture.status",
                "read the recording status",
                EffectClass::ReadOnly,
                vec![],
                false,
            ),
            tool(
                "capture.marker",
                "place an idempotent timeline marker",
                EffectClass::IdempotentWrite,
                vec![],
                true,
            ),
        ]
    }

    fn invoke(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        self.run(call).map_err(|error| match error {
            CaptureError::Ungranted { .. } | CaptureError::GrantRevoked { .. } => {
                AdapterError::Invalid(error.to_string())
            }
            other => AdapterError::Invalid(other.to_string()),
        })
    }

    fn verify(&self, _spec: &VerificationSpec, outcome: &AdapterOutcome) -> VerificationResult {
        match outcome {
            AdapterOutcome::Completed { .. } | AdapterOutcome::NoEffect { .. } => {
                VerificationResult::Satisfied
            }
            AdapterOutcome::Blocked { reason } => VerificationResult::Failed {
                reason: reason.clone(),
            },
            _ => VerificationResult::Unverifiable {
                reason: "capture outcome has no comparing observation".to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::{Codec, EncoderProbe};
    use crate::fixture;

    fn adapter() -> CaptureAdapter {
        let config = CaptureConfig::new(QualityProfile::efficient(), QualityProfile::efficient())
            .unwrap()
            .with_probes(vec![EncoderProbe::new(Codec::H264, true, 1920, 1080)]);
        CaptureAdapter::new(config, fixture::grant()).unwrap()
    }

    fn call(tool: &str, arguments: Value) -> AdapterCall {
        AdapterCall {
            operation_id: format!("op_{tool}"),
            attempt_id: format!("att_{tool}"),
            tool: tool.to_string(),
            tool_version: 1,
            arguments,
        }
    }

    #[test]
    fn the_adapter_publishes_the_capture_operations() {
        let adapter = adapter();
        let names: Vec<String> = adapter.tools().into_iter().map(|tool| tool.name).collect();
        for operation in CAPTURE_OPERATIONS {
            assert!(names.iter().any(|name| name == operation), "{operation}");
        }
        assert!(adapter.tools().iter().all(|tool| tool.validate().is_ok()));
    }

    #[test]
    fn start_then_status_roundtrips_and_replays() {
        let mut adapter = adapter();
        let args = json!({"request_id": "r1", "recording_id": "ses_1", "target_id": "monitor-1"});
        assert!(matches!(
            adapter
                .invoke(&call("capture.start", args.clone()))
                .unwrap(),
            AdapterOutcome::NoEffect { .. }
        ));
        // Replaying the request id is reported, not applied again.
        assert!(matches!(
            adapter.invoke(&call("capture.start", args)).unwrap(),
            AdapterOutcome::Completed { .. }
        ));
        let status = adapter
            .invoke(&call(
                "capture.status",
                json!({"request_id": "r2", "recording_id": "ses_1"}),
            ))
            .unwrap();
        match status {
            AdapterOutcome::Completed { observation } => {
                assert_eq!(observation.payload["state"], "recording");
            }
            other => panic!("unexpected outcome {other:?}"),
        }
    }

    #[test]
    fn an_ungranted_start_is_rejected() {
        let config = CaptureConfig::new(QualityProfile::efficient(), QualityProfile::efficient())
            .unwrap()
            .with_probes(vec![EncoderProbe::new(Codec::H264, true, 1920, 1080)]);
        let mut adapter = CaptureAdapter::new(config, GrantSet::default()).unwrap();
        let error = adapter
            .invoke(&call(
                "capture.start",
                json!({"request_id": "r1", "recording_id": "ses_1"}),
            ))
            .unwrap_err();
        assert!(matches!(error, AdapterError::Invalid(_)));
    }
}
