//! Progress vocabulary for router-backed requests (ADR-017 Phase 6).
//!
//! The router client turns observable request status into a small, secret-free
//! progress stream so a CLI can explain *why* it is waiting without ever seeing
//! a credential or raw reasoning content. A progress event carries only the
//! catalog model id, the provider id (already public metadata) and, for a
//! cooldown, the remaining wait in milliseconds.
//!
//! The router service never transports these events on the model SSE channel:
//! the canonical `ModelStreamEvent` vocabulary stays untouched (ADR-017 §3.5),
//! and progress is derived client-side from `GET /v1/model-requests/{id}`.

use crate::protocol::RequestState;

/// One user-visible progress observation for a logical request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterProgress {
    /// A physical attempt is (starting to be) dispatched to `provider_id`.
    Calling {
        model_id: String,
        provider_id: Option<String>,
    },
    /// A key hit its rate limit; the router is moving to another key.
    SwitchingKey {
        model_id: String,
        provider_id: Option<String>,
    },
    /// Every eligible key is cooling down; the router waits before retrying.
    CoolingDown {
        model_id: String,
        retry_after_ms: Option<u64>,
    },
    /// The first meaningful model chunk arrived (content/reasoning/tool).
    Receiving { model_id: String },
    /// The logical request reached a terminal state.
    Completed {
        model_id: String,
        state: RequestState,
    },
}

/// Sink a caller (CLI, diagnostics, tests) implements to observe progress.
///
/// Invocations happen on the client's internal runtime thread; an
/// implementation must be cheap and must not block on the request itself.
pub trait RouterProgressSink: Send + Sync {
    fn on_progress(&self, progress: RouterProgress);

    /// Report the logical request identity without changing the stable
    /// progress vocabulary consumed by existing renderers.
    fn on_request_progress(&self, _request_id: &str, progress: RouterProgress) {
        self.on_progress(progress);
    }
}
