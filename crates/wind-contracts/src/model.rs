//! Canonical model protocol (G03-00, `docs/07-model-gateway.md`,
//! `docs/adr/ADR-008-stream-commitment-and-budget.md`).
//!
//! Agent runtime and every provider adapter speak this vocabulary. Provider SDK
//! DTOs never cross this boundary; adapters map provider payloads into
//! [`ModelStreamEvent`] and provider failures into [`ProviderError`].
//!
//! The protocol is pure data + std concurrency primitives: no HTTP client, no
//! storage handle and no credential type appears here.

use crate::dto::{ChatMessage, ToolSchema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use wind_domain::{ErrorCode, RuntimeError, SessionId, Timestamp, ToolCallId, TurnId};

/// Version of the canonical model protocol carried by G03.
pub const MODEL_PROTOCOL_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Capability model (G03-01 §15)
// ---------------------------------------------------------------------------

/// Capability names a model may declare. `UNKNOWN` is expressed by absence of a
/// declaration, never by assuming support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ModelCapability {
    Text,
    Vision,
    Tools,
    StructuredOutput,
    Streaming,
}

impl ModelCapability {
    pub const ALL: [ModelCapability; 5] = [
        ModelCapability::Text,
        ModelCapability::Vision,
        ModelCapability::Tools,
        ModelCapability::StructuredOutput,
        ModelCapability::Streaming,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ModelCapability::Text => "TEXT",
            ModelCapability::Vision => "VISION",
            ModelCapability::Tools => "TOOLS",
            ModelCapability::StructuredOutput => "STRUCTURED_OUTPUT",
            ModelCapability::Streaming => "STREAMING",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cap| cap.as_str() == value)
    }
}

impl std::fmt::Display for ModelCapability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Tri-state capability declaration. Absence resolves to
/// [`CapabilitySupport::Unknown`], which the gate treats as unsupported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CapabilitySupport {
    Supported,
    Unsupported,
    Unknown,
}

/// Explicit capability map. Ordering is stable (`BTreeMap`), so serialization
/// and diagnostics are deterministic.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelCapabilitySet(BTreeMap<ModelCapability, CapabilitySupport>);

impl ModelCapabilitySet {
    pub fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub fn with(mut self, capability: ModelCapability, support: CapabilitySupport) -> Self {
        self.0.insert(capability, support);
        self
    }

    /// Declare a capability as verified supported.
    pub fn supported(mut self, capability: ModelCapability) -> Self {
        self.0.insert(capability, CapabilitySupport::Supported);
        self
    }

    pub fn support(&self, capability: ModelCapability) -> CapabilitySupport {
        self.0
            .get(&capability)
            .copied()
            .unwrap_or(CapabilitySupport::Unknown)
    }

    pub fn is_supported(&self, capability: ModelCapability) -> bool {
        self.support(capability) == CapabilitySupport::Supported
    }

