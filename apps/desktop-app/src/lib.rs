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
    AppCore, AppError, AssetIdQuery, AssetsImportQuery, AssetsListQuery, AssetsUpdateQuery,
    CredentialIdQuery, CredentialSaveQuery, CredentialStatus, DiagnosticBundle, GrantsView,
    HostStatus, MissionAcceptance, OnboardingSnapshot, OperationView, PendingGrant,
    ProviderDetailDto, ProviderFilterQuery, ProviderHealthEntryDto, ProviderIdQuery,
    ProviderModelDto, ProviderSaveQuery, ProviderSettings, ProviderSummaryDto, ResyncCause,
    RouterConfig, RouterModelView, RouterProbeView, RouterProviderView, RouterSessionView,
    RouterSnapshot, RouterStatus, RouterUsageView, RunPoll, SettingsSnapshot, APP_VERSION,
    DEFAULT_LIVE_MODEL, SUPPORTED_PROTOCOLS,
};
