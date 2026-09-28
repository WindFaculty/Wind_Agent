//! Capture worker lifecycle and independent control (WA06.P2.T1).
//!
//! The worker is driven synchronously and has no dependency on the UI or the
//! model loop: handshake/health/liveness are answered from recording state, so a
//! slow LLM or a closed window cannot stall frames. Every control call is
//! idempotent and every state change has a named reason.

pub mod recording;

pub use recording::{CaptureRecording, CaptureRecordingConfig, RealSegment, SegmentSource};

use std::collections::BTreeMap;

use wind_security::grants::{check, GrantDecision, GrantRequirement, GrantScope, GrantSet};

use crate::audio::AudioRoute;
use crate::control::{
    CaptureTarget, ControlReceipt, IdempotencyLedger, Marker, RecordingCommand, RecordingSpec,
    RecordingState, StopReason,
};
use crate::disk::DiskReserve;
use crate::encoding::{select_encoder, Codec, EncoderProbe, EncoderSelection};
use crate::error::CaptureError;
use crate::profile::{AcceptanceThresholds, BufferLimits, QualityProfile, RunMetrics};
use crate::segments::{SegmentId, SegmentRecord, SegmentState, SegmentStore};
use crate::video::{DropPolicy, Frame, PushOutcome};

/// Static worker policy: profiles, bounds, disk floor and probe results.
#[derive(Debug, Clone)]
pub struct CaptureConfig {
    pub profile: QualityProfile,
    pub profile_floor: QualityProfile,
    pub buffers: BufferLimits,
    pub disk: DiskReserve,
    pub thresholds: AcceptanceThresholds,
    pub encoder_probes: Vec<EncoderProbe>,
    pub drop_policy: DropPolicy,
}

impl CaptureConfig {
    pub fn new(
        profile: QualityProfile,
        profile_floor: QualityProfile,
    ) -> Result<Self, CaptureError> {
        profile.validate()?;
        let buffers = BufferLimits::default();
        buffers.validate()?;
        Ok(Self {
            profile,
            profile_floor,
            buffers,
            disk: DiskReserve::new(1024 * 1024 * 1024),
            thresholds: AcceptanceThresholds::default(),
            encoder_probes: Vec::new(),
            drop_policy: DropPolicy::DropOldest,
        })
    }

    pub fn with_buffers(mut self, buffers: BufferLimits) -> Result<Self, CaptureError> {
        buffers.validate()?;
        self.buffers = buffers;
        Ok(self)
    }

    pub fn with_disk(mut self, disk: DiskReserve) -> Self {
        self.disk = disk;
        self
    }

    pub fn with_probes(mut self, probes: Vec<EncoderProbe>) -> Self {
        self.encoder_probes = probes;
        self
    }

    pub fn with_thresholds(mut self, thresholds: AcceptanceThresholds) -> Self {
        self.thresholds = thresholds;
        self
    }

    pub fn recording_config(&self) -> CaptureRecordingConfig {
        CaptureRecordingConfig {
            profile: self.profile.clone(),
            buffer_frames: self.buffers.video_queue_frames,
            max_frames_per_drain: self.buffers.max_frames_per_drain,
            drop_policy: self.drop_policy,
        }
    }

    pub fn validate(&self) -> Result<(), CaptureError> {
        self.profile.validate()?;
        self.profile_floor.validate()?;
        self.buffers.validate()
    }
}

/// A read-only snapshot of one recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingStatus {
    pub recording_id: String,
    pub state: RecordingState,
    pub target: CaptureTarget,
    pub encoder_codec: Codec,
    pub encoder_degraded: bool,
    pub audio_routes: Vec<AudioRoute>,
    pub segments: Vec<SegmentRecord>,
    pub recovery_required: Vec<SegmentId>,
    /// The source's own frame counts: the device's when one captured, the
    /// bounded queue's when it did not.
    pub total_frames: u64,
    pub dropped_frames: u64,
    /// The measured A/V offset, or `None` when it is **undefined** — a
    /// recording that declares an audio route and has measured no samples.
    /// `0` here would read as "in sync" for a recording with no audio at all.
    pub drift_ms: Option<i64>,
    pub automation_paused: bool,
    pub host_alive: bool,
    pub disk_low: bool,
    pub stop_reason: Option<StopReason>,
}

/// The independent capture worker.
#[derive(Debug)]
pub struct CaptureWorker {
    config: CaptureConfig,
    recordings: BTreeMap<String, CaptureRecording>,
    idempotency: IdempotencyLedger,
}

