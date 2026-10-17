//! WindAgent desktop application core.
//!
//! The core owns the *user-facing product flow* — workspace/onboarding state,
//! the host (and optional router) process lifecycle, mission submission and run
//! projection — and deliberately contains no Tauri types, so it can be driven
//! by the GUI commands and by process tests against a real `wind-host`.
//!
//! The renderer never receives a database handle, a scheduler or a provider
//! key: it calls the control plane through this core, and a secret typed in the
//! UI goes one way only (`credential_put` into the OS credential store).

pub mod core;

pub use core::{
    AppCore, AppError, ArtifactsQuery, AssetIdQuery, AssetsImportQuery, AssetsListQuery,
    AssetsUpdateQuery, CreateFilmRequest, CredentialIdQuery, CredentialSaveQuery, CredentialStatus,
    DiagnosticBundle, FilmArtifactAttachQuery, FilmIdQuery, GrantsView, HostStatus,
    MissionAcceptance, OnboardingSnapshot, OperationView, OutputIdQuery, PendingGrant,
    PipelineUpdateQuery, ProjectsExportQuery, ProviderDetailDto, ProviderFilterQuery,
    ProviderHealthEntryDto, ProviderIdQuery, ProviderModelDto, ProviderSaveQuery, ProviderSettings,
    ProviderSummaryDto, RecordingExportQuery, RecordingIdQuery, RecordingStartQuery,
    RenderShotQuery, ResyncCause, RouterConfig, RouterModelView, RouterProbeView,
    RouterProviderView, RouterSessionView, RouterSnapshot, RouterStatus, RouterUsageView, RunPoll,
    ScriptSaveQuery, SettingsSnapshot, ShotsQuery, StageQuery, StorySaveQuery, APP_VERSION,
    DEFAULT_LIVE_MODEL, SUPPORTED_PROTOCOLS,
};
