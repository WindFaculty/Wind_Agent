//! Capture integration adapter (WA06.P1.T3).
//!
//! Maps the SDK tool contract onto the capture worker's idempotent recording
//! commands. The gate authorizes before `invoke`; the adapter is mechanics and
//! never widens a grant. Real media backends live behind the worker's ports,
//! so this adapter is transport-neutral.
//!
//! The module is split by responsibility, not by convenience: `contract`
//! holds what the gate holds before a call is admitted (operation names,
//! schemas, the tool declarations), and this file holds the recording state
//! machine that answers one — argument mapping, dispatch, receipts and
//! postcondition verification.

mod contract;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde_json::{json, Value};

use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterOutcome, EffectClass, IntegrationAdapter,
    IntegrationHandshake, ResourceRequirement, ResourceScope, ToolDefinition, VerificationKind,
    VerificationResult, VerificationSpec, PROTOCOL_VERSION,
};
use wind_security::grants::GrantSet;

use crate::control::{CaptureTarget, RecordingSpec, TargetKind};
use crate::error::CaptureError;
use crate::profile::QualityProfile;
use crate::segments::disk::{ensure_plain_component, sha256_file};
use crate::segments::{DiskSegmentStore, SegmentFormat, SegmentId, SegmentRecord, SegmentStore};
use crate::worker::{CaptureConfig, CaptureWorker, SegmentSource};

use contract::tool;

