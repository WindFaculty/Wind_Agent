//! Streaming assembler (G03-08) and stream commitment (G03-10).
//!
//! Provider fragments are normalized into a logical response. Commitment is
//! decided here: the first user-visible content (or an explicit external
//! action, reserved for G04 tool dispatch) commits the stream; after that the
//! gateway must never retry or fall back on another provider. Moved from
//! `wind-model-gateway` at P05.

use crate::domain::pricing::{CostEstimate, Pricing};
use crate::domain::request::ModelRequest;
use crate::domain::response::{
    CanonicalToolCall, CommitmentReason, CommitmentState, FinishReason, ModelResponse,
    ProviderMetadata, ToolCallStatus, Usage, ESTIMATED_COST_SOURCE,
};
use crate::domain::stream::ModelStreamEvent;
use crate::domain::{ProviderError, ProviderErrorKind};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use wind_kernel::{IdKind, IdSource, Timestamp, ToolCallId};

/// Best-effort token count for text we already hold: one token per four
/// characters. No tokenizer dependency — and no better than a guess.
// ponytail: char/4 heuristic, off by ~15% for English and ~40% for CJK.
// Upgrade to a real tokenizer when a wrong number starts making financial decisions.
pub fn estimated_tokens(chars: usize) -> u64 {
    chars.div_ceil(4) as u64
}

#[derive(Debug)]
struct ToolAccumulator {
    provider_call_id: Option<String>,
    name: String,
    arguments: String,
}

/// Accumulates canonical stream events into one logical response.
pub struct StreamAssembler {
    request_id: String,
    ids: Arc<dyn IdSource>,
    provider: Option<ProviderMetadata>,
    text: String,
    reasoning: String,
    tools: BTreeMap<u32, ToolAccumulator>,
    tool_calls: Vec<CanonicalToolCall>,
    usage: Usage,
    finish: Option<FinishReason>,
    provider_request_id: Option<String>,
    commitment: CommitmentState,
    started_at: Option<Timestamp>,
    finished_at: Option<Timestamp>,
    /// Serialized request size in characters, once the caller supplied the
    /// request. The only source of the input-side estimate.
    request_chars: Option<usize>,
    /// Characters this assembler forwarded downstream as model output
    /// (visible text plus reasoning, which is billed as output per ADR-008).
    output_chars: usize,
    /// Verified catalog pricing. Without it the estimate stays UNKNOWN: the
    /// assembler never invents a price.
    pricing: Option<Pricing>,
    saw_completed: bool,
    saw_error: Option<ProviderError>,
    saw_started: bool,
    saw_activity: bool,
    saw_visible_output: bool,
    saw_tool_calls: bool,
}

impl StreamAssembler {
    pub fn new(request_id: impl Into<String>, ids: Arc<dyn IdSource>) -> Self {
        Self {
            request_id: request_id.into(),
            ids,
            provider: None,
            text: String::new(),
            reasoning: String::new(),
            tools: BTreeMap::new(),
            tool_calls: Vec::new(),
            usage: Usage::default(),
            finish: None,
            provider_request_id: None,
            commitment: CommitmentState::Uncommitted,
            started_at: None,
            finished_at: None,
            request_chars: None,
            output_chars: 0,
            pricing: None,
            saw_completed: false,
            saw_error: None,
            saw_started: false,
            saw_activity: false,
            saw_visible_output: false,
            saw_tool_calls: false,
        }
    }

    /// Verified catalog pricing for the routed model, used only to turn an
    /// estimate into USD. `None` leaves a missing usage UNKNOWN.
    pub fn with_pricing(mut self, pricing: Option<Pricing>) -> Self {
        self.pricing = pricing;
        self
    }

    /// Supply the request whose serialized size seeds the input-side estimate.
    /// It is serialized here so the counted text is exactly the logical request
    /// this attempt was built from; a request that cannot be serialized is
    /// simply not estimated (UNKNOWN, never zero).
    pub fn note_request(&mut self, request: &ModelRequest) {
        if let Ok(body) = serde_json::to_string(request) {
            self.request_chars = Some(body.chars().count());
        }
    }

