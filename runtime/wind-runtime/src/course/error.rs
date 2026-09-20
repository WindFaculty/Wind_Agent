//! Typed errors for the course pipeline (WP07, COURSE-ACCEPT-01).
//!
//! Every stage failure is named so the desktop shell and the host never guess:
//! a missing chapter, an intentional failure that unexpectedly passed, a take
//! whose bytes no longer match its manifest, or a master that the external
//! decoder rejected are all distinct variants.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CourseError {
    #[error("chapter {0:?} does not exist")]
    ChapterNotFound(String),

    #[error("take {take:?} does not exist for chapter {chapter:?}")]
    TakeNotFound { chapter: String, take: String },

    #[error("chapter {0:?} has no selected take to export")]
    NoSelectedTake(String),

    #[error(
        "chapter {chapter:?} prepare test exited {exit_code}, expected success (exit {expected})"
    )]
    PrepareTestFailed {
        chapter: String,
        exit_code: i32,
        expected: i32,
    },

    #[error("chapter {chapter:?} is an intentional failure but the test passed (exit 0)")]
    IntentionalFailurePassed { chapter: String },

    #[error("chapter {chapter:?} rehearsal needs revision before recording: {issues}")]
    RehearsalNeedsRevision { chapter: String, issues: String },

    #[error("take {take:?} checksum mismatch: manifest {expected}, on disk {actual}")]
    TakeIntegrity {
        take: String,
        expected: String,
        actual: String,
    },

    #[error("take {take:?} video segment is missing at {path}")]
    TakeSegmentMissing { take: String, path: String },

    #[error("course profile mismatch: {0}")]
    ProfileMismatch(String),

    #[error("invalid course input: {0}")]
    Invalid(String),

    #[error("io error at {path}: {reason}")]
    Io { path: String, reason: String },

    #[error("test command failed to launch: {0}")]
    Command(String),

    #[error("json error: {0}")]
    Json(String),

    #[error("export master failed the external decode oracle: {0}")]
    DecodeOracleFailed(String),

    #[error("a chapter was already recorded and cannot be recorded twice without a retake")]
    AlreadyRecorded(String),

    #[error(transparent)]
    Capture(#[from] wind_capture::CaptureError),
}

impl CourseError {
    pub fn io(path: impl AsRef<std::path::Path>, error: std::io::Error) -> Self {
        Self::Io {
            path: path.as_ref().to_string_lossy().to_string(),
            reason: error.to_string(),
        }
    }
}