pub use contract::CAPTURE_OPERATIONS;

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
    /// The store's root, when it is a [`DiskSegmentStore`]. A real export
    /// re-opens the disk store to remux published files with FFmpeg, which the
    /// `SegmentStore` trait cannot express; the root is the one fact needed.
    export_root: Option<PathBuf>,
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
            export_root: None,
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

    /// Attach a disk-backed store and remember its root, which is what a real
    /// (`mp4`/`mkv`) export needs to remux the published files with FFmpeg.
    /// The plugin uses this; a test with an in-memory store keeps `with_store`
    /// and exercises the synthetic export path.
    pub fn with_disk_store(mut self, store: DiskSegmentStore) -> Self {
        self.export_root = Some(store.root().to_path_buf());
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
                // The stop finalized the open segment and left the ledger on
                // the recording, so this is exactly the full list the session
                // produced — including finalized segments from earlier rows.
                let records = self
                    .worker
                    .status(&recording_id, 0)
                    .map(|status| status.segments)
                    .unwrap_or_default();
                Ok(capture_outcome_with(
                    receipt,
                    observed_at,
                    json!({"segment_records": records}),
                ))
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
                            "segment_records": status.segments,
                        }),
                    ),
                })
            }
            "capture.export" => self.export(call),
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

    /// Merge the recording's finalized segments into a new export artifact.
    ///
    /// The two arms are told apart by the container the records declare, which
    /// finalize wrote (`segments::finalize_container`): a `wseg` payload is
    /// merged by [`crate::segments::export::export_finalized`], and a real
    /// `mp4`/`mkv` payload is joined by the pinned FFmpeg concat demuxer into
    /// `exports/<export_id>.<ext>` next to the segments. Sources are never
    /// modified or deleted.
    fn export(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, CaptureError> {
        let observed_at = wind_integration_sdk::fixtures::fixed_time();
        let recording_id = self
            .recording_id(call)
            .map_err(to_capture_error)?
            .to_string();
        let export_id = call
            .arguments
            .get("export_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                CaptureError::InvalidRequest("export_id must be a non-empty string".to_string())
            })?;
        let requested = match call.arguments.get("segment_ids") {
            None | Some(Value::Null) => None,
            Some(Value::Array(values)) => {
                let mut ids = Vec::with_capacity(values.len());
                for value in values {
                    let id = value.as_str().ok_or_else(|| {
                        CaptureError::InvalidRequest(
                            "segment_ids must be an array of strings".to_string(),
                        )
                    })?;
                    ids.push(id.to_string());
                }
                Some(ids)
            }
            Some(_) => {
                return Err(CaptureError::InvalidRequest(
                    "segment_ids must be an array of strings".to_string(),
                ))
            }
        };
        let status = self.worker.status(&recording_id, 0)?;
        let records: Vec<SegmentRecord> = status
            .segments
            .into_iter()
            .filter(|record| record.is_decodable())
            .filter(|record| {
                requested
                    .as_ref()
                    .map_or(true, |ids| ids.iter().any(|id| id == &record.segment_id.0))
            })
            .collect();
        if records.is_empty() {
            return Err(CaptureError::InvalidRequest(format!(
                "recording {recording_id} has no finalized segment to export"
            )));
        }
        let sources: Vec<Value> = records
            .iter()
            .map(|record| Value::String(record.segment_id.0.clone()))
            .collect();
        let format = records[0].format();
        let real = matches!(
            format,
            Some(SegmentFormat::Mp4) | Some(SegmentFormat::Mkv)
        );
        let payload = if real {
            let Some(root) = self.export_root.clone() else {
                return Err(CaptureError::InvalidRequest(
                    "a real export needs the disk store root; this adapter was opened without one"
                        .to_string(),
                ));
            };
            let format = format.expect("the arm above matched a format");
            ensure_plain_component("export id", export_id)?;
            let disk = DiskSegmentStore::open(&root, format)?;
            let tool = crate::media::FFmpegTool::discover()?;
            let out_dir = root.join("exports");
            std::fs::create_dir_all(&out_dir).map_err(|error| CaptureError::StoreIo {
                path: out_dir.to_string_lossy().to_string(),
                reason: error.to_string(),
            })?;
            let out = out_dir.join(format!("{export_id}.{}", format.extension()));
            if out.exists() {
                return Err(CaptureError::ArtifactExists {
                    artifact_id: export_id.to_string(),
                });
            }
            let info = crate::native::export_master(&disk, &tool, &records, &out)?;
            json!({
                "recording_id": recording_id,
                "export_id": export_id,
                "artifact_id": export_id,
                "merged": true,
                "sources": sources,
                "byte_len": std::fs::metadata(&out).map(|meta| meta.len()).unwrap_or(0),
                "sha256": sha256_file(&out)?,
                "path": out.to_string_lossy(),
                "duration_ms": info.duration_ms,
                "frame_count": info.nb_frames,
                "container": crate::segments::container::format_name(format),
            })
        } else {
            let store = Self::require_store(&mut self.store)?;
            let ids: Vec<SegmentId> = records
                .iter()
                .map(|record| record.segment_id.clone())
                .collect();
            let artifact =
                crate::segments::export::export_finalized(store, &ids, export_id)?;
            let path = self.export_root.as_ref().map(|root| {
                root.join("artifacts")
                    .join(export_id)
                    .to_string_lossy()
                    .to_string()
            });
            json!({
                "recording_id": recording_id,
                "export_id": export_id,
                "artifact_id": artifact.artifact_id,
                "merged": true,
                "sources": sources,
                "byte_len": artifact.byte_len,
                "sha256": artifact.sha256,
                "path": path,
                "duration_ms": artifact.duration_ms,
                "frame_count": artifact.frame_count,
                "container": "wseg",
            })
        };
        Ok(AdapterOutcome::Completed {
            observation: observation(observed_at, payload),
        })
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
    capture_outcome_with(receipt, observed_at, Value::Null)
}

/// [`capture_outcome`], plus operation-specific fields the published output
/// schema declares (a stop's `segment_records`). `extra` must be an object or
/// `Null`; anything else adds nothing rather than a malformed payload.
fn capture_outcome_with(
    receipt: crate::control::ControlReceipt,
    observed_at: wind_kernel::Timestamp,
    extra: Value,
) -> AdapterOutcome {
    let mut payload = json!({
        "recording_id": receipt.recording_id,
        "operation": receipt.operation,
        "state": receipt.state.as_str(),
        "applied": receipt.applied,
        "replayed": receipt.replayed,
        "detail": receipt.detail,
    });
    if let (Some(extra), Some(object)) = (extra.as_object(), payload.as_object_mut()) {
        for (key, value) in extra {
            object.insert(key.clone(), value.clone());
        }
    }
    AdapterOutcome::Completed {
        observation: observation(observed_at, payload),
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
            tool(
                "capture.export",
                "merge finalized segments into a new artifact",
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
