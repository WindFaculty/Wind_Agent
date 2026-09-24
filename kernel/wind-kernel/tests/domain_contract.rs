//! G01 domain contract tests (moved from the removed `wind-domain` crate at
//! P13): error taxonomy stability and ID semantics. The schema-version contract
//! lives in `wind-protocol` (`version.rs` unit tests) since P13.

use wind_kernel::{
    AgentId, CommandId, CorrelationId, DomainError, ErrorCategory, ErrorCode, EventId,
    InternalErrorKind, PrincipalId, RepositoryId, RuntimeError, SessionId, TaskAttemptId, TaskId,
    Timestamp, ToolCallId, TurnId, WorkspaceId,
};

const INTERNAL_TO_PUBLIC: &[(&str, ErrorCode)] = &[
    ("command.validation", ErrorCode::InvalidCommand),
    ("state.invalid_transition", ErrorCode::InvalidTransition),
    (
        "idempotency.mismatch",
        ErrorCode::IdempotencyPayloadMismatch,
    ),
    ("workspace.path_escape", ErrorCode::PathOutsideWorkspace),
    ("policy.denied", ErrorCode::PolicyDenied),
    ("approval.expired", ErrorCode::ApprovalExpired),
    ("sandbox.not_enforced", ErrorCode::SandboxUnavailable),
    ("provider.deadline", ErrorCode::ProviderTimeout),
    ("provider.rate_limit", ErrorCode::ProviderRateLimited),
    ("ipc.too_large", ErrorCode::IpcMessageTooLarge),
    ("ipc.version", ErrorCode::IpcVersionMismatch),
    (
        "tool.effect_unknown",
        ErrorCode::EffectUnknownRequiresReconcile,
    ),
    ("storage.io", ErrorCode::StorageError),
    ("cancellation.requested", ErrorCode::Cancelled),
    ("entity.missing", ErrorCode::NotFound),
    ("capability.missing", ErrorCode::CapabilityUnsupported),
];

#[test]
fn internal_mapping_is_deterministic_and_matches_contract() {
    for (kind, expected) in INTERNAL_TO_PUBLIC {
        let mapped = InternalErrorKind::from_kind_str(kind).code();
        assert_eq!(*expected, mapped, "mapping for {kind}");
        assert_eq!(
            InternalErrorKind::from_kind_str(kind).code(),
            mapped,
            "mapping must be deterministic"
        );
    }
    assert_eq!(
        InternalErrorKind::from_kind_str("something.unmapped").code(),
        ErrorCode::Internal
    );
}

#[test]
fn every_code_has_known_category() {
    for code in ErrorCode::ALL {
        let category = code.category();
        assert!(
            ErrorCategory::ALL.contains(&category),
            "{code:?} has invalid category"
        );
        assert_eq!(ErrorCode::from_str(code.as_str()), Some(code));
    }
    // G03 §12 extends the taxonomy with provider authentication, connection,
    // provider-internal and context-overflow codes; P02 adds
    // `WORKSPACE_UNRESOLVED` for a task workspace that durable state cannot
    // resolve (no silent host-root fallback).
    assert_eq!(ErrorCode::ALL.len(), 33);
}