    /// Capability gate (G03-01 §16). Unknown and unsupported both reject before
    /// any network call.
    pub fn require(&self, capabilities: &[ModelCapability]) -> Result<(), ProviderError> {
        for capability in capabilities {
            match self.support(*capability) {
                CapabilitySupport::Supported => {}
                CapabilitySupport::Unsupported => {
                    return Err(ProviderError::new(
                        ProviderErrorKind::CapabilityUnsupported,
                        format!("model does not support required capability {capability}"),
                    ))
                }
                CapabilitySupport::Unknown => {
                    return Err(ProviderError::new(
                        ProviderErrorKind::CapabilityUnsupported,
                        format!(
                            "model capability {capability} is unverified; an unknown capability is not supported"
                        ),
                    ))
                }
            }
        }
        Ok(())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&ModelCapability, &CapabilitySupport)> {
        self.0.iter()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Request shape
// ---------------------------------------------------------------------------

/// Generation knobs that are provider-neutral. Unknown provider fields are not
/// accepted here; they live in [`ProviderOptions`] and are schema validated.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerationOptions {
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub top_p: Option<f64>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    #[serde(default)]
    pub stop: Vec<String>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

impl GenerationOptions {
    pub fn validate(&self) -> Result<(), ProviderError> {
        if let Some(temperature) = self.temperature {
            if !(0.0..=2.0).contains(&temperature) {
                return Err(ProviderError::new(
                    ProviderErrorKind::InvalidRequest,
                    "temperature must be within 0.0..=2.0",
                ));
            }
        }
        if let Some(top_p) = self.top_p {
            if !(0.0..=1.0).contains(&top_p) {
                return Err(ProviderError::new(
                    ProviderErrorKind::InvalidRequest,
                    "top_p must be within 0.0..=1.0",
                ));
            }
        }
        if let Some(max) = self.max_output_tokens {
            if max == 0 {
                return Err(ProviderError::new(
                    ProviderErrorKind::InvalidRequest,
                    "max_output_tokens must be >= 1",
                ));
            }
        }
        if let Some(effort) = &self.reasoning_effort {
            if !matches!(effort.as_str(), "minimal" | "low" | "medium" | "high") {
                return Err(ProviderError::new(
                    ProviderErrorKind::InvalidRequest,
                    "reasoning_effort must be one of minimal|low|medium|high",
                ));
            }
        }
        Ok(())
    }
}

/// Token budget attached to a logical request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenBudget {
    #[serde(default)]
    pub max_input_tokens: Option<u64>,
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
    #[serde(default)]
    pub max_total_tokens: Option<u64>,
}

/// Timeout split per G03 §40. All values are optional; the gateway applies its
/// configured defaults when the request omits them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestTimeouts {
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
    #[serde(default)]
    pub first_token_timeout_ms: Option<u64>,
    #[serde(default)]
    pub idle_timeout_ms: Option<u64>,
    #[serde(default)]
    pub overall_timeout_ms: Option<u64>,
}

/// Structured output specification (schema is carried, validated per provider).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructuredOutputSpec {
    #[serde(default)]
    pub name: Option<String>,
    pub schema: Value,
    #[serde(default)]
    pub strict: bool,
}

/// Provider-specific options. The only accepted form is a protocol name plus a
/// schema-validated value map: known + validated is allowed, unknown is
/// rejected (G03 §26).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderOptions {
    pub protocol: String,
    #[serde(default)]
    pub values: Map<String, Value>,
}

impl ProviderOptions {
    pub fn new(protocol: impl Into<String>) -> Self {
        Self {
            protocol: protocol.into(),
            values: Map::new(),
        }
    }

    pub fn validate(&self) -> Result<(), ProviderError> {
        match self.protocol.as_str() {
            "openrouter" => validate_openrouter_options(&self.values),
            "scripted" => {
                if self.values.is_empty() {
                    Ok(())
                } else {
                    Err(ProviderError::new(
                        ProviderErrorKind::InvalidRequest,
                        "scripted provider has no provider-specific options",
                    ))
                }
            }
            other => Err(ProviderError::new(
                ProviderErrorKind::InvalidRequest,
                format!("unknown provider option protocol {other:?}"),
            )),
        }
    }
}

fn openrouter_known_fields() -> &'static [&'static str] {
    &[
        "provider",
        "models",
        "route",
        "transforms",
        "reasoning",
        "usage",
    ]
}

fn validate_openrouter_options(values: &Map<String, Value>) -> Result<(), ProviderError> {
    for (key, value) in values {
        if !openrouter_known_fields().contains(&key.as_str()) {
            return Err(ProviderError::new(
                ProviderErrorKind::InvalidRequest,
                format!("unknown openrouter provider option {key:?}"),
            ));
        }
        match key.as_str() {
            "provider" => validate_openrouter_provider(value)?,
            "models" => validate_string_array("provider_options.models", value)?,
            "route" => {
                if !value.is_string() {
                    return Err(invalid_option("provider_options.route must be a string"));
                }
            }
            "transforms" => validate_string_array("provider_options.transforms", value)?,
            "reasoning" => validate_openrouter_reasoning(value)?,
            "usage" => validate_openrouter_usage(value)?,
            _ => unreachable!("known field handled above"),
        }
    }
    Ok(())
}

