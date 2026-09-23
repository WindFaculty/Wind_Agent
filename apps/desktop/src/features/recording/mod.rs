//! Recording view (WA06.P4.T1/T2).
//!
//! Shows the target picker, consent/grants, quality profile, output location
//! and the start/pause/resume/stop control state, plus the operational signals
//! an operator must see: active target, audio routes, drop/drift counters, low
//! disk, a degraded encoder and recovery markers.
//!
//! A preview is sampled and bounded; full frames never enter model context.

use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

    pub fn can_start(self) -> bool {
        matches!(self, RecordingState::Idle | RecordingState::Stopped)
    }

    pub fn can_pause(self) -> bool {
        self == RecordingState::Recording
    }

    pub fn can_resume(self) -> bool {
        self == RecordingState::Paused
    }

    pub fn can_stop(self) -> bool {
        matches!(self, RecordingState::Recording | RecordingState::Paused)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureTargetView {
    pub target_id: String,
    pub kind: String,
    pub title: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioRouteView {
    pub route_id: String,
    pub kind: String,
    pub device: String,
    pub granted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingProfileView {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub audio_channels: u16,
    pub degraded: bool,
}

/// An operational issue surfaced on the recording panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingIssue {
    pub kind: String,
    pub detail: String,
}

impl RecordingIssue {
    pub fn new(kind: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            detail: detail.into(),
        }
    }
}

/// One sampled preview point. Never a full frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewFrame {
    pub sequence: u64,
    pub timestamp_ms: u64,
}

/// A bounded ring of sampled preview points.
#[derive(Debug, Clone)]
pub struct RecordingPreview {
    capacity: usize,
    frames: VecDeque<PreviewFrame>,
}

impl RecordingPreview {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            frames: VecDeque::new(),
        }
    }

    /// Sample one point; drops the oldest when the ring is full.
    pub fn sample(&mut self, frame: PreviewFrame) {
        if self.frames.len() == self.capacity {
            self.frames.pop_front();
        }
        self.frames.push_back(frame);
    }

    pub fn frames(&self) -> Vec<PreviewFrame> {
        self.frames.iter().copied().collect()
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }
}

/// The narrow snapshot the view renders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingStatusView {
    pub state: RecordingState,
    pub profile: RecordingProfileView,
    pub output_dir: String,
    pub active_target: Option<CaptureTargetView>,
    pub audio_routes: Vec<AudioRouteView>,
    pub segments_finalized: usize,
    pub segments_recovery_required: usize,
    pub dropped_frames: u64,
    pub drift_ms: i64,
    pub disk_low: bool,
    pub automation_paused: bool,
    pub issues: Vec<RecordingIssue>,
    pub preview: Vec<PreviewFrame>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingView {
    pub available: bool,
    pub note: String,
    pub targets: Vec<CaptureTargetView>,
    pub profiles: Vec<RecordingProfileView>,
    pub status: Option<RecordingStatusView>,
}

impl RecordingView {
    /// Honest default before the host exposes recording state.
    pub fn unavailable() -> Self {
        Self {
            available: false,
            note: "recording is not exposed by the control API yet".to_string(),
            targets: Vec::new(),
            profiles: Vec::new(),
            status: None,
        }
    }

    pub fn from_status(
        targets: Vec<CaptureTargetView>,
        profiles: Vec<RecordingProfileView>,
        status: RecordingStatusView,
    ) -> Self {
        Self {
            available: true,
            note: String::new(),
            targets,
            profiles,
            status: Some(status),
        }
    }

    pub fn state(&self) -> RecordingState {
        self.status
            .as_ref()
            .map(|status| status.state)
            .unwrap_or(RecordingState::Idle)
    }

    pub fn has_issues(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|status| !status.issues.is_empty() || status.disk_low)
    }

    pub fn issue_kinds(&self) -> Vec<&str> {
        let Some(status) = &self.status else {
            return Vec::new();
        };
        let mut kinds: Vec<&str> = status
            .issues
            .iter()
            .map(|issue| issue.kind.as_str())
            .collect();
        if status.disk_low {
            kinds.push("disk_low");
        }
        kinds
    }

    pub fn summary(&self) -> String {
        if !self.available {
            return self.note.clone();
        }
        match &self.status {
            Some(status) => format!(
                "{} — {} finalized, {} recovery, {} dropped ({}ms drift)",
                status.state.as_str(),
                status.segments_finalized,
                status.segments_recovery_required,
                status.dropped_frames,
                status.drift_ms
            ),
            None => "recording available, no active session".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: RecordingState) -> RecordingStatusView {
        RecordingStatusView {
            state,
            profile: RecordingProfileView {
                name: "efficient".to_string(),
                width: 1280,
                height: 720,
                fps: 30,
                audio_channels: 1,
                degraded: false,
            },
            output_dir: "artifacts/recordings".to_string(),
            active_target: Some(CaptureTargetView {
                target_id: "monitor-1".to_string(),
                kind: "monitor".to_string(),
                title: "Primary".to_string(),
                active: true,
            }),
            audio_routes: vec![AudioRouteView {
                route_id: "mic-1".to_string(),
                kind: "microphone".to_string(),
                device: "rode-usb".to_string(),
                granted: true,
            }],
            segments_finalized: 2,
            segments_recovery_required: 0,
            dropped_frames: 0,
            drift_ms: 0,
            disk_low: false,
            automation_paused: false,
            issues: vec![],
            preview: vec![],
        }
    }

    #[test]
    fn unavailable_is_explicit() {
        let view = RecordingView::unavailable();
        assert!(!view.available);
        assert_eq!(view.state(), RecordingState::Idle);
        assert!(!view.summary().is_empty());
        assert!(view.issue_kinds().is_empty());
    }

    #[test]
    fn control_affordances_follow_the_state() {
        assert!(RecordingState::Idle.can_start());
        assert!(RecordingState::Recording.can_pause());
        assert!(!RecordingState::Recording.can_start());
        assert!(RecordingState::Paused.can_resume());
        assert!(RecordingState::Paused.can_stop());
    }

    #[test]
    fn the_preview_ring_is_bounded() {
        let mut preview = RecordingPreview::new(3);
        for sequence in 0..10 {
            preview.sample(PreviewFrame {
                sequence,
                timestamp_ms: sequence * 33,
            });
        }
        assert_eq!(preview.len(), 3);
        assert!(preview.frames().iter().all(|frame| frame.sequence >= 7));
    }

    #[test]
    fn issues_and_disk_low_are_surfaced() {
        let mut snapshot = status(RecordingState::Recording);
        snapshot.disk_low = true;
        snapshot
            .issues
            .push(RecordingIssue::new("degraded_encoder", "720p"));
        snapshot
            .issues
            .push(RecordingIssue::new("recovery_required", "seg-2"));
        let view = RecordingView::from_status(vec![], vec![], snapshot);
        assert!(view.has_issues());
        assert!(view.issue_kinds().contains(&"disk_low"));
        assert!(view.summary().contains("recording"));
    }
}
