//! WindAgent configuration: discovery, layering, validation and the immutable
//! effective view (G01-04).
//!
//! Principle: `load -> merge -> validate -> normalize -> start runtime`. An
//! invalid configuration can never reach a running process.

// Configuration errors deliberately carry structured provenance (file, field,
// expected, actual). Boxing them would obscure call sites at G01; revisit if
// the error grows further (tracked for G02).
#![allow(clippy::result_large_err)]

pub mod error;
pub mod loader;
pub mod model;
pub mod provider;
pub mod secret;

pub use error::{ConfigError, ConfigErrorKind};
pub use loader::{
    load, resolve, validate_logging_file, validate_logging_file_semantically, validate_wind_file,
    validate_wind_file_semantically, ConfigInputs, LoadOptions, Sourced,
};
pub use model::{
    normalize_path, DiagnosticsLayer, Durability, EffectiveConfig, LogDestination, LogFormat,
    LogLevel, LoggingLayer, LoggingSettings, QueueLayer, RuntimeLayer, StorageLayer,
    StorageSettings, WindLayer, DEFAULT_PROFILE, DEFAULT_SQLITE_BUSY_TIMEOUT_MS, KNOWN_FEATURES,
    SUPPORTED_CONFIG_VERSION,
};
pub use provider::{
    load_providers, AgentSettings, AuthorizedPaidModelSetting, CostRoutingSettings,
    GatewaySettings, ProviderConfig, ProviderInstanceSettings, ProviderLoadOptions,
    COST_ROUTING_MODES, PROVIDERS_CONFIG_VERSION, PROVIDERS_FILE, UNKNOWN_COST_POLICIES,
};

/// A minimal logging configuration error type re-export for callers that only
/// validate logging files.
pub type LoggingValidationError = ConfigError;