fn validate_openrouter_provider(value: &Value) -> Result<(), ProviderError> {
    let map = value
        .as_object()
        .ok_or_else(|| invalid_option("provider_options.provider must be an object"))?;
    const ALLOWED: &[&str] = &[
        "only",
        "order",
        "allow_fallbacks",
        "require_parameters",
        "data_collection",
        "zdr",
        "sort",
        "ignore",
        "quantizations",
    ];
    for (key, nested) in map {
        if !ALLOWED.contains(&key.as_str()) {
            return Err(invalid_option(format!(
                "unknown openrouter provider field provider_options.provider.{key}"
            )));
        }
        match key.as_str() {
            "only" | "order" | "ignore" | "quantizations" => {
                validate_string_array("provider_options.provider", nested)?
            }
            "allow_fallbacks" | "require_parameters" | "zdr" => {
                if !nested.is_boolean() {
                    return Err(invalid_option(format!(
                        "provider_options.provider.{key} must be a boolean"
                    )));
                }
            }
            "data_collection" => {
                if !nested.is_string() {
                    return Err(invalid_option(
                        "provider_options.provider.data_collection must be a string",
                    ));
                }
            }
            "sort" => {
                if !nested.is_string() && !nested.is_object() {
                    return Err(invalid_option(
                        "provider_options.provider.sort must be a string or object",
                    ));
                }
            }
            _ => unreachable!("allowed field handled above"),
        }
    }
    Ok(())
}

fn validate_openrouter_reasoning(value: &Value) -> Result<(), ProviderError> {
    let map = value
        .as_object()
        .ok_or_else(|| invalid_option("provider_options.reasoning must be an object"))?;
    const ALLOWED: &[&str] = &["effort", "max_tokens", "exclude", "enabled"];
    for (key, nested) in map {
        if !ALLOWED.contains(&key.as_str()) {
            return Err(invalid_option(format!(
                "unknown openrouter reasoning field provider_options.reasoning.{key}"
            )));
        }
        match key.as_str() {
            "effort" => {
                let ok = nested.is_null()
                    || nested
                        .as_str()
                        .map(|effort| matches!(effort, "minimal" | "low" | "medium" | "high"))
                        .unwrap_or(false);
                if !ok {
                    return Err(invalid_option(
                        "provider_options.reasoning.effort must be minimal|low|medium|high",
                    ));
                }
            }
            "max_tokens" => {
                if nested.as_u64().map(|value| value >= 1) != Some(true) {
                    return Err(invalid_option(
                        "provider_options.reasoning.max_tokens must be an integer >= 1",
                    ));
                }
            }
            "exclude" | "enabled" => {
                if !nested.is_boolean() {
                    return Err(invalid_option(format!(
                        "provider_options.reasoning.{key} must be a boolean"
                    )));
                }
            }
            _ => unreachable!("allowed field handled above"),
        }
    }
    Ok(())
}

fn validate_openrouter_usage(value: &Value) -> Result<(), ProviderError> {
    let map = value
        .as_object()
        .ok_or_else(|| invalid_option("provider_options.usage must be an object"))?;
    for (key, nested) in map {
        if key != "include" {
            return Err(invalid_option(format!(
                "unknown openrouter usage field provider_options.usage.{key}"
            )));
        }
        if !nested.is_boolean() {
            return Err(invalid_option(
                "provider_options.usage.include must be a boolean",
            ));
        }
    }
    Ok(())
}

fn validate_string_array(field: &str, value: &Value) -> Result<(), ProviderError> {
    let items = value
        .as_array()
        .ok_or_else(|| invalid_option(format!("{field} must be an array of strings")))?;
    for item in items {
        if !item.is_string() {
            return Err(invalid_option(format!("{field} must contain only strings")));
        }
    }
    Ok(())
}

fn invalid_option(message: impl Into<String>) -> ProviderError {
    ProviderError::new(ProviderErrorKind::InvalidRequest, message)
}

