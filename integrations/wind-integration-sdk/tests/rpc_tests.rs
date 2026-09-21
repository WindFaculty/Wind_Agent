//! FX03-W2: child-process RPC framing, correlation identity, capability
//! negotiation and execution-gate invariants, verified through the public
//! `wind-integration-sdk` contract surface only.
//!
//! 1. `test_handshake_compatibility_and_version_negotiation` — a compatible
//!    handshake negotiates, while a protocol/application/capability mismatch or
//!    an unassigned identity returns a typed `HandshakeError`.
//! 2. `test_tool_schema_and_argument_validation` — arguments are validated
//!    against the tool schema: valid objects pass, non-object arguments,
//!    missing required fields, wrong types and unexpected fields are rejected
//!    with a typed error.
//! 3. `test_receipt_determinism_and_effect_status` — a settled invocation
//!    produces a terminal receipt with deterministic serialization and a
//!    bounded output cap, while failed/unknown effects require reconciliation
//!    and drive the effect-class retry matrix.
//! 4. `test_permission_spec_and_resource_requirements` — tools declare and
//!    enforce required permissions and shared/exclusive resource scopes.

use serde_json::json;

use wind_integration_sdk::{
    check_receipt, fixtures, plan_replay, validate_arguments, EffectClass, EffectStatus,
    HandshakeError, HandshakeRequirements, Health, IntegrationError, PermissionSpec, Receipt,
    ReceiptStatus, ResourceRequirement, ResourceScope, SafeDiagnostics, ToolCatalog,
    PROTOCOL_VERSION,
};

#[test]
fn test_handshake_compatibility_and_version_negotiation() {
    let handshake =
        fixtures::healthy_handshake("browser", &["browser.observe", "browser.navigate"]);
    let requirements = HandshakeRequirements::new(PROTOCOL_VERSION)
        .requiring_operations(&["browser.observe"])
        .with_application_version("fixture-1");

    handshake
        .negotiate(&requirements)
        .expect("a compatible handshake negotiates");
    assert!(handshake.supports_operation("browser.observe"));
    assert!(!handshake.supports_operation("browser.submit"));
    assert_eq!(handshake.protocol_version, PROTOCOL_VERSION);
    assert_eq!(handshake.instance_id, "ins_browser");

    // A protocol-version mismatch is a typed handshake error.
    let mismatched = fixtures::version_mismatch_handshake();
    let error = mismatched
        .negotiate(&HandshakeRequirements::new(PROTOCOL_VERSION))
        .expect_err("a protocol mismatch is rejected");
    match error {
        HandshakeError::VersionMismatch {
            integration,
            expected,
            found,
        } => {
            assert_eq!(integration, "browser");
            assert_eq!(expected, PROTOCOL_VERSION.to_string());
            assert_eq!(found, (PROTOCOL_VERSION + 1).to_string());
        }
        other => panic!("expected VersionMismatch, got {other:?}"),
    }

    // An application-version mismatch is typed as UnsupportedApplication.
    let app_requirements =
        HandshakeRequirements::new(PROTOCOL_VERSION).with_application_version("fixture-2");
    let error = handshake
        .negotiate(&app_requirements)
        .expect_err("an application mismatch is rejected");
    match error {
        HandshakeError::UnsupportedApplication {
            integration,
            supported,
            found,
        } => {
            assert_eq!(integration, "browser");
            assert_eq!(supported, "fixture-2");
            assert_eq!(found, "fixture-1");
        }
        other => panic!("expected UnsupportedApplication, got {other:?}"),
    }

    // A capability the integration does not advertise is typed as well.
    let unsupported =
        HandshakeRequirements::new(PROTOCOL_VERSION).requiring_operations(&["browser.submit"]);
    assert!(matches!(
        handshake.negotiate(&unsupported),
        Err(HandshakeError::UnsupportedOperation { .. })
    ));

    // The runtime-assigned identity must be present before dispatch.
    let mut unassigned = handshake.clone();
    unassigned.instance_id = String::new();
    assert!(matches!(
        unassigned.negotiate(&HandshakeRequirements::new(PROTOCOL_VERSION)),
        Err(HandshakeError::InvalidManifest { .. })
    ));

    // An unavailable integration is rejected by the capability gate.
    let mut unavailable = handshake.clone();
    unavailable.health = Health::Unavailable;
    assert!(matches!(
        unavailable.negotiate(&HandshakeRequirements::new(PROTOCOL_VERSION)),
        Err(HandshakeError::HandshakeRejected { .. })
    ));
}

