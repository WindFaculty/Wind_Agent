//! Desktop feature modules (WA06.P4).
//!
//! Feature views are contract shells: they render a narrow status snapshot and
//! never reach into capture I/O, the media pipeline or the model loop.

pub mod recording;

pub use recording::{
    CaptureTargetView, RecordingIssue, RecordingPreview, RecordingState, RecordingStatusView,
    RecordingView,
};
