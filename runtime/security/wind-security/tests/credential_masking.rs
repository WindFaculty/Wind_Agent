//! FX02-W2 — credential persistence & masking evidence.
//!
//! Verifies that credential references are preserved while sensitive material
//! is redacted from every formatted/scrubbed output, and that a canary secret
//! never leaks into logs, stdout or structured values.

use std::sync::{Mutex, MutexGuard, OnceLock};

use serde_json::json;
use wind_platform::observability::{
    clear_registered_secrets, redact_text, redact_value, register_secret, Secret, REDACTED,
};

const CANARY: &str = "sk-canary-fx02-secret-key-987654321";
const CREDENTIAL_REF: &str = "secret://openrouter";
const ENV_REF: &str = "env://OPENROUTER_API_KEY";

/// The secret registry is process-wide; serialize tests that mutate it.
fn registry_guard() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn test_canary_secret_scrubbing_and_masking() {
    let _guard = registry_guard();
    clear_registered_secrets();
    register_secret(CANARY);

    let raw_messages = [
        format!("model call failed: api_key={CANARY}"),
        format!(r#"{{"api_key":"{CANARY}"}}"#),
        format!("raw token {CANARY} leaked"),
        format!("error: Authorization: Bearer {CANARY}"),
    ];

    for raw in &raw_messages {
        let sanitized = redact_text(raw);
        assert!(
            !sanitized.contains(CANARY),
            "canary leaked through redact_text: {sanitized}"
        );
        assert!(
            sanitized.contains(REDACTED),
            "expected [REDACTED] marker in sanitized output: {sanitized}"
        );
    }

    // Wrapping in a typed Secret registers the value for scrubber detection.
    clear_registered_secrets();
    let typed = Secret::from_sensitive(CANARY.to_string());
    assert_eq!(typed.expose(), CANARY);
    let sanitized = redact_text(&format!("inline {typed}"));
    assert!(
        !sanitized.contains(CANARY),
        "typed secret leaked: {sanitized}"
    );

    clear_registered_secrets();
}

#[test]
fn test_structured_json_sensitive_keys_redacted() {
    let _guard = registry_guard();
    clear_registered_secrets();

    let value = json!({
        "api_key": "sk-secret-123",
        "credential_ref": CREDENTIAL_REF,
        "token": "tok-secret-456",
        "password": "hunter2",
        "secret": "shhh",
        "nested": { "api_key": "sk-nested-789" }
    });

    let redacted = redact_value(&value);

    assert_eq!(redacted["api_key"], json!(REDACTED));
    assert_eq!(redacted["token"], json!(REDACTED));
    assert_eq!(redacted["password"], json!(REDACTED));
    assert_eq!(redacted["secret"], json!(REDACTED));
    assert_eq!(redacted["nested"]["api_key"], json!(REDACTED));

    // Credential references are not sensitive material and must survive.
    assert_eq!(redacted["credential_ref"], json!(CREDENTIAL_REF));

    let encoded = serde_json::to_string(&redacted).unwrap();
    assert!(!encoded.contains("sk-secret-123"));
    assert!(!encoded.contains("tok-secret-456"));
    assert!(!encoded.contains("hunter2"));
    assert!(!encoded.contains("shhh"));
    assert!(!encoded.contains("sk-nested-789"));

    clear_registered_secrets();
}

#[test]
fn test_typed_secret_debug_display_never_leaks() {
    let _guard = registry_guard();
    clear_registered_secrets();

    let secret = Secret::from_sensitive(CANARY.to_string());

    assert_eq!(format!("{secret:?}"), REDACTED);
    assert_eq!(format!("{secret}"), REDACTED);
    assert!(!format!("{secret:?}").contains(CANARY));
    assert!(!format!("{secret:?}").contains("canary"));
    assert_eq!(secret.expose(), CANARY);

    // A non-registering wrapper still never renders its content.
    let transient = Secret::new("sk-unregistered-value-000");
    assert_eq!(format!("{transient:?}"), REDACTED);
    assert_eq!(format!("{transient}"), REDACTED);
    assert!(!format!("{transient}").contains("sk-unregistered-value-000"));

    clear_registered_secrets();
}

#[test]
fn test_credential_references_preserved_while_embedded_secrets_scrubbed() {
    let _guard = registry_guard();
    clear_registered_secrets();
    register_secret(CANARY);

    let log_line = format!("resolving {CREDENTIAL_REF} with {ENV_REF}; raw value {CANARY} present");
    let sanitized = redact_text(&log_line);

    assert!(
        sanitized.contains(CREDENTIAL_REF),
        "credential reference was destroyed: {sanitized}"
    );
    assert!(
        sanitized.contains(ENV_REF),
        "env reference was destroyed: {sanitized}"
    );
    assert!(
        !sanitized.contains(CANARY),
        "embedded raw secret leaked: {sanitized}"
    );
    assert!(sanitized.contains(REDACTED));

    clear_registered_secrets();
}