/// Canonical logical model request (G03 §9).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRequest {
    pub request_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    /// Catalog model id or alias; resolved by the gateway before dispatch.
    pub model: String,
    #[serde(default)]
    pub required_capabilities: Vec<ModelCapability>,
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub tools: Vec<ToolSchema>,
    #[serde(default)]
    pub structured_output: Option<StructuredOutputSpec>,
    #[serde(default)]
    pub generation: GenerationOptions,
    #[serde(default)]
    pub provider_options: Option<ProviderOptions>,
    #[serde(default)]
    pub timeouts: RequestTimeouts,
    #[serde(default)]
    pub token_budget: TokenBudget,
    pub correlation_id: String,
}

impl ModelRequest {
    /// Contract validation. Runs before any resolution or network call.
    pub fn validate(&self) -> Result<(), ProviderError> {
        if self.request_id.trim().is_empty() {
            return Err(invalid_request("request_id must be non-empty"));
        }
        if self.model.trim().is_empty() {
            return Err(invalid_request("model must be non-empty"));
        }
        if self.correlation_id.trim().is_empty() {
            return Err(invalid_request("correlation_id must be non-empty"));
        }
        if self.messages.is_empty() {
            return Err(invalid_request("messages must not be empty"));
        }
        for message in &self.messages {
            if message.blocks.is_empty() {
                return Err(invalid_request("message blocks must not be empty"));
            }
        }
        self.generation.validate()?;
        if let Some(max) = self.generation.max_output_tokens {
            if let Some(budget_max) = self.token_budget.max_output_tokens {
                if u64::from(max) != budget_max {
                    return Err(invalid_request(
                        "generation.max_output_tokens and token_budget.max_output_tokens disagree",
                    ));
                }
            }
        }
        if let Some(options) = &self.provider_options {
            options.validate()?;
        }
        Ok(())
    }

    /// Effective output cap requested by this request, if any.
    pub fn effective_max_output_tokens(&self) -> Option<u64> {
        self.generation
            .max_output_tokens
            .map(u64::from)
            .or(self.token_budget.max_output_tokens)
    }
}

fn invalid_request(message: impl Into<String>) -> ProviderError {
    ProviderError::new(ProviderErrorKind::InvalidRequest, message)
}

// ---------------------------------------------------------------------------
// Response shape
// ---------------------------------------------------------------------------

/// Finish reasons with an explicit unknown escape hatch: adapters must not map
/// an unrecognized provider reason onto `Stop` (G03 §13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
    Error,
    Cancelled,
    Unknown(String),
}

impl FinishReason {
    pub fn as_str(&self) -> &str {
        match self {
            FinishReason::Stop => "stop",
            FinishReason::Length => "length",
            FinishReason::ToolCalls => "tool_calls",
            FinishReason::ContentFilter => "content_filter",
            FinishReason::Error => "error",
            FinishReason::Cancelled => "cancelled",
            FinishReason::Unknown(raw) => raw,
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "stop" => FinishReason::Stop,
            "length" => FinishReason::Length,
            "tool_calls" | "function_call" => FinishReason::ToolCalls,
            "content_filter" => FinishReason::ContentFilter,
            "error" => FinishReason::Error,
            "cancelled" | "canceled" => FinishReason::Cancelled,
            other => FinishReason::Unknown(other.to_string()),
        }
    }
}

impl std::fmt::Display for FinishReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for FinishReason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for FinishReason {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(FinishReason::parse(&raw))
    }
}

/// Canonical usage. Missing values stay `None` (UNKNOWN); they are never
/// back-filled with `0` (G03 §50).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cache_read_tokens: Option<u64>,
    #[serde(default)]
    pub cache_write_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
    #[serde(default)]
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub cost_source: Option<String>,
}

impl Usage {
    pub fn fully_known(&self) -> bool {
        self.input_tokens.is_some() && self.output_tokens.is_some() && self.total_tokens.is_some()
    }

    /// Fill `total_tokens` only when both components are known; otherwise leave
    /// it UNKNOWN. Does not invent zero for missing fields.
    pub fn reconciled(mut self) -> Self {
        if self.total_tokens.is_none() {
            if let (Some(input), Some(output)) = (self.input_tokens, self.output_tokens) {
                self.total_tokens = Some(input.saturating_add(output));
            }
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self == &Usage::default()
    }
}

/// Normalized tool call. `call_id` is runtime-assigned; the provider id is
/// metadata only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanonicalToolCall {
    pub call_id: ToolCallId,
    #[serde(default)]
    pub provider_call_id: Option<String>,
    pub tool_name: String,
    pub arguments: Value,
    pub status: ToolCallStatus,
}

