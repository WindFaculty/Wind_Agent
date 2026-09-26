//! Course lesson pipeline (WP07, COURSE-ACCEPT-01 / Milestone M2).
//!
//! `COURSE-ACCEPT-01` as a user-runnable workflow: an episode/chapter/script/
//! take schema, the five pipeline stages (prepare, rehearsal, record, retake,
//! export) and a deliverable bundle whose master is validated by an external
//! decoder. This module is a workflow over the existing task/artifact model —
//! it does not introduce a second orchestrator.

pub mod error;
pub mod pipeline;
pub mod runner;
pub mod schema;

pub use error::CourseError;
pub use pipeline::{
    rehearse_chapter, ChapterRehearsal, CoursePipeline, ExportReport, PrepareChapter,
    PrepareReport, RecordReport, RehearsalIssue, RehearsalReport, SelectedTake,
};
pub use runner::{materialize, run_command, CommandOutcome};
pub use schema::{
    sha256_hex, timeline_actions, Chapter, ChapterKind, ChapterManifestEntry, ChapterMarker,
    ChapterTake, CodeFile, CodeSnapshot, CourseManifest, CourseProfile, DisplayAction, DisplayStep,
    DisplayStepKind, Episode, ExpectedTestResult, ScriptLine, ScriptRevision,
};
