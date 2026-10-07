//! One live capture recording and its bounded media pipeline (WA06.P2).
//!
//! The recording owns the frame queue, the audio tracks, the segment ledger and
//! the recovery-relevant flags. It never touches the UI or the model loop, so
//! a slow LLM or a closed window cannot stall frames.
//!
//! # The timeline owns the schedule, the source owns the bytes
//!
//! State, markers, segment boundaries and metrics are the recording's job and
//! are the same whichever backend is attached. *What a segment contains* is
//! not: [`SegmentSource`] is that half, and it has exactly two arms.
//!
//! * [`SegmentSource::Synthetic`] writes 16 bytes of frame metadata per frame.
//!   It is the device-free contract proof — no display, no encoder, no
//!   FFmpeg — and its segments are a `WSEG` of frame *names*, not video. Every
//!   finalised segment it produces is stamped so it can never be read as a
//!   recording.
//! * [`SegmentSource::Real`] runs [`crate::wgc::run`] once per segment, at the
//!   moment the segment closes, and stages the H.264/AAC bytes the pinned
//!   FFmpeg produced from real `GraphicsCaptureItem` pixels and real WASAPI
//!   samples.
//!
//! Before this split, `drain_to_encoder` did both jobs at once and wrote
//! sequence numbers into a container that was then finalised as if it were
//! media. Separating them is what lets a caller choose the bytes without
//! touching the schedule.
//!
//! The measured numbers follow the same rule. `SegmentRecord::frame_count` and
//! `dropped_frames` come from the source's own report when a device ran, and
//! from the bounded queue's counters when it did not — the queue counts are
//! real, but they count a queue and not a capture, so a synthetic segment says
//! so in its `finalize_reason` instead of reporting a `0` that reads as
//! "nothing was dropped".

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wind_security::grants::GrantSet;

use crate::audio::{AudioPipeline, AudioRoute, AudioTrack};
use crate::control::{
    CaptureTarget, Marker, RecordingSpec, RecordingState, StopReason, TargetKind,
};
use crate::encoding::EncoderSelection;
use crate::error::CaptureError;
use crate::media::{FFmpegTool, MediaSpec};
use crate::profile::{QualityProfile, RunMetrics};
use crate::segments::{SegmentId, SegmentLedger, SegmentRecord, SegmentState, SegmentStore};
use crate::video::{DropPolicy, Frame, FrameQueue, PushOutcome};
use crate::wgc::error::WgcError;
use crate::wgc::frame::RegionRect;
use crate::wgc::target::{FrameBudget, ItemTarget, ScreenTarget};
use crate::wgc::{RealCapture, RealCaptureSpec};

/// The span one real capture covers when the caller sets no other bound.
/// `wgc::run` captures audio first and video second, so a segment costs about
/// twice this in wall time.
const DEFAULT_SEGMENT_MS: u64 = 5_000;

/// Immutable recording policy chosen at start.
#[derive(Debug, Clone)]
pub struct CaptureRecordingConfig {
    pub profile: QualityProfile,
    pub buffer_frames: usize,
    pub max_frames_per_drain: usize,
    pub drop_policy: DropPolicy,
}

/// Everything one real segment needs before a device can be opened.
///
/// `wgc::run` is not changed to accept this: it keeps its signature and the
/// caller supplies a per-segment [`RealCaptureSpec`], so the documented plan
/// (`WGC -> WASAPI -> WGC`, which the process-global session guard refuses) is
/// still unreachable. Audio is captured first inside `run`, so an interleaved
/// plan needs a real architectural change and not a flag.
#[derive(Debug, Clone)]
pub struct RealSegment {
    /// The pinned encoder bridge. Discovered by the caller, which is the only
    /// place that can fail a handshake when the binary is absent.
    pub tool: FFmpegTool,
    /// Rate, bitrate and the audio switch. `wgc::run` never rescales, so the
    /// geometry is whatever the capture item actually delivers.
    pub media: MediaSpec,
    pub capture: RealCaptureSpec,
    pub encoder: String,
    /// The directory this source owns for the encoded segment and the scratch
    /// WAV. Created on demand; nothing outside it is written.
    pub dir: PathBuf,
    /// Frames in flight between the capture thread and the encoder. One, by
    /// default: that is `width * height * 4` bytes of headroom and nothing
    /// more, and it is the memory bound `ARCHITECTURE.md` invariant 4 is about.
    pub queue_frames: usize,
}

