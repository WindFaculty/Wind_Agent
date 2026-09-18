//! Desktop feature modules (WA06.P4, WA08.P5).
//!
//! Feature views are contract shells: they render a narrow status snapshot and
//! never reach into capture I/O, the media pipeline or the model loop.

pub mod beta_lab;
pub mod memory;
pub mod recording;
pub mod skills;

pub use beta_lab::{
    AcceptanceIntent, BaselineComparisonView, BetaAction, BetaLabView, CandidateSummaryView,
};
pub use memory::{LessonRowView, MemoryAction, MemoryView};
pub use recording::{
    CaptureTargetView, RecordingIssue, RecordingPreview, RecordingState, RecordingStatusView,
    RecordingView,
};
pub use skills::{InstalledSkillView, ResolverStatusView, SkillAction, SkillsView};
