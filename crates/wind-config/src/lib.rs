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
pub mod secret;

pub use error::{ConfigError, ConfigErrorKind};
pub use loader::{
    load, resolve, validate_logging_file, validate_logging_file_semantically, validate_wind_file,
    validate_wind_file_semantically, ConfigInputs, LoadOptions, Sourced,
};
pub use model::{
    normalize_path, DiagnosticsLayer, EffectiveConfig, LogDestination, LogFormat, LogLevel,
    LoggingLayer, LoggingSettings, QueueLayer, RuntimeLayer, WindLayer, DEFAULT_PROFILE,
    KNOWN_FEATURES, SUPPORTED_CONFIG_VERSION,
};

/// A minimal logging configuration error type re-export for callers that only
/// validate logging files.
pub type LoggingValidationError = ConfigError;
