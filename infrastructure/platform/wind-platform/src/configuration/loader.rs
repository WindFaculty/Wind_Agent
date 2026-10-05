//! Configuration discovery and resolution.
//!
//! Precedence (G01-04 §12.1, lowest to highest):
//!
//! ```text
//! defaults -> global -> workspace -> profile -> environment -> CLI
//! ```
//!
//! The merge is pure and deterministic; discovery is the only I/O step.

use crate::configuration::error::ConfigError;
use crate::configuration::model::{
    normalize_path, DiagnosticsLayer, Durability, EffectiveConfig, LoggingLayer, LoggingSettings,
    QueueLayer, RuntimeLayer, StorageLayer, StorageSettings, WindLayer, DEFAULT_ENQUEUE_TIMEOUT_MS,
    DEFAULT_LOG_MAX_FILES, DEFAULT_LOG_MAX_FILE_SIZE_MB, DEFAULT_MODEL_ATTEMPT_RETENTION_MS,
    DEFAULT_PROFILE, DEFAULT_SHUTDOWN_DEADLINE_MS, DEFAULT_SQLITE_BUSY_TIMEOUT_MS,
    DEFAULT_WRITER_QUEUE_SIZE, KNOWN_FEATURES, MAX_ENQUEUE_TIMEOUT_MS, MAX_SHUTDOWN_DEADLINE_MS,
    MAX_SQLITE_BUSY_TIMEOUT_MS, MAX_WRITER_QUEUE_SIZE, SUPPORTED_CONFIG_VERSION,
};
use crate::configuration::model::{LogDestination, LogFormat, LogLevel};
use crate::configuration::secret;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// A parsed layer plus the file it came from (if any).
#[derive(Debug, Clone)]
pub struct Sourced<T> {
    pub path: Option<PathBuf>,
    pub layer: T,
}

impl<T> Sourced<T> {
    pub fn new(path: Option<PathBuf>, layer: T) -> Self {
        Self { path, layer }
    }
}

/// All layers ordered from lowest to highest priority (defaults excluded).
#[derive(Debug, Default, Clone)]
pub struct ConfigInputs {
    pub global_wind: Option<Sourced<WindLayer>>,
    pub global_logging: Option<Sourced<LoggingLayer>>,
    pub workspace_wind: Option<Sourced<WindLayer>>,
    pub workspace_logging: Option<Sourced<LoggingLayer>>,
    pub profile_wind: Option<Sourced<WindLayer>>,
    pub profile_logging: Option<Sourced<LoggingLayer>>,
    pub env_wind: Option<Sourced<WindLayer>>,
    pub env_logging: Option<Sourced<LoggingLayer>>,
    pub cli_wind: Option<Sourced<WindLayer>>,
    pub cli_logging: Option<Sourced<LoggingLayer>>,
    pub profile: String,
    pub loaded_files: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct LoadOptions {
    pub workspace_root: PathBuf,
    pub profile_override: Option<String>,
    pub cli_wind: WindLayer,
    pub cli_logging: LoggingLayer,
    /// Environment snapshot; keeps tests deterministic and avoids global state.
    pub env: BTreeMap<String, String>,
}

impl LoadOptions {
    pub fn from_process(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            profile_override: None,
            cli_wind: WindLayer::default(),
            cli_logging: LoggingLayer::default(),
            env: std::env::vars().collect(),
        }
    }

    fn env_get(&self, key: &str) -> Option<&str> {
        self.env.get(key).map(|v| v.as_str())
    }

    fn env_bool(&self, key: &str) -> Result<Option<bool>, ConfigError> {
        match self.env_get(key) {
            None => Ok(None),
            Some(raw) => match raw {
                "1" | "true" | "TRUE" | "True" => Ok(Some(true)),
                "0" | "false" | "FALSE" | "False" => Ok(Some(false)),
                other => Err(
                    ConfigError::validation(key, format!("invalid boolean {other:?}"))
                        .with_expected("true|false")
                        .with_actual(other.to_string()),
                ),
            },
        }
    }
}