impl RealSegment {
    /// A real segment for `target` under `profile`, writing into `dir`.
    ///
    /// The target mapping is the one WGC can honour, and no variant is
    /// collapsed or silently reinterpreted: a monitor captures monitor 1, a
    /// window needs the raw `hwnd` as its `target_id`, and a region is a crop
    /// of the item named by `region:<monitor|window>:<n>,<x>,<y>,<w>,<h>`.
    /// Anything else is an error rather than a quiet whole-monitor capture.
    pub fn default_for(
        target: &CaptureTarget,
        profile: &QualityProfile,
        audio: Option<AudioRoute>,
        dir: impl Into<PathBuf>,
    ) -> Result<Self, CaptureError> {
        profile.validate()?;
        let capture = RealCaptureSpec::new(
            screen_target(target)?,
            FrameBudget::for_duration(profile.fps, DEFAULT_SEGMENT_MS),
        );
        let capture = match audio {
            Some(route) => capture.with_audio(route),
            None => capture,
        };
        let media = MediaSpec {
            width: profile.width,
            height: profile.height,
            fps: profile.fps,
            bitrate_kbps: profile.bitrate_kbps,
            segment_seconds: (DEFAULT_SEGMENT_MS / 1_000) as u32,
            audio: capture.audio.is_some(),
            audio_sample_hz: profile.audio_sample_hz,
        };
        let tool = FFmpegTool::discover()?;
        Ok(Self {
            encoder: tool.select_h264_encoder(),
            tool,
            media,
            capture,
            dir: dir.into(),
            queue_frames: 1,
        })
    }

    /// Capture one real segment into `out`, for `span_ms` of wall time.
    pub fn capture(&self, out: &Path, span_ms: u64) -> Result<RealCapture, WgcError> {
        std::fs::create_dir_all(&self.dir).map_err(|error| {
            WgcError::TargetNotFound(format!(
                "cannot create the segment directory {}: {error}",
                self.dir.display()
            ))
        })?;
        let mut capture = self.capture.clone();
        capture.queue_frames = self.queue_frames.max(1);
        capture.budget = FrameBudget::for_duration(self.media.fps, span_ms);
        crate::wgc::run(
            &self.tool,
            &self.media,
            &capture,
            out,
            &self.dir,
            &self.encoder,
        )
    }
}

/// The WGC item a `CaptureTarget` names. Pure, so the mapping is testable
/// without a display: a wrong mapping here is what would turn a window
/// recording into a whole-monitor one.
fn screen_target(target: &CaptureTarget) -> Result<ScreenTarget, CaptureError> {
    let bad = |what: &str| {
        CaptureError::InvalidRequest(format!(
            "target {:?} ({:?}) cannot be captured: {what}",
            target.target_id, target.kind
        ))
    };
    match target.kind {
        TargetKind::Monitor => Ok(ScreenTarget::monitor(1)),
        TargetKind::Window => Ok(ScreenTarget::window(
            target
                .target_id
                .parse::<usize>()
                .map_err(|_| bad("a window target_id must be its raw hwnd as a decimal"))?,
        )),
        TargetKind::Region => {
            let body = target
                .target_id
                .strip_prefix("region:")
                .ok_or_else(|| bad("a region target_id must start with region:"))?;
            let (item, rect) = body
                .split_once(',')
                .ok_or_else(|| bad("a region target_id names no rect"))?;
            let item = if let Some(index) = item.strip_prefix("monitor:") {
                ItemTarget::Monitor {
                    index: index
                        .parse()
                        .map_err(|_| bad("the monitor index is not a number"))?,
                }
            } else if let Some(hwnd) = item.strip_prefix("window:") {
                ItemTarget::Window {
                    hwnd: hwnd
                        .parse()
                        .map_err(|_| bad("the window hwnd is not a number"))?,
                }
            } else {
                return Err(bad("the item is neither monitor:<n> nor window:<hwnd>"));
            };
            let numbers: Vec<u32> = rect
                .split(',')
                .map(|value| value.parse::<u32>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| bad("a rect value is not a number"))?;
            if numbers.len() != 4 {
                return Err(bad("a rect is exactly <x>,<y>,<w>,<h>"));
            }
            let region = RegionRect::new(numbers[0], numbers[1], numbers[2], numbers[3])
                .map_err(|error| CaptureError::InvalidRequest(error.to_string()))?;
            Ok(ScreenTarget::region(item, region))
        }
    }
}

