//! Redacted failure diagnostics for a logical request (ADR-017 Phase 6).
//!
//! A router terminal failure is explained with the full attempt history, but
//! only through *safe* fields: provider/model ids, attempt numbers, timing,
//! canonical error kind and the already-redacted `message_safe`. Credentials,
//! API keys and raw reasoning content never enter an attempt record
//! (ROUTER-03), so this report cannot leak a secret even if it is printed
//! verbatim.

use crate::protocol::RequestStatusResponse;

/// Render a terminal failure with its redacted attempt history.
///
/// ```
/// use wind_router::{format_redacted_attempt_report, RequestStatusResponse};
/// # fn demo(status: &RequestStatusResponse) {
/// if !status.state.is_terminal() {
///     let report = format_redacted_attempt_report(status);
///     assert!(report.is_empty());
/// }
/// # }
/// ```
pub fn format_redacted_attempt_report(status: &RequestStatusResponse) -> String {
    if !status.state.is_terminal() || status.state == crate::protocol::RequestState::Succeeded {
        return String::new();
    }
    let mut out = String::new();
    out.push_str(&format!(
        "request {} state={:?} attempts={} committed={}\n",
        status.request_id, status.state, status.attempts_count, status.committed
    ));
    for attempt in &status.attempts {
        let error = attempt
            .error
            .as_ref()
            .map(|error| format!("{:?}: {}", error.kind, error.message_safe))
            .unwrap_or_else(|| "none".to_string());
        out.push_str(&format!(
            "  attempt #{} provider={} model={} fallback={} committed={} elapsed_ms={} error={}\n",
            attempt.attempt,
            attempt.provider_id,
            attempt.model_id,
            attempt.fallback,
            attempt.committed,
            attempt.elapsed_ms,
            error,
        ));
    }
    if let Some(error) = &status.error {
        out.push_str(&format!(
            "  final: {:?}: {}\n",
            error.kind, error.message_safe
        ));
    }
    if let Some(retry_after_ms) = status
        .error
        .as_ref()
        .and_then(|error| error.retry_after_ms)
    {
        out.push_str(&format!("  retry_after_ms={retry_after_ms}\n"));
    }
    out
}
