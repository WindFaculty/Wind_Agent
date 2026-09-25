//! CONTRACT-004/005: protocol schema generation is deterministic and the
//! committed artifacts never drift from the canonical Rust definitions.
//!
//! Bless workflow (local development only):
//! `WIND_SCHEMA_WRITE=1 cargo test -p wind-protocol --test schema_drift`
//! CI never sets that variable: drift fails the job.
//!
//! `schemas/model-protocol.schema.json` is owned by `wind-model` and verified
//! by `core/model/wind-model/tests/model_schema_drift.rs`.

use std::fs;
use std::path::PathBuf;
use wind_protocol::schema::{self, ERRORS_SCHEMA_FILE};

/// `schemas/` at the repository root, found by walking up to the workspace
/// manifest so relocating this crate does not resolve the wrong directory.
fn schemas_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|dir| {
            fs::read_to_string(dir.join("Cargo.toml"))
                .map(|text| text.contains("[workspace]"))
                .unwrap_or(false)
        })
        .expect("crate lives inside the workspace")
        .join("schemas")
}

#[test]
fn generation_is_deterministic() {
    let first = schema::generate_all();
    let second = schema::generate_all();
    assert_eq!(first, second, "generation must be byte-deterministic");

    let again = schema::generate_all();
    for ((a, b), c) in first.iter().zip(second.iter()).zip(again.iter()) {
        assert_eq!(a.content, b.content);
        assert_eq!(b.content, c.content);
    }
}

#[test]
fn committed_schemas_match_generation() {
    let write_mode = std::env::var("WIND_SCHEMA_WRITE").is_ok_and(|v| v == "1");
    let dir = schemas_dir();
    let mut drift = Vec::new();

    for generated in schema::generate_all() {
        let path = dir.join(generated.path);
        if write_mode {
            fs::write(&path, &generated.content)
                .unwrap_or_else(|err| panic!("cannot write {}: {err}", path.display()));
            continue;
        }
        match fs::read_to_string(&path) {
            Ok(committed) => {
                if committed != generated.content {
                    drift.push(generated.path.to_string());
                }
            }
            Err(_) => drift.push(format!("{} (missing)", generated.path)),
        }
    }

    assert!(
        drift.is_empty(),
        "schema drift detected for {drift:?}; regenerate with \
         `WIND_SCHEMA_WRITE=1 cargo test -p wind-protocol --test schema_drift` \
         or `wind schema generate`"
    );
}

#[test]
fn error_schema_covers_every_canonical_code() {
    let doc = schema::errors_schema();
    let codes = doc["$defs"]["errorCode"]["enum"].as_array().unwrap();
    let mapping = doc["x-error-categories"].as_object().unwrap();
    assert_eq!(codes.len(), wind_kernel::ErrorCode::ALL.len());
    for code in wind_kernel::ErrorCode::ALL {
        let raw = code.as_str();
        assert!(codes.iter().any(|v| v == raw), "missing code {raw}");
        assert_eq!(
            mapping.get(raw).unwrap().as_str().unwrap(),
            code.category().as_str()
        );
    }
    assert!(doc["$id"].as_str().unwrap().ends_with(ERRORS_SCHEMA_FILE));
}

#[test]
fn id_schema_contains_canonical_prefixes() {
    let doc = schema::ids_schema();
    let defs = doc["$defs"].as_object().unwrap();
    assert_eq!(defs.len(), wind_kernel::ID_SPECS.len());
    for (name, prefix) in wind_kernel::ID_SPECS {
        let pattern = defs[*name]["pattern"].as_str().unwrap();
        assert!(
            pattern.starts_with(&format!("^{prefix}")),
            "{name} pattern {pattern} does not start with prefix {prefix}"
        );
    }
}