/// Validation status of a normalized tool call. Only `Validated` may ever be
/// dispatched (G04); G03 persists and displays it without executing anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    ArgumentsComplete,
    Validated,
    Invalid,
}

/// One fragment emitted by a provider stream. Fragments are transient; they are
/// accumulated by the assembler and never dispatched partially.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallFragment {
    pub index: u32,
    #[serde(default)]
    pub provider_call_id: Option<String>,
    #[serde(default)]
    pub tool_name_delta: Option<String>,
    #[serde(default)]
    pub arguments_delta: String,
}

/// Provider identity attached to a response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderMetadata {
    pub provider: String,
    pub model_id: String,
    pub provider_model_id: String,
    #[serde(default)]
    pub provider_request_id: Option<String>,
    #[serde(default)]
    pub raw_finish_reason: Option<String>,
    /// Unknown provider metadata is preserved verbatim instead of being lost.
    #[serde(default)]
    pub extra: Map<String, Value>,
}

/// Stream commitment state (G03 §45, ADR-008).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CommitmentState {
    Uncommitted,
    Committed {
        reason: CommitmentReason,
        at: Timestamp,
    },
}

impl CommitmentState {
    pub fn is_committed(&self) -> bool {
        matches!(self, CommitmentState::Committed { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitmentReason {
    UserVisibleContent,
    ExternalAction,
}

/// Canonical response (G03 §10). Application code never handles provider
/// response shapes directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelResponse {
    pub request_id: String,
    pub text: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub tool_calls: Vec<CanonicalToolCall>,
    #[serde(default)]
    pub structured_output: Option<Value>,
    #[serde(default)]
    pub usage: Usage,
    pub finish_reason: FinishReason,
    pub provider: ProviderMetadata,
    pub commitment: CommitmentState,
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
}

impl ModelResponse {
    /// Final validation before a response may be persisted as `COMPLETED`.
    pub fn validate(&self) -> Result<(), ProviderError> {
        if self.request_id.trim().is_empty() {
            return Err(invalid_response("response request_id must be non-empty"));
        }
        for call in &self.tool_calls {
            if call.tool_name.trim().is_empty() {
                return Err(invalid_response("tool call name must be non-empty"));
            }
            if call.status == ToolCallStatus::Invalid {
                continue;
            }
            if !call.arguments.is_object() {
                return Err(invalid_response(
                    "tool call arguments must be a JSON object",
                ));
            }
        }
        Ok(())
    }
}

fn invalid_response(message: impl Into<String>) -> ProviderError {
    ProviderError::new(ProviderErrorKind::MalformedResponse, message)
}

// ---------------------------------------------------------------------------
// Canonical stream events (G03 §35)
// ---------------------------------------------------------------------------

/// Normalized provider stream event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModelStreamEvent {
    Started {
        request_id: String,
        provider: String,
        model_id: String,
        attempt: u32,
        at: Timestamp,
    },
    TextDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    ToolCallStarted {
        index: u32,
        #[serde(default)]
        provider_call_id: Option<String>,
        #[serde(default)]
        tool_name: Option<String>,
    },
    ToolCallArgumentsDelta {
        index: u32,
        arguments_delta: String,
    },
    ToolCallCompleted {
        index: u32,
        call_id: ToolCallId,
        #[serde(default)]
        provider_call_id: Option<String>,
        tool_name: String,
        arguments: Value,
        status: ToolCallStatus,
    },
    UsageUpdate {
        usage: Usage,
    },
    /// Emitted by the gateway once visible content (or an external action) has
    /// committed the stream.
    Committed {
        reason: CommitmentReason,
        at: Timestamp,
    },
    Completed {
        finish_reason: FinishReason,
        usage: Usage,
        #[serde(default)]
        provider_request_id: Option<String>,
    },
    Cancelled,
    Error {
        error: ProviderError,
    },
}

// ---------------------------------------------------------------------------
// Provider error taxonomy (G03 §12)
// ---------------------------------------------------------------------------

/// Canonical provider error kinds. Exact names are part of the frozen contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProviderErrorKind {
    Authentication,
    Permission,
    RateLimit,
    Quota,
    InvalidRequest,
    CapabilityUnsupported,
    ContextOverflow,
    Timeout,
    Connection,
    MalformedResponse,
    StreamInterrupted,
    ProviderInternal,
    Cancelled,
    Unknown,
}

impl ProviderErrorKind {
    pub const ALL: [ProviderErrorKind; 14] = [
        ProviderErrorKind::Authentication,
        ProviderErrorKind::Permission,
        ProviderErrorKind::RateLimit,
        ProviderErrorKind::Quota,
        ProviderErrorKind::InvalidRequest,
        ProviderErrorKind::CapabilityUnsupported,
        ProviderErrorKind::ContextOverflow,
        ProviderErrorKind::Timeout,
        ProviderErrorKind::Connection,
        ProviderErrorKind::MalformedResponse,
        ProviderErrorKind::StreamInterrupted,
        ProviderErrorKind::ProviderInternal,
        ProviderErrorKind::Cancelled,
        ProviderErrorKind::Unknown,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ProviderErrorKind::Authentication => "AUTHENTICATION",
            ProviderErrorKind::Permission => "PERMISSION",
            ProviderErrorKind::RateLimit => "RATE_LIMIT",
            ProviderErrorKind::Quota => "QUOTA",
            ProviderErrorKind::InvalidRequest => "INVALID_REQUEST",
            ProviderErrorKind::CapabilityUnsupported => "CAPABILITY_UNSUPPORTED",
            ProviderErrorKind::ContextOverflow => "CONTEXT_OVERFLOW",
            ProviderErrorKind::Timeout => "TIMEOUT",
            ProviderErrorKind::Connection => "CONNECTION",
            ProviderErrorKind::MalformedResponse => "MALFORMED_RESPONSE",
            ProviderErrorKind::StreamInterrupted => "STREAM_INTERRUPTED",
            ProviderErrorKind::ProviderInternal => "PROVIDER_INTERNAL",
            ProviderErrorKind::Cancelled => "CANCELLED",
            ProviderErrorKind::Unknown => "UNKNOWN",
        }
    }

