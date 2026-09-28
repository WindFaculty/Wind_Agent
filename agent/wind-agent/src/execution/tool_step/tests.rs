//! Unit tests for the tool step's pure argument handling.
//!
//! This file exists because the mutation gate and the anti-hallucination
//! decisions in the parent all hang off these two functions, and the parent
//! had no unit test of its own — only the slow `wind-runtime` e2e suites.

use super::*;
use wind_kernel::WorkspaceId;

struct StubWorkspace;

impl WorkspaceContext for StubWorkspace {
    fn workspace_id(&self) -> &WorkspaceId {
        // A leaked id keeps the stub a zero-sized type; the trait asks for a
        // borrow, not ownership.
        Box::leak(Box::new(
            WorkspaceId::new("wsp_stub").expect("stub workspace id is valid"),
        ))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn call(arguments_json: &str) -> ModelToolCall {
    ModelToolCall {
        call_id: "tl_call_1".to_string(),
        request_id: "mreq_1".to_string(),
        turn_id: TurnId::new("trn_1").expect("valid turn id"),
        provider_call_id: Some("call_1".to_string()),
        tool_name: "read_file".to_string(),
        arguments_json: arguments_json.to_string(),
        status: "validated".to_string(),
        created_at: wind_kernel::Timestamp::from_unix_seconds(0).unwrap(),
    }
}

fn runtime_code(error: &AgentError) -> ErrorCode {
    match error {
        AgentError::Runtime(error) => error.code,
        other => panic!("expected a runtime error, got {other:?}"),
    }
}

#[test]
fn valid_tool_arguments_parse_to_their_json() {
    let parsed =
        parse_arguments(&call(r#"{"path":"src/main.rs"}"#)).expect("valid arguments must parse");
    assert_eq!(parsed["path"], json!("src/main.rs"));
}

/// A model that emits broken JSON produced a *provider* problem. Reporting it
/// as `StorageError` under the text "database integrity check failed" sends an
/// operator paging the database team for a bug in the prompt, or in the
/// provider's decoder.
#[test]
fn malformed_tool_arguments_are_not_reported_as_a_database_failure() {
    let error = parse_arguments(&call("{not json")).expect_err("broken JSON must not parse");
    assert_eq!(
        runtime_code(&error),
        ErrorCode::ProviderMalformedStream,
        "unparseable tool arguments come from the provider, not from storage"
    );
    assert!(
        !error
            .message_safe()
            .contains("database integrity check failed"),
        "the message must not blame the database: {}",
        error.message_safe()
    );
}

/// The same misattribution one function down: a tool call id the provider
/// invented without the `tl_` prefix is not a corrupt row on disk.
#[test]
fn a_malformed_tool_call_id_is_not_reported_as_a_database_failure() {
    let mut row = call("{}");
    row.call_id = "not-a-tool-call-id".to_string();
    let error = canonical_call(
        &TurnId::new("trn_1").unwrap(),
        &StubWorkspace,
        &row,
        json!({}),
    )
    .expect_err("a call id without the tl_ prefix must be rejected");
    assert_eq!(
        runtime_code(&error),
        ErrorCode::ProviderMalformedStream,
        "a malformed tool call id comes from the provider, not from storage"
    );
}

/// The paths a mutation call touches drive the P21.2 anti-hallucination gate,
/// so a path that never reaches the gate is a mutation that was never checked.
#[test]
fn mutation_paths_normalize_separators_and_collapse_duplicates() {
    let arguments = json!({
        "path": ".\\src\\lib.rs",
        "edits": [
            {"path": "src/lib.rs"},
            {"path": "src\\main.rs"},
            {"path": "  "},
        ]
    });
    assert_eq!(
        mutation_paths(&arguments),
        vec!["src/lib.rs".to_string(), "src/main.rs".to_string()],
        "separators must normalize, `./` must go, and duplicates must collapse"
    );
}

#[test]
fn a_call_naming_no_path_has_no_mutation_paths() {
    assert!(mutation_paths(&json!({"symbol": "main"})).is_empty());
}
