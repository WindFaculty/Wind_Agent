//! G01-05 observability tests (LOG-001..005).
//!
//! The capture subscriber is installed once per test binary; each test filters
//! by a unique correlation id so parallel execution stays deterministic.

use tracing::Level;
use wind_platform::observability::{
    in_correlation_scope, install_capture, log_component_event, register_secret, Secret,
};

const SECRET_003: &str = "sk-test-secret-value";
const SECRET_004: &str = "sk-debug-secret-value";
const SECRET_005: &str = "ghp_wrapped-secret-value";

#[test]
fn log_001_structured_output_is_parseable() {
    let capture = install_capture(Level::TRACE);
    let correlation = "corr_L001_structured_output";
    in_correlation_scope(correlation, || {
        log_component_event("wind-app", "bootstrap.completed", "bootstrap");
    });

    let events = capture.json_events_matching(correlation);
    assert!(!events.is_empty(), "no structured event captured");
    let event = &events[0];
    assert!(event.get("timestamp").is_some(), "missing timestamp");
    assert!(event.get("level").is_some(), "missing level");
    let raw = serde_json::to_string(event).unwrap();
    assert!(raw.contains("wind-app"), "missing component: {raw}");
    assert!(raw.contains("bootstrap"), "missing event/operation: {raw}");
    assert!(raw.contains(correlation), "missing correlation: {raw}");
}

#[test]
fn log_002_correlation_is_preserved_across_components() {
    let capture = install_capture(Level::TRACE);
    let correlation = "corr_L002_propagation";
    in_correlation_scope(correlation, || {
        for component in ["wind-cli", "wind-app", "wind-config", "wind-observability"] {
            log_component_event(component, "bootstrap.step", "bootstrap");
        }
    });

    let lines = capture.lines_matching(correlation);
    assert!(
        lines.len() >= 4,
        "expected at least 4 correlated records, got {}",
        lines.len()
    );
    for component in ["wind-cli", "wind-app", "wind-config", "wind-observability"] {
        assert!(
            lines.iter().any(|line| line.contains(component)),
            "component {component} not correlated"
        );
    }
}

#[test]
fn log_003_raw_secret_never_appears_in_logs() {
    let capture = install_capture(Level::TRACE);
    register_secret(SECRET_003);
    let correlation = "corr_L003_redaction";
    in_correlation_scope(correlation, || {
        tracing::error!(
            component = "wind-model-gateway",
            event = "provider.request.failed",
            authorization = %format!("Bearer {SECRET_003}"),
            "provider authorization failed"
        );
    });

    let text = capture.text();
    assert!(
        !text.contains(SECRET_003),
        "raw secret leaked into logs: {text}"
    );
}

#[test]
fn log_004_debug_mode_still_redacts() {
    let capture = install_capture(Level::TRACE);
    register_secret(SECRET_004);
    let correlation = "corr_L004_debug";
    in_correlation_scope(correlation, || {
        let typed = Secret::from_sensitive(SECRET_004);
        tracing::debug!(
            component = "wind-app",
            event = "debug.dump",
            token = ?typed,
            raw = %format!("api_key={SECRET_004}"),
            "debug dump"
        );
    });

    let text = capture.text();
    assert!(
        !text.contains(SECRET_004),
        "raw secret leaked in debug mode: {text}"
    );
    assert!(
        text.contains("[REDACTED]"),
        "typed secret must render redacted"
    );
}

#[test]
fn log_005_wrapped_error_is_redacted() {
    let capture = install_capture(Level::TRACE);
    register_secret(SECRET_005);
    let correlation = "corr_L005_wrapped_error";
    let wrapped = format!("transport failure while sending credential {SECRET_005}");
    in_correlation_scope(correlation, || {
        tracing::error!(
            component = "wind-observability",
            event = "error.wrapped",
            error = %wrapped,
            "wrapped error surfaced"
        );
    });

    let text = capture.text();
    assert!(
        !text.contains(SECRET_005),
        "secret inside wrapped error leaked: {text}"
    );
}

#[test]
fn redact_json_handles_nested_structures() {
    let value = serde_json::json!({
        "authorization": format!("Bearer {SECRET_005}"),
        "nested": {"token": SECRET_005, "safe": "public"}
    });
    let redacted =
        serde_json::to_string(&wind_platform::observability::redact_value(&value)).unwrap();
    assert!(!redacted.contains(SECRET_005));
    assert!(redacted.contains("public"));
    assert!(redacted.contains("[REDACTED]"));
}

#[test]
fn log_text_format_is_also_redacted() {
    // Text formatting shares the same redacting writer; exercise it through the
    // low-level path without touching the global subscriber.
    register_secret(SECRET_003);
    let mut output = Vec::new();
    {
        use std::io::Write;
        let mut writer = wind_platform::observability::logging::RedactingWriter::new(&mut output);
        writer
            .write_all(format!("token={SECRET_003}\n").as_bytes())
            .unwrap();
        writer.flush().unwrap();
    }
    let text = String::from_utf8(output).unwrap();
    assert!(!text.contains(SECRET_003));
    assert!(text.contains("[REDACTED]"));
}
