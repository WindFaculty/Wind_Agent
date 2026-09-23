//! WindAgent desktop control plane (WA03.P4).
//!
//! This crate is the *contract shell* for the desktop UI. It deliberately does
//! not use Tauri yet (packaging/IPC still needs a spike): it renders Missions,
//! Runs and Settings against the narrow [`ControlPlaneClient`] port, so the UI
//! logic is buildable and testable today and the renderer can be swapped in
//! later without touching scheduling, secrets or the database — those remain in
//! the host.

#![allow(clippy::result_large_err)]

pub mod delegation;
pub mod deliverable;
pub mod features;
pub mod integrations;
pub mod mission;
pub mod onboarding;
pub mod plane;
pub mod reconnect;
pub mod runs;
pub mod settings;
pub mod shell;

#[cfg(test)]
pub(crate) mod testing;

pub use delegation::{
    annotate_depth, DelegationView, ReservationSummary, TaskTreeNode, WaitReason,
};
pub use deliverable::{
    DeliverableView, PatchFileView, PatchView, ToolCallView, ToolHistoryView, VerificationView,
};
pub use features::{
    AcceptanceIntent, BaselineComparisonView, BetaAction, BetaLabView, CandidateSummaryView,
    InstalledSkillView, LessonRowView, MemoryAction, MemoryView, RecordingState, RecordingView,
    ResolverStatusView, SkillAction, SkillsView,
};
pub use integrations::{IntegrationHealth, IntegrationStatus, IntegrationsView};
pub use mission::{
    MissionCreateError, MissionDraft, MissionError, MissionExecuteError, MissionSubmission,
    VerificationPlan,
};
pub use onboarding::{
    DependencyId, DependencyProbe, DependencyReport, DependencyStatus, LocalDependencyProbe,
    OnboardingConfig, OnboardingError, OnboardingFlow, OnboardingView, ProviderSlot,
    RecordingProfileChoice, SecretReference, DEFAULT_BUDGET_USD,
};
pub use plane::ControlPlaneClient;
pub use reconnect::{HostCursor, Reconnector, ResyncOutcome, ResyncReason};
pub use runs::{EventRecord, PollOutcome, RunTracker, RunView, ToolUsageView};

/// WA03 name retained for the delegation slot in the Runs view.
pub type WorkerDelegationView = DelegationView;
pub use settings::{PrivacyMode, SecretInput, SecretSink, SettingsError, SettingsModel};
pub use shell::{ControlOutcome, DesktopShell, TaskControl};
