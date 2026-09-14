//! `wind backup ...` commands (G02-11/12).
//!
//! `create` runs through the durable runtime (single writer). `inspect` and
//! `restore` are target-directory operations: restore must never open (and
//! therefore create or lock) the target runtime root.

use crate::exit;
use crate::runtime_support::{exit_for_error, open_runtime, RuntimeArgs};
use serde_json::json;
use std::path::PathBuf;

pub enum BackupCommand {
    Create,
    Inspect {
        dir: Option<PathBuf>,
    },
    Restore {
        dir: PathBuf,
        target: PathBuf,
        overwrite: bool,
    },
}

pub fn run(args: RuntimeArgs, command: BackupCommand) -> i32 {
    match command {
        BackupCommand::Create => {
            let runtime = match open_runtime(&args) {
                Ok(runtime) => runtime,
                Err(error) => return fail(&error),
            };
            match runtime.artifacts.backup_create() {
                Ok(report) => {
                    let value = json!({
                        "backup_id": report.backup_id,
                        "path": report.path.display().to_string(),
                        "database_sha256": report.database_sha256,
                        "artifact_count": report.artifact_count,
                        "total_artifact_bytes": report.total_artifact_bytes,
                    });
                    println!("{}", serde_json::to_string_pretty(&value).unwrap());
                    if !args.json {
                        eprintln!("[ok] backup created at {}", report.path.display());
                    }
                    exit::OK
                }
                Err(error) => fail(&error),
            }
        }
        BackupCommand::Inspect { dir } => {
            let dir = match resolve_backup_dir(&args, dir) {
                Ok(dir) => dir,
                Err(code) => return code,
            };
            match wind_runtime::inspect_backup(&dir) {
                Ok(inspection) => {
                    let value = json!({
                        "path": dir.display().to_string(),
                        "backup_id": inspection.manifest.backup_id,
                        "schema_version": inspection.manifest.schema_version,
                        "database_present": inspection.database_present,
                        "database_hash_ok": inspection.database_hash_ok,
                        "artifacts": inspection.manifest.artifacts.len(),
                        "artifacts_present": inspection.artifacts_present,
                        "artifacts_hash_ok": inspection.artifacts_hash_ok,
                        "intact": inspection.is_intact(),
                    });
                    println!("{}", serde_json::to_string_pretty(&value).unwrap());
                    if inspection.is_intact() {
                        exit::OK
                    } else {
                        exit::INTERNAL
                    }
                }
                Err(error) => {
                    eprintln!("[fail] {error}");
                    exit::INTERNAL
                }
            }
        }
        BackupCommand::Restore {
            dir,
            target,
            overwrite,
        } => match wind_runtime::restore_backup(&dir, &target, overwrite) {
            Ok(report) => {
                let value = json!({
                    "runtime_root": report.runtime_root.display().to_string(),
                    "schema_version": report.schema_version,
                    "artifacts_restored": report.artifacts_restored,
                    "sessions": report.sessions,
                    "events": report.events,
                });
                println!("{}", serde_json::to_string_pretty(&value).unwrap());
                if !args.json {
                    eprintln!("[ok] backup restored to {}", report.runtime_root.display());
                }
                exit::OK
            }
            Err(error) => {
                eprintln!("[fail] {error}");
                exit::INTERNAL
            }
        },
    }
}

fn resolve_backup_dir(args: &RuntimeArgs, requested: Option<PathBuf>) -> Result<PathBuf, i32> {
    if let Some(dir) = requested {
        return Ok(dir);
    }
    let runtime_root = args.workspace_root.join(".wind");
    match wind_runtime::latest_backup_dir(&runtime_root) {
        Some(dir) => Ok(dir),
        None => {
            eprintln!(
                "[fail] no backup found under {}",
                runtime_root.join("backups").display()
            );
            Err(exit::INVALID)
        }
    }
}

fn fail(error: &wind_runtime::AppError) -> i32 {
    eprintln!("[fail] {error}");
    exit_for_error(error)
}
