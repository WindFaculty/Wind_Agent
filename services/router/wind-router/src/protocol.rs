//! Wire protocol for the standalone router service (ADR-017 §3.2).
//!
//! The REST/SSE contract between a Wind client and the router service. The
//! canonical model vocabulary (`ModelRequest` inputs, `ModelStreamEvent`
//! outputs, `ModelResponse` outcomes) is reused verbatim so CLI renderers and
//! crash helpers never learn a second event dialect.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wind_kernel::{SessionId, TurnId};
use wind_model::application::AttemptRecord;
use wind_model::domain::{
    ChatMessage, CommitmentReason, GenerationOptions, ModelRequest, ModelResponse,
    ModelStreamEvent, ProviderError, ProviderOptions, RequestTimeouts, Timestamp, TokenBudget,
    ToolSchema,
};

use crate::timeout::TimeoutDiagnostics;

/// SSE `event:` name for every canonical model stream event.
pub const MODEL_EVENT_NAME: &str = "model_event";

/// Wire API version. Bumped only for a breaking REST/SSE contract change; the
/// client refuses to talk to a service with a different version, and the
/// service rejects a mismatched client header with `426 Upgrade Required`.
pub const API_VERSION: u32 = 1;

/// Request header carrying the client's [`API_VERSION`].
pub const API_VERSION_HEADER: &str = "x-wind-router-api";

/// Service version reported by `GET /v1/meta` and `/health/ready`.
pub fn service_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// `GET /v1/meta` response: version handshake for separately deployed clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaResponse {
    pub api_version: u32,
    pub service_version: String,
    /// Effective policy revision new admissions are pinned to (P02 item 8).
    #[serde(default)]
    pub config_revision: u64,
}

/// Time/attempt/token budget attached to one logical request.
///
/// `time_budget_ms` is the logical request deadline: it starts at acceptance
/// and covers the queue wait, every quota/backoff wait and every physical
/// attempt, and never resets on retry (ROUTER-10). `task_deadline_ms` is the
/// Wind-supplied task deadline from above, which bounds the whole task and is
/// therefore also respected by the router. `attempt_budget` is carried for the
/// Phase 4 wait-based dispatcher and is not consumed yet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestBudget {
    #[serde(default)]
    pub time_budget_ms: Option<u64>,
    /// Task deadline supplied from above; the effective deadline is the earlier
    /// of this and `time_budget_ms`.
    #[serde(default)]
    pub task_deadline_ms: Option<u64>,
    #[serde(default)]
    pub attempt_budget: Option<u32>,
    #[serde(default)]
    pub token_budget: TokenBudget,
}

/// Canonical lifecycle state of one logical request (ADR-017 Phase 2).
///
/// ```text
/// [*] -> Queued -> Running -> Succeeded
///                  Running -> WaitingRetry -> Queued
///                  Running -> RecoveryRequired -> Queued | Failed
/// Queued | WaitingRetry | Running -> Cancelled
/// Queued | WaitingRetry | Running -> Expired
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    Queued,
    Running,
    WaitingRetry,
    RecoveryRequired,
    Succeeded,
    Failed,
    Cancelled,
    Expired,
}

impl RequestState {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            RequestState::Succeeded
                | RequestState::Failed
                | RequestState::Cancelled
                | RequestState::Expired
        )
    }

    /// Stable persistence spelling (independent of the wire `snake_case`).
    pub const fn as_db_str(self) -> &'static str {
        match self {
            RequestState::Queued => "Queued",
            RequestState::Running => "Running",
            RequestState::WaitingRetry => "WaitingRetry",
            RequestState::RecoveryRequired => "RecoveryRequired",
            RequestState::Succeeded => "Succeeded",
            RequestState::Failed => "Failed",
            RequestState::Cancelled => "Cancelled",
            RequestState::Expired => "Expired",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        Some(match raw {
            "Queued" => RequestState::Queued,
            "Running" => RequestState::Running,
            "WaitingRetry" => RequestState::WaitingRetry,
            "RecoveryRequired" => RequestState::RecoveryRequired,
            "Succeeded" => RequestState::Succeeded,
            "Failed" => RequestState::Failed,
            "Cancelled" => RequestState::Cancelled,
            "Expired" => RequestState::Expired,
            _ => return None,
        })
    }
}

