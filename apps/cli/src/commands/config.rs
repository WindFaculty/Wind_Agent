//! `wind config check` and `wind config show --effective` (G01-07 §18.1).
//!
//! Diagnostics go to stderr, machine output (`--json`) to stdout so pipelines
//! can parse it directly.

use crate::exit;
use std::path::{Path, PathBuf};
use wind_runtime::{
    load_config, validate_logging_file_semantically, validate_wind_file_semantically, ConfigError,
    EffectiveConfig, LoadOptions, LoggingLayer, WindLayer,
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

pub struct SetArgs {
    pub json: bool,
    pub workspace_root: PathBuf,
    pub key: String,
    pub value: String,
}

fn load_effective(
    args_workspace: &Path,
    profile: Option<String>,
) -> Result<EffectiveConfig, ConfigError> {
    let mut options = LoadOptions::from_process(args_workspace);
    options.profile_override = profile;
    options.cli_wind = WindLayer::default();
    options.cli_logging = LoggingLayer::default();
    load_config(&options)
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

/// `wind config set <key> <value>` (P25). Currently supports `model`, updating
/// both `[agent].model` and the default instance's `model`.
pub fn run_set(args: SetArgs) -> i32 {
    let local_path = args.workspace_root.join("config").join("providers.toml");
    let path = if local_path.is_file() {
        local_path
    } else {
        crate::commands::setup::global_config_dir()
            .map(|dir| dir.join("providers.toml"))
            .unwrap_or(local_path)
    };
    if args.key != "model" {
        return report_set_error(
            args.json,
            &format!(
                "unsupported configuration key '{}' (supported: model)",
                args.key
            ),
        );
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            return report_set_error(
                args.json,
                &format!("could not read {}: {error}", path.display()),
            )
        }
    };
    let mut doc: toml::Value = match toml::from_str(&text) {
        Ok(doc) => doc,
        Err(error) => {
            return report_set_error(args.json, &format!("invalid providers.toml: {error}"))
        }
    };
    if let Err(reason) = update_model(&mut doc, &args.value) {
        return report_set_error(args.json, &reason);
    }
    let serialized = match toml::to_string_pretty(&doc) {
        Ok(text) => text,
        Err(error) => {
            return report_set_error(args.json, &format!("could not serialize config: {error}"))
        }
    };
    if let Err(error) = std::fs::write(&path, serialized) {
        return report_set_error(
            args.json,
            &format!("could not write {}: {error}", path.display()),
        );
    }

    let display = path.display().to_string();
    if args.json {
        println!(
            "{}",
            serde_json::json!({
                "status": "ok",
                "key": args.key,
                "value": args.value,
                "file": display,
            })
        );
    } else {
        println!("{} updated to '{}' in {display}", args.key, args.value);
    }
    exit::OK
}

fn update_model(doc: &mut toml::Value, value: &str) -> Result<(), String> {
    let table = doc
        .as_table_mut()
        .ok_or_else(|| "providers.toml root must be a table".to_string())?;
    let agent = table
        .entry("agent")
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
    let agent = agent
        .as_table_mut()
        .ok_or_else(|| "[agent] must be a table".to_string())?;
    agent.insert("model".to_string(), toml::Value::String(value.to_string()));

    let default_id = table
        .get("default_instance")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    if let Some(instances) = table
        .get_mut("instance")
        .and_then(|value| value.as_array_mut())
    {
        let mut updated_default = false;
        for instance in instances.iter_mut() {
            let instance_id = instance.get("id").and_then(|value| value.as_str());
            let is_target = match (&default_id, instance_id) {
                (Some(default), Some(id)) => default == id,
                // No declared default: update the first instance only.
                (None, _) => !updated_default,
                _ => false,
            };
            if is_target {
                if let Some(instance) = instance.as_table_mut() {
                    instance.insert("model".to_string(), toml::Value::String(value.to_string()));
                    updated_default = true;
                }
            }
        }
    }
    Ok(())
}

fn report_set_error(json: bool, message: &str) -> i32 {
    if json {
        println!(
            "{}",
            serde_json::json!({"status": "error", "error": message})
        );
    } else {
        eprintln!("[fail] {message}");
    }
    exit::INVALID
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