/// Discover and resolve the effective configuration.
pub fn load(options: &LoadOptions) -> Result<EffectiveConfig, ConfigError> {
    let inputs = discover(options)?;
    resolve(&inputs, &options.workspace_root)
}

/// Pure resolution from explicit layers (unit-testable, no I/O).
pub fn resolve(
    inputs: &ConfigInputs,
    workspace_root: &Path,
) -> Result<EffectiveConfig, ConfigError> {
    let mut wind = WindLayer {
        config_version: Some(SUPPORTED_CONFIG_VERSION),
        runtime: RuntimeLayer {
            runtime_root: Some(".wind".to_string()),
            profile: None,
            shutdown_deadline_ms: Some(DEFAULT_SHUTDOWN_DEADLINE_MS),
        },
        queue: QueueLayer {
            writer_queue_size: Some(DEFAULT_WRITER_QUEUE_SIZE),
            enqueue_timeout_ms: Some(DEFAULT_ENQUEUE_TIMEOUT_MS),
        },
        storage: StorageLayer {
            durability: Some("normal".to_string()),
            busy_timeout_ms: Some(DEFAULT_SQLITE_BUSY_TIMEOUT_MS),
            min_free_bytes: Some(crate::filesystem::DEFAULT_MIN_FREE_BYTES),
            model_attempt_retention_ms: Some(DEFAULT_MODEL_ATTEMPT_RETENTION_MS),
        },
        diagnostics: DiagnosticsLayer {
            telemetry: Some(false),
        },
        features: Some(Vec::new()),
    };
    let mut logging = LoggingLayer {
        level: Some("info".to_string()),
        format: Some("json".to_string()),
        destination: Some("stderr".to_string()),
        file_path: None,
        max_file_size_mb: Some(DEFAULT_LOG_MAX_FILE_SIZE_MB),
        max_files: Some(DEFAULT_LOG_MAX_FILES),
    };

    for source in [
        inputs.global_wind.as_ref(),
        inputs.workspace_wind.as_ref(),
        inputs.profile_wind.as_ref(),
        inputs.env_wind.as_ref(),
        inputs.cli_wind.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        wind.merge_over(&source.layer);
    }
    for source in [
        inputs.global_logging.as_ref(),
        inputs.workspace_logging.as_ref(),
        inputs.profile_logging.as_ref(),
        inputs.env_logging.as_ref(),
        inputs.cli_logging.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        logging.merge_over(&source.layer);
    }

    validate(inputs, workspace_root, wind, logging)
}

fn error_for(inputs: &ConfigInputs, field: &str) -> ConfigError {
    let file = [
        inputs.cli_wind.as_ref().and_then(|s| s.path.clone()),
        inputs.cli_logging.as_ref().and_then(|s| s.path.clone()),
        inputs.env_wind.as_ref().and_then(|s| s.path.clone()),
        inputs.env_logging.as_ref().and_then(|s| s.path.clone()),
        inputs.profile_wind.as_ref().and_then(|s| s.path.clone()),
        inputs.profile_logging.as_ref().and_then(|s| s.path.clone()),
        inputs.workspace_wind.as_ref().and_then(|s| s.path.clone()),
        inputs
            .workspace_logging
            .as_ref()
            .and_then(|s| s.path.clone()),
        inputs.global_wind.as_ref().and_then(|s| s.path.clone()),
        inputs.global_logging.as_ref().and_then(|s| s.path.clone()),
    ]
    .into_iter()
    .flatten()
    .next();
    let error = ConfigError::validation(field, "invalid value");
    match file {
        Some(path) => error.with_location(path, field),
        None => error,
    }
}

