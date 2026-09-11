//! `wind config check` and `wind config show --effective` (G01-07 §18.1).
//!
//! Diagnostics go to stderr, machine output (`--json`) to stdout so pipelines
//! can parse it directly.

use crate::exit;
use std::path::{Path, PathBuf};
use wind_app::{
    validate_logging_file_semantically, validate_wind_file_semantically, ConfigError, LoadOptions,
    LoggingLayer, WindLayer,
};

pub struct CheckArgs {
    pub json: bool,
    pub workspace_root: PathBuf,
    pub profile: Option<String>,
    pub file: Option<PathBuf>,
}

pub struct ShowArgs {
    pub json: bool,
    pub workspace_root: PathBuf,
    pub profile: Option<String>,
    pub effective: bool,
}

fn load_effective(
    args_workspace: &Path,
    profile: Option<String>,
) -> Result<wind_app::EffectiveConfig, ConfigError> {
    let mut options = LoadOptions::from_process(args_workspace);
    options.profile_override = profile;
    options.cli_wind = WindLayer::default();
    options.cli_logging = LoggingLayer::default();
    wind_config_load(&options)
}

fn wind_config_load(options: &LoadOptions) -> Result<wind_app::EffectiveConfig, ConfigError> {
    wind_app::load_config(options)
}

pub fn run_check(args: CheckArgs) -> i32 {
    if let Some(file) = &args.file {
        let result = if file
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("logging"))
        {
            validate_logging_file_semantically(file)
                .map(|_| "logging configuration valid".to_string())
        } else {
            validate_wind_file_semantically(file).map(|_| "configuration valid".to_string())
        };
        match result {
            Ok(message) => {
                if args.json {
                    println!(
                        "{}",
                        serde_json::json!({"status": "ok", "file": file.display().to_string(), "message": message})
                    );
                } else {
                    println!("[pass] {}: {message}", file.display());
                }
                exit::OK
            }
            Err(error) => {
                report_error(args.json, &error);
                exit::INVALID
            }
        }
    } else {
        match load_effective(&args.workspace_root, args.profile) {
            Ok(config) => {
                if args.json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "status": "ok",
                            "profile": config.profile,
                            "files": config.loaded_files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                        })
                    );
                } else {
                    println!(
                        "[pass] configuration valid (profile={}, {} file(s) loaded)",
                        config.profile,
                        config.loaded_files.len()
                    );
                }
                exit::OK
            }
            Err(error) => {
                report_error(args.json, &error);
                exit::INVALID
            }
        }
    }
}

pub fn run_show(args: ShowArgs) -> i32 {
    let _ = args.effective;
    match load_effective(&args.workspace_root, args.profile) {
        Ok(config) => {
            let value = config.to_safe_json();
            if args.json {
                println!("{}", serde_json::to_string_pretty(&value).unwrap());
            } else {
                println!("effective configuration (redacted):");
                println!("{}", serde_json::to_string_pretty(&value).unwrap());
            }
            exit::OK
        }
        Err(error) => {
            report_error(args.json, &error);
            exit::INVALID
        }
    }
}

fn report_error(json: bool, error: &ConfigError) {
    if json {
        println!(
            "{}",
            serde_json::json!({
                "status": "error",
                "kind": format!("{:?}", error.kind),
                "file": error.file.as_ref().map(|p| p.display().to_string()),
                "field": error.field,
                "reason": error.reason,
                "expected": error.expected,
                "actual": error.actual,
            })
        );
    } else {
        eprintln!("[fail] {error}");
    }
}
