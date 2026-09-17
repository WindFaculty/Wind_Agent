//! G01-06/07 application tests: bootstrap lifecycle, dependency injection
//! boundary, doctor diagnostics and correlation propagation.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tempfile::TempDir;
use wind_fixtures::FakeClock;
use wind_kernel::Clock;
use wind_kernel::CorrelationId;
use wind_runtime::{
    run_doctor, App, AppDependencies, AppError, AppOptions, AppState, CheckStatus, DoctorOptions,
    LoggingMode,
};

fn workspace_with(config: &str) -> TempDir {
    let ws = tempfile::tempdir().unwrap();
    fs::create_dir_all(ws.path().join("config")).unwrap();
    fs::write(ws.path().join("config/wind.toml"), config).unwrap();
    fs::write(ws.path().join("config/providers.toml"), PROVIDER_CONFIG).unwrap();
    ws
}

const VALID_CONFIG: &str = r#"
config_version = 1

[runtime]
runtime_root = ".wind"
shutdown_deadline_ms = 5000

[queue]
writer_queue_size = 1024
enqueue_timeout_ms = 250
"#;

/// P30: doctor treats an unconfigured workspace as FAILED (READY must imply
/// `wind` can actually boot). These G01 fixtures therefore ship a minimal
/// scripted provider that needs no credential.
const PROVIDER_CONFIG: &str = r#"
config_version = 1
default_instance = "scripted-main"