fn validate(
    inputs: &ConfigInputs,
    workspace_root: &Path,
    wind: WindLayer,
    logging: LoggingLayer,
) -> Result<EffectiveConfig, ConfigError> {
    let config_version = wind.config_version.unwrap_or(SUPPORTED_CONFIG_VERSION);
    if config_version != SUPPORTED_CONFIG_VERSION {
        return Err(relocate(
            inputs,
            "config_version",
            ConfigError::unsupported_version(config_version, SUPPORTED_CONFIG_VERSION),
        ));
    }

    let raw_root = wind
        .runtime
        .runtime_root
        .clone()
        .unwrap_or_else(|| ".wind".to_string());
    if raw_root.trim().is_empty() || raw_root.contains('\0') {
        return Err(error_for(inputs, "runtime.runtime_root")
            .with_expected("non-empty path")
            .with_actual(raw_root.clone()));
    }
    let candidate = PathBuf::from(&raw_root);
    let runtime_root = if candidate.is_absolute() {
        normalize_path(&candidate)
    } else {
        normalize_path(&workspace_root.join(&candidate))
    };
    if runtime_root.as_os_str().is_empty() {
        return Err(error_for(inputs, "runtime.runtime_root"));
    }

    let profile = wind
        .runtime
        .profile
        .clone()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            if inputs.profile.is_empty() {
                DEFAULT_PROFILE.to_string()
            } else {
                inputs.profile.clone()
            }
        });
    if profile.is_empty()
        || !profile
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(error_for(inputs, "runtime.profile")
            .with_expected("ASCII alphanumeric, '_' or '-'")
            .with_actual(profile.clone()));
    }

    let shutdown_deadline_ms = wind
        .runtime
        .shutdown_deadline_ms
        .unwrap_or(DEFAULT_SHUTDOWN_DEADLINE_MS);
    if shutdown_deadline_ms == 0 || shutdown_deadline_ms > MAX_SHUTDOWN_DEADLINE_MS {
        return Err(error_for(inputs, "runtime.shutdown_deadline_ms")
            .with_expected(format!("1..={MAX_SHUTDOWN_DEADLINE_MS}"))
            .with_actual(shutdown_deadline_ms.to_string()));
    }

    let writer_queue_size = wind
        .queue
        .writer_queue_size
        .unwrap_or(DEFAULT_WRITER_QUEUE_SIZE);
    if writer_queue_size == 0 || writer_queue_size > MAX_WRITER_QUEUE_SIZE {
        return Err(error_for(inputs, "queue.writer_queue_size")
            .with_expected(format!("1..={MAX_WRITER_QUEUE_SIZE}"))
            .with_actual(writer_queue_size.to_string()));
    }

    let enqueue_timeout_ms = wind
        .queue
        .enqueue_timeout_ms
        .unwrap_or(DEFAULT_ENQUEUE_TIMEOUT_MS);
    if enqueue_timeout_ms == 0 || enqueue_timeout_ms > MAX_ENQUEUE_TIMEOUT_MS {
        return Err(error_for(inputs, "queue.enqueue_timeout_ms")
            .with_expected(format!("1..={MAX_ENQUEUE_TIMEOUT_MS}"))
            .with_actual(enqueue_timeout_ms.to_string()));
    }

    let durability_raw = wind
        .storage
        .durability
        .clone()
        .unwrap_or_else(|| "normal".to_string());
    let durability = Durability::parse(&durability_raw)
        .map_err(|e| relocate(inputs, "storage.durability", e))?;

    let busy_timeout_ms = wind
        .storage
        .busy_timeout_ms
        .unwrap_or(DEFAULT_SQLITE_BUSY_TIMEOUT_MS);
    if busy_timeout_ms == 0 || busy_timeout_ms > MAX_SQLITE_BUSY_TIMEOUT_MS {
        return Err(error_for(inputs, "storage.busy_timeout_ms")
            .with_expected(format!("1..={MAX_SQLITE_BUSY_TIMEOUT_MS}"))
            .with_actual(busy_timeout_ms.to_string()));
    }

    let mut features = std::collections::BTreeSet::new();
    for feature in wind.features.clone().unwrap_or_default() {
        if !KNOWN_FEATURES.contains(&feature.as_str()) {
            return Err(error_for(inputs, "features").with_actual(feature));
        }
        features.insert(feature);
    }

    let level_raw = logging.level.clone().unwrap_or_else(|| "info".to_string());
    let level = LogLevel::parse(&level_raw).map_err(|e| relocate(inputs, "logging.level", e))?;
    let format_raw = logging.format.clone().unwrap_or_else(|| "json".to_string());
    let format =
        LogFormat::parse(&format_raw).map_err(|e| relocate(inputs, "logging.format", e))?;
    let destination_raw = logging
        .destination
        .clone()
        .unwrap_or_else(|| "stderr".to_string());
    let destination = LogDestination::parse(&destination_raw)
        .map_err(|e| relocate(inputs, "logging.destination", e))?;

    let file_path = match (&logging.file_path, destination) {
        (Some(raw), LogDestination::File) => {
            if raw.trim().is_empty() {
                return Err(error_for(inputs, "logging.file_path"));
            }
            let path = PathBuf::from(raw);
            Some(if path.is_absolute() {
                normalize_path(&path)
            } else {
                normalize_path(&runtime_root.join(path))
            })
        }
        (None, LogDestination::File) => {
            return Err(error_for(inputs, "logging.file_path")
                .with_expected("file path required when destination=file"));
        }
        (Some(_), _) => None,
        (None, _) => None,
    };

    let max_file_size_mb = logging
        .max_file_size_mb
        .unwrap_or(DEFAULT_LOG_MAX_FILE_SIZE_MB);
    if max_file_size_mb == 0 {
        return Err(error_for(inputs, "logging.max_file_size_mb")
            .with_expected("> 0")
            .with_actual(max_file_size_mb.to_string()));
    }
    let max_files = logging.max_files.unwrap_or(DEFAULT_LOG_MAX_FILES);
    if max_files == 0 {
        return Err(error_for(inputs, "logging.max_files")
            .with_expected("> 0")
            .with_actual(max_files.to_string()));
    }

    Ok(EffectiveConfig {
        config_version,
        runtime_root,
        profile,
        shutdown_deadline_ms,
        writer_queue_size,
        enqueue_timeout_ms,
        storage: StorageSettings {
            durability,
            busy_timeout_ms,
            min_free_bytes: wind
                .storage
                .min_free_bytes
                .unwrap_or(crate::filesystem::DEFAULT_MIN_FREE_BYTES),
            model_attempt_retention_ms: wind
                .storage
                .model_attempt_retention_ms
                .unwrap_or(DEFAULT_MODEL_ATTEMPT_RETENTION_MS),
        },
        telemetry: wind.diagnostics.telemetry.unwrap_or(false),
        features,
        logging: LoggingSettings {
            level,
            format,
            destination,
            file_path,
            max_file_size_mb,
            max_files,
        },
        loaded_files: inputs.loaded_files.clone(),
    })
}

