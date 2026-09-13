//! Deterministic scripted provider (G03-04).
//!
//! CI must not depend on the internet, credentials, provider uptime or pricing;
//! the scripted adapter is the test oracle for the gateway, the assembler,
//! commitment, cancellation and the agent runtime.

use crate::adapter::{AdapterRequest, ProviderAdapter, StreamSink};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use wind_contracts::model::{
    CancelToken, FinishReason, ModelStreamEvent, ProviderError, ProviderErrorKind, Usage,
};
use wind_model_catalog::ProviderProtocol;
use wind_secrets::SecretValue;

/// One deterministic provider step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScriptedStep {
    TextDelta {
        text: String,
        #[serde(default)]
        delay_ms: u64,
    },
    ReasoningDelta {
        text: String,
        #[serde(default)]
        delay_ms: u64,
    },
    ToolCallStart {
        index: u32,
        #[serde(default)]
        provider_call_id: Option<String>,
        tool_name: String,
    },
    ToolCallArguments {
        index: u32,
        delta: String,
    },
    ToolCallEnd {
        index: u32,
    },
    Usage {
        usage: Usage,
    },
    Finish {
        reason: String,
    },
    /// Fail with the canonical retryable rate-limit error.
    RateLimit {
        #[serde(default)]
        retry_after_ms: Option<u64>,
    },
    /// Sleep (cancellable) and then fail with TIMEOUT.
    Timeout {
        #[serde(default = "default_timeout_delay")]
        delay_ms: u64,
    },
    ConnectionReset,
    MalformedChunk,
    /// Emit the given text twice (duplicate chunk stream).
    Duplicate {
        text: String,
    },
    /// Emit text and then fail with STREAM_INTERRUPTED.
    Interrupt {
        text: String,
    },
    /// Pure cancellable sleep (slow provider).
    Sleep {
        #[serde(default = "default_timeout_delay")]
        delay_ms: u64,
    },
}

fn default_timeout_delay() -> u64 {
    60_000
}

impl ScriptedStep {
    pub fn text(text: impl Into<String>) -> Self {
        ScriptedStep::TextDelta {
            text: text.into(),
            delay_ms: 0,
        }
    }
}

/// Named deterministic scenario.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptedScenario {
    pub id: String,
    pub steps: Vec<ScriptedStep>,
    /// Optional per-model-call step sequences. When non-empty, model call N
    /// uses `responses[min(N, len - 1)]`; the last response repeats. This is
    /// how multi-turn coding flows (tool call -> tool call -> final answer)
    /// are scripted deterministically.
    #[serde(default)]
    pub responses: Vec<Vec<ScriptedStep>>,
}

impl ScriptedScenario {
    pub fn new(id: impl Into<String>, steps: Vec<ScriptedStep>) -> Self {
        Self {
            id: id.into(),
            steps,
            responses: Vec::new(),
        }
    }

    /// A multi-call scenario: each entry is the response for one model call.
    pub fn with_responses(id: impl Into<String>, responses: Vec<Vec<ScriptedStep>>) -> Self {
        Self {
            id: id.into(),
            steps: Vec::new(),
            responses,
        }
    }

    /// SHA-256 of the G04 acceptance fixture `bug.txt` ("broken\n").
    pub const G04_BUG_ORIGINAL_HASH: &'static str =
        "cdd6c109503d4e19cad782eef4d9ba162af0d84727445edbb9d300df1adc6048";

    /// Built-in scenarios used by tests, the CLI demo and the fault matrix.
    pub const IDS: [&'static str; 25] = [
        "text-basic",
        "text-unicode",
        "text-empty",
        "tool-call",
        "tool-call-fragmented",
        "usage-partial",
        "rate-limit",
        "timeout",
        "connection-reset",
        "malformed",
        "duplicate-chunks",
        "interrupt-after-text",
        "fail-before-token",
        "rate-limit-immediate",
        "timeout-before-token",
        "g04-fix-bug",
        "g04-no-verify",
        "g04-path-escape",
        "g04-approval-write",
        "g04-cancel-process",
        "g04-failed-verification",
        "g04-empty-completion",
        "g04-empty-then-fix",
        "g04-length-then-fix",
        "g04-invalid-args",
    ];

