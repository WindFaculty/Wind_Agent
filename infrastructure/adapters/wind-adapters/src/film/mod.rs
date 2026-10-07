//! Film Studio domain core (`wind_agent_v1.md` mục 12 and 29).
//!
//! One workspace holds many film projects. Each project owns an ordered,
//! mutable pipeline of `production_stages` — the Director may add, remove,
//! reorder, assign, retry, request a revision or advance any stage, and every
//! mutation is persisted. The default 14-stage pipeline is seed data, not an
//! enum: a custom stage needs no migration.
//!
//! `FilmStudio` is the transaction boundary and the projection layer; it never
//! talks to a render engine. `shooting` stays an honest "unavailable" view
//! owned by desktop/11-film-unreal. `edit` serves durable Edit-stage state and
//! runs the DaVinci Resolve lanes through `edit::EditBackend`
//! (desktop/12-film-davinci): scripting preferred, in-app bridge next, EDL
//! handoff as the ungated fallback.

pub mod edit;
pub mod edit_store;
pub mod error;
pub mod pipeline;
pub mod repository;
pub mod studio;
pub mod views;

pub use edit::{
    build_edit_submission, default_output_root, EditBackend, EditClip, EditLane, EditOutcome,
    EditProbe, EditSubmission, ResolveBackend,
};
pub use edit_store::{EditColorRow, EditJobRow, EditRepository, SubtitleRow, TransitionRow};
pub use error::FilmError;
pub use pipeline::{NewStageRequest, PipelineOperation};
pub use repository::{
    ArtifactRow, CharacterRow, DocumentRow, FilmRepository, FilmRow, PanelRow, SceneRow, ShotRow,
    StageRow,
};
pub use studio::{CreateFilmRequest, FilmStudio, DEFAULT_STAGES, SCRIPT_DOC, STORY_DOC};
pub use views::{
    project_summary, CharacterView, EditView, FilmProjectSummaryView, FilmProjectView,
    PipelineStageView, RenderJobView, RenderQueueItemView, ReviewItemView, ReviewStateView,
    ReviewView, ReviewerView, SceneView, ScriptDocView, ScriptLineView, ScriptSceneView,
    ShootingView, ShotCameraView, ShotView, StageAgentView, StageArtifactView, StageDetailView,
    StageLogView, StoryBeatView, StoryboardPanelView, StoryDocView, SubtitleTrackView, TakeView,
    TimelineClipView, TimelineTrackView, TransitionView,
};