fn relocate(inputs: &ConfigInputs, field: &str, error: ConfigError) -> ConfigError {
    let mut relocated = error;
    if let Some(file) = error_file(inputs) {
        relocated.file = Some(file);
    }
    if relocated.field.is_none() {
        relocated.field = Some(field.to_string());
    }
    relocated
}

fn error_file(inputs: &ConfigInputs) -> Option<PathBuf> {
    [
        inputs.profile_wind.as_ref().and_then(|s| s.path.clone()),
        inputs.profile_logging.as_ref().and_then(|s| s.path.clone()),
        inputs.workspace_wind.as_ref().and_then(|s| s.path.clone()),
        inputs
            .workspace_logging
            .as_ref()
            .and_then(|s| s.path.clone()),
        inputs.global_wind.as_ref().and_then(|s| s.path.clone()),
        inputs.global_logging.as_ref().and_then(|s| s.path.clone()),
    ]
    .into_iter()
    .flatten()
    .next()
}

fn discover(options: &LoadOptions) -> Result<ConfigInputs, ConfigError> {
    let profile = options
        .profile_override
        .clone()
        .or_else(|| options.env_get("WIND_PROFILE").map(str::to_string))
        .unwrap_or_else(|| DEFAULT_PROFILE.to_string());

    let mut inputs = ConfigInputs {
        profile: profile.clone(),
        ..Default::default()
    };

    // Global layer.
    let global_dir = options
        .env_get("WIND_GLOBAL_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            options
                .env_get("APPDATA")
                .map(|appdata| PathBuf::from(appdata).join("WindAgent").join("config"))
        });
    if let Some(dir) = global_dir {
        inputs.global_wind = read_wind_layer(&dir.join("wind.toml"), &mut inputs.loaded_files)?;
        inputs.global_logging =
            read_logging_layer(&dir.join("logging.toml"), &mut inputs.loaded_files)?;
    }

    // Workspace layer.
    let config_dir = options.workspace_root.join("config");
    inputs.workspace_wind =
        read_wind_layer(&config_dir.join("wind.toml"), &mut inputs.loaded_files)?;
    inputs.workspace_logging =
        read_logging_layer(&config_dir.join("logging.toml"), &mut inputs.loaded_files)?;

    // Profile layer.
    let profiles = config_dir.join("profiles");
    inputs.profile_wind = read_wind_layer(
        &profiles.join(format!("{profile}.wind.toml")),
        &mut inputs.loaded_files,
    )?;
    inputs.profile_logging = read_logging_layer(
        &profiles.join(format!("{profile}.logging.toml")),
        &mut inputs.loaded_files,
    )?;

    // Environment layer (explicit allowlist, never the whole environment).
    let mut env_wind = WindLayer::default();
    env_wind.runtime.runtime_root = options.env_get("WIND_RUNTIME_ROOT").map(str::to_string);
    env_wind.runtime.shutdown_deadline_ms = options
        .env_get("WIND_SHUTDOWN_DEADLINE_MS")
        .map(|raw| parse_env_u64("WIND_SHUTDOWN_DEADLINE_MS", raw))
        .transpose()?;
    env_wind.queue.writer_queue_size = options
        .env_get("WIND_WRITER_QUEUE_SIZE")
        .map(|raw| parse_env_u32("WIND_WRITER_QUEUE_SIZE", raw))
        .transpose()?;
    env_wind.queue.enqueue_timeout_ms = options
        .env_get("WIND_ENQUEUE_TIMEOUT_MS")
        .map(|raw| parse_env_u64("WIND_ENQUEUE_TIMEOUT_MS", raw))
        .transpose()?;
    env_wind.storage.durability = options
        .env_get("WIND_STORAGE_DURABILITY")
        .map(str::to_string);
    env_wind.storage.busy_timeout_ms = options
        .env_get("WIND_SQLITE_BUSY_TIMEOUT_MS")
        .map(|raw| parse_env_u64("WIND_SQLITE_BUSY_TIMEOUT_MS", raw))
        .transpose()?;
    env_wind.diagnostics.telemetry = options.env_bool("WIND_TELEMETRY")?;
    if env_wind != WindLayer::default() {
        inputs.env_wind = Some(Sourced::new(Some(PathBuf::from("<environment>")), env_wind));
    }

    let env_logging = LoggingLayer {
        level: options.env_get("WIND_LOG_LEVEL").map(str::to_string),
        format: options.env_get("WIND_LOG_FORMAT").map(str::to_string),
        destination: options.env_get("WIND_LOG_DESTINATION").map(str::to_string),
        ..LoggingLayer::default()
    };
    if env_logging != LoggingLayer::default() {
        inputs.env_logging = Some(Sourced::new(
            Some(PathBuf::from("<environment>")),
            env_logging,
        ));
    }

    // CLI layer.
    if options.cli_wind != WindLayer::default() {
        inputs.cli_wind = Some(Sourced::new(
            Some(PathBuf::from("<cli>")),
            options.cli_wind.clone(),
        ));
    }
    if options.cli_logging != LoggingLayer::default() {
        inputs.cli_logging = Some(Sourced::new(
            Some(PathBuf::from("<cli>")),
            options.cli_logging.clone(),
        ));
    }

    Ok(inputs)
}

