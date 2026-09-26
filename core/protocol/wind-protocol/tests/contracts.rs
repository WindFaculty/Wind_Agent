//! G01-03 contract tests: roundtrip, golden fixtures, invalid payloads and
//! version rejection (CONTRACT-001..006, Rust side; schema validation stays in
//! `schemas/tests/`).
//!
//! P11 moved these from `wind-contracts` to the protocol owner.

use std::fs;
use std::path::PathBuf;
use wind_protocol::{
    CommandEnvelope, CommandReceipt, ContractError, EventEnvelope, SCHEMA_VERSION,
};

/// Repository root found by walking up to the workspace manifest, so relocating
/// this crate does not silently resolve the wrong directory.
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|dir| {
            fs::read_to_string(dir.join("Cargo.toml"))
                .map(|text| text.contains("[workspace]"))
                .unwrap_or(false)
        })
        .expect("crate lives inside the workspace")
        .to_path_buf()
}

fn example(name: &str) -> String {
    fs::read_to_string(repo_root().join("schemas").join("examples").join(name))
        .unwrap_or_else(|err| panic!("cannot read example {name}: {err}"))
}

const SMOKE_SECRET: &str = "sk-test-secret-value";

#[test]
fn contract_001_command_semantic_roundtrip() {
    let raw = example("command-envelope.valid.json");
    let parsed = CommandEnvelope::from_json_str(&raw).expect("valid command parses");
    let json = parsed.to_json_string_pretty().unwrap();
    let reparsed = CommandEnvelope::from_json_str(&json).unwrap();
    assert_eq!(parsed, reparsed);

    // Semantic JSON equality against the committed golden fixture.
    let original: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let regenerated: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(original, regenerated);
}

#[test]
fn contract_002_event_semantic_roundtrip() {
    let raw = example("event-envelope.valid.json");
    let parsed = EventEnvelope::from_json_str(&raw).expect("valid event parses");
    let json = parsed.to_json_string().unwrap();
    let reparsed = EventEnvelope::from_json_str(&json).unwrap();
    assert_eq!(parsed, reparsed);

    let original: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let regenerated: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(original, regenerated);
}

#[test]
fn contract_002_receipt_golden_fixture() {
    let raw = example("command-receipt.valid.json");
    let receipt = CommandReceipt::from_json_str(&raw).expect("valid receipt parses");
    assert_eq!(receipt.committed_version, 13);
    let json = receipt.to_json_string().unwrap();
    let original: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let regenerated: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(original, regenerated);
}

#[test]
fn contract_003_missing_required_fields_rejected() {
    let base: serde_json::Value =
        serde_json::from_str(&example("command-envelope.valid.json")).unwrap();
    for field in [
        "schema_version",
        "command_id",
        "kind",
        "correlation_id",
        "payload",
    ] {
        let mut value = base.clone();
        value.as_object_mut().unwrap().remove(field);
        let raw = serde_json::to_string(&value).unwrap();
        assert!(
            CommandEnvelope::from_json_str(&raw).is_err(),
            "missing {field} must be rejected"
        );
    }
}

#[test]
fn contract_003_unknown_fields_rejected() {
    let mut value: serde_json::Value =
        serde_json::from_str(&example("command-envelope.valid.json")).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("unexpected".to_string(), serde_json::json!(true));
    let raw = serde_json::to_string(&value).unwrap();
    assert!(CommandEnvelope::from_json_str(&raw).is_err());
}

#[test]
fn contract_006_unsupported_schema_version_rejected() {
    let mut value: serde_json::Value =
        serde_json::from_str(&example("command-envelope.valid.json")).unwrap();
    value["schema_version"] = serde_json::json!(2);
    let raw = serde_json::to_string(&value).unwrap();
    match CommandEnvelope::from_json_str(&raw) {
        Err(ContractError::UnsupportedSchemaVersion { found, supported }) => {
            assert_eq!(found, 2);
            assert_eq!(supported, SCHEMA_VERSION);
        }
        other => panic!("expected UnsupportedSchemaVersion, got {other:?}"),
    }

    let mut event: serde_json::Value =
        serde_json::from_str(&example("event-envelope.valid.json")).unwrap();
    event["schema_version"] = serde_json::json!(7);
    let raw = serde_json::to_string(&event).unwrap();
    assert!(matches!(
        EventEnvelope::from_json_str(&raw),
        Err(ContractError::UnsupportedSchemaVersion { found: 7, .. })
    ));

    // Unknown version must never deserialize silently.
    let zero = r#"{"schema_version":0}"#;
    assert!(serde_json::from_str::<CommandEnvelope>(zero).is_err());
}

