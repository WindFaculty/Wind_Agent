//! P11 compatibility bridge evidence: the dissolved contract surface is still
//! reachable through the legacy paths, and the bridge carries no owner logic.

use std::fs;
use std::path::PathBuf;

use wind_contracts::{
    CommandEnvelope, CommandReceipt, ContractError, EventEnvelope, IdKind, IdSource, SCHEMA_VERSION,
};

fn example(name: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    fs::read_to_string(root.join("schemas").join("examples").join(name)).unwrap()
}

#[test]
fn legacy_root_api_still_parses_golden_fixtures() {
    let command = CommandEnvelope::from_json_str(&example("command-envelope.valid.json"))
        .expect("command parses through the bridge");
    assert!(command.to_json_string().is_ok());

    let event = EventEnvelope::from_json_str(&example("event-envelope.valid.json"))
        .expect("event parses through the bridge");
    assert!(event.to_json_string().is_ok());

    let receipt = CommandReceipt::from_json_str(&example("command-receipt.valid.json"))
        .expect("receipt parses through the bridge");
    assert_eq!(receipt.committed_version, 13);

    assert_eq!(SCHEMA_VERSION, 1);
}

#[test]
fn legacy_module_paths_resolve_to_owners() {
    // These are the module paths existing callers still import.
    let cancel = wind_contracts::model::CancelToken::new();
    assert!(!cancel.is_cancelled());
    let outcome: wind_contracts::policy::PolicyOutcome =
        wind_contracts::policy::PolicyOutcome::Allow;
    assert_eq!(outcome.as_str(), "ALLOW");
    let hash: fn(&serde_json::Value) -> Result<String, ContractError> =
        wind_contracts::tool::arguments_hash;
    assert!(hash(&serde_json::json!({"path": "a"})).is_ok());
    assert_eq!(
        wind_contracts::dto::ChatRole::User,
        wind_contracts::dto::ChatRole::User
    );
}

#[test]
fn kernel_ports_and_schema_are_reachable() {
    fn _assert_id_source(_: &dyn IdSource) {}
    let _ = IdKind::Session;
    let generated = wind_contracts::schema::generate_all();
    assert_eq!(generated.len(), 6, "protocol + model schema artifacts");
}
