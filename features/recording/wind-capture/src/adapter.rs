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

/// A capture failure the environment caused — a lost device, a reached disk
/// reserve, no encoder or no FFmpeg — is not a bad call. `Crashed` is the SDK's
/// recoverable bucket, so the host re-probes the worker instead of blaming the
/// request. Everything else stays `Invalid`.
fn map_capture_error(error: CaptureError) -> AdapterError {
    match error {
        CaptureError::DeviceLost { .. }
        | CaptureError::DiskReserve { .. }
        | CaptureError::EncoderUnavailable { .. }
        | CaptureError::FFmpegUnavailable(_) => AdapterError::Crashed(error.to_string()),
        other => AdapterError::Invalid(other.to_string()),
    }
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
        self.run(call).map_err(map_capture_error)
    }

    fn verify(&self, spec: &VerificationSpec, outcome: &AdapterOutcome) -> VerificationResult {
        let observation = match outcome {
            AdapterOutcome::Completed { observation } => observation,
            AdapterOutcome::Blocked { reason } => {
                return VerificationResult::Failed {
                    reason: reason.clone(),
                }
            }
            AdapterOutcome::Reconcile { reason, .. } | AdapterOutcome::Reobserve { reason, .. } => {
                return VerificationResult::Unverifiable {
                    reason: reason.clone(),
                }
            }
            AdapterOutcome::NoEffect { .. } => {
                return VerificationResult::Unverifiable {
                    reason: "the outcome records no observation to compare".to_string(),
                }
            }
        };
        match spec.kind {
            VerificationKind::Postcondition => verify_postcondition(spec, observation),
            other => VerificationResult::Unverifiable {
                reason: format!("the capture adapter cannot verify {other:?} from an observation"),
            },
        }
    }
}

/// A `Postcondition` holds only when the recorded observation names the
/// recording state it reached: a control call or a status read that reports no
/// state has proved nothing. An idempotent replay is reported as unverifiable
/// because it deliberately did not re-observe the state. `expected`, when the
/// manifest supplies it, is matched field by field against the payload.
fn verify_postcondition(
    spec: &VerificationSpec,
    observation: &wind_integration_sdk::AdapterObservation,
) -> VerificationResult {
    match observation.payload.get("state") {
        Some(Value::String(state)) if !state.is_empty() => {
            if let Some(expected) = &spec.expected {
                if !contains_expectation(&observation.payload, expected) {
                    return VerificationResult::Failed {
                        reason: format!("the recorded state does not match {expected}"),
                    };
                }
            }
            VerificationResult::Satisfied
        }
        Some(state) => VerificationResult::Failed {
            reason: format!("the observation reports state {state}, not a recording state"),
        },
        None if observation.payload.get("replayed") == Some(&Value::Bool(true)) => {
            VerificationResult::Unverifiable {
                reason: "an idempotent replay did not re-observe the postcondition".to_string(),
            }
        }
        None => VerificationResult::Failed {
            reason: format!("{} reported no recording state", spec.target),
        },
    }
}

/// Recursive subset match: every key of `expected` must be present in
/// `observed` with a matching value. Scalars and arrays compare exactly.
fn contains_expectation(observed: &Value, expected: &Value) -> bool {
    match (observed, expected) {
        (Value::Object(observed), Value::Object(expected)) => {
            expected.iter().all(|(key, value)| {
                observed
                    .get(key)
                    .is_some_and(|found| contains_expectation(found, value))
            })
        }
        _ => observed == expected,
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

    /// The verification contract a published tool actually declares.
    fn spec_for(adapter: &CaptureAdapter, tool_name: &str) -> VerificationSpec {
        adapter
            .tools()
            .into_iter()
            .find(|tool| tool.name == tool_name)
            .expect("the tool is published")
            .verification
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

    #[test]
    fn a_reported_recording_state_satisfies_the_postcondition() {
        let mut adapter = adapter();
        adapter
            .invoke(&call(
                "capture.start",
                json!({"request_id": "r1", "recording_id": "ses_1", "target_id": "monitor-1"}),
            ))
            .unwrap();
        let spec = spec_for(&adapter, "capture.status");
        let outcome = adapter
            .invoke(&call(
                "capture.status",
                json!({"request_id": "r2", "recording_id": "ses_1"}),
            ))
            .unwrap();
        assert_eq!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Satisfied
        );
    }

    #[test]
    fn a_state_other_than_the_expected_one_fails_the_postcondition() {
        let mut adapter = adapter();
        adapter
            .invoke(&call(
                "capture.start",
                json!({"request_id": "r1", "recording_id": "ses_1", "target_id": "monitor-1"}),
            ))
            .unwrap();
        let mut spec = spec_for(&adapter, "capture.status");
        let outcome = adapter
            .invoke(&call(
                "capture.status",
                json!({"request_id": "r2", "recording_id": "ses_1"}),
            ))
            .unwrap();
        // The recording is still recording, not stopped.
        spec.expected = Some(json!({"state": "stopped"}));
        assert!(matches!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn a_read_that_reports_no_state_fails_the_postcondition() {
        let mut adapter = adapter();
        adapter
            .invoke(&call(
                "capture.start",
                json!({"request_id": "r1", "recording_id": "ses_1", "target_id": "monitor-1"}),
            ))
            .unwrap();
        let spec = spec_for(&adapter, "capture.status");
        let mut outcome = adapter
            .invoke(&call(
                "capture.status",
                json!({"request_id": "r2", "recording_id": "ses_1"}),
            ))
            .unwrap();
        let AdapterOutcome::Completed { observation } = &mut outcome else {
            panic!("a status read completes");
        };
        observation
            .payload
            .as_object_mut()
            .expect("the payload is an object")
            .remove("state");
        assert!(matches!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn a_replay_and_a_silent_outcome_are_never_satisfied() {
        let mut adapter = adapter();
        let spec = spec_for(&adapter, "capture.start");
        let args = json!({"request_id": "r1", "recording_id": "ses_1", "target_id": "monitor-1"});
        let applied = adapter
            .invoke(&call("capture.start", args.clone()))
            .unwrap();
        // The applied start records no observation at all, so its postcondition
        // is unproven rather than satisfied.
        assert!(matches!(
            adapter.verify(&spec, &applied),
            VerificationResult::Unverifiable { .. }
        ));

        let replay = adapter.invoke(&call("capture.start", args)).unwrap();
        assert!(matches!(
            adapter.verify(&spec, &replay),
            VerificationResult::Unverifiable { .. }
        ));

        let blocked = AdapterOutcome::Blocked {
            reason: "the capture target is gone".to_string(),
        };
        assert!(matches!(
            adapter.verify(&spec, &blocked),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn an_environment_failure_is_recoverable_not_a_bad_call() {
        for error in [
            CaptureError::DeviceLost {
                device: "mic-1".to_string(),
            },
            CaptureError::DiskReserve {
                free_bytes: 10,
                reserve_bytes: 4096,
            },
            CaptureError::EncoderUnavailable {
                profile: "quality".to_string(),
            },
            CaptureError::FFmpegUnavailable("ffmpeg is not on PATH".to_string()),
        ] {
            assert!(
                matches!(map_capture_error(error.clone()), AdapterError::Crashed(_)),
                "{error} must be recoverable"
            );
        }
        // A missing grant is still the caller's problem.
        assert!(matches!(
            map_capture_error(CaptureError::Ungranted {
                resource: "screen:monitor-1".to_string()
            }),
            AdapterError::Invalid(_)
        ));
    }
}