#[test]
fn test_tool_schema_and_argument_validation() {
    let tool = fixtures::idempotent_tool();
    assert!(tool.validate().is_ok());
    assert_eq!(tool.qualified_id(), "desktop.edit_field@1");

    let valid = json!({
        "request_id": "req_1",
        "control": "title",
        "value": "hello",
    });
    tool.validate_arguments(&valid)
        .expect("valid arguments pass schema validation");
    assert_eq!(tool.idempotency_key(&valid), Some("req_1"));

    // Non-object arguments are rejected with a typed error.
    let error = tool
        .validate_arguments(&json!([1, 2, 3]))
        .expect_err("non-object arguments are rejected");
    assert!(matches!(error, IntegrationError::InvalidArguments { .. }));

    // A missing required field is rejected.
    assert!(matches!(
        tool.validate_arguments(&json!({"control": "title", "value": "x"})),
        Err(IntegrationError::InvalidArguments { .. })
    ));

    // A wrong primitive type is rejected.
    assert!(matches!(
        tool.validate_arguments(&json!({"request_id": 7, "control": "title", "value": "x"})),
        Err(IntegrationError::InvalidArguments { .. })
    ));

    // An unexpected field is rejected because additionalProperties is false.
    assert!(matches!(
        tool.validate_arguments(&json!({
            "request_id": "req_1",
            "control": "title",
            "value": "x",
            "bogus": true,
        })),
        Err(IntegrationError::InvalidArguments { .. })
    ));

    // The declared idempotency key must be present and non-empty.
    assert!(tool
        .validate_arguments(&json!({"request_id": "  ", "control": "title", "value": "x"}))
        .is_err());
    assert!(tool
        .validate_arguments(&json!({"request_id": "", "control": "title", "value": "x"}))
        .is_err());

    // The schema validator itself agrees with the tool contract.
    let schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["url"],
        "properties": {"url": {"type": "string"}},
    });
    assert!(validate_arguments("demo", &schema, &json!({"url": "https://x"})).is_ok());
    assert!(validate_arguments("demo", &schema, &json!([1, 2])).is_err());

    // A malformed manifest never reaches the catalog.
    assert!(matches!(
        fixtures::invalid_tool().validate(),
        Err(IntegrationError::InvalidManifest { .. })
    ));
    assert!(matches!(
        fixtures::invalid_idempotent_tool().validate(),
        Err(IntegrationError::InvalidManifest { .. })
    ));
}

#[test]
fn test_receipt_determinism_and_effect_status() {
    let receipt = fixtures::succeeded_receipt("op_1");
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(receipt.effect_status, EffectStatus::Committed);
    assert!(receipt.is_terminal());
    assert!(!receipt.needs_reconcile());

    // Deterministic serialization: identical bytes per invocation and a
    // lossless round-trip.
    let first = serde_json::to_string(&receipt).unwrap();
    let second = serde_json::to_string(&receipt).unwrap();
    assert_eq!(first, second, "receipt serialization must be deterministic");
    let roundtrip: Receipt = serde_json::from_str(&first).unwrap();
    assert_eq!(roundtrip, receipt);

    // Correlation and attempt identity are carried verbatim.
    assert!(first.contains("\"operation_id\":\"op_1\""));
    assert!(first.contains("\"attempt_id\":\"op_1_a1\""));
    assert!(first.contains("\"status\":\"SUCCEEDED\""));
    assert!(first.contains("\"effect_status\":\"COMMITTED\""));

    // A settled success passes the shared receipt conformance check.
    assert!(check_receipt(&receipt).is_empty());

    // Output size capping: an oversized diagnostics summary is flagged.
    let mut oversized = receipt.clone();
    oversized.diagnostics = SafeDiagnostics::new("x".repeat(4_097));
    assert!(check_receipt(&oversized)
        .iter()
        .any(|issue| issue.check == "receipt.diagnostics"));

    // An unknown effect is not settled and must reconcile before any retry.
    let mut unknown = receipt.clone();
    unknown.status = ReceiptStatus::OutcomeUnknown;
    unknown.effect_status = EffectStatus::Unknown;
    assert!(!unknown.is_terminal());
    assert!(unknown.needs_reconcile());
    assert!(
        check_receipt(&unknown).is_empty(),
        "the external operation id is present for reconcile"
    );

    // A reconcile-required receipt without the external id is a contract breach.
    let mut reconcile = receipt.clone();
    reconcile.status = ReceiptStatus::ReconcileRequired;
    reconcile.effect_status = EffectStatus::Unknown;
    reconcile.external_operation_id = None;
    assert!(reconcile.needs_reconcile());
    assert!(check_receipt(&reconcile)
        .iter()
        .any(|issue| issue.check == "receipt.reconcile"));

    // Failure classification drives the effect-class replay matrix.
    let read_retry = plan_replay(EffectClass::ReadOnly, 1, 3, false, false);
    assert!(read_retry.allow_retry);
    let read_exhausted = plan_replay(EffectClass::ReadOnly, 3, 3, false, false);
    assert!(!read_exhausted.allow_retry);

    let idempotent = plan_replay(EffectClass::IdempotentWrite, 0, 3, true, false);
    assert!(idempotent.allow_retry && idempotent.reuse_idempotency_key);
    let missing_key = plan_replay(EffectClass::IdempotentWrite, 0, 3, false, false);
    assert!(!missing_key.allow_retry);

    let irreversible = plan_replay(EffectClass::NonReversibleUnknown, 0, 3, false, false);
    assert!(!irreversible.allow_retry && irreversible.requires_reconcile);

    let long_running = plan_replay(EffectClass::LongRunning, 0, 3, false, false);
    assert!(long_running.keep_occupancy && !long_running.allow_retry);
}

