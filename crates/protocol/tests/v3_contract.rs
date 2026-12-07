//! TC-M1-020 · protocol v3 fixtures must pass the generated schema and serde.

use std::fs;

use jsonschema::Validator;
use serde_json::{Value, json};
use windagent_protocol::v3::*;

const SCHEMA: &str = include_str!("../schema/protocol.v3.schema.json");

#[derive(Debug, Clone, Copy)]
enum FixtureKind {
    InitializeParams,
    InitializeResult,
    SessionPromptParams,
    SessionLoadParams,
    ChangesetGetResult,
    SettingsUpdateParams,
    SessionUpdateNotification,
    WorkspaceUpdateNotification,
    HostUpdateNotification,
    RpcError,
}

impl FixtureKind {
    fn from_file_name(name: &str) -> Self {
        if name.starts_with("initialize.params.") {
            Self::InitializeParams
        } else if name.starts_with("initialize.result.") {
            Self::InitializeResult
        } else if name.starts_with("session.prompt.") {
            Self::SessionPromptParams
        } else if name.starts_with("session.load.") {
            Self::SessionLoadParams
        } else if name.starts_with("changeset.get.") {
            Self::ChangesetGetResult
        } else if name.starts_with("settings.update.") {
            Self::SettingsUpdateParams
        } else if name.starts_with("session.update.") {
            Self::SessionUpdateNotification
        } else if name.starts_with("workspace.update.") {
            Self::WorkspaceUpdateNotification
        } else if name.starts_with("host.update.") {
            Self::HostUpdateNotification
        } else if name.starts_with("error.") {
            Self::RpcError
        } else {
            panic!("unknown fixture kind: {name}")
        }
    }

    fn definition(self) -> &'static str {
        match self {
            Self::InitializeParams => "InitializeParams",
            Self::InitializeResult => "InitializeResult",
            Self::SessionPromptParams => "SessionPromptParams",
            Self::SessionLoadParams => "SessionLoadParams",
            Self::ChangesetGetResult => "ChangesetGetResult",
            Self::SettingsUpdateParams => "SettingsUpdateParams",
            Self::SessionUpdateNotification => "SessionUpdateNotification",
            Self::WorkspaceUpdateNotification => "WorkspaceUpdateNotification",
            Self::HostUpdateNotification => "HostUpdateNotification",
            Self::RpcError => "RpcError",
        }
    }

    fn deserializes(self, value: Value) -> Result<(), serde_json::Error> {
        match self {
            Self::InitializeParams => serde_json::from_value::<InitializeParams>(value).map(drop),
            Self::InitializeResult => serde_json::from_value::<InitializeResult>(value).map(drop),
            Self::SessionPromptParams => {
                serde_json::from_value::<SessionPromptParams>(value).map(drop)
            }
            Self::SessionLoadParams => serde_json::from_value::<SessionLoadParams>(value).map(drop),
            Self::ChangesetGetResult => {
                serde_json::from_value::<ChangesetGetResult>(value).map(drop)
            }
            Self::SettingsUpdateParams => {
                serde_json::from_value::<SettingsUpdateParams>(value).map(drop)
            }
            Self::SessionUpdateNotification => {
                serde_json::from_value::<SessionUpdateNotification>(value).map(drop)
            }
            Self::WorkspaceUpdateNotification => {
                serde_json::from_value::<WorkspaceUpdateNotification>(value).map(drop)
            }
            Self::HostUpdateNotification => {
                serde_json::from_value::<HostUpdateNotification>(value).map(drop)
            }
            Self::RpcError => serde_json::from_value::<RpcError>(value).map(drop),
        }
    }
}

fn validator(definition: &str) -> Validator {
    let mut schema: Value = serde_json::from_str(SCHEMA).expect("generated schema is JSON");
    schema
        .as_object_mut()
        .expect("schema root is an object")
        .insert(
            "$ref".to_string(),
            Value::String(format!("#/$defs/{definition}")),
        );
    jsonschema::validator_for(&schema).expect("generated schema compiles")
}

fn fixtures(directory: &str) -> Vec<(String, Value)> {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(directory);
    let mut paths: Vec<_> = fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("read {}: {error}", directory.display()))
        .map(|entry| entry.expect("readable directory entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    paths.sort();

    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .expect("fixture has a file name")
                .to_string_lossy()
                .into_owned();
            let raw = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
            let value = serde_json::from_str(&raw)
                .unwrap_or_else(|error| panic!("parse {}: {error}", path.display()));
            (name, value)
        })
        .collect()
}

#[test]
fn good_fixtures_validate_against_schema_and_deserialize() {
    let good = fixtures("tests/fixtures/v3/good");
    assert_eq!(good.len(), 28, "expected 28 good fixtures");

    let mut session_updates = 0;
    for (name, value) in good {
        let kind = FixtureKind::from_file_name(&name);
        let validator = validator(kind.definition());
        let errors: Vec<String> = validator
            .iter_errors(&value)
            .map(|error| error.to_string())
            .collect();
        assert!(errors.is_empty(), "{name} should be valid, got {errors:?}");
        kind.deserializes(value.clone())
            .unwrap_or_else(|error| panic!("{name} should deserialize, got {error}"));
        if name.starts_with("session.update.") {
            session_updates += 1;
        }
    }
    assert_eq!(session_updates, 19, "one fixture per SessionUpdate variant");
}

#[test]
fn bad_fixtures_are_rejected_by_schema_and_serde() {
    let bad = fixtures("tests/fixtures/v3/bad");
    assert_eq!(bad.len(), 5, "expected 5 bad fixtures");

    for (name, value) in bad {
        let kind = FixtureKind::from_file_name(&name);
        let validator = validator(kind.definition());
        assert!(
            !validator.is_valid(&value),
            "{name} should be rejected by the schema"
        );
        assert!(
            kind.deserializes(value).is_err(),
            "{name} should be rejected by serde"
        );
    }
}

#[test]
fn every_session_update_variant_round_trips_through_serde() {
    let mut variants = std::collections::HashSet::new();

    for (name, value) in fixtures("tests/fixtures/v3/good") {
        if !name.starts_with("session.update.") {
            continue;
        }
        let notification: SessionUpdateNotification = serde_json::from_value(value)
            .unwrap_or_else(|error| panic!("{name} should deserialize, got {error}"));
        let encoded = serde_json::to_value(&notification).expect("notification serializes");
        let decoded: SessionUpdateNotification =
            serde_json::from_value(encoded.clone()).expect("round-trip input deserializes");
        assert_eq!(decoded, notification, "{name} should round-trip");
        variants.insert(std::mem::discriminant(&notification.update));
    }

    assert_eq!(variants.len(), 19);
}

#[test]
fn schema_metadata_and_safe_integer_limit_are_present() {
    let schema: Value = serde_json::from_str(SCHEMA).expect("generated schema is JSON");
    assert_eq!(
        schema["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    assert_eq!(schema["x-protocol-version"], 3);
    assert_eq!(
        schema["$defs"]["SafeU64"]["maximum"],
        json!(9_007_199_254_740_991u64)
    );
    for definition in [
        "InitializeParams",
        "InitializeResult",
        "SessionUpdateNotification",
        "WorkspaceUpdateNotification",
        "HostUpdateNotification",
        "ErrorCode",
        "RpcError",
    ] {
        assert!(
            schema["$defs"][definition].is_object(),
            "missing definition {definition}"
        );
    }
}
