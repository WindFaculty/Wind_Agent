//! CONTRACT-004 (payload half): an empty `payload` is the one envelope shape
//! that serialization accepts and the contract rejects.
//!
//! `schemas/command-envelope.schema.json` declares `payload` as
//! `{ "type": "object", "minProperties": 1 }`, and `CommandEnvelope::validate`
//! mirrors that at `src/command.rs:196-201`. The struct does not: `payload` is
//! a bare `Map<String, Value>`, so plain `serde_json::from_str` happily builds
//! a value the schema forbids. That gap is safe today only because every
//! production read goes through `from_json_str`/`validate`.
//!
//! Both halves are pinned below. The first test locks the rule; the second
//! locks the seam, so a future caller that reaches for `serde_json::from_str`
//! directly reads this comment instead of inheriting a silent hole.
//!
//! `payload_validation_is_strict` in `contracts.rs` covers the *populated*
//! payload rules (missing field, bad enum, unknown field, wrong ID prefix).
//! `minProperties` is the one rule it does not touch, which is why it is here.

use wind_kernel::{CommandId, CorrelationId, PrincipalId};
use wind_protocol::{CommandEnvelope, CommandKind, Principal, PrincipalKindValue, SchemaVersion};

/// The envelope the original probe started from: `session.create` with no
/// payload at all. Every other required field is present and well-formed, so
/// `payload` stays the single variable.
fn empty_payload_json() -> String {
    serde_json::json!({
        "command_id": "cmd_1",
        "kind": "session.create",
        "schema_version": SchemaVersion::CURRENT.get(),
        "correlation_id": "corr_1",
        "idempotency_key": "idem_1",
        "principal": { "principal_id": "prn_dev", "kind": "local_user" },
        "payload": {},
    })
    .to_string()
}

#[test]
fn empty_payload_is_rejected_by_the_contract() {
    let err = CommandEnvelope::from_json_str(&empty_payload_json())
        .expect_err("minProperties: 1 must reject an empty payload");
    assert_eq!(
        err.to_string(),
        "invalid payload for session.create: payload must not be empty",
        "the error must name the offending field, not just fail"
    );
}

#[test]
fn empty_payload_reaches_validate_even_after_a_bare_deserialize() {
    // The seam, stated as a test: `serde` alone will not catch this. A caller
    // that skips `from_json_str` gets an envelope the schema rejects, and the
    // only thing standing between it and the wire is `.validate()`.
    let envelope: CommandEnvelope = serde_json::from_str(&empty_payload_json())
        .expect("bare deserialize does not enforce minProperties");
    let err = envelope
        .validate()
        .expect_err("validate() must still reject an empty payload");
    assert!(err.to_string().contains("payload must not be empty"));
}

#[test]
fn populated_envelope_round_trips_without_drift() {
    let raw = serde_json::json!({
        "command_id": "cmd_01J8Z5C9K2",
        "kind": "session.create",
        "schema_version": SchemaVersion::CURRENT.get(),
        "correlation_id": "corr_01J8Z5C9K2",
        "idempotency_key": "idem_1",
        "principal": { "principal_id": "prn_dev", "kind": "local_user" },
        "payload": { "workspace_id": "wsp_01J8Z5C9K2", "mode": "new" },
    })
    .to_string();

    let envelope = CommandEnvelope::from_json_str(&raw).expect("valid envelope");
    let round_tripped = CommandEnvelope::from_json_str(&envelope.to_json_string().unwrap())
        .expect("re-parsed envelope");

    assert_eq!(
        envelope, round_tripped,
        "a round trip must preserve the envelope exactly"
    );

    // Byte-stability, not byte-equality with a hand-written literal: `json!`
    // builds a sorted `Map` while the struct serializes in declaration order,
    // and the schema pins neither. What must hold is that serializing a parsed
    // envelope is a fixed point -- otherwise the wire form drifts on every hop.
    let once = envelope.to_json_string().unwrap();
    let twice = round_tripped.to_json_string().unwrap();
    assert_eq!(
        once, twice,
        "serialization must be a fixed point after one round trip"
    );
}

#[test]
fn probe_envelope_is_constructible_in_rust_too() {
    // The probe built its envelope from typed Rust fields rather than JSON.
    // That path bypasses `deny_unknown_fields` and the payload spec entirely,
    // so keep it covered: the typed constructor and the JSON parser must agree
    // on which envelopes are legal.
    let envelope = CommandEnvelope {
        command_id: CommandId::new("cmd_01J8Z5C9K2").unwrap(),
        kind: CommandKind::SessionCreate,
        schema_version: SchemaVersion::CURRENT,
        correlation_id: CorrelationId::new("corr_01J8Z5C9K2").unwrap(),
        causation_id: None,
        idempotency_key: wind_protocol::IdempotencyKey::new("idem_1").unwrap(),
        expected_version: None,
        principal: Principal {
            principal_id: PrincipalId::new("prn_dev").unwrap(),
            kind: PrincipalKindValue::LocalUser,
        },
        payload: serde_json::Map::new(),
    };

    assert!(envelope.validate().is_err());
    assert!(envelope.to_json_string_pretty().is_ok());
}
