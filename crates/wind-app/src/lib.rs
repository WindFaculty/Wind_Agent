//! Application composition root and lifecycle (G01-06).
//!
//! Clients (CLI today, daemon/TUI/Desktop later) only enter through this
//! facade. `wind-app` is the single place that wires configuration,
//! observability and future runtime ports; it never exposes storage, provider
//! or Python handles to callers.

// AppError wraps structured ConfigError provenance; see wind-config note.
#![allow(clippy::result_large_err)]

pub mod app;
pub mod doctor;
pub mod error;
pub mod lifecycle;

pub use app::{App, AppDependencies, AppOptions, LoggingMode};
pub use doctor::{run_doctor, CheckStatus, DoctorOptions, DoctorReport};
pub use error::AppError;
pub use lifecycle::AppState;

// Facade re-exports: clients use application types, not crate internals.
pub use wind_config::{
    load as load_config, validate_logging_file, validate_logging_file_semantically,
    validate_wind_file, validate_wind_file_semantically, ConfigError, EffectiveConfig, LoadOptions,
    LogDestination, LogFormat, LogLevel, LoggingLayer, LoggingSettings, WindLayer,
};
pub use wind_contracts::{Clock, ModelGateway, ToolExecutor, WorkerClient};
pub use wind_domain::CorrelationId;
pub use wind_observability::LoggingGuard;

/// Initialize process logging for diagnostics with safe defaults. Repeated
/// calls are harmless (an already-installed subscriber is left untouched).
pub fn init_diagnostics_logging() -> Result<(), AppError> {
    use wind_observability::{
        LogDestination as ObsDestination, LogFormat as ObsFormat, LoggingInit,
    };
    let settings = LoggingInit {
        level: tracing::Level::INFO,
        format: ObsFormat::Json,
        destination: ObsDestination::Stderr,
    };
    match wind_observability::init(settings) {
        Ok(_) => Ok(()),
        Err(wind_observability::LoggingError::AlreadyInitialized) => Ok(()),
        Err(error) => Err(AppError::Logging(error)),
    }
}