/// SQL fragment listing the terminal states (kept beside the enum so a new
/// terminal state cannot be forgotten).
pub const TERMINAL_STATES_SQL: &str = "('Succeeded','Failed','Cancelled','Expired')";

/// `POST /v1/model-requests` body.
///
/// The client supplies both the idempotency key and the payload hash so the
/// service can detect a key collision with a different payload (409) without
/// re-reading a provider payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    pub request_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub idempotency_key: String,
    pub payload_hash: String,
    /// Catalog model id or alias served by the router.
    pub model_id: String,
    /// Routing hint reserved for the Phase 3 credential pool. Phase 1 lets the
    /// backend choose the instance from the catalog.
    #[serde(default)]
    pub provider_id: Option<String>,
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub tools: Vec<ToolSchema>,
    #[serde(default)]
    pub settings: GenerationOptions,
    #[serde(default)]
    pub provider_options: Option<ProviderOptions>,
    #[serde(default)]
    pub timeouts: RequestTimeouts,
    #[serde(default)]
    pub budget: RequestBudget,
    #[serde(default)]
    pub routing_profile: Option<String>,
    pub correlation_id: String,
}

/// Payload digested into `payload_hash`; `idempotency_key`/`payload_hash` are
/// deliberately excluded so a client can recompute the same hash.
#[derive(Serialize)]
struct CanonicalPayload<'a> {
    session_id: &'a SessionId,
    turn_id: &'a TurnId,
    model_id: &'a str,
    provider_id: &'a Option<String>,
    messages: &'a [ChatMessage],
    tools: &'a [ToolSchema],
    settings: &'a GenerationOptions,
    provider_options: &'a Option<ProviderOptions>,
    timeouts: &'a RequestTimeouts,
    budget: &'a RequestBudget,
    routing_profile: &'a Option<String>,
}

