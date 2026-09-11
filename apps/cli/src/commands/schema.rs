//! `wind schema generate|check`: canonical schema generation and drift
//! detection (CONTRACT-004/005, CI ci-schema job).

use crate::exit;
use std::fs;
use std::path::Path;
use wind_contracts::schema;

pub fn run_generate(out: &Path, json: bool) -> i32 {
    let mut generated = Vec::new();
    for artifact in schema::generate_all() {
        let path = out.join(artifact.path);
        if let Some(parent) = path.parent() {
            if let Err(error) = fs::create_dir_all(parent) {
                eprintln!("[fail] cannot create {}: {error}", parent.display());
                return exit::INTERNAL;
            }
        }
        if let Err(error) = fs::write(&path, &artifact.content) {
            eprintln!("[fail] cannot write {}: {error}", path.display());
            return exit::INTERNAL;
        }
        generated.push(path.display().to_string());
    }
    if json {
        println!(
            "{}",
            serde_json::json!({"status": "ok", "generated": generated})
        );
    } else {
        for path in &generated {
            println!("generated {path}");
        }
    }
    exit::OK
}

pub fn run_check(dir: &Path, json: bool) -> i32 {
    let mut drift = Vec::new();
    let mut missing = Vec::new();
    let artifacts = schema::generate_all();
    for artifact in &artifacts {
        let path = dir.join(artifact.path);
        match fs::read_to_string(&path) {
            Ok(committed) => {
                if committed != artifact.content {
                    drift.push(artifact.path.to_string());
                }
            }
            Err(_) => missing.push(artifact.path.to_string()),
        }
    }

    let ok = drift.is_empty() && missing.is_empty();
    if json {
        println!(
            "{}",
            serde_json::json!({
                "status": if ok { "ok" } else { "drift" },
                "artifacts": artifacts.len(),
                "missing": missing,
                "drift": drift,
            })
        );
    } else if ok {
        println!(
            "[pass] {} schema artifact(s) match canonical generation",
            artifacts.len()
        );
    } else {
        eprintln!("[fail] schema drift detected");
        for path in &missing {
            eprintln!("  missing: {path}");
        }
        for path in &drift {
            eprintln!("  drift:   {path}");
        }
        eprintln!("regenerate with: wind schema generate");
    }

    if ok {
        exit::OK
    } else {
        exit::INVALID
    }
}
