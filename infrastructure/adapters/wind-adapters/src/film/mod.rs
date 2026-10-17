//! Film Studio domain core (`wind_agent_v1.md` mục 12 and 29).
//!
//! One workspace holds many film projects. Each project owns an ordered,
//! mutable pipeline of `production_stages` — the Director may add, remove,
//! reorder, assign, retry, request a revision or advance any stage, and every
//! mutation is persisted. The default 14-stage pipeline is seed data, not an
//! enum: a custom stage needs no migration.
//!
//! `FilmStudio` is the transaction boundary and the projection layer; it never
//! talks to a render engine. `shooting`/`edit` are honest "unavailable" views
//! owned by desktop/11-film-unreal and desktop/12-film-davinci.

pub mod director;
pub mod error;
pub mod pipeline;
pub mod repository;
pub mod roles;
pub mod studio;
pub mod views;

pub use error::FilmError;
pub use pipeline::{NewStageRequest, PipelineOperation};
pub use repository::{
    ArtifactRow, CharacterRow, DocumentRow, FilmRepository, FilmRow, PanelRow, SceneRow, ShotRow,
    StageRow,
};
pub use roles::{
    DirectorAgent, FilmAgentRole, FilmRoleRegistry, RoleCapability, StageProduction, StageWork,
    DIRECTOR_AGENTS, FILM_AGENT_ROLES,
};
pub use studio::{
    AttachArtifactRequest, CreateFilmRequest, FilmStudio, ARTIFACT_KINDS, DEFAULT_STAGES,
    SCRIPT_DOC, STORY_DOC,
};
pub use views::{
    project_summary, CharacterView, EditView, FilmProjectSummaryView, FilmProjectView,
    PipelineStageView, RenderJobView, RenderQueueItemView, ReviewItemView, ReviewStateView,
    ReviewView, ReviewerView, SceneView, ScriptDocView, ScriptLineView, ScriptSceneView,
    ShootingView, ShotCameraView, ShotView, StageAgentView, StageArtifactView, StageDetailView,
    StageLogView, StoryBeatView, StoryDocView, StoryboardPanelView, SubtitleTrackView, TakeView,
    TimelineClipView, TimelineTrackView, TransitionView,
};
