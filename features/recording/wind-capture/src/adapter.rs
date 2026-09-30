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
use crate::segments::SegmentStore;
use crate::worker::{CaptureConfig, CaptureWorker, SegmentSource};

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
            }),
        );
    }
    object_schema(
        &["recording_id", "operation", "state", "applied", "replayed"],
        json!({
            "recording_id": {"type": "string"},
            "operation": {"type": "string"},
            "state": state,
            "applied": {"type": "boolean"},
            "replayed": {"type": "boolean"},
            "detail": {"type": ["string", "null"]},
        }),
    )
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

/// The capture adapter: a set of tools over one configured worker.
///
/// The contract surface — handshake, published tools, verification — is served
/// with nothing configured, so a host can still negotiate and probe a machine.
/// The two things a *recording* needs are not: they are the caller's, and
/// `capture.start` is refused without them rather than quietly faked.
pub struct CaptureAdapter {
    worker: CaptureWorker,
    /// Where segments are written. `None` until [`Self::with_store`].
    store: Option<Box<dyn SegmentStore>>,
    /// The bytes half the next admitted recording gets. `None` until
    /// [`Self::with_source`], and consumed by the start that uses it.
    source: Option<SegmentSource>,
    grants: GrantSet,
    handshake: IntegrationHandshake,
}

impl CaptureAdapter {
    pub fn new(config: CaptureConfig, grants: GrantSet) -> Result<Self, CaptureError> {
        let worker = CaptureWorker::new(config)?;
        Ok(Self {
            worker,
            store: None,
            source: None,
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

    /// Attach the store segments are written to. Required before
    /// `capture.start` and `capture.stop`; there is no default.
    ///
    /// The refusal is the point. An adapter with no store can only record into
    /// the process heap, and nothing in the published reply says so: a caller
    /// reads `state: recording` and `segments: 1` and has no way to learn the
    /// bytes die with the plugin. A loud refusal at start costs one call;
    /// a silent RAM-only recording costs the recording.
    pub fn with_store(mut self, store: impl SegmentStore + 'static) -> Self {
        self.store = Some(Box::new(store));
        self
    }

    /// Attach the bytes half for the next `capture.start`. Optional, and its
    /// default is labelled rather than silent: without it a recording stays on
    /// [`SegmentSource::Synthetic`], and that arm's segments publish in the
    /// internal `wseg` container instead of a real one — `finalize` and
    /// `finalize_container` are chosen by the arm, so a synthetic recording
    /// cannot publish a row that reads as `mp4`.
    ///
    /// Consumed by the first start that is actually applied, because
    /// `SegmentSource` is neither `Clone` nor shareable: a second recording
    /// needs its own. Refused by `finalize_container` if the encoder this worker
    /// selected is not a real container, so attach a source *and* a matching
    /// encoder probe — the source does not upgrade the container.
    pub fn with_source(mut self, source: SegmentSource) -> Self {
        self.source = Some(source);
        self
    }

    /// The attached store, or `None` before one is. Read-only on purpose: a
    /// caller that needs to write reaches the store through the tools.
    pub fn store(&self) -> Option<&dyn SegmentStore> {
        self.store.as_deref()
    }

    /// The store, or the refusal that keeps an unconfigured adapter from
    /// recording into memory. Takes the field rather than `&mut self`, so the
    /// borrow stays on the store alone and the worker beside it stays reachable.
    fn require_store<'s>(
        store: &'s mut Option<Box<dyn SegmentStore>>,
    ) -> Result<&'s mut (dyn SegmentStore + 's), CaptureError> {
        match store.as_mut() {
            Some(store) => Ok(&mut **store),
            None => Err(CaptureError::InvalidRequest(
                "no segment store is attached: a capture started through the adapter would \
                 write to process memory and die with it, and the published reply cannot say \
                 so; call CaptureAdapter::with_store before capture.start"
                    .to_string(),
            )),
        }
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

    fn marker_id<'a>(&self, call: &'a AdapterCall) -> Result<&'a str, AdapterError> {
        call.arguments
            .get("marker_id")
            .and_then(Value::as_str)
            .ok_or_else(|| AdapterError::Invalid("marker_id is required".to_string()))
    }