    /// Slow stream used by the cancellation/E2E demo.
    pub fn builtin(id: &str) -> Option<Self> {
        if let Some(responses) = Self::g04_responses(id) {
            return Some(Self::with_responses(id, responses));
        }
        let steps = match id {
            "text-basic" => vec![
                ScriptedStep::text("Hello"),
                ScriptedStep::text(" from"),
                ScriptedStep::text(" WindAgent"),
            ],
            "text-unicode" => vec![
                ScriptedStep::text("Xin chào "),
                ScriptedStep::text("🌏 WindAgent"),
            ],
            "text-empty" => vec![],
            "tool-call" => vec![
                ScriptedStep::text("Let me check. "),
                ScriptedStep::ToolCallStart {
                    index: 0,
                    provider_call_id: Some("call_scripted_1".to_string()),
                    tool_name: "read_file".to_string(),
                },
                ScriptedStep::ToolCallArguments {
                    index: 0,
                    delta: "{\"path\":\"README.md\"}".to_string(),
                },
                ScriptedStep::ToolCallEnd { index: 0 },
                ScriptedStep::Usage {
                    usage: Usage {
                        input_tokens: Some(12),
                        output_tokens: Some(7),
                        reasoning_tokens: None,
                        cache_read_tokens: None,
                        cache_write_tokens: None,
                        total_tokens: None,
                        cost_usd: None,
                        cost_source: None,
                    },
                },
                ScriptedStep::Finish {
                    reason: "tool_calls".to_string(),
                },
            ],
            "tool-call-fragmented" => vec![
                ScriptedStep::ToolCallStart {
                    index: 0,
                    provider_call_id: Some("call_scripted_2".to_string()),
                    tool_name: "read_file".to_string(),
                },
                ScriptedStep::ToolCallArguments {
                    index: 0,
                    delta: "{\"path\":\"RE".to_string(),
                },
                ScriptedStep::ToolCallArguments {
                    index: 0,
                    delta: "ADME.md\"}".to_string(),
                },
                ScriptedStep::ToolCallEnd { index: 0 },
                ScriptedStep::Finish {
                    reason: "tool_calls".to_string(),
                },
            ],
            "usage-partial" => vec![
                ScriptedStep::text("partial usage"),
                ScriptedStep::Usage {
                    usage: Usage {
                        input_tokens: Some(9),
                        output_tokens: None,
                        ..Usage::default()
                    },
                },
            ],
            "rate-limit" => vec![
                ScriptedStep::text("before limit"),
                ScriptedStep::RateLimit {
                    retry_after_ms: Some(1),
                },
            ],
            "timeout" => vec![
                ScriptedStep::text("before timeout"),
                ScriptedStep::Timeout { delay_ms: 60_000 },
            ],
            "connection-reset" => vec![
                ScriptedStep::text("before reset"),
                ScriptedStep::ConnectionReset,
            ],
            "malformed" => vec![
                ScriptedStep::text("before malformed"),
                ScriptedStep::MalformedChunk,
            ],
            "duplicate-chunks" => vec![ScriptedStep::Duplicate {
                text: "Hello".to_string(),
            }],
            "interrupt-after-text" => vec![ScriptedStep::Interrupt {
                text: "Partial".to_string(),
            }],
            "fail-before-token" => vec![ScriptedStep::ConnectionReset],
            "rate-limit-immediate" => vec![ScriptedStep::RateLimit {
                retry_after_ms: Some(1),
            }],
            "timeout-before-token" => vec![ScriptedStep::Timeout { delay_ms: 60_000 }],
            _ => return None,
        };
        Some(Self::new(id, steps))
    }

