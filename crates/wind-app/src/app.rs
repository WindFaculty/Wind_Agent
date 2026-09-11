//! `App`: the composition root. Bootstrap sequence (G01-06 §16.1):
//!
//! ```text
//! load environment -> load configuration -> validate configuration
//!   -> initialize observability -> validate application dependencies
//!   -> construct app -> READY
//! ```
//!
//! If any step fails, startup stops and the state becomes FAILED; no runtime
//! service is started halfway.

use crate::error::AppError;
use crate::lifecycle::AppState;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use wind_config::{load, EffectiveConfig, LoadOptions, LoggingLayer, WindLayer};
use wind_contracts::{Clock, ModelGateway, SystemClock, ToolExecutor, WorkerClient};
use wind_domain::CorrelationId;
use wind_observability::LoggingGuard;

/// Dependencies wired by the composition root. At G01 only the clock is
/// mandatory; model/tool/worker ports are injected by G02-G05 owners.
pub struct AppDependencies {
    pub clock: Option<Arc<dyn Clock>>,
    pub model_gateway: Option<Arc<dyn ModelGateway>>,
    pub tool_executor: Option<Arc<dyn ToolExecutor>>,
    pub worker: Option<Arc<dyn WorkerClient>>,
}

impl AppDependencies {
    pub fn validate(&self) -> Result<(), AppError> {
        if self.clock.is_none() {
            return Err(AppError::Dependency(
                "clock port must be provided before startup".to_string(),
            ));
        }
        Ok(())
    }
}

impl Default for AppDependencies {
    fn default() -> Self {
        Self {
            clock: Some(Arc::new(SystemClock)),
            model_gateway: None,
            tool_executor: None,
            worker: None,
        }
    }
}

#[derive(Clone, Copy)]
pub enum LoggingMode {
    /// Initialize logging from the validated effective configuration
    /// (production path). Configuration validation guarantees `file_path` is
    /// present when `destination = "file"`.
    FromConfig,
    /// An external harness already installed the subscriber (tests).
    External,
}

pub struct AppOptions {
    pub workspace_root: PathBuf,
    pub profile: Option<String>,
    pub cli_wind: WindLayer,
    pub cli_logging: LoggingLayer,
    pub correlation_id: Option<CorrelationId>,
    /// Deterministic environment for tests; `None` reads the process env.
    pub env: Option<BTreeMap<String, String>>,
}

impl AppOptions {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            profile: None,
            cli_wind: WindLayer::default(),
            cli_logging: LoggingLayer::default(),
            correlation_id: None,
            env: None,
        }
    }
}

pub struct App {
    state: AppState,
    config: EffectiveConfig,
    correlation_id: CorrelationId,
    dependencies: AppDependencies,
    _logging: Option<LoggingGuard>,
}

impl App {
    /// Production bootstrap: process environment + configuration logging.
    pub fn bootstrap(options: AppOptions) -> Result<Self, AppError> {
        Self::bootstrap_with(options, AppDependencies::default(), LoggingMode::FromConfig)
    }

    pub fn bootstrap_with(
        options: AppOptions,
        dependencies: AppDependencies,
        logging_mode: LoggingMode,
    ) -> Result<Self, AppError> {
        let correlation_id = options
            .correlation_id
            .clone()
            .unwrap_or_else(generate_correlation_id);
        let span = wind_observability::correlation_span(correlation_id.as_str());
        let _guard = span.enter();

        let mut state = AppState::Bootstrapping;
        tracing::info!(
            component = "wind-app",
            correlation_id = %correlation_id,
            event = "bootstrap.started",
            operation = "bootstrap"
        );

        // 1-3. environment + configuration + validation.
        let mut load_options = match &options.env {
            Some(env) => LoadOptions {
                workspace_root: options.workspace_root.clone(),
                profile_override: options.profile.clone(),
                cli_wind: options.cli_wind.clone(),
                cli_logging: options.cli_logging.clone(),
                env: env.clone(),
            },
            None => {
                let mut load_options = LoadOptions::from_process(&options.workspace_root);
                load_options.profile_override = options.profile.clone();
                load_options.cli_wind = options.cli_wind.clone();
                load_options.cli_logging = options.cli_logging.clone();
                load_options
            }
        };
        load_options.workspace_root = options.workspace_root.clone();

        let config = match load(&load_options) {
            Ok(config) => config,
            Err(error) => {
                let _ = state.transition(AppState::Failed);
                tracing::error!(
                    component = "wind-app",
                    correlation_id = %correlation_id,
                    event = "bootstrap.failed",
                    operation = "bootstrap",
                    reason = %error,
                    "configuration rejected; startup stopped before runtime services"
                );
                return Err(AppError::Config(error));
            }
        };
        tracing::info!(
            component = "wind-config",
            correlation_id = %correlation_id,
            event = "config.loaded",
            operation = "bootstrap",
            files = config.loaded_files.len(),
            profile = %config.profile
        );

        // 4. observability.
        let logging = match logging_mode {
            LoggingMode::FromConfig => match init_logging_from_config(&config.logging) {
                Ok(guard) => Some(guard),
                Err(error) => {
                    let _ = state.transition(AppState::Failed);
                    return Err(AppError::Logging(error));
                }
            },
            LoggingMode::External => None,
        };
        tracing::info!(
            component = "wind-observability",
            correlation_id = %correlation_id,
            event = "observability.ready",
            operation = "bootstrap"
        );

        // 5. dependency validation.
        if let Err(error) = dependencies.validate() {
            let _ = state.transition(AppState::Failed);
            return Err(error);
        }
        tracing::info!(
            component = "wind-app",
            correlation_id = %correlation_id,
            event = "dependencies.validated",
            operation = "bootstrap"
        );

        // 6. construct app.
        state = state.transition(AppState::Ready)?;
        tracing::info!(
            component = "wind-app",
            correlation_id = %correlation_id,
            event = "app.ready",
            operation = "bootstrap",
            state = state.as_str()
        );

        Ok(Self {
            state,
            config,
            correlation_id,
            dependencies,
            _logging: logging,
        })
    }