    /// Technical retryability. Authentication, permission, invalid request and
    /// capability errors are never retried (G03 §78).
    pub const fn default_retryable(self) -> bool {
        matches!(
            self,
            ProviderErrorKind::RateLimit
                | ProviderErrorKind::Timeout
                | ProviderErrorKind::Connection
                | ProviderErrorKind::ProviderInternal
        )
    }

    /// Public error code used when the error crosses into `RuntimeError`.
    pub const fn public_code(self) -> ErrorCode {
        match self {
            ProviderErrorKind::Authentication => ErrorCode::ProviderAuthentication,
            ProviderErrorKind::Permission => ErrorCode::PolicyDenied,
            ProviderErrorKind::RateLimit | ProviderErrorKind::Quota => {
                ErrorCode::ProviderRateLimited
            }
            ProviderErrorKind::InvalidRequest => ErrorCode::InvalidCommand,
            ProviderErrorKind::CapabilityUnsupported => ErrorCode::CapabilityUnsupported,
            ProviderErrorKind::ContextOverflow => ErrorCode::ContextOverflow,
            ProviderErrorKind::Timeout => ErrorCode::ProviderTimeout,
            ProviderErrorKind::Connection => ErrorCode::ProviderConnection,
            ProviderErrorKind::MalformedResponse | ProviderErrorKind::StreamInterrupted => {
                ErrorCode::ProviderMalformedStream
            }
            ProviderErrorKind::ProviderInternal => ErrorCode::ProviderInternal,
            ProviderErrorKind::Cancelled => ErrorCode::Cancelled,
            ProviderErrorKind::Unknown => ErrorCode::Internal,
        }
    }
}