    /// Multi-turn G04 coding scenarios. Response N is used for model call N;
    /// the last response repeats.
    fn g04_responses(id: &str) -> Option<Vec<Vec<ScriptedStep>>> {
        fn tool_call(
            provider_call_id: &str,
            tool_name: &str,
            arguments: &str,
        ) -> Vec<ScriptedStep> {
            vec![
                ScriptedStep::ToolCallStart {
                    index: 0,
                    provider_call_id: Some(provider_call_id.to_string()),
                    tool_name: tool_name.to_string(),
                },
                ScriptedStep::ToolCallArguments {
                    index: 0,
                    delta: arguments.to_string(),
                },
                ScriptedStep::ToolCallEnd { index: 0 },
            ]
        }

        fn tool_turn(calls: Vec<Vec<ScriptedStep>>) -> Vec<ScriptedStep> {
            let mut steps: Vec<ScriptedStep> = calls.into_iter().flatten().collect();
            steps.push(ScriptedStep::Finish {
                reason: "tool_calls".to_string(),
            });
            steps
        }

        fn final_turn(text: &str) -> Vec<ScriptedStep> {
            vec![
                ScriptedStep::text(text),
                ScriptedStep::Finish {
                    reason: "stop".to_string(),
                },
            ]
        }

        let responses = match id {
            "g04-fix-bug" => vec![
                tool_turn(vec![tool_call(
                    "call_g04_read",
                    "read_file",
                    r#"{"path":"bug.txt"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_g04_write",
                    "write_file",
                    &format!(
                        r#"{{"path":"bug.txt","content":"fixed\n","expected_hash":"{}"}}"#,
                        Self::G04_BUG_ORIGINAL_HASH
                    ),
                )]),
                final_turn("Fixed the bug."),
            ],
            "g04-no-verify" => vec![
                tool_turn(vec![tool_call(
                    "call_g04_create",
                    "write_file",
                    r#"{"path":"created.txt","content":"created","create":true}"#,
                )]),
                final_turn("Done."),
            ],
            "g04-path-escape" => vec![
                tool_turn(vec![tool_call(
                    "call_g04_escape",
                    "write_file",
                    r#"{"path":"../outside.txt","content":"escaped"}"#,
                )]),
                final_turn("Done."),
            ],
            "g04-approval-write" => vec![
                tool_turn(vec![tool_call(
                    "call_g04_approve",
                    "write_file",
                    r#"{"path":"approved.txt","content":"approved"}"#,
                )]),
                final_turn("Done."),
            ],
            "g04-cancel-process" => vec![
                tool_turn(vec![tool_call(
                    "call_g04_exec",
                    "exec",
                    r#"{"executable":"powershell","args":["-NoProfile","-Command","Start-Sleep -Seconds 30"],"timeout_ms":30000}"#,
                )]),
                final_turn("Done."),
            ],
            "g04-failed-verification" => vec![
                tool_turn(vec![tool_call(
                    "call_g04_write",
                    "write_file",
                    &format!(
                        r#"{{"path":"bug.txt","content":"fixed\n","expected_hash":"{}"}}"#,
                        Self::G04_BUG_ORIGINAL_HASH
                    ),
                )]),
                final_turn("Done."),
            ],
            // A provider that reports a clean stop with no content at all.
            // The last response repeats, so a runtime that treats it as a
            // final answer would "complete" without any output.
            "g04-empty-completion" => vec![vec![ScriptedStep::Finish {
                reason: "stop".to_string(),
            }]],
            // One empty completion, then a valid fix. Proves the empty round
            // is recoverable within the same turn.
            "g04-empty-then-fix" => vec![
                vec![ScriptedStep::Finish {
                    reason: "stop".to_string(),
                }],
                tool_turn(vec![tool_call(
                    "call_g04_read",
                    "read_file",
                    r#"{"path":"bug.txt"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_g04_write",
                    "write_file",
                    &format!(
                        r#"{{"path":"bug.txt","content":"fixed\n","expected_hash":"{}"}}"#,
                        Self::G04_BUG_ORIGINAL_HASH
                    ),
                )]),
                final_turn("Fixed the bug."),
            ],
            // One truncated response (finish_reason=length, no usable output),
            // then a valid fix.
            "g04-length-then-fix" => vec![
                vec![ScriptedStep::Finish {
                    reason: "length".to_string(),
                }],
                tool_turn(vec![tool_call(
                    "call_g04_read",
                    "read_file",
                    r#"{"path":"bug.txt"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_g04_write",
                    "write_file",
                    &format!(
                        r#"{{"path":"bug.txt","content":"fixed\n","expected_hash":"{}"}}"#,
                        Self::G04_BUG_ORIGINAL_HASH
                    ),
                )]),
                final_turn("Fixed the bug."),
            ],
            // A tool call whose arguments are not valid JSON. The normalizer
            // marks it invalid; the runtime must not dispatch it.
            "g04-invalid-args" => vec![
                tool_turn(vec![tool_call(
                    "call_g04_invalid",
                    "edit_file",
                    r#"{"path":"bug.txt","#,
                )]),
                final_turn("Could not edit; reporting instead."),
            ],
            _ => return None,
        };
        Some(responses)
    }

    /// Slow stream: one visible chunk, then a long cancellable sleep.
    pub fn slow(id: &str) -> Self {
        Self::new(
            id,
            vec![
                ScriptedStep::text("Partial answer. "),
                ScriptedStep::Sleep { delay_ms: 60_000 },
                ScriptedStep::Finish {
                    reason: "stop".to_string(),
                },
            ],
        )
    }
}

/// Deterministic adapter. The scenario is consumed on every call; call counts
/// are exposed so capability/budget tests can assert zero provider calls.
#[derive(Debug)]
pub struct ScriptedAdapter {
    provider_id: String,
    scenario: ScriptedScenario,
    /// Optional per-call scenario sequence (used by fault-injection tests);
    /// the last scenario repeats when exhausted.
    sequence: Option<std::sync::Mutex<std::collections::VecDeque<ScriptedScenario>>>,
    calls: AtomicU64,
}

