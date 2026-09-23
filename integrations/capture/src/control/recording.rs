//! Recording state machine and control vocabulary (WA06.P1.T3).
//!
//! Control is idempotent: replaying `start`, `marker` or `stop` never creates a
//! second recording or a duplicate marker. The state machine only moves along
//! declared edges.

use serde::{Deserialize, Serialize};

use crate::audio::AudioRoute;
use crate::error::CaptureError;
use crate::profile::QualityProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RecordingState {
    Idle,
    Recording,
    Paused,
    Stopped,
}

impl RecordingState {
    pub fn as_str(self) -> &'static str {
        match self {
            RecordingState::Idle => "idle",
            RecordingState::Recording => "recording",
            RecordingState::Paused => "paused",
            RecordingState::Stopped => "stopped",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, RecordingState::Stopped)
    }
}

/// Why a recording stopped. Every stop carries a finite, explicit reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StopReason {
    Requested,
    LowDisk,
    TargetChanged,
    DeviceLost,
    GpuReset,
    EmergencyStop,
    GrantRevoked,
}

impl StopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            StopReason::Requested => "requested",
            StopReason::LowDisk => "low_disk",
            StopReason::TargetChanged => "target_changed",
            StopReason::DeviceLost => "device_lost",
            StopReason::GpuReset => "gpu_reset",
            StopReason::EmergencyStop => "emergency_stop",
            StopReason::GrantRevoked => "grant_revoked",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TargetKind {
    Monitor,
    Window,
    Region,
}

/// The capture target identity. It is pinned at start and never changed
/// implicitly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureTarget {
    pub target_id: String,
    pub kind: TargetKind,
    pub title: String,
}

impl CaptureTarget {
    pub fn new(target_id: impl Into<String>, kind: TargetKind, title: impl Into<String>) -> Self {
        Self {
            target_id: target_id.into(),
            kind,
            title: title.into(),
        }
    }

    /// The grant resource this target requires.
    pub fn resource(&self) -> String {
        format!("screen:{}", self.target_id)
    }
}

/// Everything needed to start one recording.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordingSpec {
    pub recording_id: String,
    pub target: CaptureTarget,
    pub audio_routes: Vec<AudioRoute>,
    pub profile: QualityProfile,
    pub output_dir: String,
    pub segment_max_ms: u64,
    pub segment_max_bytes: u64,
}

impl RecordingSpec {
    pub fn new(
        recording_id: impl Into<String>,
        target: CaptureTarget,
        profile: QualityProfile,
    ) -> Self {
        Self {
            recording_id: recording_id.into(),
            target,
            audio_routes: Vec::new(),
            profile,
            output_dir: String::new(),
            segment_max_ms: 10_000,
            segment_max_bytes: 256 * 1024 * 1024,
        }
    }

    pub fn with_audio_routes(mut self, routes: Vec<AudioRoute>) -> Self {
        self.audio_routes = routes;
        self
    }

    pub fn with_output_dir(mut self, dir: impl Into<String>) -> Self {
        self.output_dir = dir.into();
        self
    }

    pub fn with_segment_limits(mut self, max_ms: u64, max_bytes: u64) -> Self {
        self.segment_max_ms = max_ms;
        self.segment_max_bytes = max_bytes;
        self
    }

    pub fn validate(&self) -> Result<(), CaptureError> {
        if self.recording_id.trim().is_empty() {
            return Err(CaptureError::InvalidRequest(
                "recording_id must not be empty".to_string(),
            ));
        }
        self.profile.validate()?;
        if self.segment_max_ms == 0 || self.segment_max_bytes == 0 {
            return Err(CaptureError::InvalidRequest(
                "segment limits must be non-zero".to_string(),
            ));
        }
        Ok(())
    }
}

/// An idempotent marker placed on the recording timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Marker {
    pub marker_id: String,
    pub label: String,
    pub at_ms: u64,
}

/// What the caller gets back from every control call. `applied == false` means
/// the call was an idempotent replay, not a new effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlReceipt {
    pub recording_id: String,
    pub operation: String,
    pub state: RecordingState,
    pub applied: bool,
    pub detail: Option<String>,
}

impl ControlReceipt {
    pub fn new(
        recording_id: impl Into<String>,
        operation: impl Into<String>,
        state: RecordingState,
        applied: bool,
    ) -> Self {
        Self {
            recording_id: recording_id.into(),
            operation: operation.into(),
            state,
            applied,
            detail: None,
        }
    }

    pub fn replay(mut self) -> Self {
        self.applied = false;
        self.detail = Some("idempotent replay; no new effect".to_string());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spec_validates_its_identity_and_profile() {
        let target = CaptureTarget::new("monitor-1", TargetKind::Monitor, "Primary");
        let spec = RecordingSpec::new("ses_1", target, QualityProfile::efficient());
        assert!(spec.validate().is_ok());

        let mut empty = spec.clone();
        empty.recording_id = "  ".to_string();
        assert!(empty.validate().is_err());
    }

    #[test]
    fn a_replay_receipt_is_marked_not_applied() {
        let receipt =
            ControlReceipt::new("ses_1", "start", RecordingState::Recording, true).replay();
        assert!(!receipt.applied);
        assert!(receipt.detail.is_some());
    }
}
