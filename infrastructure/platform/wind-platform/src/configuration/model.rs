//! Configuration model: partial layers (all fields optional, so precedence is
//! explicit) and the immutable effective configuration.

use crate::configuration::error::ConfigError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Component, Path, PathBuf};

pub const SUPPORTED_CONFIG_VERSION: u32 = 1;
pub const DEFAULT_SHUTDOWN_DEADLINE_MS: u64 = 5_000;
pub const MAX_SHUTDOWN_DEADLINE_MS: u64 = 600_000;
pub const DEFAULT_WRITER_QUEUE_SIZE: u32 = 1_024;
pub const MAX_WRITER_QUEUE_SIZE: u32 = 65_536;
pub const DEFAULT_ENQUEUE_TIMEOUT_MS: u64 = 250;
pub const MAX_ENQUEUE_TIMEOUT_MS: u64 = 60_000;
pub const DEFAULT_LOG_MAX_FILE_SIZE_MB: u32 = 16;
pub const DEFAULT_LOG_MAX_FILES: u32 = 3;
pub const DEFAULT_PROFILE: &str = "local";
pub const DEFAULT_SQLITE_BUSY_TIMEOUT_MS: u64 = 5_000;
pub const MAX_SQLITE_BUSY_TIMEOUT_MS: u64 = 120_000;

/// Default window a raw model-attempt row survives (P3.1): 14 days.
///
/// Shorter than the router's 30-day terminal retention because these rows are
/// per PHYSICAL attempt, so the same conversation writes several of them — the
/// volume is a multiple of the request count, not the same order as it. The
/// window is long enough to rebuild a seasonal comparison and short enough
/// that a workspace nobody opens does not accumulate model telemetry forever.
pub const DEFAULT_MODEL_ATTEMPT_RETENTION_MS: u64 = 14 * 24 * 60 * 60 * 1_000;

/// Feature flags known to G01. Unknown flags must fail validation; new flags
/// are added together with the feature owner.
pub const KNOWN_FEATURES: &[&str] = &[];

/// One configuration layer: everything optional.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindLayer {
    #[serde(default)]
    pub config_version: Option<u32>,
    #[serde(default)]
    pub runtime: RuntimeLayer,
    #[serde(default)]
    pub queue: QueueLayer,
    #[serde(default)]
    pub storage: StorageLayer,
    #[serde(default)]
    pub diagnostics: DiagnosticsLayer,
    #[serde(default)]
    pub features: Option<Vec<String>>,
}

/// SQLite durability knobs (ADR-004). `durability` selects the synchronous
/// profile explicitly; NORMAL must never be silently treated as power-loss safe.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorageLayer {
    #[serde(default)]
    pub durability: Option<String>,
    #[serde(default)]
    pub busy_timeout_ms: Option<u64>,
    /// Free-space floor kept untouched by artifact/output writes (WA01 B07).
    #[serde(default)]
    pub min_free_bytes: Option<u64>,
    /// How long a raw model-attempt row survives before the retention gate
    /// purges it (P3.1). `None` keeps the built-in default; `Some(0)` disables
    /// purging entirely, which is a deliberate "keep everything" choice and
    /// not the same as omitting the key.
    #[serde(default)]
    pub model_attempt_retention_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeLayer {
    #[serde(default)]
    pub runtime_root: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub shutdown_deadline_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueLayer {
    #[serde(default)]
    pub writer_queue_size: Option<u32>,
    #[serde(default)]
    pub enqueue_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsLayer {
    #[serde(default)]
    pub telemetry: Option<bool>,
}

impl WindLayer {
    /// Higher-priority layer wins for every field it defines.
    pub fn merge_over(&mut self, higher: &WindLayer) {
        if higher.config_version.is_some() {
            self.config_version = higher.config_version;
        }
        if higher.runtime.runtime_root.is_some() {
            self.runtime.runtime_root = higher.runtime.runtime_root.clone();
        }
        if higher.runtime.profile.is_some() {
            self.runtime.profile = higher.runtime.profile.clone();
        }
        if higher.runtime.shutdown_deadline_ms.is_some() {
            self.runtime.shutdown_deadline_ms = higher.runtime.shutdown_deadline_ms;
        }
        if higher.queue.writer_queue_size.is_some() {
            self.queue.writer_queue_size = higher.queue.writer_queue_size;
        }
        if higher.queue.enqueue_timeout_ms.is_some() {
            self.queue.enqueue_timeout_ms = higher.queue.enqueue_timeout_ms;
        }
        if higher.storage.durability.is_some() {
            self.storage.durability = higher.storage.durability.clone();
        }
        if higher.storage.busy_timeout_ms.is_some() {
            self.storage.busy_timeout_ms = higher.storage.busy_timeout_ms;
        }
        if higher.storage.min_free_bytes.is_some() {
            self.storage.min_free_bytes = higher.storage.min_free_bytes;
        }
        if higher.storage.model_attempt_retention_ms.is_some() {
            self.storage.model_attempt_retention_ms = higher.storage.model_attempt_retention_ms;
        }
        if higher.diagnostics.telemetry.is_some() {
            self.diagnostics.telemetry = higher.diagnostics.telemetry;
        }
        if higher.features.is_some() {
            self.features = higher.features.clone();
        }
    }
}

/// One logging configuration layer: everything optional.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoggingLayer {
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub destination: Option<String>,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub max_file_size_mb: Option<u32>,
    #[serde(default)]
    pub max_files: Option<u32>,
}

impl LoggingLayer {
    pub fn merge_over(&mut self, higher: &LoggingLayer) {
        if higher.level.is_some() {
            self.level = higher.level.clone();
        }
        if higher.format.is_some() {
            self.format = higher.format.clone();
        }
        if higher.destination.is_some() {
            self.destination = higher.destination.clone();
        }
        if higher.file_path.is_some() {
            self.file_path = higher.file_path.clone();
        }
        if higher.max_file_size_mb.is_some() {
            self.max_file_size_mb = higher.max_file_size_mb;
        }
        if higher.max_files.is_some() {
            self.max_files = higher.max_files;
        }
    }
}

/// SQLite synchronous profile decision (ADR-004). Default `normal` is safe for
/// process crash only; `full` is required for power-loss claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Durability {
    Normal,
    Full,
}