impl ScriptedAdapter {
    pub fn new(provider_id: impl Into<String>, scenario: ScriptedScenario) -> Self {
        Self {
            provider_id: provider_id.into(),
            scenario,
            sequence: None,
            calls: AtomicU64::new(0),
        }
    }

    /// Adapter that returns a different scenario for each physical attempt
    /// (e.g. first call fails, second succeeds). Used to prove retry/fallback
    /// policy without real providers.
    pub fn with_sequence(provider_id: impl Into<String>, scenarios: Vec<ScriptedScenario>) -> Self {
        let mut queue: std::collections::VecDeque<ScriptedScenario> = scenarios.into();
        let first = queue
            .pop_front()
            .unwrap_or_else(|| ScriptedScenario::new("empty", Vec::new()));
        queue.push_front(first.clone());
        Self {
            provider_id: provider_id.into(),
            scenario: first,
            sequence: Some(std::sync::Mutex::new(queue)),
            calls: AtomicU64::new(0),
        }
    }

    pub fn from_scenario_id(scenario_id: &str) -> Option<Self> {
        ScriptedScenario::builtin(scenario_id).map(|scenario| Self::new("scripted", scenario))
    }

    pub fn scenario_id(&self) -> &str {
        &self.scenario.id
    }

    pub fn call_count(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }

    fn take_scenario(&self) -> ScriptedScenario {
        if let Some(sequence) = &self.sequence {
            let mut queue = sequence.lock().expect("scripted sequence poisoned");
            return if queue.len() > 1 {
                queue.pop_front().unwrap_or_else(|| self.scenario.clone())
            } else {
                queue
                    .front()
                    .cloned()
                    .unwrap_or_else(|| self.scenario.clone())
            };
        }
        if self.scenario.responses.is_empty() {
            return self.scenario.clone();
        }
        // `stream` increments the call counter before selecting; call N (1
        // based) uses responses[N - 1] with the last response repeating.
        let call_index = self.calls.load(Ordering::SeqCst).saturating_sub(1) as usize;
        let last = self.scenario.responses.len() - 1;
        let index = call_index.min(last);
        let mut scenario = self.scenario.clone();
        scenario.steps = self.scenario.responses[index].clone();
        scenario
    }
}

impl ProviderAdapter for ScriptedAdapter {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn protocol(&self) -> ProviderProtocol {
        ProviderProtocol::Scripted
    }

    fn stream(
        &self,
        request: &AdapterRequest,
        _credential: Option<&SecretValue>,
        sink: &mut dyn StreamSink,
        cancel: &CancelToken,
    ) -> Result<(), ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let scenario = self.take_scenario();
        sink.emit(ModelStreamEvent::Started {
            request_id: request.request_id.clone(),
            provider: self.provider_id.clone(),
            model_id: request.model_id.clone(),
            attempt: request.attempt,
            at: wind_domain::Timestamp::now_utc(),
        })?;

        let mut finish = FinishReason::Stop;
        let mut usage = Usage::default();
        let mut last_text: Option<String> = None;