impl CreateRequest {
    /// Stable SHA-256 (hex) of everything that defines the logical request.
    /// `serde_json` uses ordered maps, so the digest is deterministic.
    ///
    /// A payload that cannot be serialized fails **closed**: it hashes to the
    /// empty string instead of to the digest of an empty byte string. The old
    /// `unwrap_or_default()` hashed *no bytes*, so every unserializable request
    /// produced the same digest `e3b0c442…`, that digest reproduced itself
    /// through `payload_hash`, and two different requests collided on the
    /// idempotency key — the second one answered with the first one's result
    /// (`state.rs:229`). The empty hash can never be admitted: the registry
    /// rejects a blank `payload_hash` first, and any other hash fails the
    /// "does not match the canonical request payload" check.
    pub fn canonical_hash(&self) -> Result<String, serde_json::Error> {
        let payload = CanonicalPayload {
            session_id: &self.session_id,
            turn_id: &self.turn_id,
            model_id: &self.model_id,
            provider_id: &self.provider_id,
            messages: &self.messages,
            tools: &self.tools,
            settings: &self.settings,
            provider_options: &self.provider_options,
            timeouts: &self.timeouts,
            budget: &self.budget,
            routing_profile: &self.routing_profile,
        };
        // A serialization failure must never become a hash of the empty byte
        // string: that is a valid digest, so every unserializable request would
        // collide on it and the registry would answer the second one with the
        // first one's result. Propagate instead.
        let bytes = serde_json::to_vec(&payload)?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        Ok(hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    /// Rewrite `payload_hash` from the canonical payload. The client calls this
    /// before submitting; the service never accepts a `payload_hash` it cannot
    /// reproduce for conflict detection. An unserializable payload keeps the hash
    /// it was given, which the registry then refuses rather than admitting it
    /// under a shared one — see [`Self::canonical_hash`].
    pub fn with_computed_hash(mut self) -> Self {
        if let Ok(hash) = self.canonical_hash() {
            self.payload_hash = hash;
        }
        self
    }

    /// Build the canonical request the router backend dispatches. `request_id`
    /// already identifies the logical request; `model_id` becomes the catalog
    /// model the backend resolves.
    pub fn to_model_request(&self) -> ModelRequest {
        ModelRequest {
            request_id: self.request_id.clone(),
            session_id: self.session_id.clone(),
            turn_id: self.turn_id.clone(),
            model: self.model_id.clone(),
            required_capabilities: Vec::new(),
            messages: self.messages.clone(),
            tools: self.tools.clone(),
            structured_output: None,
            generation: self.settings.clone(),
            provider_options: self.provider_options.clone(),
            timeouts: self.timeouts,
            token_budget: self.budget.token_budget,
            correlation_id: self.correlation_id.clone(),
        }
    }

    /// Derive a `CreateRequest` from a canonical `ModelRequest`. The logical
    /// request id doubles as the idempotency key: submitting the same logical
    /// request twice (for example after a client restart) resolves to the same
    /// server-side request instead of a second physical attempt.
    pub fn from_model_request(request: &ModelRequest) -> Self {
        Self {
            request_id: request.request_id.clone(),
            session_id: request.session_id.clone(),
            turn_id: request.turn_id.clone(),
            idempotency_key: request.request_id.clone(),
            payload_hash: String::new(),
            model_id: request.model.clone(),
            provider_id: None,
            messages: request.messages.clone(),
            tools: request.tools.clone(),
            settings: request.generation.clone(),
            provider_options: request.provider_options.clone(),
            timeouts: request.timeouts,
            budget: RequestBudget {
                time_budget_ms: None,
                task_deadline_ms: None,
                attempt_budget: None,
                token_budget: request.token_budget,
            },
            routing_profile: None,
            correlation_id: request.correlation_id.clone(),
        }
        .with_computed_hash()
    }
}

/// `GET /v1/model-requests/{id}` body: the single committed outcome plus
/// attempt provenance. Never carries credentials (safe summaries only).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestStatusResponse {
    pub request_id: String,
    pub state: RequestState,
    #[serde(default)]
    pub final_response: Option<ModelResponse>,
    #[serde(default)]
    pub error: Option<ProviderError>,
    /// Physical attempts observed by the router (one `Started` event each).
    pub attempts_count: u32,
    /// Full attempt provenance, safe for persistence and diagnostics.
    #[serde(default)]
    pub attempts: Vec<AttemptRecord>,
    #[serde(default)]
    pub committed: bool,
    #[serde(default)]
    pub commitment_reason: Option<CommitmentReason>,
    /// Instance that produced the committed outcome, when one exists.
    #[serde(default)]
    pub instance_id: Option<String>,
    /// Highest event sequence written so far; the SSE `after_seq` cursor.
    #[serde(default)]
    pub last_seq: u64,
    /// When the request is `WaitingRetry`, the earliest moment the router may
    /// retry (quota cooldown or a freed concurrency slot). Phase 3.
    #[serde(default)]
    pub next_eligible_at_utc: Option<Timestamp>,
    /// Effective policy revision pinned when the request was admitted (P02 item
    /// 8). A config reload bumps the service revision; already-admitted
    /// requests keep the revision they started under.
    #[serde(default)]
    pub policy_revision: Option<u64>,
}

impl RequestStatusResponse {
    /// The typed timeout explanation when the request stopped on one of the
    /// Phase 5 bounds (queue/quota/first-event/idle/attempt/deadline). Returns
    /// `None` for success and for non-timeout failures.
    pub fn timeout_diagnostics(&self) -> Option<TimeoutDiagnostics> {
        self.error.as_ref().and_then(TimeoutDiagnostics::from_error)
    }
}

/// `GET /v1/model-requests` body: recent logical requests, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListRequestsResponse {
    pub requests: Vec<RequestStatusResponse>,
}