#[test]
fn test_permission_spec_and_resource_requirements() {
    // Permission specs declare exactly what a tool may exercise.
    let read_permissions = PermissionSpec::new(&["browser.read"]);
    assert!(read_permissions.allows("browser.read"));
    assert!(!read_permissions.allows("desktop.input"));
    assert!(!read_permissions.untrusted_input);

    let write_permissions = PermissionSpec::new(&["desktop.input"]);
    assert!(write_permissions.allows("desktop.input"));
    assert!(!write_permissions.allows("browser.read"));

    // The handshake advertises the same permission vocabulary.
    let handshake = fixtures::healthy_handshake("browser", &["browser.observe"]);
    assert!(handshake.allows("browser.read"));
    assert!(handshake.allows("desktop.input"));
    assert!(!handshake.allows("browser.write"));

    // Resource scopes distinguish shared observation from exclusive control.
    let shared = ResourceRequirement::new("browser_tab", "fixture", ResourceScope::Shared);
    assert_eq!(shared.canonical(), "browser_tab:fixture");
    assert_eq!(shared.scope.as_str(), "SHARED");
    assert!(!shared.optional);
    let optional = shared.clone().optional();
    assert!(optional.optional);

    let exclusive = ResourceRequirement::new("desktop", "fixture-app", ResourceScope::Exclusive);
    assert_eq!(exclusive.canonical(), "desktop:fixture-app");
    assert_eq!(exclusive.scope.as_str(), "EXCLUSIVE");

    // Scope parsing is total and lossless.
    for scope in ResourceScope::ALL {
        assert_eq!(ResourceScope::parse(scope.as_str()), Some(*scope));
    }
    assert_eq!(ResourceScope::parse("shared"), None);

    // The fixtures bind the declared permission to the right resource scope.
    let read_only = fixtures::read_only_tool();
    assert!(read_only.permissions.allows("browser.read"));
    assert_eq!(read_only.resources[0].scope, ResourceScope::Shared);
    assert_eq!(read_only.resources[0].canonical(), "browser_tab:fixture");

    let idempotent = fixtures::idempotent_tool();
    assert!(idempotent.permissions.allows("desktop.input"));
    assert_eq!(idempotent.resources[0].scope, ResourceScope::Exclusive);
    assert_eq!(idempotent.resources[0].canonical(), "desktop:fixture-app");

    // The catalog admits a valid tool once and rejects duplicate bindings.
    let mut catalog = ToolCatalog::new();
    catalog
        .register("browser", "browser", fixtures::read_only_tool())
        .unwrap();
    assert!(matches!(
        catalog.register("browser", "browser", fixtures::read_only_tool()),
        Err(IntegrationError::DuplicateTool { .. })
    ));

    // A tool with an incomplete resource requirement is never catalogued.
    let mut broken_resource = fixtures::read_only_tool();
    broken_resource.version = 2;
    broken_resource.resources = vec![ResourceRequirement::new("", "", ResourceScope::Shared)];
    assert!(matches!(
        broken_resource.validate(),
        Err(IntegrationError::InvalidManifest { .. })
    ));
}