#[test]
fn domain_error_variants_map_to_canonical_codes() {
    let cases: Vec<(DomainError, ErrorCode)> = vec![
        (
            DomainError::Validation {
                field: "x".into(),
                reason: "bad".into(),
            },
            ErrorCode::InvalidCommand,
        ),
        (
            DomainError::NotFound {
                entity: "session".into(),
                id: "ses_x".into(),
            },
            ErrorCode::NotFound,
        ),
        (
            DomainError::Conflict { reason: "x".into() },
            ErrorCode::InvalidTransition,
        ),
        (
            DomainError::Unauthorized { reason: "x".into() },
            ErrorCode::PolicyDenied,
        ),
        (
            DomainError::Forbidden { reason: "x".into() },
            ErrorCode::PolicyDenied,
        ),
        (
            DomainError::Unsupported {
                capability: "x".into(),
            },
            ErrorCode::CapabilityUnsupported,
        ),
        (
            DomainError::Timeout {
                operation: "x".into(),
            },
            ErrorCode::ProviderTimeout,
        ),
        (
            DomainError::Cancelled { reason: "x".into() },
            ErrorCode::Cancelled,
        ),
        (
            DomainError::Storage { reason: "x".into() },
            ErrorCode::StorageError,
        ),
        (
            DomainError::Protocol { reason: "x".into() },
            ErrorCode::ProtocolError,
        ),
        (
            DomainError::Internal { reason: "x".into() },
            ErrorCode::Internal,
        ),
    ];
    for (error, expected) in cases {
        assert_eq!(error.code(), expected, "{error:?}");
        assert_eq!(error.category(), expected.category());
        let runtime = error.to_runtime("corr_test");
        assert_eq!(runtime.code, expected);
        assert_eq!(runtime.correlation_id, "corr_test");
    }
}

#[test]
fn runtime_error_serialization_is_stable_and_rejects_unknown_fields() {
    let err = RuntimeError::new(ErrorCode::ProviderTimeout, "timeout", "corr_1")
        .with_details_safe(serde_json::json!({"attempt": 2}));
    let a = serde_json::to_string(&err).unwrap();
    let b = serde_json::to_string(&err).unwrap();
    assert_eq!(a, b);
    assert!(a.contains("\"code\":\"PROVIDER_TIMEOUT\""));
    assert!(a.contains("\"retryable\":true"));
    let parsed: RuntimeError = serde_json::from_str(&a).unwrap();
    assert_eq!(parsed, err);

    let unknown =
        r#"{"code":"NOT_A_CODE","message_safe":"x","retryable":false,"correlation_id":"c"}"#;
    assert!(serde_json::from_str::<RuntimeError>(unknown).is_err());
    let extra =
        r#"{"code":"INTERNAL","message_safe":"x","retryable":true,"correlation_id":"c","extra":1}"#;
    assert!(serde_json::from_str::<RuntimeError>(extra).is_err());
}

#[test]
fn id_types_do_not_interchange_silently() {
    let session = SessionId::new("ses_01J8Z5C9K2").unwrap();
    assert!(WorkspaceId::new(session.as_str()).is_err());
    assert!(TurnId::new("tsk_01J").is_err());
    assert!(TaskId::new("tatt_01J").is_err());
    assert!(TaskAttemptId::new("tsk_01J").is_err());
    assert!(AgentId::new("arun_01J").is_err());
    assert!(RepositoryId::new("wsp_01J").is_err());
    assert!(PrincipalId::new("prn_dev").is_ok());
    assert!(CommandId::new("cmd_1").is_ok());
    assert!(EventId::new("evt_1").is_ok());
    assert!(ToolCallId::new("tl_1").is_ok());
    assert!(CorrelationId::new("corr_1").is_ok());
}

#[test]
fn parse_validation_rejects_bad_ids() {
    let oversized = format!("ses_{}", "a".repeat(200));
    assert!(SessionId::new(oversized).is_err());
    assert!(SessionId::new("").is_err());
    assert!(SessionId::new("ses_").is_err());
    assert!(SessionId::new("ses_has space").is_err());
    assert!(SessionId::new("evt_1").is_err());
}

#[test]
fn timestamp_contract_examples_roundtrip() {
    for (raw, canonical) in [
        ("2026-09-11T10:00:00Z", "2026-09-11T10:00:00Z"),
        ("2026-09-11T10:00:01Z", "2026-09-11T10:00:01Z"),
        ("2026-09-11T10:00:00.500Z", "2026-09-11T10:00:00.5Z"),
    ] {
        let ts = Timestamp::parse(raw).unwrap();
        assert_eq!(ts.to_rfc3339_utc(), canonical);
        let json = serde_json::to_string(&ts).unwrap();
        let parsed: Timestamp = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, ts);
    }
}