#[test]
fn payload_validation_is_strict() {
    let base = r#"{
        "command_id": "cmd_01J8Z5C9K2",
        "kind": "session.create",
        "schema_version": 1,
        "correlation_id": "corr_01J8Z5C9K2",
        "idempotency_key": "idem_1",
        "principal": { "principal_id": "prn_dev", "kind": "local_user" },
        "payload": { "workspace_id": "wsp_01J8Z5C9K2", "mode": "new" }
    }"#;
    assert!(CommandEnvelope::from_json_str(base).is_ok());

    let missing_field = base.replace(r#""mode": "new""#, r#""other": 1"#);
    assert!(CommandEnvelope::from_json_str(&missing_field).is_err());

    let bad_mode = base.replace(r#""mode": "new""#, r#""mode": "maybe""#);
    assert!(CommandEnvelope::from_json_str(&bad_mode).is_err());

    let unknown_payload = base.replace(r#""mode": "new""#, r#""mode": "new", "extra": 1"#);
    assert!(CommandEnvelope::from_json_str(&unknown_payload).is_err());

    let bad_session = r#"{
        "command_id": "cmd_1",
        "kind": "turn.submit",
        "schema_version": 1,
        "correlation_id": "corr_1",
        "idempotency_key": "idem_1",
        "principal": { "principal_id": "prn_dev", "kind": "local_user" },
        "payload": { "session_id": "wsp_wrong", "input": { "kind": "text", "text": "x" } }
    }"#;
    assert!(CommandEnvelope::from_json_str(bad_session).is_err());
}

#[test]
fn event_kind_validation() {
    let mut value: serde_json::Value =
        serde_json::from_str(&example("event-envelope.valid.json")).unwrap();
    value["kind"] = serde_json::json!("Tool.Call");
    assert!(EventEnvelope::from_json_str(&serde_json::to_string(&value).unwrap()).is_err());
    value["kind"] = serde_json::json!("tool");
    assert!(EventEnvelope::from_json_str(&serde_json::to_string(&value).unwrap()).is_err());

    let mut bad_sequence: serde_json::Value =
        serde_json::from_str(&example("event-envelope.valid.json")).unwrap();
    bad_sequence["sequence"] = serde_json::json!(0);
    assert!(EventEnvelope::from_json_str(&serde_json::to_string(&bad_sequence).unwrap()).is_err());
}

#[test]
fn causation_id_is_typed_and_validated() {
    // `causation_id` là `Option<String>` trước đây: mọi chuỗi tùy ý đều lọt qua
    // ngay cạnh `correlation_id` đã typed. Giờ newtype tự validate lúc deserialize.
    let base: serde_json::Value =
        serde_json::from_str(&example("command-envelope.valid.json")).unwrap();

    for bad in [
        "",
        "not-an-id",
        "cmd_",                  // body rỗng
        "wrong-prefix-1",        // sai prefix
        "cmd_has space",         // ký tự ngoài alphabet
        "cmd_01J8Z5C9K2/../etc", // ký tự path
    ] {
        let mut value = base.clone();
        value["causation_id"] = serde_json::json!(bad);
        let raw = serde_json::to_string(&value).unwrap();
        assert!(
            CommandEnvelope::from_json_str(&raw).is_err(),
            "causation_id {bad:?} phải bị từ chối"
        );
    }

    // Giá trị hợp lệ vẫn phải qua, và roundtrip giữ nguyên.
    let mut good = base.clone();
    good["causation_id"] = serde_json::json!("cmd_01J8Z5C9K2");
    let parsed = CommandEnvelope::from_json_str(&serde_json::to_string(&good).unwrap())
        .expect("ID hợp lệ phải qua");
    assert_eq!(
        parsed.causation_id.as_ref().map(|c| c.as_str()),
        Some("cmd_01J8Z5C9K2")
    );
    let reparsed =
        CommandEnvelope::from_json_str(&parsed.to_json_string_pretty().unwrap()).unwrap();
    assert_eq!(parsed, reparsed);

    // `null` vẫn hợp lệ (field optional).
    let mut none = base.clone();
    none["causation_id"] = serde_json::Value::Null;
    assert!(CommandEnvelope::from_json_str(&serde_json::to_string(&none).unwrap()).is_ok());
}

#[test]
fn contract_errors_never_contain_secret_material() {
    // Guard rail used by LOG-005: contract errors carry no payload content.
    let raw = format!(
        r#"{{
            "command_id": "cmd_1",
            "kind": "session.create",
            "schema_version": 1,
            "correlation_id": "corr_1",
            "idempotency_key": "{SMOKE_SECRET}",
            "principal": {{ "principal_id": "prn_dev", "kind": "local_user" }},
            "payload": {{}}
        }}"#
    );
    let err = CommandEnvelope::from_json_str(&raw).unwrap_err();
    assert!(!err.to_string().contains(SMOKE_SECRET));
}