        for step in &scenario.steps {
            cancel.check().map_err(|_| ProviderError::cancelled())?;
            match step {
                ScriptedStep::TextDelta { text, delay_ms } => {
                    sleep_cancellable(*delay_ms, cancel)?;
                    sink.emit(ModelStreamEvent::TextDelta { text: text.clone() })?;
                    last_text = Some(text.clone());
                }
                ScriptedStep::ReasoningDelta { text, delay_ms } => {
                    sleep_cancellable(*delay_ms, cancel)?;
                    sink.emit(ModelStreamEvent::ReasoningDelta { text: text.clone() })?;
                }
                ScriptedStep::ToolCallStart {
                    index,
                    provider_call_id,
                    tool_name,
                } => {
                    sink.emit(ModelStreamEvent::ToolCallStarted {
                        index: *index,
                        provider_call_id: provider_call_id.clone(),
                        tool_name: Some(tool_name.clone()),
                    })?;
                }
                ScriptedStep::ToolCallArguments { index, delta } => {
                    sink.emit(ModelStreamEvent::ToolCallArgumentsDelta {
                        index: *index,
                        arguments_delta: delta.clone(),
                    })?;
                }
                ScriptedStep::ToolCallEnd { .. } => {}
                ScriptedStep::Usage { usage: update } => {
                    usage = update.clone();
                    sink.emit(ModelStreamEvent::UsageUpdate {
                        usage: update.clone(),
                    })?;
                }
                ScriptedStep::Finish { reason } => {
                    finish = FinishReason::parse(reason);
                }
                ScriptedStep::RateLimit { retry_after_ms } => {
                    let mut error = ProviderError::new(
                        ProviderErrorKind::RateLimit,
                        "scripted provider rate limit",
                    );
                    if let Some(retry) = retry_after_ms {
                        error = error.with_retry_after_ms(*retry);
                    }
                    return Err(error);
                }
                ScriptedStep::Timeout { delay_ms } => {
                    sleep_cancellable(*delay_ms, cancel)?;
                    return Err(ProviderError::new(
                        ProviderErrorKind::Timeout,
                        "scripted provider timeout",
                    ));
                }
                ScriptedStep::ConnectionReset => {
                    return Err(ProviderError::new(
                        ProviderErrorKind::Connection,
                        "scripted provider connection reset",
                    ));
                }
                ScriptedStep::MalformedChunk => {
                    return Err(crate::adapter::malformed(
                        "scripted provider emitted a malformed chunk",
                    ));
                }
                ScriptedStep::Duplicate { text } => {
                    sink.emit(ModelStreamEvent::TextDelta { text: text.clone() })?;
                    sink.emit(ModelStreamEvent::TextDelta { text: text.clone() })?;
                    last_text = Some(text.clone());
                }
                ScriptedStep::Interrupt { text } => {
                    sink.emit(ModelStreamEvent::TextDelta { text: text.clone() })?;
                    return Err(ProviderError::new(
                        ProviderErrorKind::StreamInterrupted,
                        "scripted provider stream interrupted",
                    ));
                }
                ScriptedStep::Sleep { delay_ms } => {
                    sleep_cancellable(*delay_ms, cancel)?;
                }
            }
        }

        let _ = last_text;
        sink.emit(ModelStreamEvent::Completed {
            finish_reason: finish,
            usage,
            provider_request_id: Some(format!("scripted-{}", scenario.id)),
        })?;
        Ok(())
    }
}

/// Sleep in small slices so cancellation is observed promptly.
fn sleep_cancellable(delay_ms: u64, cancel: &CancelToken) -> Result<(), ProviderError> {
    let mut remaining = delay_ms;
    while remaining > 0 {
        cancel.check().map_err(|_| ProviderError::cancelled())?;
        let slice = remaining.min(10);
        std::thread::sleep(Duration::from_millis(slice));
        remaining -= slice;
    }
    cancel.check().map_err(|_| ProviderError::cancelled())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::SinkOutcome;
    use wind_contracts::model::ModelStreamEvent;

    #[derive(Default)]
    struct Collector {
        events: Vec<ModelStreamEvent>,
    }

    impl StreamSink for Collector {
        fn emit(&mut self, event: ModelStreamEvent) -> Result<SinkOutcome, ProviderError> {
            self.events.push(event);
            Ok(SinkOutcome::Continue)
        }
    }

    fn request(scenario: &str) -> AdapterRequest {
        AdapterRequest {
            request_id: format!("mreq_{scenario}"),
            provider_instance_id: "scripted-main".to_string(),
            endpoint: None,
            protocol: ProviderProtocol::Scripted,
            model_id: "scripted/main".to_string(),
            provider_model_id: "scripted/v1".to_string(),
            messages: Vec::new(),
            tools: Vec::new(),
            structured_output: None,
            generation: Default::default(),
            provider_options: None,
            timeouts: Default::default(),
            attempt: 1,
        }
    }

    #[test]
    fn text_scenario_streams_deterministic_chunks() {
        let adapter = ScriptedAdapter::from_scenario_id("text-basic").unwrap();
        let mut collector = Collector::default();
        adapter
            .stream(
                &request("text-basic"),
                None,
                &mut collector,
                &CancelToken::new(),
            )
            .unwrap();
        let text: String = collector
            .events
            .iter()
            .filter_map(|event| match event {
                ModelStreamEvent::TextDelta { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Hello from WindAgent");
        assert_eq!(adapter.call_count(), 1);
    }

    #[test]
    fn cancellation_interrupts_slow_stream() {
        let adapter = ScriptedAdapter::new("scripted", ScriptedScenario::slow("slow"));
        let cancel = CancelToken::new();
        let cancel_clone = cancel.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            cancel_clone.cancel();
        });
        let mut collector = Collector::default();
        let started = std::time::Instant::now();
        let error = adapter
            .stream(&request("slow"), None, &mut collector, &cancel)
            .unwrap_err();
        handle.join().unwrap();
        assert_eq!(error.kind, ProviderErrorKind::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