impl CaptureWorker {
    pub fn new(config: CaptureConfig) -> Result<Self, CaptureError> {
        config.validate()?;
        Ok(Self {
            config,
            recordings: BTreeMap::new(),
            idempotency: IdempotencyLedger::new(),
        })
    }

    pub fn config(&self) -> &CaptureConfig {
        &self.config
    }

    pub fn recordings(&self) -> impl Iterator<Item = &CaptureRecording> {
        self.recordings.values()
    }

    pub fn recording(&self, recording_id: &str) -> Option<&CaptureRecording> {
        self.recordings.get(recording_id)
    }

    /// The same recording, mutably, so a caller that configured the adapter
    /// around this worker can attach the half the worker does not own — the
    /// [`SegmentSource`] — to a recording that has just been admitted.
    ///
    /// Separate from `start` because the bytes half is not worker policy: it is
    /// per recording and comes from the caller, and `CaptureConfig` cannot hold
    /// it (`SegmentSource` is neither `Clone` nor shareable between recordings).
    pub fn recording_mut(&mut self, recording_id: &str) -> Option<&mut CaptureRecording> {
        self.recordings.get_mut(recording_id)
    }

    /// Start a recording. Replaying the same `request_id` on the same operation
    /// returns the first receipt; starting an already-active recording never
    /// creates a duplicate. A `recording_id` that already exists is never
    /// overwritten: a terminal recording keeps its segment ledger, markers and
    /// metrics, so reusing its id is rejected instead.
    pub fn start(
        &mut self,
        store: &mut dyn SegmentStore,
        spec: &RecordingSpec,
        grants: &GrantSet,
        request_id: &str,
        now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let operation = RecordingCommand::Start.as_str();
        if let Some(existing) = self.idempotency.lookup(operation, request_id) {
            return Ok(existing.replay());
        }
        spec.validate()?;
        if let Some(recording) = self.recordings.get(&spec.recording_id) {
            if recording.state.is_terminal() {
                return Err(CaptureError::RecordingExists {
                    recording_id: spec.recording_id.clone(),
                });
            }
            let mut receipt =
                ControlReceipt::new(&spec.recording_id, operation, recording.state, false);
            receipt.detail = Some("recording is already active".to_string());
            self.idempotency
                .record(operation, request_id, receipt.clone())?;
            return Ok(receipt);
        }
        require_grant(grants, &spec.target.resource(), now_ms)?;
        for route in &spec.audio_routes {
            require_grant(grants, &route.resource(), now_ms)?;
        }
        let encoder = select_encoder(
            &self.config.encoder_probes,
            &spec.profile,
            &self.config.profile_floor,
        )?;
        let recording_config = self.config.recording_config();
        let mut recording = CaptureRecording::new(spec.clone(), encoder, &recording_config, now_ms);
        recording.grants = grants.clone();
        recording.begin_segment(store, now_ms)?;
        self.recordings.insert(spec.recording_id.clone(), recording);
        let receipt = ControlReceipt::new(
            &spec.recording_id,
            operation,
            RecordingState::Recording,
            true,
        );
        self.idempotency
            .record(operation, request_id, receipt.clone())?;
        Ok(receipt)
    }

    pub fn pause(
        &mut self,
        recording_id: &str,
        request_id: &str,
        _now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let operation = RecordingCommand::Pause.as_str();
        if let Some(existing) = self.idempotency.lookup(operation, request_id) {
            return Ok(existing.replay());
        }
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        let applied = recording.state == RecordingState::Recording;
        if applied {
            recording.pause()?;
        }
        let receipt = ControlReceipt::new(recording_id, operation, recording.state, applied);
        self.idempotency
            .record(operation, request_id, receipt.clone())?;
        Ok(receipt)
    }

    pub fn resume(
        &mut self,
        recording_id: &str,
        request_id: &str,
        _now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let operation = RecordingCommand::Resume.as_str();
        if let Some(existing) = self.idempotency.lookup(operation, request_id) {
            return Ok(existing.replay());
        }
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        let applied = recording.state == RecordingState::Paused;
        if applied {
            recording.resume()?;
        }
        let receipt = ControlReceipt::new(recording_id, operation, recording.state, applied);
        self.idempotency
            .record(operation, request_id, receipt.clone())?;
        Ok(receipt)
    }

