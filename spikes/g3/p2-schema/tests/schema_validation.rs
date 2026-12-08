use std::fs;

use jsonschema::Validator;
use serde_json::Value;
use windagent_protocol::SessionUpdateNotification;

const SCHEMA: &str = include_str!("../schema/protocol.schema.json");

fn validator() -> Validator {
    let schema: Value = serde_json::from_str(SCHEMA).expect("generated schema is valid JSON");
    jsonschema::validator_for(&schema).expect("generated schema compiles")
}

fn fixtures(dir: &str) -> Vec<(String, Value)> {
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {dir}: {e}"))
        .map(|entry| entry.expect("readable dir entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();

    paths
        .into_iter()
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let raw = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            let value = serde_json::from_str(&raw).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
            (name, value)
        })
        .collect()
}

#[test]
fn schema_accepts_good_fixtures() {
    let validator = validator();
    let good = fixtures("fixtures/good");
    assert_eq!(good.len(), 3, "expected 3 good fixtures");

    for (name, value) in good {
        let errors: Vec<String> = validator.iter_errors(&value).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{name} should be valid, got: {errors:?}");
    }
}

#[test]
fn schema_rejects_bad_fixtures() {
    let validator = validator();
    let bad = fixtures("fixtures/bad");
    assert_eq!(bad.len(), 2, "expected 2 bad fixtures");

    for (name, value) in bad {
        assert!(!validator.is_valid(&value), "{name} should be rejected by the schema");
    }
}

#[test]
fn serde_rejects_bad_fixtures() {
    for (name, value) in fixtures("fixtures/bad") {
        let result = serde_json::from_value::<SessionUpdateNotification>(value);
        assert!(result.is_err(), "{name} should be rejected by serde, got {result:?}");
    }
}

#[test]
fn serde_accepts_good_fixtures() {
    for (name, value) in fixtures("fixtures/good") {
        let result = serde_json::from_value::<SessionUpdateNotification>(value);
        let notification = result.unwrap_or_else(|e| panic!("{name} should deserialize, got {e}"));
        if name == "03-change-set.json" {
            // Above 2^53: exact in Rust/serde, but not in JavaScript numbers.
            assert_eq!(notification.seq, 9_007_199_254_740_993);
        }
    }
}

#[test]
fn schema_file_is_exported_with_version_and_defs() {
    let schema: Value = serde_json::from_str(SCHEMA).expect("schema JSON");
    assert_eq!(schema["schema_version"], "1.0.0");
    assert!(schema["$defs"]["SessionUpdate"].is_object());
}