/// Result of `POST /v1/model-requests`.
#[derive(Debug, Clone, PartialEq)]
pub enum SubmitOutcome {
    /// A new logical request was accepted; the runner has been started.
    Created(RequestStatusResponse),
    /// The idempotency key already exists with an identical payload hash.
    Existing(RequestStatusResponse),
    /// The idempotency key exists with a different payload hash.
    Conflict {
        request_id: String,
        existing_payload_hash: String,
        incoming_payload_hash: String,
    },
    /// The bounded wait queue is full (ADR-017 Phase 4): the service sheds load
    /// instead of growing memory without bound. The caller may retry later.
    Rejected { reason: String },
}

impl SubmitOutcome {
    pub fn status(&self) -> Option<&RequestStatusResponse> {
        match self {
            SubmitOutcome::Created(status) | SubmitOutcome::Existing(status) => Some(status),
            SubmitOutcome::Conflict { .. } | SubmitOutcome::Rejected { .. } => None,
        }
    }
}

/// Serialize one canonical event exactly as it travels on the SSE wire. Used by
/// both the server (to write) and the client (to verify round-trip integrity).
///
/// A serialization failure is returned, never replaced: the previous `"null"`
/// fallback told the client its event *was* the JSON literal `null` and hid the
/// fact that the failure was server-side encoding.
pub fn encode_event(event: &ModelStreamEvent) -> Result<String, serde_json::Error> {
    serde_json::to_string(event)
}

/// Decode one SSE `data:` payload back into the canonical event.
pub fn decode_event(data: &str) -> Result<ModelStreamEvent, serde_json::Error> {
    serde_json::from_str(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_model::domain::{ChatRole, ContentBlock};

    fn request() -> CreateRequest {
        CreateRequest {
            request_id: "mreq_1".to_string(),
            session_id: SessionId::new("ses_1").unwrap(),
            turn_id: TurnId::new("trn_1").unwrap(),
            idempotency_key: "idem_1".to_string(),
            payload_hash: String::new(),
            model_id: "scripted/main".to_string(),
            provider_id: None,
            messages: vec![ChatMessage {
                role: ChatRole::User,
                blocks: vec![ContentBlock::Text {
                    text: "hello".to_string(),
                }],
            }],
            tools: Vec::new(),
            settings: GenerationOptions::default(),
            provider_options: None,
            timeouts: RequestTimeouts::default(),
            budget: RequestBudget::default(),
            routing_profile: None,
            correlation_id: "corr_1".to_string(),
        }
        .with_computed_hash()
    }

    #[test]
    fn payload_hash_is_stable_and_payload_sensitive() {
        let base = request();
        assert_eq!(base.payload_hash, base.canonical_hash().unwrap());
        assert_eq!(base.payload_hash.len(), 64);

        let mut changed = request();
        changed.model_id = "scripted/other".to_string();
        assert_ne!(
            base.canonical_hash().unwrap(),
            changed.canonical_hash().unwrap()
        );
    }

    #[test]
    fn create_request_roundtrips_and_converts() {
        let create = request();
        let raw = serde_json::to_string(&create).unwrap();
        let parsed: CreateRequest = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, create);

        let model = create.to_model_request();
        assert_eq!(model.request_id, create.request_id);
        assert_eq!(model.model, create.model_id);
        assert_eq!(model.messages.len(), 1);
    }

    #[test]
    fn event_encoding_roundtrips_without_loss() {
        let event = ModelStreamEvent::TextDelta {
            text: "Xin chào 🌏".to_string(),
        };
        let encoded = encode_event(&event).expect("canonical event serializes");
        assert_eq!(decode_event(&encoded).unwrap(), event);
    }
}