    /// An absent optional field takes the default the schema documents. A field
    /// that is present but outside its enum is a bad call: defaulting it would
    /// record something the caller never asked for and report success.
    fn start_spec(&self, call: &AdapterCall) -> Result<RecordingSpec, CaptureError> {
        let recording_id = self.recording_id(call).map_err(to_capture_error)?;
        let target_id = call
            .arguments
            .get("target_id")
            .and_then(Value::as_str)
            .unwrap_or("monitor-1");
        let kind = match call.arguments.get("target_kind").and_then(Value::as_str) {
            None | Some("monitor") => TargetKind::Monitor,
            Some("window") => TargetKind::Window,
            Some("region") => TargetKind::Region,
            Some(other) => {
                return Err(CaptureError::InvalidRequest(format!(
                    "unknown target_kind {other:?}"
                )));
            }
        };
        let title = call
            .arguments
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Capture");
        let profile = match call.arguments.get("profile").and_then(Value::as_str) {
            None | Some("efficient") => QualityProfile::efficient(),
            Some("balanced") => QualityProfile::balanced(),
            Some("quality") => QualityProfile::quality(),
            Some(other) => {
                return Err(CaptureError::InvalidProfile {
                    reason: format!("unknown profile {other:?}"),
                });
            }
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
                let spec = self.start_spec(call)?;
                let request_id = self.request_id(call).map_err(to_capture_error)?;
                let store = Self::require_store(&mut self.store)?;
                let receipt = self
                    .worker
                    .start(store, &spec, &self.grants, request_id, 0)?;
                // The bytes half is attached only to a recording this call
                // actually admitted. A replay or an already-active start
                // created nothing, so the source stays pending for the next one
                // rather than being consumed by a recording that never began.
                if receipt.applied {
                    let recording = self
                        .worker
                        .recording_mut(&spec.recording_id)
                        .expect("an applied start inserted the recording");
                    if let Some(source) = self.source.take() {
                        recording.source = source;
                    }
                }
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
                let store = Self::require_store(&mut self.store)?;
                let receipt = self.worker.stop(
                    store,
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
                let marker_id = self.marker_id(call).map_err(to_capture_error)?;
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

/// The receipt is the only account of what happened, so it is reported whole.
/// `NoEffect` is the SDK's "a pure read" and the gate turns it into a receipt
/// with no observation at all, so a control call that changed state must report
/// `Completed`. The three outcomes stay distinguishable: a replay carries the
/// first receipt, a no-op carries the state that was already correct.
fn capture_outcome(
    receipt: crate::control::ControlReceipt,
    observed_at: wind_kernel::Timestamp,
) -> AdapterOutcome {
    AdapterOutcome::Completed {
        observation: observation(
            observed_at,
            json!({
                "recording_id": receipt.recording_id,
                "operation": receipt.operation,
                "state": receipt.state.as_str(),
                "applied": receipt.applied,
                "replayed": receipt.replayed,
                "detail": receipt.detail,
            }),
        ),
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
        // Every tool names what it touches. An empty resource list is refused
        // before any grant, so declaring nothing would make the tool
        // undispatchable — and worse, an empty list also means no lease, so two
        // concurrent `capture.stop` calls would both commit. The recording
        // itself is the unit of write contention, and it is keyed by
        // `recording_id` so one caller cannot act on another's recording.
        let recording = |scope: ResourceScope| {
            vec![ResourceRequirement::new(
                "recording",
                "{{recording_id}}",
                scope,
            )]
        };
        vec![
            tool(
                "capture.start",
                "start a recording",
                EffectClass::LongRunning,
                vec![
                    ResourceRequirement::new("screen", "{{target_id}}", ResourceScope::Exclusive),
                    ResourceRequirement::new(
                        "recording",
                        "{{recording_id}}",
                        ResourceScope::Exclusive,
                    ),
                ],
                false,
            ),
            tool(
                "capture.pause",
                "pause the recording timeline",
                EffectClass::IdempotentWrite,
                recording(ResourceScope::Exclusive),
                true,
            ),
            tool(
                "capture.resume",
                "resume the recording timeline",
                EffectClass::IdempotentWrite,
                recording(ResourceScope::Exclusive),
                true,
            ),
            tool(
                "capture.stop",
                "finalize and stop the recording",
                EffectClass::IdempotentWrite,
                recording(ResourceScope::Exclusive),
                true,
            ),
            tool(
                "capture.status",
                "read the recording status",
                EffectClass::ReadOnly,
                recording(ResourceScope::Shared),
                false,
            ),
            tool(
                "capture.marker",
                "place an idempotent timeline marker",
                EffectClass::IdempotentWrite,
                recording(ResourceScope::Exclusive),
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
/// state has proved nothing. A receipt that applied nothing — an idempotent
/// replay or a state that was already correct — did not re-observe the state,
/// so it is unverifiable rather than satisfied. `expected`, when the manifest
/// supplies it, is matched field by field against the payload.
fn verify_postcondition(
    spec: &VerificationSpec,
    observation: &wind_integration_sdk::AdapterObservation,
) -> VerificationResult {
    match observation.payload.get("state") {
        Some(Value::String(state)) if !state.is_empty() => {
            if observation.payload.get("applied") == Some(&Value::Bool(false)) {
                return VerificationResult::Unverifiable {
                    reason: "no new effect, so the state was not re-observed".to_string(),
                };
            }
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
    use crate::segments::InMemorySegmentStore;
    use wind_integration_sdk::validate_arguments;

    fn config() -> CaptureConfig {
        CaptureConfig::new(QualityProfile::efficient(), QualityProfile::efficient())
            .unwrap()
            .with_probes(vec![EncoderProbe::new(Codec::H264, true, 1920, 1080)])
    }

    /// An adapter with a store attached, which is what `capture.start` now
    /// requires. A store of its own per adapter, so a test can assert on it.
    fn adapter() -> CaptureAdapter {
        CaptureAdapter::new(config(), fixture::grant())
            .unwrap()
            .with_store(InMemorySegmentStore::new())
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

    /// The contract a published tool declares, as the gate holds it.
    fn tool_for(adapter: &CaptureAdapter, tool_name: &str) -> ToolDefinition {
        adapter
            .tools()
            .into_iter()
            .find(|tool| tool.name == tool_name)
            .expect("the tool is published")
    }

    /// The arguments a control operation reads.
    fn control(request_id: &str) -> Value {
        json!({"request_id": request_id, "recording_id": "ses_1"})
    }

    /// The verification contract a published tool actually declares.
    fn spec_for(adapter: &CaptureAdapter, tool_name: &str) -> VerificationSpec {
        tool_for(adapter, tool_name).verification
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
        let started = adapter
            .invoke(&call("capture.start", args.clone()))
            .unwrap();
        let replayed = adapter.invoke(&call("capture.start", args)).unwrap();
        // Both answer `Completed`: each reports the receipt it holds, and only
        // the first one applied.
        assert!(matches!(started, AdapterOutcome::Completed { .. }));
        assert!(matches!(replayed, AdapterOutcome::Completed { .. }));
        assert_eq!(adapter.worker.recordings().count(), 1);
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
        let mut adapter = CaptureAdapter::new(config(), GrantSet::default())
            .unwrap()
            .with_store(InMemorySegmentStore::new());
        let error = adapter
            .invoke(&call(
                "capture.start",
                json!({"request_id": "r1", "recording_id": "ses_1"}),
            ))
            .unwrap_err();
        assert!(matches!(error, AdapterError::Invalid(_)));
    }

    /// The store has no default. An adapter without one could only record into
    /// the process heap, and the published reply — `state: recording`,
    /// `segments: 1` — has no field that says the bytes are about to die with
    /// the plugin, so the refusal has to happen at the call.
    #[test]
    fn a_start_with_no_store_is_refused_rather_than_recorded_into_memory() {
        let mut adapter = CaptureAdapter::new(config(), fixture::grant()).unwrap();
        assert!(
            adapter.store().is_none(),
            "an unconfigured adapter owns no store to write to"
        );
        let error = adapter
            .invoke(&call("capture.start", control("r1")))
            .unwrap_err();
        assert!(matches!(error, AdapterError::Invalid(_)), "{error}");
        assert_eq!(adapter.worker.recordings().count(), 0, "nothing started");

        // The contract surface is still served, so a host can negotiate.
        assert!(adapter.tools().iter().all(|tool| tool.validate().is_ok()));
    }

    /// Attaching a store is what makes a start work, and the bytes land in the
    /// store the caller chose.
    #[test]
    fn an_attached_store_receives_the_segments_a_start_produces() {
        let mut adapter = adapter();
        adapter
            .invoke(&call("capture.start", control("r1")))
            .unwrap();
        adapter
            .invoke(&call("capture.stop", control("r2")))
            .unwrap();
        let store = adapter.store().expect("a store is attached");
        assert_eq!(store.published_ids().len(), 1, "the stop published it");
        assert!(!store.load_manifest().is_empty());
    }

    /// The source's default is labelled, not silent: an unconfigured adapter
    /// leaves a recording on the synthetic arm, and that arm's segments publish
    /// in the internal `wseg` container, so no manifest row can read as `mp4`.
    #[test]
    fn an_unconfigured_source_leaves_a_labelled_synthetic_recording() {
        let mut adapter = adapter();
        adapter
            .invoke(&call("capture.start", control("r1")))
            .unwrap();
        adapter
            .invoke(&call("capture.stop", control("r2")))
            .unwrap();
        let recording = adapter.worker.recording("ses_1").expect("recording");
        assert!(!recording.source.is_real(), "no device was opened");

        let mut manifest = adapter
            .store()
            .expect("a store is attached")
            .load_manifest();
        let segment = manifest.remove(0);
        assert_eq!(segment.state, crate::segments::SegmentState::Finalized);
        assert_eq!(
            segment.container, "wseg",
            "a synthetic arm cannot publish a row that reads as a real container"
        );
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
    fn an_applied_call_satisfies_its_postcondition() {
        let mut adapter = adapter();
        let spec = spec_for(&adapter, "capture.start");
        let args = json!({"request_id": "r1", "recording_id": "ses_1", "target_id": "monitor-1"});
        let applied = adapter
            .invoke(&call("capture.start", args.clone()))
            .unwrap();
        // The applied start names the state it reached, so the postcondition it
        // declares is now provable.
        assert!(adapter.verify(&spec, &applied).is_satisfied());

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

    /// The gate refuses an argument the schema does not declare, so a start the
    /// code reads has to survive the schema the tool publishes.
    #[test]
    fn a_full_start_argument_object_passes_the_declared_schema() {
        let adapter = adapter();
        let tool = tool_for(&adapter, "capture.start");
        let schema = tool.input_schema.clone();
        let fields = schema["properties"].as_object().expect("declared");
        for field in [
            "request_id",
            "recording_id",
            "target_id",
            "target_kind",
            "title",
            "profile",
        ] {
            assert!(fields.contains_key(field), "{field} is read, so declare it");
        }
        // Six fields the adapter reads, plus `approval_id`, which the adapter
        // does not read but the broker does: screen capture is approval-gated,
        // and `additionalProperties: false` would otherwise make presenting the
        // approval impossible.
        assert_eq!(
            fields.len(),
            7,
            "only fields something actually reads are declared"
        );

        let arguments = json!({
            "request_id": "r1",
            "recording_id": "ses_1",
            "target_id": "monitor-1",
            "target_kind": "window",
            "title": "Editor",
            "profile": "balanced",
        });
        assert!(tool.validate_arguments(&arguments).is_ok());

        let mut adapter = adapter;
        adapter.invoke(&call("capture.start", arguments)).unwrap();
        let recording = adapter.worker.recording("ses_1").expect("recording");
        assert_eq!(recording.spec.target.kind, TargetKind::Window);
        assert_eq!(recording.spec.target.target_id, "monitor-1");
        assert_eq!(recording.spec.target.title, "Editor");
        assert_eq!(recording.spec.profile.name, "balanced");
    }

    /// A typo in an enumerated field must not record a 720p monitor the caller
    /// never asked for and report it as done.
    #[test]
    fn an_unknown_target_kind_or_profile_is_refused_not_defaulted() {
        let schema = tool_for(&adapter(), "capture.start");
        for arguments in [
            json!({"request_id": "r1", "recording_id": "ses_1", "target_kind": "moniter"}),
            json!({"request_id": "r1", "recording_id": "ses_1", "profile": "hi_res"}),
        ] {
            assert!(schema.validate_arguments(&arguments).is_err());
            let mut adapter = adapter();
            let request = call("capture.start", arguments);
            let error = adapter.invoke(&request).unwrap_err();
            assert!(matches!(error, AdapterError::Invalid(_)), "{error}");
            assert_eq!(adapter.worker.recordings().count(), 0);
        }
    }

    #[test]
    fn a_marker_call_must_name_its_marker() {
        let tool = tool_for(&adapter(), "capture.marker");
        let arguments = json!({
            "request_id": "r1",
            "recording_id": "ses_1",
            "marker_id": "m1",
            "label": "focus",
        });
        assert!(tool.validate_arguments(&arguments).is_ok());
        let nameless = json!({"request_id": "r1", "recording_id": "ses_1"});
        assert!(tool.validate_arguments(&nameless).is_err());

        let mut adapter = adapter();
        let started = call("capture.start", control("r0"));
        adapter.invoke(&started).unwrap();
        let error = adapter
            .invoke(&call("capture.marker", nameless))
            .unwrap_err();
        assert!(matches!(error, AdapterError::Invalid(_)), "{error}");
    }

    /// The gate hands `observation.payload` back as the tool output, so the
    /// declared reply shape is checked against what each operation returns.
    #[test]
    fn every_declared_output_schema_admits_the_payload_it_returns() {
        let mut adapter = adapter();
        let marker = json!({"request_id": "r2", "recording_id": "ses_1", "marker_id": "m1"});
        let script = [
            ("capture.start", control("r1")),
            ("capture.marker", marker),
            ("capture.pause", control("r3")),
            ("capture.resume", control("r4")),
            ("capture.stop", control("r5")),
            ("capture.status", json!({"recording_id": "ses_1"})),
        ];
        for (operation, arguments) in script {
            let tool = tool_for(&adapter, operation);
            let outcome = adapter.invoke(&call(operation, arguments)).unwrap();
            let AdapterOutcome::Completed { observation } = &outcome else {
                panic!("{operation} completes");
            };
            let declared = &tool.output_schema;
            let payload = &observation.payload;
            let valid = validate_arguments(operation, declared, payload);
            assert!(valid.is_ok(), "{operation}: {payload}");
        }
    }

    /// Case one: the call changed the recording, so the receipt is an effect.
    #[test]
    fn an_applied_control_call_reports_its_receipt() {
        let mut adapter = adapter();
        let start = call("capture.start", control("r1"));
        let outcome = adapter.invoke(&start).unwrap();
        let AdapterOutcome::Completed { observation } = &outcome else {
            panic!("an applied start is a completed outcome, not a no-op");
        };
        assert_eq!(observation.payload["recording_id"], "ses_1");
        assert_eq!(observation.payload["operation"], "start");
        assert_eq!(observation.payload["state"], "recording");
        assert_eq!(observation.payload["applied"], json!(true));
    }

    /// Case two: the same request id again. The receipt is reported, and nothing
    /// claims a fresh observation of it.
    #[test]
    fn a_replayed_request_reports_no_new_effect() {
        let mut adapter = adapter();
        let spec = spec_for(&adapter, "capture.start");
        let arguments = control("r1");
        adapter
            .invoke(&call("capture.start", arguments.clone()))
            .unwrap();
        let replay = adapter.invoke(&call("capture.start", arguments)).unwrap();
        let AdapterOutcome::Completed { observation } = &replay else {
            panic!("a replay still answers with its receipt");
        };
        assert_eq!(observation.payload["applied"], json!(false));
        assert_eq!(observation.payload["replayed"], json!(true));
        assert_eq!(adapter.worker.recordings().count(), 1);
        assert!(matches!(
            adapter.verify(&spec, &replay),
            VerificationResult::Unverifiable { .. }
        ));
    }

    /// Case three: a fresh request id against a live recording. The worker took
    /// no effect either, but this is not a replay and must not be called one.
    #[test]
    fn an_already_active_start_is_not_reported_as_a_replay() {
        let mut adapter = adapter();
        let spec = spec_for(&adapter, "capture.start");
        let first = call("capture.start", control("r1"));
        adapter.invoke(&first).unwrap();
        let again = call("capture.start", control("r2"));
        let outcome = adapter.invoke(&again).unwrap();
        let AdapterOutcome::Completed { observation } = &outcome else {
            panic!("a no-op start still answers with its receipt");
        };
        assert_eq!(observation.payload["applied"], json!(false));
        assert_eq!(observation.payload["replayed"], json!(false));
        assert_eq!(observation.payload["detail"], "recording is already active");
        assert_eq!(adapter.worker.recordings().count(), 1);
        assert!(matches!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Unverifiable { .. }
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