[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
scenario = "text-basic"
"#;

fn make_options(ws: &Path) -> AppOptions {
    let mut options = AppOptions::new(ws);
    options.env = Some(BTreeMap::new());
    options
}

fn bootstrap(ws: &Path, correlation: &str) -> Result<App, AppError> {
    let mut options = make_options(ws);
    options.correlation_id = Some(CorrelationId::new(correlation).unwrap());
    App::bootstrap_with(options, AppDependencies::default(), LoggingMode::External)
}

#[test]
fn app_001_valid_bootstrap_reaches_ready() {
    let ws = workspace_with(VALID_CONFIG);
    let app = bootstrap(ws.path(), "corr_app_001").expect("bootstrap");
    assert_eq!(app.state(), AppState::Ready);
    assert_eq!(app.correlation_id().as_str(), "corr_app_001");
    assert_eq!(app.config().runtime_root, ws.path().join(".wind"));
    assert!(app.dependencies().clock.is_some());
    assert!(
        !ws.path().join(".wind").exists(),
        "bootstrap must not create storage at G01"
    );
}

#[test]
fn app_002_config_failure_stops_before_runtime_services() {
    let ws = workspace_with("[runtime]\nshutdown_deadline_ms = 0\n");
    let error = bootstrap(ws.path(), "corr_app_002").unwrap_err();
    match error {
        AppError::Config(config_error) => {
            assert_eq!(
                config_error.field.as_deref(),
                Some("runtime.shutdown_deadline_ms")
            );
        }
        other => panic!("expected config failure, got {other:?}"),
    }
    assert!(!ws.path().join(".wind").exists());
}

#[test]
fn app_003_dependencies_are_injected_not_constructed_by_clients() {
    let ws = workspace_with(VALID_CONFIG);
    let clock = Arc::new(FakeClock::at_epoch());
    let dependencies = AppDependencies {
        clock: Some(clock.clone()),
    };
    let mut options = make_options(ws.path());
    options.correlation_id = Some(CorrelationId::new("corr_app_003").unwrap());
    let app = App::bootstrap_with(options, dependencies, LoggingMode::External).unwrap();
    assert_eq!(app.state(), AppState::Ready);
    let now = app.dependencies().clock.as_ref().unwrap().now();
    assert_eq!(now.unix_seconds(), 0);
    assert_eq!(clock.now().unix_seconds(), 0);

    // Missing mandatory clock is rejected before READY.
    let ws = workspace_with(VALID_CONFIG);
    let mut options = make_options(ws.path());
    options.correlation_id = Some(CorrelationId::new("corr_app_003b").unwrap());
    let error = App::bootstrap_with(
        options,
        AppDependencies { clock: None },
        LoggingMode::External,
    )
    .unwrap_err();
    assert!(matches!(error, AppError::Dependency(_)));
}

#[test]
fn app_004_double_bootstrap_is_deterministic() {
    let ws = workspace_with(VALID_CONFIG);
    let first = bootstrap(ws.path(), "corr_app_004a").unwrap();
    let second = bootstrap(ws.path(), "corr_app_004b").unwrap();
    assert_eq!(first.state(), AppState::Ready);
    assert_eq!(second.state(), AppState::Ready);
    assert_eq!(first.config(), second.config());

    // Lifecycle transitions stay deterministic after shutdown too.
    let mut first = first;
    first.shutdown().unwrap();
    assert_eq!(first.state(), AppState::Stopped);
    assert!(first.mark_failed().is_err(), "STOPPED must be terminal");
    assert!(first.shutdown().is_ok(), "shutdown is idempotent");
}

#[test]
fn app_005_graceful_shutdown_has_clean_lifecycle() {
    let ws = workspace_with(VALID_CONFIG);
    let mut app = bootstrap(ws.path(), "corr_app_005").unwrap();
    app.shutdown().unwrap();
    assert_eq!(app.state(), AppState::Stopped);
    app.shutdown().unwrap();
    assert_eq!(app.state(), AppState::Stopped);
    drop(app);
}

#[test]
fn bootstrap_logs_share_the_correlation_id() {
    let capture = wind_platform::observability::install_capture(tracing::Level::TRACE);
    let ws = workspace_with(VALID_CONFIG);
    let correlation = "corr_app_log_propagation";
    let mut app = bootstrap(ws.path(), correlation).unwrap();
    app.shutdown().unwrap();

    let lines = capture.lines_matching(correlation);
    assert!(
        lines.len() >= 4,
        "expected correlated bootstrap logs, got {lines:?}"
    );
    for component in ["wind-app", "wind-config", "wind-observability"] {
        assert!(
            lines.iter().any(|line| line.contains(component)),
            "missing component {component} in correlated logs"
        );
    }
    for required in ["bootstrap.started", "app.ready", "app.shutdown.completed"] {
        assert!(
            lines.iter().any(|line| line.contains(required)),
            "missing log event {required}"
        );
    }
}

#[test]
fn doctor_valid_environment_passes() {
    let ws = workspace_with(VALID_CONFIG);
    let mut options = DoctorOptions::new(ws.path(), "0.1.0");
    options.env = Some(BTreeMap::new());
    options.logging_initialized = true;
    let report = run_doctor(&options);
    assert!(report.is_ok(), "doctor failed: {:?}", report.checks);
    assert_eq!(report.checks["config"].status, CheckStatus::Pass);
    assert_eq!(report.checks["workspace"].status, CheckStatus::Pass);
    assert_eq!(report.checks["runtime_root"].status, CheckStatus::Pass);
    assert_eq!(report.checks["logging"].status, CheckStatus::Pass);
    assert_eq!(report.checks["schema"].status, CheckStatus::Skip);
    assert_eq!(report.checks["disk_space"].status, CheckStatus::Pass);
}

/// WA01 B07: a free-space floor that cannot be satisfied fails the doctor with
/// a finite reason instead of silently passing.
#[test]
fn doctor_reports_low_disk_against_the_configured_floor() {
    let config = format!("{VALID_CONFIG}\n[storage]\nmin_free_bytes = {}\n", i64::MAX);
    let ws = workspace_with(&config);
    let mut options = DoctorOptions::new(ws.path(), "0.1.0");
    options.env = Some(BTreeMap::new());
    options.logging_initialized = true;
    let report = run_doctor(&options);
    assert!(!report.is_ok(), "the doctor must fail on low disk");
    let check = &report.checks["disk_space"];
    assert_eq!(check.status, CheckStatus::Fail);
    assert!(
        check.detail.contains("below the configured floor")
            && check.detail.contains(&i64::MAX.to_string()),
        "the reason must be finite and explicit: {}",
        check.detail
    );
}

#[test]
fn doctor_reports_invalid_config_with_location() {
    let ws = workspace_with("[queue]\nwriter_queue_size = 0\n");
    let mut options = DoctorOptions::new(ws.path(), "0.1.0");
    options.env = Some(BTreeMap::new());
    let report = run_doctor(&options);
    assert!(!report.is_ok());
    assert_eq!(report.checks["config"].status, CheckStatus::Fail);
    let detail = &report.checks["config"].detail;
    assert!(
        detail.contains("queue.writer_queue_size"),
        "doctor detail lacks field location: {detail}"
    );
}

#[test]
fn doctor_reports_read_only_runtime_root_clearly() {
    let ws = workspace_with(VALID_CONFIG);
    // A file where the runtime root should be: directory creation is impossible.
    fs::write(ws.path().join(".wind"), b"not a directory").unwrap();
    let mut options = DoctorOptions::new(ws.path(), "0.1.0");
    options.env = Some(BTreeMap::new());
    let report = run_doctor(&options);
    assert!(!report.is_ok());
    assert_eq!(report.checks["runtime_root"].status, CheckStatus::Fail);
    assert!(
        report.checks["runtime_root"]
            .detail
            .contains("not a directory"),
        "detail: {}",
        report.checks["runtime_root"].detail
    );
}

#[test]
fn doctor_json_output_is_parseable_and_secret_free() {
    let ws = workspace_with(VALID_CONFIG);
    let mut options = DoctorOptions::new(ws.path(), "0.1.0");
    options.env = Some(BTreeMap::new());
    let report = run_doctor(&options);
    let value = report.to_json();
    assert_eq!(value["status"], "ok");
    assert_eq!(value["checks"]["config"], "pass");
    let raw = serde_json::to_string(&value).unwrap();
    let reparsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(reparsed["status"], "ok");
    assert!(
        !raw.contains("sk-"),
        "doctor output must never contain secrets: {raw}"
    );
}
