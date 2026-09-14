//! P11: the committed `schemas/model-protocol.schema.json` never drifts from
//! the canonical `wind-model` definitions.
//!
//! Bless workflow (local development only):
//! `WIND_SCHEMA_WRITE=1 cargo test -p wind-model --test model_schema_drift`

use std::fs;
use std::path::PathBuf;

fn schemas_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("schemas")
}

fn render(value: &serde_json::Value) -> String {
    let mut out = serde_json::to_string_pretty(value).expect("schema serialization");
    out.push('\n');
    out
}

#[test]
fn committed_model_schema_matches_generation() {
    let write_mode = std::env::var("WIND_SCHEMA_WRITE").is_ok_and(|v| v == "1");
    let path = schemas_dir().join(wind_model::schema::MODEL_PROTOCOL_SCHEMA_FILE);
    let generated = render(&wind_model::schema::model_protocol_schema());
    if write_mode {
        fs::write(&path, &generated)
            .unwrap_or_else(|err| panic!("cannot write {}: {err}", path.display()));
        return;
    }
    let committed = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
    assert!(
        committed == generated,
        "schema drift for {}; regenerate with `wind schema generate`",
        path.display()
    );
}

#[test]
fn generation_is_deterministic() {
    let first = render(&wind_model::schema::model_protocol_schema());
    let second = render(&wind_model::schema::model_protocol_schema());
    assert_eq!(first, second);
}