fn parse_env_u64(key: &str, raw: &str) -> Result<u64, ConfigError> {
    raw.parse::<u64>().map_err(|err| {
        ConfigError::validation(key, format!("invalid integer: {err}"))
            .with_expected("integer >= 0")
            .with_actual(raw.to_string())
    })
}

fn parse_env_u32(key: &str, raw: &str) -> Result<u32, ConfigError> {
    raw.parse::<u32>().map_err(|err| {
        ConfigError::validation(key, format!("invalid integer: {err}"))
            .with_expected("integer >= 0")
            .with_actual(raw.to_string())
    })
}

fn read_file(path: &Path, loaded: &mut Vec<PathBuf>) -> Result<Option<String>, ConfigError> {
    match fs::read_to_string(path) {
        Ok(text) => {
            loaded.push(path.to_path_buf());
            Ok(Some(text))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(ConfigError::io(path.to_path_buf(), err.to_string())),
    }
}

fn read_wind_layer(
    path: &Path,
    loaded: &mut Vec<PathBuf>,
) -> Result<Option<Sourced<WindLayer>>, ConfigError> {
    let Some(text) = read_file(path, loaded)? else {
        return Ok(None);
    };
    secret::detect_toml_secrets(&text)
        .map_err(|(field, reason)| ConfigError::secret_detected(field, reason).with_file(path))?;
    let layer: WindLayer = toml::from_str(&text).map_err(|err: toml::de::Error| {
        ConfigError::parse(Some(path.to_path_buf()), err.to_string())
    })?;
    Ok(Some(Sourced::new(Some(path.to_path_buf()), layer)))
}

fn read_logging_layer(
    path: &Path,
    loaded: &mut Vec<PathBuf>,
) -> Result<Option<Sourced<LoggingLayer>>, ConfigError> {
    let Some(text) = read_file(path, loaded)? else {
        return Ok(None);
    };
    secret::detect_toml_secrets(&text)
        .map_err(|(field, reason)| ConfigError::secret_detected(field, reason).with_file(path))?;
    let layer: LoggingLayer = toml::from_str(&text).map_err(|err: toml::de::Error| {
        ConfigError::parse(Some(path.to_path_buf()), err.to_string())
    })?;
    Ok(Some(Sourced::new(Some(path.to_path_buf()), layer)))
}

/// Validate a single configuration file in isolation (CLI `config validate`).
pub fn validate_wind_file(path: &Path) -> Result<WindLayer, ConfigError> {
    let text = fs::read_to_string(path)
        .map_err(|err| ConfigError::io(path.to_path_buf(), err.to_string()))?;
    secret::detect_toml_secrets(&text)
        .map_err(|(field, reason)| ConfigError::secret_detected(field, reason).with_file(path))?;
    toml::from_str(&text).map_err(|err: toml::de::Error| {
        ConfigError::parse(Some(path.to_path_buf()), err.to_string())
    })
}

pub fn validate_logging_file(path: &Path) -> Result<LoggingLayer, ConfigError> {
    let text = fs::read_to_string(path)
        .map_err(|err| ConfigError::io(path.to_path_buf(), err.to_string()))?;
    secret::detect_toml_secrets(&text)
        .map_err(|(field, reason)| ConfigError::secret_detected(field, reason).with_file(path))?;
    toml::from_str(&text).map_err(|err: toml::de::Error| {
        ConfigError::parse(Some(path.to_path_buf()), err.to_string())
    })
}

/// Validate a single wind file with full semantic validation (schema + values
/// + secret policy), as required by `wind config check --file`.
pub fn validate_wind_file_semantically(path: &Path) -> Result<EffectiveConfig, ConfigError> {
    let layer = validate_wind_file(path)?;
    let inputs = ConfigInputs {
        workspace_wind: Some(Sourced::new(Some(path.to_path_buf()), layer)),
        profile: DEFAULT_PROFILE.to_string(),
        ..Default::default()
    };
    resolve(&inputs, path.parent().unwrap_or_else(|| Path::new(".")))
}

/// Validate a single logging file with full semantic validation.
pub fn validate_logging_file_semantically(path: &Path) -> Result<EffectiveConfig, ConfigError> {
    let layer = validate_logging_file(path)?;
    let inputs = ConfigInputs {
        workspace_logging: Some(Sourced::new(Some(path.to_path_buf()), layer)),
        profile: DEFAULT_PROFILE.to_string(),
        ..Default::default()
    };
    resolve(&inputs, path.parent().unwrap_or_else(|| Path::new(".")))
}
