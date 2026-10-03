//! `wind artifact ...` commands (G02-12).

use crate::exit;
use crate::runtime_support::{open_runtime, RuntimeArgs};
use serde_json::json;
use std::path::PathBuf;
use wind_runtime::{AppError, ArtifactId, SessionId};

pub enum ArtifactCommand {
    Put {
        session_id: String,
        file: PathBuf,
        kind: String,
        mime: Option<String>,
        provenance: Option<String>,
    },
    Inspect {
        artifact_id: String,
    },
    Scan,
}

pub fn run(args: RuntimeArgs, command: ArtifactCommand) -> i32 {
    let runtime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return fail(args.json, &error),
    };
    match command {
        ArtifactCommand::Put {
            session_id,
            file,
            kind,
            mime,
            provenance,
        } => {
            let session_id = match SessionId::new(&session_id) {
                Ok(id) => id,
                Err(error) => {
                    eprintln!("[fail] invalid session id: {error}");
                    return exit::INVALID;
                }
            };
            let bytes = match std::fs::read(&file) {
                Ok(bytes) => bytes,
                Err(error) => {
                    eprintln!("[fail] cannot read {}: {error}", file.display());
                    return exit::INVALID;
                }
            };
            match runtime.artifacts.put(
                &session_id,
                None,
                &kind,
                mime.as_deref(),
                provenance.as_deref(),
                bytes,
            ) {
                Ok(view) => {
                    let value = json!({
                        "artifact_id": view.artifact_id.as_str(),
                        "session_id": view.session_id.as_ref().map(|id| id.as_str()),
                        "storage_key": view.storage_key,
                        "size": view.size,
                        "content_hash": view.content_hash,
                        "status": view.status,
                    });
                    println!("{}", serde_json::to_string_pretty(&value).unwrap());
                    exit::OK
                }
                Err(error) => fail(args.json, &error),
            }
        }
        ArtifactCommand::Inspect { artifact_id } => {
            let artifact_id = match ArtifactId::new(&artifact_id) {
                Ok(id) => id,
                Err(error) => {
                    eprintln!("[fail] invalid artifact id: {error}");
                    return exit::INVALID;
                }
            };
            match runtime.artifacts.inspect(&artifact_id) {
                Ok(inspection) => {
                    let value = json!({
                        "artifact_id": inspection.artifact_id.as_str(),
                        "storage_key": inspection.storage_key,
                        "expected_size": inspection.expected_size,
                        "expected_hash": inspection.expected_hash,
                        "file_present": inspection.file_present,
                        "size_ok": inspection.size_ok,
                        "hash_ok": inspection.hash_ok,
                        "healthy": inspection.is_healthy(),
                    });
                    if args.json {
                        println!("{}", serde_json::to_string_pretty(&value).unwrap());
                    } else {
                        println!(
                            "artifact {} {} (size_ok={}, hash_ok={}, file={})",
                            inspection.artifact_id,
                            if inspection.is_healthy() {
                                "HEALTHY"
                            } else {
                                "INTEGRITY_ERROR"
                            },
                            inspection.size_ok,
                            inspection.hash_ok,
                            inspection.file_present
                        );
                    }
                    if inspection.is_healthy() {
                        exit::OK
                    } else {
                        exit::INTERNAL
                    }
                }
                Err(error) => fail(args.json, &error),
            }
        }
        ArtifactCommand::Scan => match runtime.artifacts.scan_orphans() {
            Ok(report) => {
                // Counted before the report is serialized: `json!` below takes
                // the two vectors, so the totals are read first rather than
                // afterwards off a moved-from report.
                let hash_mismatches = report.hash_mismatches.len();
                let metadata_unresolved = report.metadata_unresolved.len();
                let value = json!({
                    "metadata_unresolved": report.metadata_unresolved,
                    "hash_mismatches": report.hash_mismatches,
                    "protected": report.protected.len(),
                    "temp_removed": report.temp_removed,
                    "final_quarantined": report.final_quarantined,
                    "unresolved_orphans": report.unresolved_orphans,
                });
                println!("{}", serde_json::to_string_pretty(&value).unwrap());
                // A scan that found corrupted bytes is a FAILED scan, not a clean
                // one. `expected_hash` is the artifact's own recorded content
                // hash and `hash_mismatches` lists every artifact whose bytes no
                // longer hash to it; `metadata_unresolved` lists rows whose file
                // is gone entirely. Both are integrity errors (the store's own
                // contract says "never healthy"), and both are what
                // startup recovery logs as `recovery.integrity_warning`. Printing
                // them and still exiting 0 let any gate that keys on the exit
                // code -- a health check, a CI step, a script -- read corruption
                // as success. Report the failure in the status too.
                if hash_mismatches > 0 || metadata_unresolved > 0 {
                    eprintln!(
                        "[fail] artifact integrity errors: {hash_mismatches} hash mismatch(es), \
                         {metadata_unresolved} unresolved metadata row(s)"
                    );
                    return exit::INTERNAL;
                }
                exit::OK
            }
            Err(error) => fail(args.json, &error),
        },
    }
}

fn fail(json_output: bool, error: &AppError) -> i32 {
    crate::runtime_support::report_error(json_output, error)
}