fn default_retryable_for(kind: ProviderErrorKind) -> bool {
    kind.default_retryable()
}

/// Canonical provider failure. `message_safe` never contains credentials, raw
/// request headers or provider payload bodies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderError {
    pub kind: ProviderErrorKind,
    pub message_safe: String,
    pub retryable: bool,
    #[serde(default)]
    pub http_status: Option<u16>,
    #[serde(default)]
    pub provider_code: Option<String>,
    #[serde(default)]
    pub retry_after_ms: Option<u64>,
    #[serde(default)]
    pub details_safe: Option<Value>,
}

impl ProviderError {
    pub fn new(kind: ProviderErrorKind, message_safe: impl Into<String>) -> Self {
        Self {
            kind,
            message_safe: message_safe.into(),
            retryable: default_retryable_for(kind),
            http_status: None,
            provider_code: None,
            retry_after_ms: None,
            details_safe: None,
        }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.http_status = Some(status);
        self
    }

    pub fn with_provider_code(mut self, code: impl Into<String>) -> Self {
        self.provider_code = Some(code.into());
        self
    }

    pub fn with_retry_after_ms(mut self, retry_after_ms: u64) -> Self {
        self.retry_after_ms = Some(retry_after_ms);
        self
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details_safe = Some(details);
        self
    }

    /// Map HTTP status + structured provider body to the canonical taxonomy.
    pub fn from_http_status(status: u16, provider_code: Option<&str>) -> Self {
        let kind = match status {
            401 => ProviderErrorKind::Authentication,
            403 => ProviderErrorKind::Permission,
            408 => ProviderErrorKind::Timeout,
            409 | 422 => ProviderErrorKind::InvalidRequest,
            429 => ProviderErrorKind::RateLimit,
            400 => match provider_code {
                Some("context_length_exceeded") => ProviderErrorKind::ContextOverflow,
                _ => ProviderErrorKind::InvalidRequest,
            },
            402 => ProviderErrorKind::Quota,
            _ if status >= 500 => ProviderErrorKind::ProviderInternal,
            _ => ProviderErrorKind::Unknown,
        };
        Self::new(kind, format!("provider returned HTTP {status}")).with_status(status)
    }

    pub fn cancelled() -> Self {
        Self::new(ProviderErrorKind::Cancelled, "request was cancelled")
    }

    /// Convert to the public runtime error, keeping the exact provider kind in
    /// `details_safe` for diagnostics.
    pub fn to_runtime_error(&self, correlation_id: &str) -> RuntimeError {
        let mut runtime = RuntimeError::new(
            self.kind.public_code(),
            self.message_safe.clone(),
            correlation_id,
        );
        runtime.retryable = self.retryable;
        let mut details = Map::new();
        details.insert(
            "provider_kind".to_string(),
            Value::String(self.kind.as_str().to_string()),
        );
        if let Some(status) = self.http_status {
            details.insert("http_status".to_string(), Value::from(status));
        }
        if let Some(code) = &self.provider_code {
            details.insert("provider_code".to_string(), Value::String(code.clone()));
        }
        runtime.details_safe = Some(Value::Object(details));
        runtime
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.message_safe)
    }
}

// ---------------------------------------------------------------------------
// Cancellation token (used by gateway, providers and agent runtime)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct CancelInner {
    cancelled: AtomicBool,
    waiters: Mutex<()>,
    signal: Condvar,
}

