//! Declarative deterministic scenarios for the scripted provider
//! (split from `scripted.rs` at P05).

use serde::{Deserialize, Serialize};
use wind_model::domain::{ProviderErrorKind, Usage};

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
    /// Fail with an arbitrary canonical provider failure. Fault injection for
    /// the reliability matrix (auth, 503, model unavailable, ...).
    ProviderFailure {
        error_kind: ProviderErrorKind,
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        http_status: Option<u16>,
        #[serde(default)]
        provider_code: Option<String>,
        #[serde(default)]
        retry_after_ms: Option<u64>,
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

    /// SHA-256 of the P21 gate fixture `shared/src/lib.rs`
    /// ("pub fn helper() -> i32 { 0 }\n").
    pub const P21_SHARED_ORIGINAL_HASH: &'static str =
        "e4b88fd16d5c107df885ddb694f62f26f72154d9748532722c91ab5860284d7f";

    /// Built-in scenarios used by tests, the CLI demo and the fault matrix.
    pub const IDS: [&'static str; 32] = [
        "text-basic",
        "text-unicode",
        "text-empty",
        "text-pause",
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
        "g04-fix-bug-retry",
        "p15-duplicate-read",
        "p15-loop-read",
        "p15-loop-recovered",
        "p15-alternating-loop",
        "p21-gate-blind-write",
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
            "text-pause" => vec![
                ScriptedStep::TextDelta {
                    text: "A".to_string(),
                    delay_ms: 0,
                },
                ScriptedStep::TextDelta {
                    text: "B".to_string(),
                    delay_ms: 600,
                },
                ScriptedStep::TextDelta {
                    text: "C".to_string(),
                    delay_ms: 0,
                },
                ScriptedStep::Finish {
                    reason: "stop".to_string(),
                },
            ],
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
                    r#"{"path":"created.txt","content":"created"}"#,
                )]),
                final_turn("Done."),
            ],
            // The first PHYSICAL attempt fails and the retry of the SAME
            // logical request succeeds.
            //
            // This is the only builtin shape that puts two rows under one
            // `request_id`: every other multi-turn scenario spends one
            // logical request per model call, so `request_attempt` is 1 for
            // all of them. `dispatch.rs:60` counts physical attempts across
            // candidates and retries into that one counter, so a retry is
            // what makes it reach 2.
            //
            // `ConnectionReset` rather than `RateLimit`: `dispatch.rs:444-449`
            // treats `HealthEvent::RateLimited` as `route_cooling` and refuses
            // the same-route retry, so a rate limit would end the request
            // instead of retrying it. A single reset does not reach the
            // circuit-breaker threshold (3), so the retry is allowed.
            "g04-fix-bug-retry" => vec![
                vec![ScriptedStep::ConnectionReset],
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
                    r#"{"executable":"notepad","args":["verify.txt"],"timeout_ms":30000}"#,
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
            // P21.2: a blind write to an indexed target outside the analyzed
            // plan is blocked by the mutation gate; reading the target
            // authorizes the same write.
            "p21-gate-blind-write" => vec![
                tool_turn(vec![tool_call(
                    "call_p21_blind",
                    "write_file",
                    r#"{"path":"shared/src/lib.rs","content":"pub fn helper() -> i32 { 1 }\n"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_p21_read",
                    "read_file",
                    r#"{"path":"shared/src/lib.rs"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_p21_write",
                    "write_file",
                    &format!(
                        r#"{{"path":"shared/src/lib.rs","content":"pub fn helper() -> i32 {{ 1 }}\n","expected_hash":"{}"}}"#,
                        Self::P21_SHARED_ORIGINAL_HASH
                    ),
                )]),
                final_turn("Fixed the shared helper."),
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
            // P15.1: the same read-only call is proposed twice; the second
            // execution must be suppressed and the previous result reused.
            "p15-duplicate-read" => vec![
                tool_turn(vec![tool_call(
                    "call_p15_read_1",
                    "read_file",
                    r#"{"path":"bug.txt"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_p15_read_2",
                    "read_file",
                    r#"{"path":".\\bug.txt"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_p15_write",
                    "write_file",
                    &format!(
                        r#"{{"path":"bug.txt","content":"fixed\n","expected_hash":"{}"}}"#,
                        Self::G04_BUG_ORIGINAL_HASH
                    ),
                )]),
                final_turn("Fixed the bug."),
            ],
            // P15.2: an identical read repeats forever. The last response
            // repeats, so only the loop detector can stop the turn before the
            // model-call budget dies.
            "p15-loop-read" => vec![tool_turn(vec![tool_call(
                "call_p15_read",
                "read_file",
                r#"{"path":"bug.txt"}"#,
            )])],
            // P15.2 recovery: the detector nudges the model after the third
            // identical read and the model breaks out with the actual fix.
            "p15-loop-recovered" => vec![
                tool_turn(vec![tool_call(
                    "call_p15_read_1",
                    "read_file",
                    r#"{"path":"bug.txt"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_p15_read_2",
                    "read_file",
                    r#"{"path":"bug.txt"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_p15_read_3",
                    "read_file",
                    r#"{"path":"bug.txt"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_p15_write",
                    "write_file",
                    &format!(
                        r#"{{"path":"bug.txt","content":"fixed\n","expected_hash":"{}"}}"#,
                        Self::G04_BUG_ORIGINAL_HASH
                    ),
                )]),
                final_turn("Fixed the bug."),
            ],
            // P15.2: read -> failing command -> read -> failing command is an
            // alternating cycle even though no single step repeats twice.
            "p15-alternating-loop" => vec![
                tool_turn(vec![tool_call(
                    "call_p15_read_1",
                    "read_file",
                    r#"{"path":"bug.txt"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_p15_exec_1",
                    "exec",
                    r#"{"executable":"cmd","args":["/C","exit 1"],"timeout_ms":10000}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_p15_read_2",
                    "read_file",
                    r#"{"path":"bug.txt"}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_p15_exec_2",
                    "exec",
                    r#"{"executable":"cmd","args":["/C","exit 1"],"timeout_ms":10000}"#,
                )]),
                tool_turn(vec![tool_call(
                    "call_p15_read_3",
                    "read_file",
                    r#"{"path":"bug.txt"}"#,
                )]),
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