    /// True once the adapter emitted the `Started` event: a dispatch happened
    /// even if no stream payload ever arrived.
    pub fn saw_started(&self) -> bool {
        self.saw_started
    }

    /// True once any stream payload proved the transport is alive (text,
    /// reasoning, usage or tool fragments).
    pub fn saw_activity(&self) -> bool {
        self.saw_activity
    }

    /// True once user-visible text was emitted (which also commits the stream).
    pub fn saw_visible_output(&self) -> bool {
        self.saw_visible_output
    }

    /// True once tool-call fragments were emitted. After this point the
    /// attempt is action-bearing and must never be retried or stitched.
    pub fn saw_tool_calls(&self) -> bool {
        self.saw_tool_calls
    }

    pub fn committed(&self) -> bool {
        self.commitment.is_committed()
    }

    pub fn commitment(&self) -> &CommitmentState {
        &self.commitment
    }

    pub fn commitment_reason(&self) -> Option<CommitmentReason> {
        match &self.commitment {
            CommitmentState::Committed { reason, .. } => Some(*reason),
            CommitmentState::Uncommitted => None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn reasoning(&self) -> &str {
        &self.reasoning
    }

    pub fn usage(&self) -> &Usage {
        &self.usage
    }

    pub fn finish_reason(&self) -> Option<&FinishReason> {
        self.finish.as_ref()
    }

    pub fn saw_completed(&self) -> bool {
        self.saw_completed
    }

    pub fn saw_error(&self) -> Option<&ProviderError> {
        self.saw_error.as_ref()
    }

    /// Commit with an external action (reserved for G04 tool dispatch).
    pub fn commit_external_action(&mut self) -> Option<ModelStreamEvent> {
        if self.commitment.is_committed() {
            return None;
        }
        let at = Timestamp::now_utc();
        let reason = CommitmentReason::ExternalAction;
        self.commitment = CommitmentState::Committed { reason, at };
        Some(ModelStreamEvent::Committed { reason, at })
    }

    /// Observe one adapter event; returns the events to forward downstream
    /// (including synthesized `Committed` / `ToolCallCompleted`).
    pub fn observe(
        &mut self,
        event: ModelStreamEvent,
    ) -> Result<Vec<ModelStreamEvent>, ProviderError> {
        let mut forward = Vec::new();
        match event {
            ModelStreamEvent::Started {
                request_id,
                provider,
                model_id,
                attempt,
                at,
            } => {
                self.saw_started = true;
                self.started_at = Some(at);
                self.provider = Some(ProviderMetadata {
                    provider,
                    model_id: model_id.clone(),
                    provider_model_id: model_id,
                    provider_request_id: None,
                    raw_finish_reason: None,
                    extra: Default::default(),
                });
                forward.push(ModelStreamEvent::Started {
                    request_id,
                    provider: self.provider.as_ref().unwrap().provider.clone(),
                    model_id: self.provider.as_ref().unwrap().model_id.clone(),
                    attempt,
                    at,
                });
            }
            ModelStreamEvent::TextDelta { text } => {
                self.saw_activity = true;
                self.saw_visible_output = true;
                if !self.commitment.is_committed() {
                    let at = Timestamp::now_utc();
                    let reason = CommitmentReason::UserVisibleContent;
                    self.commitment = CommitmentState::Committed { reason, at };
                    forward.push(ModelStreamEvent::Committed { reason, at });
                }
                self.text.push_str(&text);
                // Counted where the delta is forwarded: the estimate can never
                // disagree with what the consumer actually received.
                self.output_chars += text.chars().count();
                forward.push(ModelStreamEvent::TextDelta { text });
            }
            ModelStreamEvent::ReasoningDelta { text } => {
                // Reasoning is never user-visible content and never commits.
                self.saw_activity = true;
                self.reasoning.push_str(&text);
                // Forwarded, and billed as output, so it is counted as output.
                self.output_chars += text.chars().count();
                forward.push(ModelStreamEvent::ReasoningDelta { text });
            }
            ModelStreamEvent::ToolCallStarted {
                index,
                provider_call_id,
                tool_name,
            } => {
                self.saw_activity = true;
                self.saw_tool_calls = true;
                let entry = self.tools.entry(index).or_insert_with(|| ToolAccumulator {
                    provider_call_id: None,
                    name: String::new(),
                    arguments: String::new(),
                });
                if provider_call_id.is_some() {
                    entry.provider_call_id = provider_call_id.clone();
                }
                if let Some(name) = &tool_name {
                    entry.name.push_str(name);
                }
                forward.push(ModelStreamEvent::ToolCallStarted {
                    index,
                    provider_call_id,
                    tool_name,
                });
            }
            ModelStreamEvent::ToolCallArgumentsDelta {
                index,
                arguments_delta,
            } => {
                self.saw_activity = true;
                self.saw_tool_calls = true;
                let entry = self.tools.entry(index).or_insert_with(|| ToolAccumulator {
                    provider_call_id: None,
                    name: String::new(),
                    arguments: String::new(),
                });
                entry.arguments.push_str(&arguments_delta);
                // Tool arguments are output the provider bills for.
                self.output_chars += arguments_delta.chars().count();
                forward.push(ModelStreamEvent::ToolCallArgumentsDelta {
                    index,
                    arguments_delta,
                });
            }
            ModelStreamEvent::ToolCallCompleted { .. } => {
                // Adapters do not emit this; the assembler owns completion.
            }
            ModelStreamEvent::UsageUpdate { usage } => {
                self.saw_activity = true;
                self.merge_usage(&usage);
                forward.push(ModelStreamEvent::UsageUpdate { usage });
            }
            ModelStreamEvent::Committed { .. } => {}
            ModelStreamEvent::Completed {
                finish_reason,
                usage,
                provider_request_id,
            } => {
                self.saw_activity = true;
                self.finish = Some(finish_reason.clone());
                self.merge_usage(&usage);
                // Phase 5 §6.3: only a genuinely completed stream may carry an
                // estimate, and only when the provider reported no usage at all.
                if self.usage.is_empty()
                    && !matches!(finish_reason, FinishReason::Cancelled | FinishReason::Error)
                {
                    self.apply_usage_estimate();
                }
                if provider_request_id.is_some() {
                    self.provider_request_id = provider_request_id.clone();
                }
                self.finished_at = Some(Timestamp::now_utc());
                self.saw_completed = true;
                for (index, completed) in self.flush_tool_calls()? {
                    forward.push(ModelStreamEvent::ToolCallCompleted {
                        index,
                        call_id: completed.call_id.clone(),
                        provider_call_id: completed.provider_call_id.clone(),
                        tool_name: completed.tool_name.clone(),
                        arguments: completed.arguments.clone(),
                        status: completed.status,
                    });
                }
                forward.push(ModelStreamEvent::Completed {
                    finish_reason,
                    usage: self.usage.clone().reconciled(),
                    provider_request_id,
                });
            }
            ModelStreamEvent::Cancelled => {
                self.finished_at = Some(Timestamp::now_utc());
                forward.push(ModelStreamEvent::Cancelled);
            }
            ModelStreamEvent::Error { error } => {
                self.saw_error = Some(error.clone());
                self.finished_at = Some(Timestamp::now_utc());
                forward.push(ModelStreamEvent::Error { error });
            }
        }
        Ok(forward)
    }

    fn merge_usage(&mut self, update: &Usage) {
        let mut merged = self.usage.clone();
        if update.input_tokens.is_some() {
            merged.input_tokens = update.input_tokens;
        }
        if update.output_tokens.is_some() {
            merged.output_tokens = update.output_tokens;
        }
        if update.cache_read_tokens.is_some() {
            merged.cache_read_tokens = update.cache_read_tokens;
        }
        if update.cache_write_tokens.is_some() {
            merged.cache_write_tokens = update.cache_write_tokens;
        }
        if update.reasoning_tokens.is_some() {
            merged.reasoning_tokens = update.reasoning_tokens;
        }
        if update.total_tokens.is_some() {
            merged.total_tokens = update.total_tokens;
        }
        if update.cost_usd.is_some() {
            merged.cost_usd = update.cost_usd;
            merged.cost_source = update.cost_source.clone();
        }
        self.usage = merged.reconciled();
    }

    /// Best-effort usage for a provider that reported none (Phase 5 §6.3).
    ///
    /// Every early return leaves the usage UNKNOWN: no request size, no
    /// verified price, or nothing was forwarded at all. A `0` is never
    /// invented — "we forwarded no characters" is not the same claim as "the
    /// model produced no tokens", so an empty response is UNKNOWN, not free
    /// (I14). See [`estimated_tokens`] for the accuracy ceiling.
    fn apply_usage_estimate(&mut self) {
        let Some(input_chars) = self.request_chars else {
            return;
        };
        let Some(pricing) = self.pricing.as_ref() else {
            return;
        };
        if self.output_chars == 0 {
            return;
        }
        let input = estimated_tokens(input_chars);
        let output = estimated_tokens(self.output_chars);
        let CostEstimate::Known { usd } = pricing.estimate(input, output) else {
            return;
        };
        self.usage.input_tokens = Some(input);
        self.usage.output_tokens = Some(output);
        self.usage.cost_usd = Some(usd);
        self.usage.cost_source = Some(ESTIMATED_COST_SOURCE.to_string());
    }

    /// Build the canonical calls for every accumulated tool call.
    ///
    /// Guarantee: a malformed tool call never destroys the other accumulated
    /// calls. Every name is validated before anything is consumed, and the
    /// canonical calls are only committed to `self` once the whole map has
    /// built successfully, so an error leaves `self.tools` and `self.tool_calls`
    /// exactly as they were.
    fn flush_tool_calls(&mut self) -> Result<Vec<(u32, CanonicalToolCall)>, ProviderError> {
        if self
            .tools
            .values()
            .any(|accumulator| accumulator.name.trim().is_empty())
        {
            return Err(ProviderError::new(
                ProviderErrorKind::MalformedResponse,
                "provider stream contained a tool call without a name",
            ));
        }
        let mut out = Vec::new();
        for (index, accumulator) in &self.tools {
            let (status, arguments) = validate_arguments(&accumulator.arguments);
            let call_id = ToolCallId::new(self.ids.next_id(IdKind::ToolCall)).map_err(|error| {
                ProviderError::new(
                    ProviderErrorKind::ProviderInternal,
                    format!("cannot allocate tool call id: {error}"),
                )
            })?;
            out.push((
                *index,
                CanonicalToolCall {
                    call_id,
                    provider_call_id: accumulator.provider_call_id.clone(),
                    tool_name: accumulator.name.clone(),
                    arguments,
                    status,
                },
            ));
        }
        self.tool_calls
            .extend(out.iter().map(|(_, call)| call.clone()));
        self.tools.clear();
        Ok(out)
    }

    /// Build the final canonical response. Only valid after a `Completed`
    /// event; a response is never fabricated.
    pub fn build_response(&self) -> Result<ModelResponse, ProviderError> {
        if !self.saw_completed {
            return Err(ProviderError::new(
                ProviderErrorKind::StreamInterrupted,
                "stream did not complete; no response is fabricated",
            ));
        }
        let finish_reason = self.finish.clone().ok_or_else(|| {
            ProviderError::new(
                ProviderErrorKind::MalformedResponse,
                "completed stream is missing a finish reason",
            )
        })?;
        let mut provider = self.provider.clone().ok_or_else(|| {
            ProviderError::new(
                ProviderErrorKind::MalformedResponse,
                "stream completed without a Started event",
            )
        })?;
        provider.provider_request_id = self.provider_request_id.clone();
        provider.raw_finish_reason = Some(finish_reason.as_str().to_string());
        let finished_at = self.finished_at.unwrap_or_else(Timestamp::now_utc);
        let response = ModelResponse {
            request_id: self.request_id.clone(),
            text: self.text.clone(),
            reasoning: self.reasoning.clone(),
            tool_calls: self.tool_calls.clone(),
            structured_output: None,
            usage: self.usage.clone().reconciled(),
            finish_reason,
            provider,
            commitment: self.commitment.clone(),
            started_at: self.started_at.unwrap_or(finished_at),
            finished_at,
        };
        response.validate()?;
        Ok(response)
    }
}

fn validate_arguments(raw: &str) -> (ToolCallStatus, Value) {
    if raw.trim().is_empty() {
        // No arguments is valid for a zero-argument tool.
        return (ToolCallStatus::Validated, Value::Object(Default::default()));
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(value) if value.is_object() => (ToolCallStatus::Validated, value),
        Ok(value) => (ToolCallStatus::Invalid, value),
        Err(_) => (ToolCallStatus::Invalid, Value::String(raw.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct FixedIds(AtomicU64);

    impl FixedIds {
        fn new() -> Self {
            Self(AtomicU64::new(0))
        }
    }

    impl IdSource for FixedIds {
        fn next_id(&self, kind: IdKind) -> String {
            let next = self.0.fetch_add(1, Ordering::SeqCst) + 1;
            format!("{}{next}", kind.prefix())
        }
    }

    fn assembler() -> StreamAssembler {
        StreamAssembler::new("mreq_test", Arc::new(FixedIds::new()))
    }

    fn started(assembler: &mut StreamAssembler) {
        assembler
            .observe(ModelStreamEvent::Started {
                request_id: "mreq_test".to_string(),
                provider: "scripted".to_string(),
                model_id: "scripted/main".to_string(),
                attempt: 1,
                at: Timestamp::from_unix_seconds(0).unwrap(),
            })
            .unwrap();
    }

    #[test]
    fn commitment_happens_on_first_visible_text() {
        let mut assembler = assembler();
        started(&mut assembler);
        let events = assembler
            .observe(ModelStreamEvent::TextDelta {
                text: "Hello".to_string(),
            })
            .unwrap();
        assert!(matches!(
            events.first(),
            Some(ModelStreamEvent::Committed {
                reason: CommitmentReason::UserVisibleContent,
                ..
            })
        ));
        assert!(assembler.committed());
    }

    #[test]
    fn reasoning_does_not_commit_or_become_content() {
        let mut assembler = assembler();
        started(&mut assembler);
        assembler
            .observe(ModelStreamEvent::ReasoningDelta {
                text: "thinking".to_string(),
            })
            .unwrap();
        assert!(!assembler.committed());
        assert!(assembler.text().is_empty());
        assert_eq!(assembler.reasoning(), "thinking");
    }

    #[test]
    fn fragmented_tool_arguments_are_validated_on_completion() {
        let mut assembler = assembler();
        started(&mut assembler);
        assembler
            .observe(ModelStreamEvent::ToolCallStarted {
                index: 0,
                provider_call_id: Some("call_1".to_string()),
                tool_name: Some("read_file".to_string()),
            })
            .unwrap();
        assembler
            .observe(ModelStreamEvent::ToolCallArgumentsDelta {
                index: 0,
                arguments_delta: "{\"path\":\"a".to_string(),
            })
            .unwrap();
        assembler
            .observe(ModelStreamEvent::ToolCallArgumentsDelta {
                index: 0,
                arguments_delta: ".txt\"}".to_string(),
            })
            .unwrap();
        let events = assembler
            .observe(ModelStreamEvent::Completed {
                finish_reason: FinishReason::ToolCalls,
                usage: Usage::default(),
                provider_request_id: None,
            })
            .unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            ModelStreamEvent::ToolCallCompleted {
                status: ToolCallStatus::Validated,
                ..
            }
        )));
        let response = assembler.build_response().unwrap();
        assert_eq!(response.tool_calls.len(), 1);
        assert_eq!(response.tool_calls[0].tool_name, "read_file");
        assert_eq!(response.tool_calls[0].arguments["path"], "a.txt");
    }

    #[test]
    fn invalid_tool_arguments_are_marked_invalid_not_dropped() {
        let mut assembler = assembler();
        started(&mut assembler);
        assembler
            .observe(ModelStreamEvent::ToolCallStarted {
                index: 0,
                provider_call_id: None,
                tool_name: Some("read_file".to_string()),
            })
            .unwrap();
        assembler
            .observe(ModelStreamEvent::ToolCallArgumentsDelta {
                index: 0,
                arguments_delta: "{not-json".to_string(),
            })
            .unwrap();
        assembler
            .observe(ModelStreamEvent::Completed {
                finish_reason: FinishReason::ToolCalls,
                usage: Usage::default(),
                provider_request_id: None,
            })
            .unwrap();
        let response = assembler.build_response().unwrap();
        assert_eq!(response.tool_calls[0].status, ToolCallStatus::Invalid);
    }

    #[test]
    fn nameless_tool_call_at_first_index_keeps_later_calls_accumulated() {
        let mut assembler = assembler();
        started(&mut assembler);
        assembler
            .observe(ModelStreamEvent::ToolCallStarted {
                index: 0,
                provider_call_id: Some("call_bad".to_string()),
                tool_name: Some("  ".to_string()),
            })
            .unwrap();
        assembler
            .observe(ModelStreamEvent::ToolCallStarted {
                index: 1,
                provider_call_id: Some("call_good".to_string()),
                tool_name: Some("read_file".to_string()),
            })
            .unwrap();
        assembler
            .observe(ModelStreamEvent::ToolCallArgumentsDelta {
                index: 1,
                arguments_delta: "{\"path\":\"a.txt\"}".to_string(),
            })
            .unwrap();
        let error = assembler
            .observe(ModelStreamEvent::Completed {
                finish_reason: FinishReason::ToolCalls,
                usage: Usage::default(),
                provider_request_id: None,
            })
            .unwrap_err();
        assert_eq!(error.kind, ProviderErrorKind::MalformedResponse);
        assert_eq!(
            error.message_safe,
            "provider stream contained a tool call without a name"
        );
        // The valid call at index 1 survived the malformed one at index 0.
        assert!(assembler.tool_calls.is_empty());
        assert_eq!(assembler.tools.len(), 2);
        assert_eq!(assembler.tools[&1].name, "read_file");
        assert_eq!(assembler.tools[&1].arguments, "{\"path\":\"a.txt\"}");
    }

    #[test]
    fn nameless_tool_call_at_last_index_keeps_earlier_calls_accumulated() {
        let mut assembler = assembler();
        started(&mut assembler);
        assembler
            .observe(ModelStreamEvent::ToolCallStarted {
                index: 0,
                provider_call_id: Some("call_good".to_string()),
                tool_name: Some("read_file".to_string()),
            })
            .unwrap();
        assembler
            .observe(ModelStreamEvent::ToolCallStarted {
                index: 1,
                provider_call_id: Some("call_bad".to_string()),
                tool_name: Some("  ".to_string()),
            })
            .unwrap();
        let error = assembler
            .observe(ModelStreamEvent::Completed {
                finish_reason: FinishReason::ToolCalls,
                usage: Usage::default(),
                provider_request_id: None,
            })
            .unwrap_err();
        assert_eq!(error.kind, ProviderErrorKind::MalformedResponse);
        assert_eq!(
            error.message_safe,
            "provider stream contained a tool call without a name"
        );
        // The valid call at index 0 survived the malformed one at index 1.
        assert!(assembler.tool_calls.is_empty());
        assert_eq!(assembler.tools.len(), 2);
        assert_eq!(assembler.tools[&0].name, "read_file");
    }

    #[test]
    fn response_is_not_fabricated_without_completion() {
        let mut assembler = assembler();
        started(&mut assembler);
        assembler
            .observe(ModelStreamEvent::TextDelta {
                text: "partial".to_string(),
            })
            .unwrap();
        assert!(assembler.build_response().is_err());
    }
}
