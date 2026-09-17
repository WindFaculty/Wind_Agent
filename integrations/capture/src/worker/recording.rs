//! One live capture recording and its bounded media pipeline (WA06.P2).
//!
//! The recording owns the frame queue, the audio tracks, the segment ledger and
//! the recovery-relevant flags. It never touches the UI or the model loop, so
//! a slow LLM or a closed window cannot stall frames.

use std::collections::BTreeMap;

use wind_security::grants::GrantSet;

use crate::audio::{AudioPipeline, AudioTrack, AudioRoute};
use crate::control::{CaptureTarget, Marker, RecordingSpec, RecordingState, StopReason};
use crate::encoding::EncoderSelection;
use crate::error::CaptureError;
use crate::profile::{RunMetrics, QualityProfile};
use crate::segments::{SegmentId, SegmentLedger, SegmentRecord, SegmentState, SegmentStore};
use crate::video::{DropPolicy, Frame, FrameQueue, PushOutcome};

/// Immutable recording policy chosen at start.
#[derive(Debug, Clone)]
pub struct CaptureRecordingConfig {
    pub profile: QualityProfile,
    pub buffer_frames: usize,
    pub max_frames_per_drain: usize,
    pub drop_policy: DropPolicy,
}

/// A running recording.
#[derive(Debug)]
pub struct CaptureRecording {
    pub spec: RecordingSpec,
    pub state: RecordingState,
    pub encoder: EncoderSelection,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub stop_reason: Option<StopReason>,
    pub host_alive: bool,
    pub automation_paused: bool,
    pub interruption_markers: Vec<Marker>,
    pub markers: BTreeMap<String, Marker>,
    pub frames: FrameQueue,
    pub audio: AudioPipeline,
    pub ledger: SegmentLedger,
    pub current_segment: Option<SegmentId>,
    pub total_frames: u64,
    pub dropped_frames: u64,
    pub disk_low: bool,
    /// The grants this recording was admitted with; revocation checks them.
    pub grants: GrantSet,
}

impl CaptureRecording {
    pub fn new(
        spec: RecordingSpec,
        encoder: EncoderSelection,
        recording_config: &CaptureRecordingConfig,
        now_ms: u64,
    ) -> Self {
        let tracks = spec
            .audio_routes
            .iter()
            .map(|route| {
                AudioTrack::new(
                    route.clone(),
                    spec.profile.audio_sample_hz,
                    spec.profile.audio_channels,
                    now_ms,
                )
            })
            .collect();
        Self {
            spec,
            state: RecordingState::Recording,
            encoder,
            started_at_ms: now_ms,
            ended_at_ms: None,
            stop_reason: None,
            host_alive: true,
            automation_paused: false,
            interruption_markers: Vec::new(),
            markers: BTreeMap::new(),
            frames: FrameQueue::new(recording_config.buffer_frames, recording_config.drop_policy),
            audio: AudioPipeline::new(tracks),
            ledger: SegmentLedger::new(),
            current_segment: None,
            total_frames: 0,
            dropped_frames: 0,
            disk_low: false,
            grants: GrantSet::default(),
        }
    }

    pub fn target(&self) -> &CaptureTarget {
        &self.spec.target
    }

    pub fn has_audio(&self) -> bool {
        !self.spec.audio_routes.is_empty()
    }

    pub fn begin_segment(
        &mut self,
        store: &mut dyn SegmentStore,
        now_ms: u64,
    ) -> Result<SegmentRecord, CaptureError> {
        let record = self.ledger.begin(
            store,
            self.encoder.codec,
            &self.encoder.container,
            self.has_audio(),
            now_ms,
        )?;
        self.current_segment = Some(record.segment_id.clone());
        Ok(record)
    }

    /// Queue one frame. Dropping is counted, never hidden.
    pub fn ingest_frame(&mut self, frame: Frame) -> Result<PushOutcome, CaptureError> {
        if self.state != RecordingState::Recording {
            return Err(CaptureError::InvalidTransition {
                recording_id: self.spec.recording_id.clone(),
                from: self.state.as_str(),
                to: "ingest_frame",
            });
        }
        self.total_frames += 1;
        let outcome = self.frames.push(frame);
        if outcome.was_dropped() {
            self.dropped_frames += 1;
        }
        Ok(outcome)
    }

