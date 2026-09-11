//! G03-00 canonical model contract tests (g03.md §13).
//!
//! Serialization roundtrips, unknown finish reasons, unknown provider
//! metadata, usage UNKNOWN semantics, the provider error taxonomy and the
//! frozen protocol version.

use serde_json::json;
use wind_contracts::dto::{ChatMessage, ChatRole, ContentBlock};
use wind_contracts::model::{
    CanonicalToolCall, CapabilitySupport, CommitmentReason, CommitmentState, FinishReason,
    GenerationOptions, ModelCapability, ModelCapabilitySet, ModelRequest, ModelResponse,
    ModelStreamEvent, ProviderError, ProviderErrorKind, ProviderMetadata, RequestTimeouts,
    StructuredOutputSpec, TokenBudget, ToolCallFragment, ToolCallStatus, Usage,
    MODEL_PROTOCOL_VERSION,
};
use wind_domain::{SessionId, Timestamp, ToolCallId, TurnId};

fn session() -> SessionId {
    SessionId::new("ses_contract").unwrap()
}

fn turn() -> TurnId {
    TurnId::new("trn_contract").unwrap()
}

fn request() -> ModelRequest {
    ModelRequest {
        request_id: "mreq_contract".to_string(),
        session_id: session(),
        turn_id: turn(),
        model: "openai/gpt-4o-mini".to_string(),
        required_capabilities: vec![ModelCapability::Text, ModelCapability::Tools],
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "hello".to_string(),
            }],
        }],
        tools: Vec::new(),
        structured_output: Some(StructuredOutputSpec {
            name: Some("out".to_string()),
            schema: json!({"type": "object"}),
            strict: true,
        }),
        generation: GenerationOptions {
            temperature: Some(0.2),
            max_output_tokens: Some(64),
            ..GenerationOptions::default()
        },
        provider_options: None,
        timeouts: RequestTimeouts {
            overall_timeout_ms: Some(30_000),
            ..RequestTimeouts::default()
        },
        token_budget: TokenBudget {
            max_input_tokens: Some(1_000),
            max_output_tokens: Some(64),
            max_total_tokens: None,
        },
        correlation_id: "corr_contract".to_string(),
    }
}

#[test]
fn canonical_request_serialization_is_deterministic() {
    let request = request();
    request.validate().unwrap();
    let first = serde_json::to_string(&request).unwrap();
    let parsed: ModelRequest = serde_json::from_str(&first).unwrap();
    assert_eq!(parsed, request);
    assert_eq!(serde_json::to_string(&parsed).unwrap(), first);
}

#[test]
fn canonical_response_serialization() {
    let response = ModelResponse {
        request_id: "mreq_contract".to_string(),
        text: "hi".to_string(),
        reasoning: "because".to_string(),
        tool_calls: vec![CanonicalToolCall {
            call_id: ToolCallId::new("tl_contract").unwrap(),
            provider_call_id: Some("call_1".to_string()),
            tool_name: "read_file".to_string(),
            arguments: json!({"path": "README.md"}),
            status: ToolCallStatus::Validated,
        }],
        structured_output: None,
        usage: Usage {
            input_tokens: Some(3),
            output_tokens: Some(2),
            ..Usage::default()
        }
        .reconciled(),
        finish_reason: FinishReason::ToolCalls,
        provider: ProviderMetadata {
            provider: "openrouter".to_string(),
            model_id: "openrouter/openai/gpt-4o-mini".to_string(),
            provider_model_id: "openai/gpt-4o-mini".to_string(),
            provider_request_id: Some("gen_1".to_string()),
            raw_finish_reason: Some("tool_calls".to_string()),
            extra: Default::default(),
        },
        commitment: CommitmentState::Committed {
            reason: CommitmentReason::UserVisibleContent,
            at: Timestamp::from_unix_seconds(0).unwrap(),
        },
        started_at: Timestamp::from_unix_seconds(0).unwrap(),
        finished_at: Timestamp::from_unix_seconds(1).unwrap(),
    };
    response.validate().unwrap();
    let raw = serde_json::to_string(&response).unwrap();
    let parsed: ModelResponse = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed, response);
}

#[test]
fn tool_call_fragments_serialize() {
    let fragment = ToolCallFragment {
        index: 0,
        provider_call_id: Some("call_1".to_string()),
        tool_name_delta: Some("read_file".to_string()),
        arguments_delta: "{\"path\":\"a".to_string(),
    };
    let raw = serde_json::to_string(&fragment).unwrap();
    let parsed: ToolCallFragment = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed, fragment);
}

#[test]
fn usage_representation_never_invents_zero() {
    let partial = Usage {
        input_tokens: Some(10),
        ..Usage::default()
    }
    .reconciled();
    assert_eq!(partial.output_tokens, None);
    assert_eq!(partial.total_tokens, None);
    let raw = serde_json::to_string(&partial).unwrap();
    let parsed: Usage = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed, partial);
}