/// Where a segment's bytes come from.
///
/// Two arms, one enum, no generic parameters threaded through
/// [`crate::worker::CaptureWorker`]: the worker is the same type in CI and in
/// production, and the only thing that differs is which arm is attached.
#[derive(Debug)]
pub enum SegmentSource {
    /// 16 bytes of frame metadata per frame. Device-free; a `WSEG` of frame
    /// names. The contract proof, never a recording.
    Synthetic,
    /// Real capture pixels and real audio samples, encoded by the pinned
    /// FFmpeg. This is the arm that produces a recording. Boxed because a
    /// `CaptureRecording` — one per live recording, held in a map — would
    /// otherwise be sized by the real arm and the device-free path would pay
    /// for it in every CI run.
    Real(Box<RealSegment>),
}

impl SegmentSource {
    /// Did a device produce this recording's bytes? Answers "no" for a
    /// synthetic arm without a device ever being opened.
    pub fn is_real(&self) -> bool {
        matches!(self, Self::Real(_))
    }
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
    /// The bytes half. Everything above is the schedule.
    pub source: SegmentSource,
    /// Frames and drops the source itself measured. `None` until a real
    /// capture reports them, which is what keeps a synthetic recording from
    /// publishing a `0` that reads as "nothing was dropped".
    pub source_frames: Option<u64>,
    pub source_dropped: Option<u64>,
    /// The A/V offset measured inside the last real segment: the audio track's
    /// own span against the container's measured duration.
    pub av_offset: Option<i64>,
    /// When the source stopped delivering *new* frames, if the cadence policy
    /// saw it go past the silence bound. `None` means liveness was claimed for
    /// every segment.
    pub source_stale_at_ms: Option<u64>,
    /// Held frames were the larger share of the last real segment than the
    /// cadence policy allows: real pixels, but not a recording.
    pub source_degraded: bool,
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
            source: SegmentSource::Synthetic,
            source_frames: None,
            source_dropped: None,
            av_offset: None,
            source_stale_at_ms: None,
            source_degraded: false,
        }
    }

    /// Back this recording with real capture. The only way a segment's bytes
    /// can be a device's pixels.
    pub fn with_source(mut self, source: SegmentSource) -> Self {
        self.source = source;
        self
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
    ///
    /// This is the *synthetic* arm's write path and it is all it ever was: 16
    /// bytes of frame metadata per frame, which is a `WSEG` of frame names and
    /// not video. A real source owns its segment's bytes end to end — the
    /// encoder, the frame budget and the frame pipe all live inside
    /// `wgc::run` — so it drains the queue for its boundedness and writes
    /// nothing here, and returns `0`. Writing into a segment that is about to
    /// carry a real recording would append a fabricated payload to it.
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
        if self.source.is_real() {
            return Ok(0);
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
            let id = self.current_segment.clone().expect("segment ensured above");
            self.ledger.append(store, &id, &bytes, encoded as u32, 0)?;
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
    ///
    /// This is where a segment closes, so this is where a real source runs
    /// `wgc::run` and stages the bytes it measured. The frames already queued
    /// into the segment are the *schedule's* view of the same window; a device
    /// produces its own pixels for its own span, and the record reports the
    /// device's counts.
    pub fn finalize_current(
        &mut self,
        store: &mut dyn SegmentStore,
        now_ms: u64,
        reason: Option<StopReason>,
    ) -> Result<Option<SegmentRecord>, CaptureError> {
        let Some(id) = self.current_segment.take() else {
            return Ok(None);
        };
        let reason = reason
            .map(|value| value.as_str().to_string())
            .or_else(|| self.source_note(&id));
        if self.source.is_real() {
            self.capture_real_segment(store, &id, now_ms)?;
        }
        // An id the ledger does not hold, or no longer holds as `writing`, is
        // refused by the ledger rather than swallowed here: the caller asked to
        // finalize a segment that is not open.
        //
        // A real capture staged finished container bytes, so it must be
        // published verbatim. Wrapping an MP4 in the internal `WSEG` framing
        // would produce a file `ffprobe` cannot read and that invariant 9
        // refuses to call a decodable video.
        let record = if self.source.is_real() {
            self.ledger.finalize_container(store, &id, now_ms, reason)?
        } else {
            self.ledger.finalize(store, &id, now_ms, reason)?
        };
        Ok(Some(record))
    }

    /// What the record must say about where its bytes came from when the
    /// caller gave no reason of their own.
    ///
    /// A synthetic segment is stamped because its `frame_count` and
    /// `dropped_frames` are the bounded queue's counters, not a device's: they
    /// are real measurements of a queue and say nothing about a capture. A
    /// `dropped_frames` of `0` there reads as "nothing was dropped" in a
    /// manifest that is treated as evidence, which is exactly the claim this
    /// arm cannot support.
    fn source_note(&self, id: &SegmentId) -> Option<String> {
        match &self.source {
            SegmentSource::Synthetic => Some(format!(
                "synthetic: {} frame-metadata records, no device was captured; \
                 frame_count/dropped_frames count the bounded queue, not a capture",
                self.ledger
                    .records()
                    .iter()
                    .find(|record| record.segment_id == *id)
                    .map_or(0, |record| record.frame_count)
            )),
            SegmentSource::Real(_) => None,
        }
    }

    /// Capture the open segment as a real recording and stage its bytes.
    fn capture_real_segment(
        &mut self,
        store: &mut dyn SegmentStore,
        id: &SegmentId,
        now_ms: u64,
    ) -> Result<(), CaptureError> {
        let SegmentSource::Real(plan) = &self.source else {
            return Ok(());
        };
        let out = plan.dir.join(format!("{}.mp4", id.0));
        // The span the device captures is the session's own elapsed time,
        // bounded by the segment bound. This used to be always
        // `segment_max_ms`, so a two-second take recorded ten seconds of
        // whatever happened after stop; the capture is still produced at
        // finalize (there is no background capture loop in the plugin), but its
        // length now matches the recording it claims to be.
        let max_span_ms = self.spec.segment_max_ms.max(1);
        let elapsed_ms = self
            .ledger
            .records()
            .iter()
            .find(|record| record.segment_id == *id)
            .map(|record| now_ms.saturating_sub(record.started_at_ms))
            .unwrap_or(max_span_ms);
        let span_ms = elapsed_ms.clamp(1, max_span_ms);
        // `WgcError` -> `CaptureError` is mapped rather than derived: `error.rs`
        // is not this file's to change, and `WgcError` already converts *into*
        // `CaptureError`, not the other way. The cause travels verbatim in the
        // message, so a target that cannot be opened is still named as one.
        let capture =
            plan.capture(&out, span_ms)
                .map_err(|error| CaptureError::MediaCommandFailed {
                    command: "real capture".to_string(),
                    reason: error.to_string(),
                })?;
        let bytes = std::fs::read(&out).map_err(|error| CaptureError::StoreIo {
            path: out.to_string_lossy().to_string(),
            reason: error.to_string(),
        })?;
        let _ = std::fs::remove_file(&out);
        if bytes.is_empty() {
            return Err(CaptureError::MediaCommandFailed {
                command: "real capture".to_string(),
                reason: format!(
                    "the capture of {} produced no file; nothing was staged",
                    id.0
                ),
            });
        }
        // Measured counts, not the encoded timeline's claim of them.
        self.ledger.append(
            store,
            id,
            &bytes,
            u32::try_from(capture.frames_written).unwrap_or(u32::MAX),
            u32::try_from(capture.frames_dropped).unwrap_or(u32::MAX),
        )?;
        self.source_frames = Some(capture.frames_written);
        self.source_dropped = Some(capture.frames_dropped);
        self.source_stale_at_ms = capture.stale_at_ms;
        self.source_degraded = capture.degraded;
        if let Some(report) = capture.audio.as_ref() {
            // The measured span of the audio track against the measured
            // duration of the container it was muxed into. This is the only
            // A/V offset both halves can answer: `wgc::run` captures audio
            // first and video second, so the two never share a wall clock and
            // a timeline drift here would measure the encode, not the sync.
            self.av_offset = Some(report.duration_ms() as i64 - capture.info.duration_ms as i64);
            // The sample count still has to be clocked, or the track has no
            // drift at all. A route this recording does not track is a real
            // mismatch: it lands on the timeline instead of being swallowed.
            if let Err(error) = self.audio.ingest(&report.route_id, report.samples, now_ms) {
                self.add_interruption_marker(Marker {
                    marker_id: format!("audio_measure:{}", report.route_id),
                    label: format!("audio_measure_failed: {error}"),
                    at_ms: now_ms,
                });
            }
        }
        Ok(())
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

    /// The A/V offset for the status and the metrics.
    ///
    /// `None` is **undefined**, not zero. A recording that declares an audio
    /// route and has never clocked a sample count has no offset to report, and
    /// the two ways of rounding that down are both lies: `0` reads as "in
    /// sync" for a recording that captured no audio at all, and the old
    /// `-(elapsed)` constant failed the acceptance bound on every production
    /// run while measuring nothing. A recording with no audio route at all has
    /// no A/V relationship, and `0` is true of that.
    pub fn drift_ms(&self, _now_ms: u64) -> Option<i64> {
        if let Some(offset) = self.av_offset {
            return Some(offset);
        }
        if self.spec.audio_routes.is_empty() {
            return Some(0);
        }
        self.audio.measured_drift_ms()
    }

    /// The frame counts the metrics report. A real source's own measurements
    /// win; otherwise the bounded queue's counters, which measure a queue and
    /// never a device.
    pub fn measured_frames(&self) -> (u64, u64) {
        match self.source_frames {
            Some(frames) => (frames, self.source_dropped.unwrap_or(0)),
            None => (self.total_frames, self.dropped_frames),
        }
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
        let (total_frames, dropped_frames) = self.measured_frames();
        RunMetrics {
            total_frames,
            dropped_frames,
            // `RunMetrics` has no way to say "undefined", so an unmeasurable
            // drift is scored as a failure rather than as a pass. The
            // acceptance oracle already treats an undefined metric as an
            // error (invariant 12); a `0` here would turn that into a green
            // run for a recording that measured no audio.
            drift_ms: self.drift_ms(now_ms).unwrap_or(i64::MAX),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::RouteKind;
    use crate::encoding::{select_encoder, Codec, EncoderProbe};
    use crate::segments::InMemorySegmentStore;

    fn config() -> CaptureRecordingConfig {
        CaptureRecordingConfig {
            profile: QualityProfile::efficient(),
            buffer_frames: 8,
            max_frames_per_drain: 4,
            drop_policy: DropPolicy::DropOldest,
        }
    }

    fn encoder() -> EncoderSelection {
        let probe = vec![EncoderProbe::new(Codec::H264, false, 1_920, 1_080)];
        let profile = QualityProfile::efficient();
        select_encoder(&probe, &profile, &profile).unwrap()
    }

    fn spec(recording_id: &str, with_audio: bool) -> RecordingSpec {
        let target = CaptureTarget::new("monitor-1", TargetKind::Monitor, "Primary");
        let spec = RecordingSpec::new(recording_id, target, QualityProfile::efficient())
            .with_segment_limits(500, 8 * 1024 * 1024);
        if with_audio {
            spec.with_audio_routes(vec![AudioRoute::new(
                "mic-1",
                RouteKind::Microphone,
                "rode-usb",
            )])
        } else {
            spec
        }
    }

    fn recording(recording_id: &str, with_audio: bool) -> CaptureRecording {
        CaptureRecording::new(spec(recording_id, with_audio), encoder(), &config(), 0)
    }

    /// The whole defect, restated as the record a manifest now carries. The
    /// counts are the bounded queue's, which is real; what they are *not* is a
    /// device's, so the record has to say so rather than ship a
    /// `dropped_frames: 0` that reads as a perfect capture.
    #[test]
    fn a_synthetic_segment_says_no_device_ran_and_publishes_no_measured_counts() {
        let mut store = InMemorySegmentStore::new();
        let mut recording = recording("ses_syn", false);
        for sequence in 0..3u64 {
            recording
                .ingest_frame(Frame::new(sequence, sequence * 10, true))
                .unwrap();
        }
        assert_eq!(recording.drain_to_encoder(&mut store, 10, 4).unwrap(), 3);
        let record = recording
            .finalize_current(&mut store, 100, None)
            .unwrap()
            .unwrap();

        assert_eq!(record.state, SegmentState::Finalized);
        assert_eq!(
            record.frame_count, 3,
            "the frames that were actually written"
        );
        assert_eq!(
            record.dropped_frames, 0,
            "nothing the queue dropped, which is not the same as a device"
        );
        let reason = record.finalize_reason.expect("a source note is stamped");
        assert!(reason.contains("synthetic"), "{reason}");
        assert!(reason.contains("no device was captured"), "{reason}");
        // The counts are the queue's, and are published as such.
        assert_eq!(recording.measured_frames(), (3, 0));
        assert!(!recording.source.is_real());
        assert_eq!(recording.source_frames, None, "no device reported a count");
    }

    /// An explicit stop reason is the caller's, and it is never replaced by a
    /// note about the source.
    #[test]
    fn a_stop_reason_is_never_overwritten_by_the_source_note() {
        let mut store = InMemorySegmentStore::new();
        let mut recording = recording("ses_stop", false);
        recording.begin_segment(&mut store, 0).unwrap();
        let record = recording
            .finalize_current(&mut store, 100, Some(StopReason::LowDisk))
            .unwrap()
            .unwrap();
        assert_eq!(record.finalize_reason.as_deref(), Some("low_disk"));
    }

    /// A recording that declares an audio route and captured none has no A/V
    /// offset. Reporting `0` would read as "in sync"; reporting `-elapsed`
    /// failed the acceptance bound while measuring nothing.
    #[test]
    fn drift_is_undefined_until_an_audio_count_is_measured() {
        let silent = recording("ses_drift", true);
        assert_eq!(
            silent.drift_ms(30_000),
            None,
            "a declared route with no measured samples has no offset"
        );
        // The old reading, kept visible because it is what used to ship.
        assert_eq!(silent.audio.drift_ms(30_000), -30_000);
        assert_eq!(
            silent.metrics(30_000).drift_ms,
            i64::MAX,
            "an unmeasurable metric is scored as a failure, never as 0 ms"
        );

        // No audio route at all: there is no A/V relationship, and 0 is true.
        let video_only = recording("ses_video", false);
        assert_eq!(video_only.drift_ms(30_000), Some(0));
        assert_eq!(video_only.metrics(30_000).drift_ms, 0);
    }

    /// A real source reports the device's own counts, so a drop the *capture*
    /// took is visible even though the metadata queue dropped nothing.
    #[test]
    fn a_real_source_publishes_the_devices_counts_not_the_queues() {
        let mut recording = recording("ses_real", true);
        recording.source_frames = Some(1800);
        recording.source_dropped = Some(7);
        assert_eq!(recording.measured_frames(), (1800, 7));
        assert_eq!(recording.metrics(0).dropped_frames, 7);
        assert_eq!(recording.metrics(0).total_frames, 1800);
    }

    /// The target mapping is where a window recording would silently become a
    /// whole-monitor one, so it is checked with no display attached.
    #[test]
    fn a_capture_target_maps_to_the_wgc_item_it_names_and_nothing_else() {
        assert_eq!(
            screen_target(&CaptureTarget::new("monitor-1", TargetKind::Monitor, "x")).unwrap(),
            ScreenTarget::monitor(1)
        );
        assert!(
            screen_target(&CaptureTarget::new("0x1234", TargetKind::Window, "x")).is_err(),
            "a hex hwnd is not the decimal the item API takes"
        );
        assert_eq!(
            screen_target(&CaptureTarget::new("4660", TargetKind::Window, "x")).unwrap(),
            ScreenTarget::window(4660)
        );

        let region = CaptureTarget::new("region:monitor:1,64,64,320,240", TargetKind::Region, "x");
        let mapped = screen_target(&region).unwrap();
        assert_eq!(mapped.item(), ItemTarget::Monitor { index: 1 });
        assert_eq!(
            mapped.region_rect(),
            Some(RegionRect::new(64, 64, 320, 240).unwrap())
        );

        // Every malformed region is an error, never a quiet whole-monitor
        // capture that would look like a successful recording.
        for bad in [
            "monitor-1",
            "region:",
            "region:monitor:1,0,0,320",
            "region:monitor:1,0,0,0,240",
            "region:screen:1,0,0,320,240",
            "region:monitor:one,0,0,320,240",
        ] {
            assert!(
                screen_target(&CaptureTarget::new(bad, TargetKind::Region, "x")).is_err(),
                "{bad:?} must be refused"
            );
        }
    }
}
