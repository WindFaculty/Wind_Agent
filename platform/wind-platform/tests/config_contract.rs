//! G01-04 configuration tests (CONFIG-001..007): valid, defaults, invalid
//! type/value, unknown fields, precedence and secret handling.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use wind_platform::configuration::{
    load, validate_wind_file, ConfigErrorKind, ConfigInputs, LoadOptions, LogDestination,
    LogFormat, LogLevel, LoggingLayer, Sourced, WindLayer,
};

fn workspace() -> TempDir {
    tempfile::tempdir().expect("temp workspace")
}

fn write(workspace: &Path, relative: &str, content: &str) {
    let path = workspace.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn options(root: &Path) -> LoadOptions {
    LoadOptions {
        workspace_root: root.to_path_buf(),
        profile_override: None,
        cli_wind: WindLayer::default(),
        cli_logging: LoggingLayer::default(),
        env: BTreeMap::new(),
    }
}

const VALID_WIND: &str = r#"
config_version = 1
features = []

[runtime]
runtime_root = ".wind"
profile = "local"
shutdown_deadline_ms = 5000

[queue]
writer_queue_size = 1024
enqueue_timeout_ms = 250

[diagnostics]
telemetry = false
"#;

const VALID_LOGGING: &str = r#"
level = "info"
format = "json"
destination = "stderr"
max_file_size_mb = 16
max_files = 3
"#;

#[test]
fn config_001_valid_config_loads() {
    let ws = workspace();
    write(ws.path(), "config/wind.toml", VALID_WIND);
    write(ws.path(), "config/logging.toml", VALID_LOGGING);
    let effective = load(&options(ws.path())).expect("valid config");
    assert_eq!(effective.config_version, 1);
    assert_eq!(effective.profile, "local");
    assert_eq!(effective.runtime_root, ws.path().join(".wind"));
    assert_eq!(effective.shutdown_deadline_ms, 5000);
    assert_eq!(effective.writer_queue_size, 1024);
    assert_eq!(effective.logging.level, LogLevel::Info);
    assert_eq!(effective.logging.format, LogFormat::Json);
    assert_eq!(effective.logging.destination, LogDestination::Stderr);
    assert_eq!(effective.loaded_files.len(), 2);
}

#[test]
fn config_002_missing_optional_config_uses_defaults() {
    let ws = workspace();
    let effective = load(&options(ws.path())).expect("defaults");
    assert_eq!(effective.runtime_root, ws.path().join(".wind"));
    assert_eq!(effective.shutdown_deadline_ms, 5000);
    assert_eq!(effective.writer_queue_size, 1024);
    assert_eq!(effective.enqueue_timeout_ms, 250);
    assert_eq!(effective.profile, "local");
    assert_eq!(effective.logging.level, LogLevel::Info);
    assert!(effective.loaded_files.is_empty());
}

#[test]
fn config_003_invalid_field_type_is_rejected() {
    let ws = workspace();
    write(
        ws.path(),
        "config/wind.toml",
        "[runtime]\nshutdown_deadline_ms = \"fast\"\n",
    );
    let error = load(&options(ws.path())).unwrap_err();
    assert_eq!(error.kind, ConfigErrorKind::Parse);
    assert!(error.file.is_some());
}

#[test]
fn config_004_invalid_values_are_rejected_before_startup() {
    for (content, field) in [
        (
            "[runtime]\nshutdown_deadline_ms = 0\n",
            "runtime.shutdown_deadline_ms",
        ),
        (
            "[queue]\nwriter_queue_size = 0\n",
            "queue.writer_queue_size",
        ),
        (
            "[queue]\nenqueue_timeout_ms = 0\n",
            "queue.enqueue_timeout_ms",
        ),
        ("[runtime]\nprofile = \"bad profile!\"\n", "runtime.profile"),
        ("[logging]\n", "logging"),
    ] {
        // wind file case; the logging case is intentionally invalid shape for wind.
        let ws_case = workspace();
        write(ws_case.path(), "config/wind.toml", content);
        let result = load(&options(ws_case.path()));
        if field == "logging" {
            assert!(result.is_err(), "{content} must not pass wind validation");
            continue;
        }
        let error = result.unwrap_err();
        assert_eq!(error.field.as_deref(), Some(field), "for {content}");
        assert!(error.expected.is_some(), "expected detail for {field}");
        assert!(error.actual.is_some(), "actual detail for {field}");

        let logging_case = workspace();
        write(
            logging_case.path(),
            "config/logging.toml",
            "level = \"loud\"\n",
        );
        let error = load(&options(logging_case.path())).unwrap_err();
        assert_eq!(error.field.as_deref(), Some("logging.level"));
    }
}

#[test]
fn config_004_bad_logging_destination_file_without_path() {
    let ws = workspace();
    write(ws.path(), "config/logging.toml", "destination = \"file\"\n");
    let error = load(&options(ws.path())).unwrap_err();
    assert_eq!(error.field.as_deref(), Some("logging.file_path"));
}

#[test]
fn config_005_unknown_field_is_rejected() {
    let ws = workspace();
    write(
        ws.path(),
        "config/wind.toml",
        "[runtime]\nunknown_knob = 1\n",
    );
    let error = load(&options(ws.path())).unwrap_err();
    assert_eq!(error.kind, ConfigErrorKind::Parse);
    assert!(error.to_string().contains("unknown"));

    let ws = workspace();
    write(ws.path(), "config/logging.toml", "unknown_knob = true\n");
    assert!(load(&options(ws.path())).is_err());
}

#[test]
fn config_005_unknown_feature_is_rejected() {
    let ws = workspace();
    write(
        ws.path(),
        "config/wind.toml",
        "features = [\"not_a_registered_feature\"]\n",
    );
    let error = load(&options(ws.path())).unwrap_err();
    assert_eq!(error.field.as_deref(), Some("features"));
}

#[test]
fn config_006_precedence_lowest_to_highest() {
    let ws = workspace();
    let root = ws.path();

    let global = WindLayer {
        runtime: wind_platform::configuration::RuntimeLayer {
            shutdown_deadline_ms: Some(1000),
            ..Default::default()
        },
        ..Default::default()
    };
    let workspace_layer = WindLayer {
        runtime: wind_platform::configuration::RuntimeLayer {
            shutdown_deadline_ms: Some(2000),
            ..Default::default()
        },
        ..Default::default()
    };
    let profile_layer = WindLayer {
        runtime: wind_platform::configuration::RuntimeLayer {
            shutdown_deadline_ms: Some(3000),
            ..Default::default()
        },
        ..Default::default()
    };
    let env_layer = WindLayer {
        runtime: wind_platform::configuration::RuntimeLayer {
            shutdown_deadline_ms: Some(4000),
            ..Default::default()
        },
        ..Default::default()
    };
    let cli_layer = WindLayer {
        runtime: wind_platform::configuration::RuntimeLayer {
            shutdown_deadline_ms: Some(9000),
            ..Default::default()
        },
        ..Default::default()
    };

    let build = |profile: WindLayer, env: WindLayer, cli: WindLayer| ConfigInputs {
        global_wind: Some(Sourced::new(
            Some(PathBuf::from("global.toml")),
            global.clone(),
        )),
        workspace_wind: Some(Sourced::new(
            Some(PathBuf::from("workspace.toml")),
            workspace_layer.clone(),
        )),
        profile_wind: Some(Sourced::new(Some(PathBuf::from("profile.toml")), profile)),
        env_wind: Some(Sourced::new(Some(PathBuf::from("<environment>")), env)),
        cli_wind: Some(Sourced::new(Some(PathBuf::from("<cli>")), cli)),
        profile: "local".to_string(),
        ..Default::default()
    };

    let effective = wind_platform::configuration::resolve(
        &build(profile_layer.clone(), env_layer.clone(), cli_layer),
        root,
    )
    .unwrap();
    assert_eq!(effective.shutdown_deadline_ms, 9000, "cli wins");

    let effective = wind_platform::configuration::resolve(
        &build(profile_layer.clone(), env_layer, WindLayer::default()),
        root,
    )
    .unwrap();
    assert_eq!(
        effective.shutdown_deadline_ms, 4000,
        "environment beats profile"
    );

    let effective = wind_platform::configuration::resolve(
        &build(profile_layer, WindLayer::default(), WindLayer::default()),
        root,
    )
    .unwrap();
    assert_eq!(
        effective.shutdown_deadline_ms, 3000,
        "profile beats workspace"
    );

    let effective = wind_platform::configuration::resolve(
        &build(
            WindLayer::default(),
            WindLayer::default(),
            WindLayer::default(),
        ),
        root,
    )
    .unwrap();
    assert_eq!(
        effective.shutdown_deadline_ms, 2000,
        "workspace beats global"
    );

    let no_workspace = ConfigInputs {
        global_wind: Some(Sourced::new(Some(PathBuf::from("global.toml")), global)),
        profile: "local".to_string(),
        ..Default::default()
    };
    let effective = wind_platform::configuration::resolve(&no_workspace, root).unwrap();
    assert_eq!(
        effective.shutdown_deadline_ms, 1000,
        "global beats defaults"
    );
}

#[test]
fn config_006_environment_is_an_explicit_allowlist() {
    let ws = workspace();
    let mut load_options = options(ws.path());
    load_options
        .env
        .insert("WIND_LOG_LEVEL".to_string(), "debug".to_string());
    load_options
        .env
        .insert("WIND_SHUTDOWN_DEADLINE_MS".to_string(), "1234".to_string());
    load_options
        .env
        .insert("UNRELATED_SECRET_VALUE".to_string(), "sk-nope".to_string());
    let effective = load(&load_options).unwrap();
    assert_eq!(effective.logging.level, LogLevel::Debug);
    assert_eq!(effective.shutdown_deadline_ms, 1234);
    assert_eq!(effective.loaded_files.len(), 0, "env is not a file");
}

#[test]
fn config_006_profile_selection_by_override_and_env() {
    let ws = workspace();
    write(
        ws.path(),
        "config/profiles/fast.wind.toml",
        "[runtime]\nshutdown_deadline_ms = 777\n",
    );

    let mut load_options = options(ws.path());
    load_options.profile_override = Some("fast".to_string());
    let effective = load(&load_options).unwrap();
    assert_eq!(effective.profile, "fast");
    assert_eq!(effective.shutdown_deadline_ms, 777);

    let mut load_options = options(ws.path());
    load_options
        .env
        .insert("WIND_PROFILE".to_string(), "fast".to_string());
    let effective = load(&load_options).unwrap();
    assert_eq!(effective.profile, "fast");
    assert_eq!(effective.shutdown_deadline_ms, 777);
}

#[test]
fn config_007_secret_keys_are_rejected() {
    let ws = workspace();
    write(
        ws.path(),
        "config/wind.toml",
        "api_key = \"sk-test-secret-value\"\n",
    );
    let error = load(&options(ws.path())).unwrap_err();
    assert_eq!(error.kind, ConfigErrorKind::SecretDetected);
    assert!(!error.to_string().contains("sk-test-secret-value"));
    assert!(error.file.is_some());
    assert!(error.field.as_deref().unwrap().contains("api_key"));
}

#[test]
fn config_007_secret_like_values_are_rejected() {
    let ws = workspace();
    write(
        ws.path(),
        "config/wind.toml",
        "[runtime]\nruntime_root = \"sk-test-secret-value\"\n",
    );
    let error = load(&options(ws.path())).unwrap_err();
    assert_eq!(error.kind, ConfigErrorKind::SecretDetected);
    assert!(!error.to_string().contains("sk-test-secret-value"));

    let ws = workspace();
    write(
        ws.path(),
        "config/logging.toml",
        "file_path = \"Bearer abc.def.ghi\"\n",
    );
    let error = load(&options(ws.path())).unwrap_err();
    assert_eq!(error.kind, ConfigErrorKind::SecretDetected);
}

#[test]
fn config_007_single_file_validation_rejects_secrets() {
    let ws = workspace();
    let path = ws.path().join("wind.toml");
    fs::write(&path, "password = \"hunter2\"\n").unwrap();
    let error = validate_wind_file(&path).unwrap_err();
    assert_eq!(error.kind, ConfigErrorKind::SecretDetected);
}

#[test]
fn config_runtime_root_resolution_and_absolute_paths() {
    let ws = workspace();
    write(
        ws.path(),
        "config/wind.toml",
        "[runtime]\nruntime_root = \"sub/../.wind-data\"\n",
    );
    let effective = load(&options(ws.path())).unwrap();
    assert_eq!(effective.runtime_root, ws.path().join(".wind-data"));

    let absolute = ws.path().join("outside-runtime");
    write(
        ws.path(),
        "config/wind.toml",
        &format!(
            "[runtime]\nruntime_root = {:?}\n",
            absolute.display().to_string()
        ),
    );
    let effective = load(&options(ws.path())).unwrap();
    assert_eq!(effective.runtime_root, absolute);
}

#[test]
fn config_safe_json_contains_no_raw_secret() {
    let ws = workspace();
    write(ws.path(), "config/wind.toml", VALID_WIND);
    let effective = load(&options(ws.path())).unwrap();
    let json = serde_json::to_string(&effective.to_safe_json()).unwrap();
    assert!(!json.contains("sk-"));
    assert!(json.contains("runtime_root"));
}