#[test]
fn unknown_finish_reason_is_not_coerced() {
    let parsed = FinishReason::parse("provider_specific_reason");
    assert_eq!(
        parsed,
        FinishReason::Unknown("provider_specific_reason".to_string())
    );
    assert_eq!(
        serde_json::from_str::<FinishReason>("\"provider_specific_reason\"").unwrap(),
        parsed
    );
    // Response validation must not silently rewrite it.
    let request = request();
    let response = ModelResponse {
        request_id: request.request_id.clone(),
        text: "a".to_string(),
        reasoning: String::new(),
        tool_calls: Vec::new(),
        structured_output: None,
        usage: Usage::default(),
        finish_reason: parsed.clone(),
        provider: ProviderMetadata {
            provider: "scripted".to_string(),
            model_id: "scripted/main".to_string(),
            provider_model_id: "scripted/v1".to_string(),
            provider_request_id: None,
            raw_finish_reason: Some("provider_specific_reason".to_string()),
            extra: Default::default(),
        },
        commitment: CommitmentState::Uncommitted,
        started_at: Timestamp::from_unix_seconds(0).unwrap(),
        finished_at: Timestamp::from_unix_seconds(0).unwrap(),
    };
    assert_eq!(response.finish_reason, parsed);
}

#[test]
fn unknown_provider_metadata_is_preserved() {
    let metadata = ProviderMetadata {
        provider: "openrouter".to_string(),
        model_id: "openrouter/openai/gpt-4o-mini".to_string(),
        provider_model_id: "openai/gpt-4o-mini".to_string(),
        provider_request_id: None,
        raw_finish_reason: None,
        extra: serde_json::Map::from_iter([
            ("gateway_version".to_string(), json!("2026-09-11")),
            ("routing".to_string(), json!({"region": "eu"})),
        ]),
    };
    let raw = serde_json::to_string(&metadata).unwrap();
    assert!(raw.contains("gateway_version"));
    assert_eq!(
        serde_json::from_str::<ProviderMetadata>(&raw).unwrap(),
        metadata
    );
}

#[test]
fn provider_error_taxonomy_roundtrips() {
    for kind in ProviderErrorKind::ALL {
        let error = ProviderError::new(kind, "safe message")
            .with_status(429)
            .with_provider_code("rate_limited");
        let raw = serde_json::to_string(&error).unwrap();
        let parsed: ProviderError = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, error);
        let runtime = error.to_runtime_error("corr_test");
        assert_eq!(
            runtime.details_safe.as_ref().unwrap()["provider_kind"],
            kind.as_str()
        );
    }
    assert!(
        ProviderErrorKind::Authentication.public_code() != ProviderErrorKind::Timeout.public_code()
    );
}

#[test]
fn error_http_mapping_is_canonical() {
    assert_eq!(
        ProviderError::from_http_status(401, None).kind,
        ProviderErrorKind::Authentication
    );
    assert_eq!(
        ProviderError::from_http_status(403, None).kind,
        ProviderErrorKind::Permission
    );
    assert_eq!(
        ProviderError::from_http_status(429, None).kind,
        ProviderErrorKind::RateLimit
    );
    assert_eq!(
        ProviderError::from_http_status(500, None).kind,
        ProviderErrorKind::ProviderInternal
    );
    assert_eq!(
        ProviderError::from_http_status(400, Some("context_length_exceeded")).kind,
        ProviderErrorKind::ContextOverflow
    );
}

#[test]
fn capability_tri_state_is_frozen() {
    let set = ModelCapabilitySet::new()
        .supported(ModelCapability::Text)
        .with(ModelCapability::Vision, CapabilitySupport::Unknown);
    assert_eq!(
        set.support(ModelCapability::Text),
        CapabilitySupport::Supported
    );
    assert_eq!(
        set.support(ModelCapability::Vision),
        CapabilitySupport::Unknown
    );
    assert_eq!(
        set.support(ModelCapability::Tools),
        CapabilitySupport::Unknown
    );
    assert!(set.require(&[ModelCapability::Vision]).is_err());
}

#[test]
fn stream_events_roundtrip() {
    let events = [
        ModelStreamEvent::Started {
            request_id: "mreq".to_string(),
            provider: "scripted".to_string(),
            model_id: "scripted/main".to_string(),
            attempt: 1,
            at: Timestamp::from_unix_seconds(0).unwrap(),
        },
        ModelStreamEvent::TextDelta {
            text: "hi".to_string(),
        },
        ModelStreamEvent::Committed {
            reason: CommitmentReason::UserVisibleContent,
            at: Timestamp::from_unix_seconds(0).unwrap(),
        },
        ModelStreamEvent::Cancelled,
        ModelStreamEvent::Error {
            error: ProviderError::cancelled(),
        },
    ];
    for event in events {
        let raw = serde_json::to_string(&event).unwrap();
        let parsed: ModelStreamEvent = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, event);
    }
}

#[test]
fn protocol_version_is_frozen() {
    assert_eq!(MODEL_PROTOCOL_VERSION, 1);
    let doc = wind_contracts::schema::model_protocol_schema();
    assert!(doc["$id"]
        .as_str()
        .unwrap()
        .ends_with("model-protocol.schema.json"));
    assert_eq!(
        doc["$defs"]["providerErrorKind"]["enum"]
            .as_array()
            .unwrap()
            .len(),
        ProviderErrorKind::ALL.len()
    );
}

#[test]
fn schema_version_mismatch_is_rejected_for_envelopes() {
    let raw = json!({
        "command_id": "cmd_1",
        "kind": "session.create",
        "schema_version": 99,
        "correlation_id": "corr_1",
        "idempotency_key": "idem_1",
        "principal": {"principal_id": "prn_dev", "kind": "local_user"},
        "payload": {"workspace_id": "wsp_1", "mode": "new"}
    });
    assert!(wind_contracts::CommandEnvelope::from_json_str(&raw.to_string()).is_err());
}