/// Cooperative cancellation. Cloneable and safe to share across the gateway,
/// the provider transport and a timer/cancel thread.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    inner: Arc<CancelInner>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
        let _guard = self.inner.waiters.lock();
        self.inner.signal.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// Returns `Err(ProviderError::cancelled())` when cancellation is pending.
    pub fn check(&self) -> Result<(), ProviderError> {
        if self.is_cancelled() {
            Err(ProviderError::cancelled())
        } else {
            Ok(())
        }
    }

    /// Block until cancelled or the timeout expires. Returns `true` when
    /// cancellation was observed.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        if self.is_cancelled() {
            return true;
        }
        let guard = match self.inner.waiters.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let (guard, _) = self
            .inner
            .signal
            .wait_timeout(guard, timeout)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        drop(guard);
        self.is_cancelled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> ModelRequest {
        ModelRequest {
            request_id: "mreq_1".to_string(),
            session_id: SessionId::new("ses_1").unwrap(),
            turn_id: TurnId::new("trn_1").unwrap(),
            model: "openai/gpt-4o-mini".to_string(),
            required_capabilities: vec![ModelCapability::Text],
            messages: vec![ChatMessage {
                role: crate::dto::ChatRole::User,
                blocks: vec![crate::dto::ContentBlock::Text {
                    text: "hello".to_string(),
                }],
            }],
            tools: Vec::new(),
            structured_output: None,
            generation: GenerationOptions::default(),
            provider_options: None,
            timeouts: RequestTimeouts::default(),
            token_budget: TokenBudget::default(),
            correlation_id: "corr_1".to_string(),
        }
    }

    #[test]
    fn request_roundtrip_is_deterministic() {
        let raw = serde_json::to_string(&request()).unwrap();
        let parsed: ModelRequest = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, request());
        assert_eq!(serde_json::to_string(&parsed).unwrap(), raw);
    }

    #[test]
    fn unknown_finish_reason_is_preserved() {
        let reason = FinishReason::parse("some_new_reason");
        assert_eq!(reason, FinishReason::Unknown("some_new_reason".to_string()));
        let raw = serde_json::to_string(&reason).unwrap();
        assert_eq!(raw, "\"some_new_reason\"");
        assert_eq!(serde_json::from_str::<FinishReason>(&raw).unwrap(), reason);
    }

    #[test]
    fn usage_never_invents_zero() {
        let partial = Usage {
            input_tokens: Some(10),
            output_tokens: None,
            ..Usage::default()
        };
        let reconciled = partial.reconciled();
        assert_eq!(reconciled.total_tokens, None);
        assert_eq!(reconciled.output_tokens, None);

        let complete = Usage {
            input_tokens: Some(10),
            output_tokens: Some(5),
            ..Usage::default()
        }
        .reconciled();
        assert_eq!(complete.total_tokens, Some(15));
    }

    #[test]
    fn unknown_provider_options_are_rejected() {
        let mut options = ProviderOptions::new("openrouter");
        options
            .values
            .insert("magic_undocumented_flag".to_string(), Value::Bool(true));
        let error = options.validate().unwrap_err();
        assert_eq!(error.kind, ProviderErrorKind::InvalidRequest);
    }

    #[test]
    fn known_provider_options_are_validated() {
        let mut options = ProviderOptions::new("openrouter");
        options.values.insert(
            "provider".to_string(),
            serde_json::json!({"only": ["OpenAI"], "allow_fallbacks": false}),
        );
        options.values.insert(
            "reasoning".to_string(),
            serde_json::json!({"effort": "low", "exclude": true}),
        );
        assert!(options.validate().is_ok());

        let mut bad = ProviderOptions::new("openrouter");
        bad.values.insert(
            "provider".to_string(),
            serde_json::json!({"allow_fallbacks": "yes"}),
        );
        assert!(bad.validate().is_err());
    }

    #[test]
    fn capability_gate_rejects_unknown_and_unsupported() {
        let set = ModelCapabilitySet::new().supported(ModelCapability::Text);
        assert!(set.require(&[ModelCapability::Text]).is_ok());
        assert_eq!(
            set.require(&[ModelCapability::Vision]).unwrap_err().kind,
            ProviderErrorKind::CapabilityUnsupported
        );
        let unknown =
            ModelCapabilitySet::new().with(ModelCapability::Tools, CapabilitySupport::Unknown);
        assert!(unknown.require(&[ModelCapability::Tools]).is_err());
    }

    #[test]
    fn cancel_token_observes_cancellation() {
        let token = CancelToken::new();
        assert!(token.check().is_ok());
        token.cancel();
        assert!(token.is_cancelled());
        assert_eq!(
            token.check().unwrap_err().kind,
            ProviderErrorKind::Cancelled
        );
        let clone = token.clone();
        assert!(clone.wait_timeout(Duration::from_millis(0)));
    }
}
