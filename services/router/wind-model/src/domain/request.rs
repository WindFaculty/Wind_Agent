//! Canonical model request shape (G03 §9).
//!
//! Moved from `wind-contracts::model` at P05.

use super::capability::ModelCapability;
use super::error::{ProviderError, ProviderErrorKind};
use super::message::{ChatMessage, ToolSchema};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wind_kernel::{SessionId, TurnId};

/// Version of the canonical model protocol carried by G03.
pub const MODEL_PROTOCOL_VERSION: u32 = 1;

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
        "stream",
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
            "stream" => {
                if !value.is_boolean() {
                    return Err(invalid_option("provider_options.stream must be a boolean"));
                }
            }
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
                role: super::super::message::ChatRole::User,
                blocks: vec![super::super::message::ContentBlock::Text {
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
    fn validate_rejects_empty_messages_and_mismatched_budget() {
        let mut empty_messages = request();
        empty_messages.messages.clear();
        assert!(empty_messages.validate().is_err());

        let mut mismatched_budget = request();
        mismatched_budget.generation.max_output_tokens = Some(10);
        mismatched_budget.token_budget.max_output_tokens = Some(20);
        assert!(mismatched_budget.validate().is_err());
    }
}