    pub const fn state(&self) -> AppState {
        self.state
    }

    pub fn config(&self) -> &EffectiveConfig {
        &self.config
    }

    pub fn correlation_id(&self) -> &CorrelationId {
        &self.correlation_id
    }

    pub fn dependencies(&self) -> &AppDependencies {
        &self.dependencies
    }

    /// Graceful shutdown: READY -> SHUTTING_DOWN -> STOPPED. Idempotent.
    pub fn shutdown(&mut self) -> Result<(), AppError> {
        if self.state == AppState::Stopped {
            return Ok(());
        }
        self.state = self.state.transition(AppState::ShuttingDown)?;
        tracing::info!(
            component = "wind-app",
            correlation_id = %self.correlation_id,
            event = "app.shutdown.started",
            operation = "shutdown"
        );
        // G02+ owners add worker/tool/storage teardown here.
        self.state = self.state.transition(AppState::Stopped)?;
        tracing::info!(
            component = "wind-app",
            correlation_id = %self.correlation_id,
            event = "app.shutdown.completed",
            operation = "shutdown"
        );
        Ok(())
    }

    /// Mark the application as failed (e.g. an unrecoverable runtime error).
    pub fn mark_failed(&mut self) -> Result<(), AppError> {
        self.state = self.state.transition(AppState::Failed)?;
        Ok(())
    }
}

impl std::fmt::Debug for AppDependencies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppDependencies")
            .field("clock", &self.clock.is_some())
            .field("model_gateway", &self.model_gateway.is_some())
            .field("tool_executor", &self.tool_executor.is_some())
            .field("worker", &self.worker.is_some())
            .finish()
    }
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("state", &self.state)
            .field("correlation_id", &self.correlation_id)
            .field("runtime_root", &self.config.runtime_root)
            .finish_non_exhaustive()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if matches!(self.state, AppState::Ready | AppState::ShuttingDown) {
            let _ = self.shutdown();
        }
    }
}

fn generate_correlation_id() -> CorrelationId {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    CorrelationId::new(format!("corr_{millis:x}{pid:x}{counter:x}"))
        .expect("generated correlation id is canonical")
}

fn init_logging_from_config(
    settings: &wind_config::LoggingSettings,
) -> Result<LoggingGuard, wind_observability::LoggingError> {
    use wind_config::{LogDestination as ConfigDestination, LogFormat as ConfigFormat, LogLevel};
    use wind_observability::{LogDestination, LogFormat, LoggingInit};

    let level = match settings.level {
        LogLevel::Trace => tracing::Level::TRACE,
        LogLevel::Debug => tracing::Level::DEBUG,
        LogLevel::Info => tracing::Level::INFO,
        LogLevel::Warn => tracing::Level::WARN,
        LogLevel::Error => tracing::Level::ERROR,
    };
    let format = match settings.format {
        ConfigFormat::Json => LogFormat::Json,
        ConfigFormat::Text => LogFormat::Text,
    };
    match settings.destination {
        ConfigDestination::Stdout => wind_observability::init(LoggingInit {
            level,
            format,
            destination: LogDestination::Stdout,
        }),
        ConfigDestination::Stderr => wind_observability::init(LoggingInit {
            level,
            format,
            destination: LogDestination::Stderr,
        }),
        ConfigDestination::File => {
            let path = settings.file_path.clone().ok_or_else(|| {
                wind_observability::LoggingError::InvalidSettings(
                    "destination=file requires logging.file_path".to_string(),
                )
            })?;
            wind_observability::init_file(
                LoggingInit {
                    level,
                    format,
                    destination: LogDestination::Stderr,
                },
                path,
            )
        }
    }
}