impl Durability {
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        match value {
            "normal" => Ok(Durability::Normal),
            "full" => Ok(Durability::Full),
            other => Err(ConfigError::validation(
                "storage.durability",
                format!("unknown durability profile {other:?}"),
            )
            .with_expected("normal|full")
            .with_actual(other.to_string())),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Durability::Normal => "normal",
            Durability::Full => "full",
        }
    }
}

impl fmt::Display for Durability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub const ALL: [LogLevel; 5] = [
        LogLevel::Trace,
        LogLevel::Debug,
        LogLevel::Info,
        LogLevel::Warn,
        LogLevel::Error,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            LogLevel::Trace => "trace",
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        }
    }

    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        match value {
            "trace" => Ok(LogLevel::Trace),
            "debug" => Ok(LogLevel::Debug),
            "info" => Ok(LogLevel::Info),
            "warn" => Ok(LogLevel::Warn),
            "error" => Ok(LogLevel::Error),
            other => Err(ConfigError::validation(
                "logging.level",
                format!("unknown log level {other:?}"),
            )
            .with_expected("one of trace|debug|info|warn|error")
            .with_actual(other.to_string())),
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    Json,
    Text,
}

impl LogFormat {
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        match value {
            "json" => Ok(LogFormat::Json),
            "text" => Ok(LogFormat::Text),
            other => Err(ConfigError::validation(
                "logging.format",
                format!("unknown log format {other:?}"),
            )
            .with_expected("json|text")
            .with_actual(other.to_string())),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            LogFormat::Json => "json",
            LogFormat::Text => "text",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogDestination {
    Stdout,
    Stderr,
    File,
}

impl LogDestination {
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        match value {
            "stdout" => Ok(LogDestination::Stdout),
            "stderr" => Ok(LogDestination::Stderr),
            "file" => Ok(LogDestination::File),
            other => Err(ConfigError::validation(
                "logging.destination",
                format!("unknown log destination {other:?}"),
            )
            .with_expected("stdout|stderr|file")
            .with_actual(other.to_string())),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            LogDestination::Stdout => "stdout",
            LogDestination::Stderr => "stderr",
            LogDestination::File => "file",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoggingSettings {
    pub level: LogLevel,
    pub format: LogFormat,
    pub destination: LogDestination,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<PathBuf>,
    pub max_file_size_mb: u32,
    pub max_files: u32,
}

/// Validated SQLite storage settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageSettings {
    pub durability: Durability,
    pub busy_timeout_ms: u64,
    /// Free-space floor kept untouched by artifact/output writes (WA01 B07).
    pub min_free_bytes: u64,
    /// Retention window for raw model-attempt rows (P3.1), in milliseconds.
    ///
    /// `0` means the gate is off: rows accumulate. That is a real setting, not
    /// a disabled one, so it is distinguishable from the default window rather
    /// than collapsing onto it.
    pub model_attempt_retention_ms: u64,
}

/// Immutable, validated configuration used to start the runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveConfig {
    pub config_version: u32,
    pub runtime_root: PathBuf,
    pub profile: String,
    pub shutdown_deadline_ms: u64,
    pub writer_queue_size: u32,
    pub enqueue_timeout_ms: u64,
    pub storage: StorageSettings,
    pub telemetry: bool,
    pub features: BTreeSet<String>,
    pub logging: LoggingSettings,
    pub loaded_files: Vec<PathBuf>,
}

impl EffectiveConfig {
    /// Safe machine-readable view; no secret material can reach configuration
    /// files by policy, and paths are rendered as-is intentionally.
    pub fn to_safe_json(&self) -> serde_json::Value {
        serde_json::json!({
            "config_version": self.config_version,
            "runtime": {
                "runtime_root": self.runtime_root.display().to_string(),
                "profile": self.profile,
                "shutdown_deadline_ms": self.shutdown_deadline_ms,
            },
            "queue": {
                "writer_queue_size": self.writer_queue_size,
                "enqueue_timeout_ms": self.enqueue_timeout_ms,
            },
            "storage": {
                "durability": self.storage.durability.as_str(),
                "busy_timeout_ms": self.storage.busy_timeout_ms,
                "min_free_bytes": self.storage.min_free_bytes,
                "model_attempt_retention_ms": self.storage.model_attempt_retention_ms,
            },
            "diagnostics": {
                "telemetry": self.telemetry,
            },
            "features": self.features.iter().collect::<Vec<_>>(),
            "logging": self.logging,
            "loaded_files": self
                .loaded_files
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>(),
        })
    }
}

/// Lexically normalize a path (resolves `.` and `..` without touching disk).
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}
