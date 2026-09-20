//! Typed capture errors (WA06.P1 gate).
//!
//! Every failure mode the capture contract can hit has a named variant so the
//! worker, the recovery path and the control adapter never guess. A state
//! transition, a missing grant, a lost device and a reached disk reserve are
//! all explicit before any media bytes are committed.

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CaptureError {
    #[error("no capture recording {0}")]
    RecordingNotFound(String),

    #[error("capture recording {recording_id} already exists")]
    RecordingExists { recording_id: String },

    #[error("invalid recording transition for {recording_id}: {from} -> {to}")]
    InvalidTransition {
        recording_id: String,
        from: &'static str,
        to: &'static str,
    },

    #[error("resource {resource:?} is not granted")]
    Ungranted { resource: String },

    #[error("grant revalidation failed: {reason}")]
    GrantRevoked { reason: String },

    #[error("capture target changed: {reason}")]
    TargetChanged { reason: String },

    #[error("capture device lost: {device}")]
    DeviceLost { device: String },

    #[error("no encoder available for profile {profile}")]
    EncoderUnavailable { profile: String },

    #[error("invalid quality profile: {reason}")]
    InvalidProfile { reason: String },

    #[error("disk reserve reached: free {free_bytes} < reserve {reserve_bytes}")]
    DiskReserve { free_bytes: u64, reserve_bytes: u64 },

    #[error("segment {segment_id} is not writing (state {state})")]
    SegmentNotWriting {
        segment_id: String,
        state: &'static str,
    },

    #[error("segment {segment_id} is not finalized (state {state})")]
    SegmentNotFinalized {
        segment_id: String,
        state: &'static str,
    },

    #[error("segment {segment_id} is missing from the store")]
    SegmentMissing { segment_id: String },

    #[error("tail segment {segment_id} requires recovery and cannot be verified")]
    RecoveryRequired { segment_id: String },

    #[error("segment {segment_id} failed decode verification")]
    VerificationFailed { segment_id: String },

    #[error("artifact {artifact_id} already exists; evidence is never overwritten")]
    ArtifactExists { artifact_id: String },

    #[error("export sources are not decodable: {reason}")]
    ExportRejected { reason: String },

    #[error("invalid control request: {0}")]
    InvalidRequest(String),

    #[error("capture worker is busy: {0}")]
    Busy(String),

    // --- WP06 native media path (FND-05, AC12/AC14) ---

    #[error("ffmpeg is not available: {0}")]
    FFmpegUnavailable(String),

    #[error("media command failed ({command}): {reason}")]
    MediaCommandFailed { command: String, reason: String },

    #[error("media probe failed for {path}: {reason}")]
    MediaProbeFailed { path: String, reason: String },

    #[error("media output does not meet the profile: {reason}")]
    MediaProfileMismatch { reason: String },

    #[error("segment store io error at {path}: {reason}")]
    StoreIo { path: String, reason: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_typed_and_distinct() {
        let ungranted = CaptureError::Ungranted {
            resource: "screen:monitor-1".to_string(),
        };
        let disk = CaptureError::DiskReserve {
            free_bytes: 10,
            reserve_bytes: 100,
        };
        assert_ne!(ungranted, disk);
        assert!(ungranted.to_string().contains("not granted"));
        assert!(disk.to_string().contains("reserve"));
    }
}
