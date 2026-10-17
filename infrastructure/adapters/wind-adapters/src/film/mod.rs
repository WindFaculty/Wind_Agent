//! Film Studio domain core (`wind_agent_v1.md` mục 12 and 29).
//!
//! One workspace holds many film projects. Each project owns an ordered,
//! mutable pipeline of `production_stages` — the Director may add, remove,
//! reorder, assign, retry, request a revision or advance any stage, and every
//! mutation is persisted. The default 14-stage pipeline is seed data, not an
//! enum: a custom stage needs no migration.
//!
//! `FilmStudio` owns durable film state, render records and Edit-stage jobs.
//! Runtime dispatch owns external engine execution; Resolve lanes are injected
//! through `EditBackend` and Unreal through `RenderEngineProbe`.

pub mod artifacts;
pub mod director;
pub mod edit;
pub mod edit_service;
pub mod edit_store;
pub mod error;
pub mod pipeline;
pub mod render;
pub mod render_repository;
pub mod repository;
pub mod roles;
pub mod studio;
pub mod views;

pub use artifacts::ARTIFACT_KINDS;
pub use edit::{
    build_edit_submission, default_output_root, EditBackend, EditClip, EditLane, EditOutcome,
    EditProbe, EditSubmission, ResolveBackend,
};
pub use edit_store::{EditColorRow, EditJobRow, EditRepository, SubtitleRow, TransitionRow};
pub use error::FilmError;
pub use pipeline::{NewStageRequest, PipelineOperation};
pub use render::{
    frame_count, parse_resolution, spec_from_shot, RenderEngineProbe, RenderEngineStatus,
    RenderOutcome, ShotRenderSpec, UnwiredRenderEngine,
};
pub use render_repository::{RenderJobRow, RenderTakeRow};
pub use repository::{
    ArtifactRow, CharacterRow, DocumentRow, FilmRepository, FilmRow, PanelRow, SceneRow, ShotRow,
    StageRow,
};
pub use roles::{
    DirectorAgent, FilmAgentRole, FilmRoleRegistry, RoleCapability, StageProduction, StageWork,
    DIRECTOR_AGENTS, FILM_AGENT_ROLES,
};
pub use studio::{
    AttachArtifactRequest, CreateFilmRequest, FilmStudio, DEFAULT_STAGES, SCRIPT_DOC, STORY_DOC,
};
pub use views::{
    project_summary, CharacterView, EditView, FilmProjectSummaryView, FilmProjectView,
    PipelineStageView, RenderJobView, RenderQueueItemView, ReviewItemView, ReviewStateView,
    ReviewView, ReviewerView, SceneView, ScriptDocView, ScriptLineView, ScriptSceneView,
    ShootingView, ShotCameraView, ShotView, StageAgentView, StageArtifactView, StageDetailView,
    StageLogView, StoryBeatView, StoryDocView, StoryboardPanelView, SubtitleTrackView, TakeView,
    TimelineClipView, TimelineTrackView, TransitionView,
};