    /// Move up to `max_frames` queued frames into the current segment.
    pub fn drain_to_encoder(
        &mut self,
        store: &mut dyn SegmentStore,
        now_ms: u64,
        max_frames: usize,
    ) -> Result<usize, CaptureError> {
        if self.state != RecordingState::Recording {
            return Ok(0);
        }
        if self.current_segment.is_none() {
            self.begin_segment(store, now_ms)?;
        }
        let mut encoded = 0usize;
        let mut bytes = Vec::new();
        while encoded < max_frames {
            let Some(frame) = self.frames.pop() else {
                break;
            };
            bytes.extend_from_slice(&frame.sequence.to_le_bytes());
            bytes.extend_from_slice(&frame.timestamp_ms.to_le_bytes());
            encoded += 1;
        }
        if encoded > 0 {
            let id = self
                .current_segment
                .clone()
                .expect("segment ensured above");
            self.ledger
                .append(store, &id, &bytes, encoded as u32, 0)?;
        }
        Ok(encoded)
    }

    /// Finalize the open segment (if any) and open a fresh one.
    pub fn rotate_segment(
        &mut self,
        store: &mut dyn SegmentStore,
        now_ms: u64,
    ) -> Result<Option<SegmentRecord>, CaptureError> {
        let Some(id) = self.current_segment.clone() else {
            self.begin_segment(store, now_ms)?;
            return Ok(None);
        };
        let record = self
            .ledger
            .records()
            .iter()
            .find(|record| record.segment_id == id)
            .cloned();
        let Some(record) = record else {
            return Ok(None);
        };
        let span = now_ms.saturating_sub(record.started_at_ms);
        if span >= self.spec.segment_max_ms || record.byte_len >= self.spec.segment_max_bytes {
            let finalized = self.finalize_current(store, now_ms, None)?;
            self.begin_segment(store, now_ms)?;
            return Ok(finalized);
        }
        Ok(None)
    }

    /// Finalize the open segment with an optional reason. Idempotent when no
    /// segment is open.
    pub fn finalize_current(
        &mut self,
        store: &mut dyn SegmentStore,
        now_ms: u64,
        reason: Option<StopReason>,
    ) -> Result<Option<SegmentRecord>, CaptureError> {
        let Some(id) = self.current_segment.take() else {
            return Ok(None);
        };
        let reason = reason.map(|value| value.as_str().to_string());
        let record = self.ledger.finalize(store, &id, now_ms, reason)?;
        Ok(Some(record))
    }

    pub fn stop(
        &mut self,
        store: &mut dyn SegmentStore,
        now_ms: u64,
        reason: StopReason,
    ) -> Result<Option<SegmentRecord>, CaptureError> {
        let finalized = self.finalize_current(store, now_ms, Some(reason))?;
        self.state = RecordingState::Stopped;
        self.ended_at_ms = Some(now_ms);
        self.stop_reason = Some(reason);
        Ok(finalized)
    }

    pub fn pause(&mut self) -> Result<(), CaptureError> {
        if self.state != RecordingState::Recording {
            return Err(CaptureError::InvalidTransition {
                recording_id: self.spec.recording_id.clone(),
                from: self.state.as_str(),
                to: "paused",
            });
        }
        self.state = RecordingState::Paused;
        Ok(())
    }

    pub fn resume(&mut self) -> Result<(), CaptureError> {
        if self.state != RecordingState::Paused {
            return Err(CaptureError::InvalidTransition {
                recording_id: self.spec.recording_id.clone(),
                from: self.state.as_str(),
                to: "recording",
            });
        }
        self.state = RecordingState::Recording;
        Ok(())
    }

    pub fn add_marker(&mut self, marker: Marker) -> bool {
        if self.markers.contains_key(&marker.marker_id) {
            return false;
        }
        self.markers.insert(marker.marker_id.clone(), marker);
        true
    }

    pub fn add_interruption_marker(&mut self, marker: Marker) {
        self.interruption_markers.push(marker);
    }

    pub fn drift_ms(&self, now_ms: u64) -> i64 {
        self.audio.drift_ms(now_ms)
    }

    pub fn metrics(&self, now_ms: u64) -> RunMetrics {
        let finalized = self
            .ledger
            .records()
            .iter()
            .filter(|record| record.state != SegmentState::Writing)
            .count() as u64;
        let verified = self
            .ledger
            .records()
            .iter()
            .filter(|record| record.state == SegmentState::Verified)
            .count() as u64;
        RunMetrics {
            total_frames: self.total_frames,
            dropped_frames: self.dropped_frames,
            drift_ms: self.drift_ms(now_ms),
            finalized_segments: finalized,
            verified_segments: verified,
            duration_ms: now_ms.saturating_sub(self.started_at_ms),
            peak_queue_frames: self.frames.peak_len() as u64,
        }
    }

    pub fn audio_routes(&self) -> Vec<AudioRoute> {
        self.audio.routes().into_iter().cloned().collect()
    }
}