    pub fn stop(
        &mut self,
        store: &mut dyn SegmentStore,
        recording_id: &str,
        reason: StopReason,
        request_id: &str,
        now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let operation = RecordingCommand::Stop.as_str();
        if let Some(existing) = self.idempotency.lookup(operation, request_id) {
            return Ok(existing.replay());
        }
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        let applied = recording.state != RecordingState::Stopped;
        if applied {
            recording.stop(store, now_ms, reason)?;
        }
        let receipt = ControlReceipt::new(recording_id, operation, recording.state, applied);
        self.idempotency
            .record(operation, request_id, receipt.clone())?;
        Ok(receipt)
    }

    pub fn status(&self, recording_id: &str, now_ms: u64) -> Result<RecordingStatus, CaptureError> {
        let recording = self
            .recordings
            .get(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        let recovery_required = recording
            .ledger
            .records()
            .iter()
            .filter(|record| record.recovery_required)
            .map(|record| record.segment_id.clone())
            .collect();
        let (total_frames, dropped_frames) = recording.measured_frames();
        Ok(RecordingStatus {
            recording_id: recording_id.to_string(),
            state: recording.state,
            target: recording.spec.target.clone(),
            encoder_codec: recording.encoder.codec,
            encoder_degraded: recording.encoder.degraded,
            audio_routes: recording.audio_routes(),
            segments: recording.ledger.records().to_vec(),
            recovery_required,
            total_frames,
            dropped_frames,
            drift_ms: recording.drift_ms(now_ms),
            automation_paused: recording.automation_paused,
            host_alive: recording.host_alive,
            disk_low: recording.disk_low,
            stop_reason: recording.stop_reason,
        })
    }

    /// Place a marker. A repeated `marker_id` is reported as a replay and never
    /// recorded twice.
    pub fn marker(
        &mut self,
        recording_id: &str,
        marker_id: &str,
        label: &str,
        request_id: &str,
        now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let operation = RecordingCommand::Marker.as_str();
        if let Some(existing) = self.idempotency.lookup(operation, request_id) {
            return Ok(existing.replay());
        }
        if marker_id.trim().is_empty() {
            return Err(CaptureError::InvalidRequest(
                "marker_id must not be empty".to_string(),
            ));
        }
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        let applied = recording.add_marker(Marker {
            marker_id: marker_id.to_string(),
            label: label.to_string(),
            at_ms: now_ms,
        });
        let mut receipt = ControlReceipt::new(recording_id, operation, recording.state, applied);
        if !applied {
            receipt.detail = Some("marker already present".to_string());
        }
        self.idempotency
            .record(operation, request_id, receipt.clone())?;
        Ok(receipt)
    }

    pub fn ingest_frame(
        &mut self,
        recording_id: &str,
        frame: Frame,
    ) -> Result<PushOutcome, CaptureError> {
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        recording.ingest_frame(frame)
    }

    /// Drain the bounded queue into the current segment, then rotate if the
    /// segment has reached its span or size bound.
    ///
    /// Returns the frames written. A recording backed by real capture returns
    /// `0` here: its bytes are produced once, by the device, when the segment
    /// closes inside `rotate_segment`.
    pub fn drain(
        &mut self,
        store: &mut dyn SegmentStore,
        recording_id: &str,
        now_ms: u64,
    ) -> Result<usize, CaptureError> {
        let max_frames = self.config.buffers.max_frames_per_drain;
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        let encoded = recording.drain_to_encoder(store, now_ms, max_frames)?;
        recording.rotate_segment(store, now_ms)?;
        Ok(encoded)
    }

    /// Admit a write against the disk floor.
    pub fn admit_write(&self, free_bytes: u64, write_bytes: u64) -> Result<(), CaptureError> {
        self.config.disk.admit(free_bytes, write_bytes)
    }

    /// Below the reserve: finalize the open segment and stop with `low_disk`.
    pub fn on_disk_low(
        &mut self,
        store: &mut dyn SegmentStore,
        recording_id: &str,
        free_bytes: u64,
        now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let low = self.config.disk.is_low(free_bytes);
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        recording.disk_low = low;
        if low && recording.state != RecordingState::Stopped {
            recording.stop(store, now_ms, StopReason::LowDisk)?;
        }
        let mut receipt = ControlReceipt::new(recording_id, "low_disk", recording.state, low);
        receipt.detail = Some(format!("free_bytes={free_bytes}"));
        Ok(receipt)
    }

    /// The host died. Recording continues under the still-valid grant, an
    /// interruption marker is added and automation pauses.
    pub fn on_host_lost(
        &mut self,
        recording_id: &str,
        now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        recording.host_alive = false;
        recording.automation_paused = true;
        recording.add_interruption_marker(Marker {
            marker_id: "host_lost".to_string(),
            label: "host_lost".to_string(),
            at_ms: now_ms,
        });
        Ok(ControlReceipt::new(
            recording_id,
            "host_lost",
            recording.state,
            true,
        ))
    }

    /// A changed target is never silently adopted: the recording stops with an
    /// explicit reason and the pinned target identity is preserved.
    pub fn on_target_changed(
        &mut self,
        store: &mut dyn SegmentStore,
        recording_id: &str,
        observed: &CaptureTarget,
        now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        let pinned = recording.spec.target.clone();
        if &pinned == observed {
            return Ok(ControlReceipt::new(
                recording_id,
                "target_changed",
                recording.state,
                false,
            ));
        }
        recording.add_interruption_marker(Marker {
            marker_id: format!("target_changed:{}", observed.target_id),
            label: "target_changed".to_string(),
            at_ms: now_ms,
        });
        if recording.state != RecordingState::Stopped {
            recording.stop(store, now_ms, StopReason::TargetChanged)?;
        }
        let mut receipt =
            ControlReceipt::new(recording_id, "target_changed", recording.state, true);
        receipt.detail = Some(format!("kept target {}", pinned.target_id));
        Ok(receipt)
    }

    /// A lost audio device is terminal for that route. No silent switch.
    pub fn on_device_lost(
        &mut self,
        store: &mut dyn SegmentStore,
        recording_id: &str,
        device: &str,
        now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        let lost = recording.audio.on_device_lost(device).is_err();
        if lost {
            recording.add_interruption_marker(Marker {
                marker_id: format!("device_lost:{device}"),
                label: "device_lost".to_string(),
                at_ms: now_ms,
            });
            if recording.state != RecordingState::Stopped {
                recording.stop(store, now_ms, StopReason::DeviceLost)?;
            }
        }
        Ok(ControlReceipt::new(
            recording_id,
            "device_lost",
            recording.state,
            lost,
        ))
    }

    pub fn on_gpu_reset(
        &mut self,
        store: &mut dyn SegmentStore,
        recording_id: &str,
        now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        if recording.state != RecordingState::Stopped {
            recording.stop(store, now_ms, StopReason::GpuReset)?;
        }
        Ok(ControlReceipt::new(
            recording_id,
            "gpu_reset",
            recording.state,
            true,
        ))
    }

    pub fn on_sleep(
        &mut self,
        recording_id: &str,
        now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        if recording.state == RecordingState::Recording {
            recording.pause()?;
        }
        recording.add_interruption_marker(Marker {
            marker_id: format!("sleep:{now_ms}"),
            label: "sleep".to_string(),
            at_ms: now_ms,
        });
        Ok(ControlReceipt::new(
            recording_id,
            "sleep",
            recording.state,
            true,
        ))
    }

    pub fn on_resume(
        &mut self,
        recording_id: &str,
        _now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        if recording.state == RecordingState::Paused {
            recording.resume()?;
        }
        Ok(ControlReceipt::new(
            recording_id,
            "resume",
            recording.state,
            true,
        ))
    }

    pub fn emergency_stop(
        &mut self,
        store: &mut dyn SegmentStore,
        recording_id: &str,
        now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        if recording.state != RecordingState::Stopped {
            recording.stop(store, now_ms, StopReason::EmergencyStop)?;
        }
        Ok(ControlReceipt::new(
            recording_id,
            "emergency_stop",
            recording.state,
            true,
        ))
    }

    /// Grant revocation is a control path that reaches the capture worker: the
    /// recording stops and finalizes with `grant_revoked`.
    pub fn revoke_grant(
        &mut self,
        store: &mut dyn SegmentStore,
        recording_id: &str,
        grant_id: &str,
        now_ms: u64,
    ) -> Result<ControlReceipt, CaptureError> {
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        let Some(grant) = recording
            .grants
            .grants
            .iter()
            .find(|grant| grant.grant_id == grant_id)
        else {
            return Err(CaptureError::InvalidRequest(format!(
                "unknown grant {grant_id}"
            )));
        };
        let resource = grant.resource.clone();
        recording
            .grants
            .grants
            .retain(|grant| grant.grant_id != grant_id);
        let needed = resource == recording.spec.target.resource()
            || recording
                .spec
                .audio_routes
                .iter()
                .any(|route| route.resource() == resource);
        if needed && recording.state != RecordingState::Stopped {
            recording.stop(store, now_ms, StopReason::GrantRevoked)?;
        }
        Ok(ControlReceipt::new(
            recording_id,
            "grant_revoked",
            recording.state,
            true,
        ))
    }

    /// Verify every finalized, non-recovery segment. The verification verdict
    /// is persisted, so a segment that fails here stays unexportable after a
    /// restart.
    pub fn verify_finalized(
        &mut self,
        store: &mut dyn SegmentStore,
        recording_id: &str,
    ) -> Result<Vec<SegmentRecord>, CaptureError> {
        let recording = self
            .recordings
            .get_mut(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        let ids: Vec<SegmentId> = recording
            .ledger
            .records()
            .iter()
            .filter(|record| record.state == SegmentState::Finalized && !record.recovery_required)
            .map(|record| record.segment_id.clone())
            .collect();
        let mut verified = Vec::new();
        for id in ids {
            verified.push(recording.ledger.verify(store, &id)?);
        }
        Ok(verified)
    }

    pub fn run_metrics(&self, recording_id: &str, now_ms: u64) -> Result<RunMetrics, CaptureError> {
        let recording = self
            .recordings
            .get(recording_id)
            .ok_or_else(|| CaptureError::RecordingNotFound(recording_id.to_string()))?;
        Ok(recording.metrics(now_ms))
    }

    /// The chosen encoder for a completed start, exposed for discovery.
    pub fn encoder_selection(&self, recording_id: &str) -> Option<&EncoderSelection> {
        self.recordings
            .get(recording_id)
            .map(|recording| &recording.encoder)
    }
}

fn require_grant(grants: &GrantSet, resource: &str, now_ms: u64) -> Result<(), CaptureError> {
    let requirement = GrantRequirement {
        resource: resource.to_string(),
        scope: GrantScope::Shared,
    };
    match check(grants, &requirement, now_ms) {
        GrantDecision::Allowed { .. } => Ok(()),
        GrantDecision::Denied { .. } => Err(CaptureError::Ungranted {
            resource: resource.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segments::InMemorySegmentStore;

    fn probe() -> EncoderProbe {
        EncoderProbe::new(Codec::H264, true, 1920, 1080)
    }

    fn config() -> CaptureConfig {
        CaptureConfig::new(QualityProfile::efficient(), QualityProfile::efficient())
            .unwrap()
            .with_probes(vec![probe()])
    }

    fn grant(resource: &str) -> GrantSet {
        GrantSet {
            grants: vec![wind_security::grants::ResourceGrant {
                grant_id: "g1".to_string(),
                resource: resource.to_string(),
                scope: GrantScope::Shared,
                lease_id: None,
                fencing_token: None,
                expires_at_ms: None,
            }],
        }
    }

    fn spec() -> RecordingSpec {
        RecordingSpec::new(
            "ses_1",
            CaptureTarget::new("monitor-1", crate::control::TargetKind::Monitor, "Primary"),
            QualityProfile::efficient(),
        )
    }

    #[test]
    fn start_is_idempotent_and_requires_grants() {
        let mut store = InMemorySegmentStore::new();
        let mut worker = CaptureWorker::new(config()).unwrap();

        assert!(matches!(
            worker.start(&mut store, &spec(), &GrantSet::default(), "req_1", 0),
            Err(CaptureError::Ungranted { .. })
        ));

        let grants = grant("screen:monitor-1");
        let first = worker
            .start(&mut store, &spec(), &grants, "req_2", 0)
            .unwrap();
        assert!(first.applied);
        let replay = worker
            .start(&mut store, &spec(), &grants, "req_2", 0)
            .unwrap();
        assert!(!replay.applied, "same request id is a replay");
        assert_eq!(worker.recordings().count(), 1);

        // A different request id against an active recording is not a duplicate.
        let again = worker
            .start(&mut store, &spec(), &grants, "req_3", 1)
            .unwrap();
        assert!(!again.applied);
        assert_eq!(worker.recordings().count(), 1);
    }

    #[test]
    fn control_markers_are_idempotent() {
        let mut store = InMemorySegmentStore::new();
        let mut worker = CaptureWorker::new(config()).unwrap();
        let grants = grant("screen:monitor-1");
        worker
            .start(&mut store, &spec(), &grants, "req_1", 0)
            .unwrap();

        assert!(
            worker
                .marker("ses_1", "m1", "focus", "mk_1", 10)
                .unwrap()
                .applied
        );
        assert!(
            !worker
                .marker("ses_1", "m1", "focus", "mk_2", 20)
                .unwrap()
                .applied
        );
        assert_eq!(worker.status("ses_1", 20).unwrap().segments.len(), 1);
    }

    /// A stopped recording owns its segment ledger, markers and metrics. A
    /// start that reuses its id must fail, not replace it.
    #[test]
    fn start_after_stop_does_not_destroy_the_previous_recording() {
        let mut store = InMemorySegmentStore::new();
        let mut worker = CaptureWorker::new(config()).unwrap();
        let grants = grant("screen:monitor-1");
        worker
            .start(&mut store, &spec(), &grants, "req_1", 0)
            .unwrap();
        worker
            .ingest_frame("ses_1", Frame::new(1, 10, true))
            .unwrap();
        worker
            .ingest_frame("ses_1", Frame::new(2, 20, false))
            .unwrap();
        worker.drain(&mut store, "ses_1", 25).unwrap();
        worker.marker("ses_1", "m1", "focus", "mk_1", 15).unwrap();
        worker
            .stop(&mut store, "ses_1", StopReason::Requested, "req_stop", 30)
            .unwrap();
        let before = worker.status("ses_1", 30).unwrap();
        assert_eq!(before.state, RecordingState::Stopped);
        assert_eq!(before.total_frames, 2);
        assert_eq!(before.segments.len(), 1);

        // The same id cannot be started again while the old entry still exists.
        assert!(matches!(
            worker.start(&mut store, &spec(), &grants, "req_2", 40),
            Err(CaptureError::RecordingExists { recording_id }) if recording_id == "ses_1"
        ));
        assert_eq!(worker.recordings().count(), 1);
        assert_eq!(
            worker.recording("ses_1").unwrap().stop_reason,
            Some(StopReason::Requested)
        );
        // Every observable fact about the first recording survived: state,
        // frames, drops, drift, markers, segments and the stop reason.
        assert_eq!(worker.status("ses_1", 30).unwrap(), before);
        // The original start still replays: the ledger is checked before the
        // map, so an unchanged request is not turned into an error.
        let replay = worker
            .start(&mut store, &spec(), &grants, "req_1", 40)
            .unwrap();
        assert!(!replay.applied);
        assert_eq!(replay.state, RecordingState::Recording);
    }

    /// The ledger key is the operation plus the request id, so a reused id on a
    /// different command is not answered with the first command's receipt.
    #[test]
    fn a_reused_request_id_does_not_swallow_another_command() {
        let mut store = InMemorySegmentStore::new();
        let mut worker = CaptureWorker::new(config()).unwrap();
        let grants = grant("screen:monitor-1");
        worker
            .start(&mut store, &spec(), &grants, "req_1", 0)
            .unwrap();

        assert!(worker.pause("ses_1", "req_x", 10).unwrap().applied);
        // Same request id, different operation: the stop must run.
        let stopped = worker
            .stop(&mut store, "ses_1", StopReason::Requested, "req_x", 20)
            .unwrap();
        assert_eq!(stopped.operation, "stop");
        assert!(stopped.applied);
        assert_eq!(
            worker.status("ses_1", 20).unwrap().state,
            RecordingState::Stopped
        );
    }

    /// Replaying the same command still returns the first receipt and does not
    /// re-apply the effect: the recording is Recording, not paused.
    #[test]
    fn a_replayed_command_returns_the_first_receipt_without_re_applying() {
        let mut store = InMemorySegmentStore::new();
        let mut worker = CaptureWorker::new(config()).unwrap();
        let grants = grant("screen:monitor-1");
        worker
            .start(&mut store, &spec(), &grants, "req_1", 0)
            .unwrap();
        let first = worker.pause("ses_1", "req_pause", 10).unwrap();
        assert!(first.applied);
        worker.resume("ses_1", "req_resume", 15).unwrap();

        let replay = worker.pause("ses_1", "req_pause", 20).unwrap();
        assert!(!replay.applied);
        assert_eq!(replay.operation, first.operation);
        // The first receipt reports the state it observed then, not now.
        assert_eq!(replay.state, RecordingState::Paused);
        assert_eq!(
            worker.status("ses_1", 20).unwrap().state,
            RecordingState::Recording
        );
        // A different operation may still use the same id.
        let stopped = worker
            .stop(&mut store, "ses_1", StopReason::Requested, "req_pause", 25)
            .unwrap();
        assert!(stopped.applied);
    }
}
