//! SSE/adapter robustness và translation round-trip (P6).
//!
//! Phần parser/adapter chạy qua `SseParser` + state decoder công khai; phần
//! body 200 lỗi đi qua gateway thật với mock 127.0.0.1. Không mạng ngoài.

mod common;

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use common::TempDir;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway::adapters::Flow;
use windagent_gateway::adapters::anthropic_messages::MessageState;
use windagent_gateway::adapters::gemini_generate_content::GeminiState;
use windagent_gateway::adapters::openai_chat::ChatState;
use windagent_gateway::adapters::openai_responses::ResponseState;
use windagent_gateway::sse::{SseEvent, SseParser};
use windagent_gateway::{
    FinishReason, Gateway, GatewayConfig, GatewayError, GatewayPolicy, MemoryCredentials, Message,
    ModelEvent, ModelRequest, NoopUsageSink, Part, Role, ToolChoice, Usage,
};
use windagent_protocol::v3::{CallId, ModelId, ModelRef, ProviderId};

// ---------------------------------------------------------------------------
// Seeded RNG for chunk-split fuzz
// ---------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

// ---------------------------------------------------------------------------
// Protocol helpers and observation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Proto {
    Chat,
    Responses,
    Messages,
    Gemini,
}

const PROTOS: [Proto; 4] = [
    Proto::Chat,
    Proto::Responses,
    Proto::Messages,
    Proto::Gemini,
];

impl Proto {
    fn name(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Responses => "responses",
            Self::Messages => "messages",
            Self::Gemini => "gemini",
        }
    }

    fn provider_id(self) -> &'static str {
        match self {
            Self::Chat => "raw-chat",
            Self::Responses => "raw-responses",
            Self::Messages => "raw-messages",
            Self::Gemini => "raw-gemini",
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Observed {
    text: String,
    reasoning: String,
    tool_names: Vec<(u32, String, String)>,
    arguments: BTreeMap<u32, String>,
    usage: Option<Usage>,
    finishes: Vec<FinishReason>,
}

fn observe(events: &[ModelEvent]) -> Observed {
    let mut observed = Observed::default();
    for event in events {
        match event {
            ModelEvent::TextDelta(text) => observed.text.push_str(text),
            ModelEvent::ReasoningDelta { text, .. } => observed.reasoning.push_str(text),
            ModelEvent::ToolCallStart { index, id, name } => {
                observed.tool_names.push((*index, id.clone(), name.clone()))
            }
            ModelEvent::ToolCallArgsDelta { index, delta } => {
                observed
                    .arguments
                    .entry(*index)
                    .or_default()
                    .push_str(delta);
            }
            ModelEvent::Usage(usage) => {
                let merged = observed.usage.get_or_insert_with(Usage::default);
                merged.merge(usage);
            }
            ModelEvent::Finish { reason } => observed.finishes.push(*reason),
            _ => {}
        }
    }
    observed
}

#[derive(Default)]
struct DecoderStates {
    chat: ChatState,
    responses: ResponseState,
    messages: MessageState,
    gemini: GeminiState,
}

fn invalid_payload(error: serde_json::Error) -> GatewayError {
    GatewayError::Network(format!("invalid provider stream payload: {error}"))
}

fn process_event(
    proto: Proto,
    states: &mut DecoderStates,
    event: &SseEvent,
    output: &mut Vec<ModelEvent>,
) -> Result<Flow, GatewayError> {
    match proto {
        Proto::Chat => {
            if event.data.trim() == "[DONE]" {
                return Ok(Flow::Done);
            }
            let value: Value = serde_json::from_str(&event.data).map_err(invalid_payload)?;
            states
                .chat
                .dispatch(&value, &mut |event| output.push(event))?;
            Ok(Flow::Continue)
        }
        Proto::Responses => {
            if event.data.trim() == "[DONE]" {
                return Ok(Flow::Done);
            }
            let value: Value = serde_json::from_str(&event.data).map_err(invalid_payload)?;
            let kind = value
                .get("type")
                .and_then(Value::as_str)
                .or(event.event.as_deref())
                .unwrap_or_default()
                .to_string();
            states
                .responses
                .dispatch(&kind, &value, &mut |event| output.push(event))?;
            Ok(Flow::Continue)
        }
        Proto::Messages => {
            if event.data.trim() == "[DONE]" {
                return Ok(Flow::Done);
            }
            let value: Value = serde_json::from_str(&event.data).map_err(invalid_payload)?;
            let kind = value
                .get("type")
                .and_then(Value::as_str)
                .or(event.event.as_deref())
                .unwrap_or_default()
                .to_string();
            states
                .messages
                .dispatch(&kind, &value, &mut |event| output.push(event))
        }
        Proto::Gemini => {
            let data = event.data.trim();
            if data.is_empty() || data == "[DONE]" {
                return Ok(Flow::Done);
            }
            let value: Value = serde_json::from_str(data).map_err(invalid_payload)?;
            states
                .gemini
                .dispatch(&value, &mut |event| output.push(event))
        }
    }
}

/// Drives the production SSE parser + adapter state decoder with explicit
/// chunk boundaries, mirroring each adapter's `on_event`/`ContentGuard`-free
/// framing loop.
fn drive(
    proto: Proto,
    body: &[u8],
    chunk_sizes: &[usize],
) -> Result<Vec<ModelEvent>, GatewayError> {
    let mut parser = SseParser::new();
    let mut states = DecoderStates::default();
    let mut sse_events = Vec::new();
    let mut output = Vec::new();
    let mut offset = 0usize;
    let mut done = false;
    for &size in chunk_sizes {
        if offset >= body.len() {
            break;
        }
        let end = (offset + size).min(body.len());
        parser.feed(&body[offset..end], &mut sse_events)?;
        offset = end;
        for event in sse_events.drain(..) {
            if matches!(
                process_event(proto, &mut states, &event, &mut output)?,
                Flow::Done
            ) {
                done = true;
                break;
            }
        }
        if done {
            break;
        }
    }
    if !done && offset < body.len() {
        parser.feed(&body[offset..], &mut sse_events)?;
        for event in sse_events.drain(..) {
            if matches!(
                process_event(proto, &mut states, &event, &mut output)?,
                Flow::Done
            ) {
                done = true;
                break;
            }
        }
    }
    if !done {
        parser.finish(&mut sse_events)?;
        for event in sse_events.drain(..) {
            if matches!(
                process_event(proto, &mut states, &event, &mut output)?,
                Flow::Done
            ) {
                break;
            }
        }
    }
    Ok(output)
}

fn sse(value: &Value) -> String {
    format!("data: {value}\r\n\r\n")
}

fn rich_body(proto: Proto) -> String {
    match proto {
        Proto::Chat => {
            [
                sse(&json!({
                    "id": "chatcmpl-rich", "model": "m",
                    "choices": [{"index": 0, "delta": {"reasoning": "suy nghĩ 🤔"}, "finish_reason": null}]
                })),
                sse(&json!({
                    "choices": [{"index": 0, "delta": {"content": "Xin chào, "}, "finish_reason": null}]
                })),
                sse(&json!({
                    "choices": [{"index": 0, "delta": {"content": "đây là câu trả lời 😀"}, "finish_reason": null}]
                })),
                sse(&json!({
                    "choices": [{"index": 0, "delta": {"tool_calls": [{
                        "index": 0, "id": "call_1", "type": "function",
                        "function": {"name": "đọc_tệp", "arguments": "{\"đường\":\"a"}
                    }]}, "finish_reason": null}]
                })),
                sse(&json!({
                    "choices": [{"index": 0, "delta": {"tool_calls": [{
                        "index": 0, "function": {"arguments": "/b.txt\"}"}
                    }]}, "finish_reason": null}]
                })),
                sse(&json!({
                    "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
                })),
                sse(&json!({
                    "choices": [],
                    "usage": {"prompt_tokens": 4, "completion_tokens": 6, "total_tokens": 10}
                })),
                "data: [DONE]\r\n\r\n".to_string(),
            ]
            .concat()
        }
        Proto::Responses => {
            let chunks = vec![
                sse(&json!({
                    "type": "response.created",
                    "response": {"id": "resp-rich", "model": "m"}
                })),
                sse(&json!({
                    "type": "response.reasoning_summary_text.delta",
                    "output_index": 0,
                    "delta": "suy nghĩ 🤔"
                })),
                sse(&json!({
                    "type": "response.output_text.delta",
                    "output_index": 0,
                    "delta": "Xin chào, "
                })),
                sse(&json!({
                    "type": "response.output_text.delta",
                    "output_index": 0,
                    "delta": "đây là câu trả lời 😀"
                })),
                sse(&json!({
                    "type": "response.output_item.added",
                    "output_index": 1,
                    "item": {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "đọc_tệp", "arguments": ""}
                })),
                sse(&json!({
                    "type": "response.function_call_arguments.delta",
                    "output_index": 1,
                    "delta": "{\"đường\":\"a"
                })),
                sse(&json!({
                    "type": "response.function_call_arguments.delta",
                    "output_index": 1,
                    "delta": "/b.txt\"}"
                })),
                sse(&json!({
                    "type": "response.completed",
                    "response": {
                        "id": "resp-rich",
                        "status": "completed",
                        "output": [{"type": "message"}, {"type": "function_call"}],
                        "usage": {"input_tokens": 4, "output_tokens": 6}
                    }
                })),
                "data: [DONE]\r\n\r\n".to_string(),
            ];
            chunks.concat()
        }
        Proto::Messages => {
            let chunks = vec![
                sse(&json!({
                    "type": "message_start",
                    "message": {"id": "msg-rich", "model": "m", "usage": {"input_tokens": 4}}
                })),
                sse(&json!({
                    "type": "content_block_start", "index": 0,
                    "content_block": {"type": "thinking", "thinking": ""}
                })),
                sse(&json!({
                    "type": "content_block_delta", "index": 0,
                    "delta": {"type": "thinking_delta", "thinking": "suy nghĩ 🤔"}
                })),
                sse(&json!({
                    "type": "content_block_delta", "index": 0,
                    "delta": {"type": "signature_delta", "signature": "sig-🤔"}
                })),
                sse(&json!({
                    "type": "content_block_start", "index": 1,
                    "content_block": {"type": "text", "text": ""}
                })),
                sse(&json!({
                    "type": "content_block_delta", "index": 1,
                    "delta": {"type": "text_delta", "text": "Xin chào, "}
                })),
                sse(&json!({
                    "type": "content_block_delta", "index": 1,
                    "delta": {"type": "text_delta", "text": "đây là câu trả lời 😀"}
                })),
                sse(&json!({
                    "type": "content_block_start", "index": 2,
                    "content_block": {"type": "tool_use", "id": "call_1", "name": "đọc_tệp", "input": {}}
                })),
                sse(&json!({
                    "type": "content_block_delta", "index": 2,
                    "delta": {"type": "input_json_delta", "partial_json": "{\"đường\":\"a"}
                })),
                sse(&json!({
                    "type": "content_block_delta", "index": 2,
                    "delta": {"type": "input_json_delta", "partial_json": "/b.txt\"}"}
                })),
                sse(&json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "tool_use"},
                    "usage": {"output_tokens": 6}
                })),
                sse(&json!({"type": "message_stop"})),
            ];
            chunks.concat()
        }
        Proto::Gemini => {
            [
                sse(&json!({
                    "responseId": "gem-rich",
                    "modelVersion": "m",
                    "candidates": [{"content": {"role": "model", "parts": [
                        {"thought": true, "text": "suy nghĩ 🤔", "thoughtSignature": "sig-🤔"},
                        {"text": "Xin chào, "}
                    ]}}]
                })),
                sse(&json!({
                    "candidates": [{"content": {"role": "model", "parts": [
                        {"text": "đây là câu trả lời 😀"}
                    ]}}]
                })),
                sse(&json!({
                    "candidates": [{
                        "content": {"role": "model", "parts": [
                            {"functionCall": {"name": "đọc_tệp", "args": {"đường": "a/b.txt"}}}
                        ]},
                        "finishReason": "STOP"
                    }],
                    "usageMetadata": {"promptTokenCount": 4, "candidatesTokenCount": 6}
                })),
            ]
            .concat()
        }
    }
}

fn rich_finish(proto: Proto) -> FinishReason {
    match proto {
        Proto::Chat => FinishReason::Stop,
        Proto::Responses | Proto::Messages | Proto::Gemini => FinishReason::ToolCalls,
    }
}

fn long_chunks() -> Vec<String> {
    (0..24)
        .map(|index| format!("câu {index}: Xin chào, đây là câu trả lời 😀\n"))
        .collect()
}

fn long_text() -> String {
    long_chunks().concat()
}

fn long_body(proto: Proto) -> String {
    let chunks = long_chunks();
    match proto {
        Proto::Chat => {
            let mut frames = Vec::new();
            for chunk in &chunks {
                frames.push(sse(&json!({
                    "choices": [{"index": 0, "delta": {"content": chunk}, "finish_reason": null}]
                })));
            }
            frames.push(sse(&json!({
                "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
            })));
            frames.push("data: [DONE]\r\n\r\n".to_string());
            frames.concat()
        }
        Proto::Responses => {
            let mut frames = vec![sse(&json!({
                "type": "response.created",
                "response": {"id": "resp-long", "model": "m"}
            }))];
            for chunk in &chunks {
                frames.push(sse(&json!({
                    "type": "response.output_text.delta",
                    "output_index": 0,
                    "delta": chunk
                })));
            }
            frames.push(sse(&json!({
                "type": "response.completed",
                "response": {
                    "id": "resp-long",
                    "status": "completed",
                    "output": [{"type": "message"}],
                    "usage": {"input_tokens": 4, "output_tokens": 6}
                }
            })));
            frames.push("data: [DONE]\r\n\r\n".to_string());
            frames.concat()
        }
        Proto::Messages => {
            let mut frames = vec![
                sse(&json!({
                    "type": "message_start",
                    "message": {"id": "msg-long", "model": "m", "usage": {"input_tokens": 4}}
                })),
                sse(&json!({
                    "type": "content_block_start", "index": 0,
                    "content_block": {"type": "text", "text": ""}
                })),
            ];
            for chunk in &chunks {
                frames.push(sse(&json!({
                    "type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": chunk}
                })));
            }
            frames.push(sse(&json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn"},
                "usage": {"output_tokens": 6}
            })));
            frames.push(sse(&json!({"type": "message_stop"})));
            frames.concat()
        }
        Proto::Gemini => {
            let mut frames = Vec::new();
            for chunk in &chunks {
                frames.push(sse(&json!({
                    "candidates": [{"content": {"role": "model", "parts": [{"text": chunk}]}}]
                })));
            }
            frames.push(sse(&json!({
                "candidates": [{"content": {"role": "model", "parts": []}, "finishReason": "STOP"}],
                "usageMetadata": {"promptTokenCount": 4, "candidatesTokenCount": 6}
            })));
            frames.concat()
        }
    }
}

// ---------------------------------------------------------------------------
// SSE parser tests
// ---------------------------------------------------------------------------

#[test]
fn sse_parser_feeds_one_byte_chunks_and_split_vietnamese_utf8() {
    let body = "data: Xin chào, đây là câu trả lời 😀\r\n\r\ndata: second\n\n";
    let mut parser = SseParser::new();
    let mut events = Vec::new();
    for byte in body.as_bytes() {
        parser.feed(&[*byte], &mut events).expect("feed byte");
    }
    parser.finish(&mut events).expect("finish");
    let datas: Vec<&str> = events.iter().map(|event| event.data.as_str()).collect();
    assert_eq!(datas, vec!["Xin chào, đây là câu trả lời 😀", "second"]);
}

#[test]
fn sse_parser_handles_crlf_lf_data_without_space_and_comments() {
    let lf =
        "data:{\"a\":1}\n\n: OPENROUTER PROCESSING\n\nevent: custom\ndata: line1\ndata: line2\n\n";
    let crlf = lf.replace('\n', "\r\n");
    for input in [lf, crlf.as_str()] {
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        parser.feed(input.as_bytes(), &mut events).expect("feed");
        parser.finish(&mut events).expect("finish");
        assert_eq!(events.len(), 2, "{input:?}");
        assert_eq!(events[0].data, "{\"a\":1}");
        assert_eq!(events[0].event, None);
        assert_eq!(events[1].event.as_deref(), Some("custom"));
        assert_eq!(events[1].data, "line1\nline2");
    }
}

#[test]
fn sse_parser_handles_extra_blank_lines_empty_done_and_unterminated_tail() {
    let input = "data: one\n\n\n\ndata: two\n\ndata: [DONE]\n\n\n";
    let mut parser = SseParser::new();
    let mut events = Vec::new();
    parser.feed(input.as_bytes(), &mut events).expect("feed");
    parser.finish(&mut events).expect("finish");
    let datas: Vec<&str> = events.iter().map(|event| event.data.as_str()).collect();
    assert_eq!(datas, vec!["one", "two", "[DONE]"]);

    let mut tail = SseParser::new();
    let mut tail_events = Vec::new();
    tail.feed(b"data: khong-co-newline", &mut tail_events)
        .expect("feed tail");
    tail.finish(&mut tail_events).expect("finish tail");
    assert_eq!(tail_events.len(), 1);
    assert_eq!(tail_events[0].data, "khong-co-newline");
}

#[test]
fn sse_parser_reports_invalid_utf8_as_network_error() {
    let mut parser = SseParser::new();
    let mut events = Vec::new();
    let error = parser
        .feed(b"data: \xff\xfe\n\n", &mut events)
        .expect_err("invalid UTF-8 must fail");
    assert!(matches!(error, GatewayError::Network(_)), "{error:?}");
}

// ---------------------------------------------------------------------------
// Adapter state decoder tests (one byte / UTF-8 split / framing / edge cases)
// ---------------------------------------------------------------------------

#[test]
fn chat_adapter_decodes_one_byte_vietnamese_chunks() {
    let body = rich_body(Proto::Chat);
    let whole = drive(Proto::Chat, body.as_bytes(), &[body.len()]).expect("whole");
    let one_byte = vec![1usize; body.len()];
    let split = drive(Proto::Chat, body.as_bytes(), &one_byte).expect("one byte");
    let observed = observe(&whole);
    assert_eq!(observe(&split), observed);
    assert_eq!(observed.text, "Xin chào, đây là câu trả lời 😀");
    assert_eq!(observed.reasoning, "suy nghĩ 🤔");
    assert_eq!(observed.finishes, vec![rich_finish(Proto::Chat)]);
    assert!(
        observed
            .tool_names
            .iter()
            .any(|(_, _, name)| name == "đọc_tệp")
    );
    let arguments: String = observed.arguments.values().cloned().collect();
    assert_eq!(
        serde_json::from_str::<Value>(&arguments).expect("args json"),
        json!({"đường": "a/b.txt"})
    );
    assert_eq!(
        observed.usage,
        Some(Usage {
            input: 4,
            output: 6,
            reasoning: None,
            cache_read: None,
            cache_write: None,
        })
    );
}

#[test]
fn responses_adapter_decodes_one_byte_vietnamese_chunks() {
    let body = rich_body(Proto::Responses);
    let whole = drive(Proto::Responses, body.as_bytes(), &[body.len()]).expect("whole");
    let one_byte = vec![1usize; body.len()];
    let split = drive(Proto::Responses, body.as_bytes(), &one_byte).expect("one byte");
    let observed = observe(&whole);
    assert_eq!(observe(&split), observed);
    assert_eq!(observed.text, "Xin chào, đây là câu trả lời 😀");
    assert_eq!(observed.reasoning, "suy nghĩ 🤔");
    assert_eq!(observed.finishes, vec![rich_finish(Proto::Responses)]);
    assert!(
        observed
            .tool_names
            .iter()
            .any(|(_, _, name)| name == "đọc_tệp")
    );
    let arguments: String = observed.arguments.values().cloned().collect();
    assert_eq!(
        serde_json::from_str::<Value>(&arguments).expect("args json"),
        json!({"đường": "a/b.txt"})
    );
    assert_eq!(
        observed.usage,
        Some(Usage {
            input: 4,
            output: 6,
            reasoning: None,
            cache_read: None,
            cache_write: None,
        })
    );
}

#[test]
fn messages_adapter_decodes_one_byte_vietnamese_chunks() {
    let body = rich_body(Proto::Messages);
    let whole = drive(Proto::Messages, body.as_bytes(), &[body.len()]).expect("whole");
    let one_byte = vec![1usize; body.len()];
    let split = drive(Proto::Messages, body.as_bytes(), &one_byte).expect("one byte");
    let observed = observe(&whole);
    assert_eq!(observe(&split), observed);
    assert_eq!(observed.text, "Xin chào, đây là câu trả lời 😀");
    assert_eq!(observed.reasoning, "suy nghĩ 🤔");
    assert_eq!(observed.finishes, vec![rich_finish(Proto::Messages)]);
    assert!(
        observed
            .tool_names
            .iter()
            .any(|(_, _, name)| name == "đọc_tệp")
    );
    let arguments: String = observed.arguments.values().cloned().collect();
    assert_eq!(
        serde_json::from_str::<Value>(&arguments).expect("args json"),
        json!({"đường": "a/b.txt"})
    );
    assert_eq!(
        observed.usage,
        Some(Usage {
            input: 4,
            output: 6,
            reasoning: None,
            cache_read: None,
            cache_write: None,
        })
    );
}

#[test]
fn gemini_adapter_decodes_one_byte_vietnamese_chunks() {
    let body = rich_body(Proto::Gemini);
    let whole = drive(Proto::Gemini, body.as_bytes(), &[body.len()]).expect("whole");
    let one_byte = vec![1usize; body.len()];
    let split = drive(Proto::Gemini, body.as_bytes(), &one_byte).expect("one byte");
    let observed = observe(&whole);
    assert_eq!(observe(&split), observed);
    assert_eq!(observed.text, "Xin chào, đây là câu trả lời 😀");
    assert_eq!(observed.reasoning, "suy nghĩ 🤔");
    assert_eq!(observed.finishes, vec![rich_finish(Proto::Gemini)]);
    assert!(
        observed
            .tool_names
            .iter()
            .any(|(_, _, name)| name == "đọc_tệp")
    );
    let arguments: String = observed.arguments.values().cloned().collect();
    assert_eq!(
        serde_json::from_str::<Value>(&arguments).expect("args json"),
        json!({"đường": "a/b.txt"})
    );
    assert_eq!(
        observed.usage,
        Some(Usage {
            input: 4,
            output: 6,
            reasoning: None,
            cache_read: None,
            cache_write: None,
        })
    );
}

#[test]
fn chat_decoder_handles_missing_done_usage_only_and_unknown_finish() {
    let no_done = [
        sse(&json!({
            "id": "c", "model": "m",
            "choices": [{"index": 0, "delta": {"content": "trả lời"}, "finish_reason": null}]
        })),
        sse(&json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]})),
        sse(&json!({
            "choices": [],
            "usage": {"prompt_tokens": 3, "completion_tokens": 5, "total_tokens": 8}
        })),
    ]
    .concat();
    let events = drive(Proto::Chat, no_done.as_bytes(), &[no_done.len()]).expect("no done");
    let observed = observe(&events);
    assert_eq!(observed.text, "trả lời");
    assert_eq!(observed.finishes, vec![FinishReason::Stop]);
    assert_eq!(
        observed.usage.map(|usage| (usage.input, usage.output)),
        Some((3, 5))
    );

    let unknown = [
        sse(&json!({
            "choices": [{"index": 0, "delta": {"content": "vẫn còn"}, "finish_reason": null}]
        })),
        sse(&json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "error"}]})),
        "data: [DONE]\r\n\r\n".to_string(),
    ]
    .concat();
    let events = drive(Proto::Chat, unknown.as_bytes(), &[unknown.len()]).expect("unknown finish");
    let observed = observe(&events);
    assert_eq!(observed.text, "vẫn còn");
    assert_eq!(observed.finishes, vec![FinishReason::Other]);
}

#[test]
fn responses_decoder_handles_missing_done_usage_only_and_failed_error() {
    let no_done = [
        sse(&json!({"type": "response.created", "response": {"id": "r", "model": "m"}})),
        sse(&json!({"type": "response.output_text.delta", "output_index": 0, "delta": "trả lời"})),
        sse(&json!({"type": "response.output_text.delta", "output_index": 0, "delta": " thêm"})),
        sse(&json!({
            "type": "response.completed",
            "response": {
                "id": "r", "status": "completed", "output": [{"type": "message"}],
                "usage": {"input_tokens": 3, "output_tokens": 5}
            }
        })),
    ]
    .concat();
    let events = drive(Proto::Responses, no_done.as_bytes(), &[no_done.len()]).expect("no done");
    let observed = observe(&events);
    assert_eq!(observed.text, "trả lời thêm");
    assert_eq!(observed.finishes, vec![FinishReason::Stop]);
    assert_eq!(
        observed.usage.map(|usage| (usage.input, usage.output)),
        Some((3, 5))
    );

    let failed = [
        sse(&json!({"type": "response.created", "response": {"id": "r", "model": "m"}})),
        sse(&json!({
            "type": "response.failed",
            "response": {
                "id": "r", "status": "failed",
                "error": {"type": "server_error", "message": "boom"}
            }
        })),
    ]
    .concat();
    let error = drive(Proto::Responses, failed.as_bytes(), &[failed.len()])
        .expect_err("response.failed phải là lỗi");
    assert!(matches!(error, GatewayError::Server { .. }), "{error:?}");

    let unknown = [
        sse(&json!({"type": "response.created", "response": {"id": "r", "model": "m"}})),
        sse(&json!({"type": "response.output_text.delta", "output_index": 0, "delta": "vẫn còn"})),
        sse(&json!({
            "type": "response.completed",
            "response": {
                "id": "r", "status": "incomplete",
                "incomplete_details": {"reason": "unexpected"},
                "output": [{"type": "message"}]
            }
        })),
    ]
    .concat();
    let events = drive(Proto::Responses, unknown.as_bytes(), &[unknown.len()]).expect("unknown");
    let observed = observe(&events);
    assert_eq!(observed.text, "vẫn còn");
    assert_eq!(observed.finishes, vec![FinishReason::Other]);
}

#[test]
fn messages_decoder_handles_missing_done_usage_only_and_error_event() {
    let no_done = [
        sse(&json!({
            "type": "message_start",
            "message": {"id": "msg", "model": "m", "usage": {"input_tokens": 3}}
        })),
        sse(&json!({
            "type": "content_block_start", "index": 0,
            "content_block": {"type": "text", "text": ""}
        })),
        sse(&json!({
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": "trả lời"}
        })),
        sse(&json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn"},
            "usage": {"output_tokens": 5}
        })),
        sse(&json!({"type": "message_stop"})),
    ]
    .concat();
    let events = drive(Proto::Messages, no_done.as_bytes(), &[no_done.len()]).expect("no done");
    let observed = observe(&events);
    assert_eq!(observed.text, "trả lời");
    assert_eq!(observed.finishes, vec![FinishReason::Stop]);
    assert_eq!(
        observed.usage.map(|usage| (usage.input, usage.output)),
        Some((3, 5))
    );

    let unknown = [
        sse(&json!({
            "type": "message_start",
            "message": {"id": "msg", "model": "m", "usage": {"input_tokens": 1}}
        })),
        sse(&json!({
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": "vẫn còn"}
        })),
        sse(&json!({
            "type": "message_delta",
            "delta": {"stop_reason": "bí_ẩn"},
            "usage": {"output_tokens": 1}
        })),
        sse(&json!({"type": "message_stop"})),
    ]
    .concat();
    let events = drive(Proto::Messages, unknown.as_bytes(), &[unknown.len()]).expect("unknown");
    let observed = observe(&events);
    assert_eq!(observed.text, "vẫn còn");
    assert_eq!(observed.finishes, vec![FinishReason::Other]);

    let error_body = [
        sse(&json!({
            "type": "message_start",
            "message": {"id": "msg", "model": "m", "usage": {"input_tokens": 1}}
        })),
        sse(&json!({
            "type": "error",
            "error": {"type": "overloaded_error", "message": "try later"}
        })),
    ]
    .concat();
    let error = drive(Proto::Messages, error_body.as_bytes(), &[error_body.len()])
        .expect_err("error event phải lỗi");
    assert!(
        matches!(error, GatewayError::Overloaded { .. }),
        "{error:?}"
    );
}

#[test]
fn gemini_decoder_handles_finish_variants_usage_and_error_object() {
    for (reason, expected) in [
        ("STOP", FinishReason::Stop),
        ("MAX_TOKENS", FinishReason::Length),
        ("SAFETY", FinishReason::ContentFilter),
        ("ERROR", FinishReason::Other),
    ] {
        let body = sse(&json!({
            "responseId": "g", "modelVersion": "m",
            "candidates": [{
                "content": {"role": "model", "parts": [{"text": "trả lời"}]},
                "finishReason": reason
            }],
            "usageMetadata": {"promptTokenCount": 3, "candidatesTokenCount": 5}
        }));
        let events =
            drive(Proto::Gemini, body.as_bytes(), &[body.len()]).expect("gemini finish variant");
        let observed = observe(&events);
        assert_eq!(observed.text, "trả lời", "{reason}");
        assert_eq!(observed.finishes, vec![expected], "{reason}");
        assert_eq!(
            observed.usage.map(|usage| (usage.input, usage.output)),
            Some((3, 5)),
            "{reason}"
        );
    }
    let error_body = sse(&json!({
        "error": {"message": "boom", "status": "INTERNAL"}
    }));
    let error = drive(Proto::Gemini, error_body.as_bytes(), &[error_body.len()])
        .expect_err("gemini error object phải lỗi");
    assert!(matches!(error, GatewayError::Server { .. }), "{error:?}");
}

// ---------------------------------------------------------------------------
// Seeded chunk-split fuzz
// ---------------------------------------------------------------------------

fn assert_split_fuzz(proto: Proto, seed: u64) {
    let body = long_body(proto);
    let bytes = body.as_bytes();
    let baseline = observe(&drive(proto, bytes, &[bytes.len()]).expect("baseline"));
    assert_eq!(baseline.text, long_text(), "{} baseline", proto.name());
    assert_eq!(baseline.finishes, vec![FinishReason::Stop]);
    let mut rng = Rng::new(seed);
    for round in 0..300 {
        let mut sizes = Vec::new();
        let mut total = 0usize;
        while total < bytes.len() {
            let size = 1 + rng.below(23);
            sizes.push(size);
            total += size;
        }
        let events = drive(proto, bytes, &sizes)
            .unwrap_or_else(|error| panic!("{} round {round}: {error:?}", proto.name()));
        let observed = observe(&events);
        assert_eq!(
            observed.text,
            baseline.text,
            "{} round {round}: text lệch khi chia chunk",
            proto.name()
        );
        assert_eq!(
            observed.finishes,
            baseline.finishes,
            "{} round {round}",
            proto.name()
        );
    }
}

#[test]
fn chat_chunk_split_fuzz_preserves_text() {
    assert_split_fuzz(Proto::Chat, 0xC0FFEE);
}

#[test]
fn responses_chunk_split_fuzz_preserves_text() {
    assert_split_fuzz(Proto::Responses, 0xC0FFEE);
}

#[test]
fn messages_chunk_split_fuzz_preserves_text() {
    assert_split_fuzz(Proto::Messages, 0xC0FFEE);
}

#[test]
fn gemini_chunk_split_fuzz_preserves_text() {
    assert_split_fuzz(Proto::Gemini, 0xC0FFEE);
}

// ---------------------------------------------------------------------------
// Gateway-level raw body mock
// ---------------------------------------------------------------------------

const SCENARIOS: [&str; 11] = [
    "text-vi",
    "byte-vi",
    "comment-vi",
    "no-done",
    "finish-error",
    "empty",
    "html",
    "json-error",
    "cut-json",
    "bad-utf8",
    "trailing-after-done",
];

#[derive(Clone)]
struct RawMock;

struct Server {
    base_url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_mock() -> Server {
    let app = Router::new()
        .route("/chat/chat/completions", post(chat_raw))
        .route("/resp/responses", post(resp_raw))
        .route("/msg/v1/messages", post(msg_raw))
        .route("/gemini/v1beta/models/{spec}", post(gemini_raw))
        .with_state(RawMock);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock");
    let address = listener.local_addr().expect("mock address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Server {
        base_url: format!("http://{address}"),
        task,
    }
}

fn model_of(body: &Bytes) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default()
}

async fn chat_raw(State(_): State<RawMock>, body: Bytes) -> Response {
    raw_response(Proto::Chat, &model_of(&body)).await
}

async fn resp_raw(State(_): State<RawMock>, body: Bytes) -> Response {
    raw_response(Proto::Responses, &model_of(&body)).await
}

async fn msg_raw(State(_): State<RawMock>, body: Bytes) -> Response {
    raw_response(Proto::Messages, &model_of(&body)).await
}

async fn gemini_raw(Path(spec): Path<String>) -> Response {
    let scenario = spec.split(':').next().unwrap_or_default();
    raw_response(Proto::Gemini, scenario).await
}

fn sse_text_response(payload: String) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(payload))
        .expect("sse response")
}

fn raw_valid_sse(proto: Proto, include_done: bool) -> String {
    let mut chunks: Vec<String> = match proto {
        Proto::Chat => vec![
            sse(&json!({
                "id": "c-raw", "model": "m",
                "choices": [{"index": 0, "delta": {"content": "Xin chào, "}, "finish_reason": null}]
            })),
            sse(&json!({
                "choices": [{"index": 0, "delta": {"content": "đây là câu trả lời 😀"}, "finish_reason": null}]
            })),
            sse(&json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]})),
            sse(&json!({
                "choices": [],
                "usage": {"prompt_tokens": 4, "completion_tokens": 6, "total_tokens": 10}
            })),
        ],
        Proto::Responses => vec![
            sse(&json!({"type": "response.created", "response": {"id": "r-raw", "model": "m"}})),
            sse(
                &json!({"type": "response.output_text.delta", "output_index": 0, "delta": "Xin chào, "}),
            ),
            sse(
                &json!({"type": "response.output_text.delta", "output_index": 0, "delta": "đây là câu trả lời 😀"}),
            ),
            sse(&json!({
                "type": "response.completed",
                "response": {
                    "id": "r-raw", "status": "completed", "output": [{"type": "message"}],
                    "usage": {"input_tokens": 4, "output_tokens": 6}
                }
            })),
        ],
        Proto::Messages => vec![
            sse(&json!({
                "type": "message_start",
                "message": {"id": "m-raw", "model": "m", "usage": {"input_tokens": 4}}
            })),
            sse(&json!({
                "type": "content_block_start", "index": 0,
                "content_block": {"type": "text", "text": ""}
            })),
            sse(&json!({
                "type": "content_block_delta", "index": 0,
                "delta": {"type": "text_delta", "text": "Xin chào, "}
            })),
            sse(&json!({
                "type": "content_block_delta", "index": 0,
                "delta": {"type": "text_delta", "text": "đây là câu trả lời 😀"}
            })),
            sse(&json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn"},
                "usage": {"output_tokens": 6}
            })),
            sse(&json!({"type": "message_stop"})),
        ],
        Proto::Gemini => vec![
            sse(&json!({
                "responseId": "g-raw", "modelVersion": "m",
                "candidates": [{"content": {"role": "model", "parts": [{"text": "Xin chào, "}]}}]
            })),
            sse(&json!({
                "candidates": [{
                    "content": {"role": "model", "parts": [{"text": "đây là câu trả lời 😀"}]},
                    "finishReason": "STOP"
                }],
                "usageMetadata": {"promptTokenCount": 4, "candidatesTokenCount": 6}
            })),
        ],
    };
    if include_done {
        chunks.push("data: [DONE]\r\n\r\n".to_string());
    }
    chunks.concat()
}

fn raw_finish_error(proto: Proto) -> String {
    match proto {
        Proto::Chat => [
            sse(&json!({
                "choices": [{"index": 0, "delta": {"content": "Xin chào, "}, "finish_reason": null}]
            })),
            sse(&json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "error"}]})),
            "data: [DONE]\r\n\r\n".to_string(),
        ]
        .concat(),
        Proto::Responses => [
            sse(&json!({"type": "response.created", "response": {"id": "r-raw", "model": "m"}})),
            sse(&json!({"type": "response.output_text.delta", "output_index": 0, "delta": "Xin chào, "})),
            sse(&json!({
                "type": "response.completed",
                "response": {
                    "id": "r-raw", "status": "incomplete",
                    "incomplete_details": {"reason": "unexpected"},
                    "output": [{"type": "message"}]
                }
            })),
        ]
        .concat(),
        Proto::Messages => [
            sse(&json!({
                "type": "message_start",
                "message": {"id": "m-raw", "model": "m", "usage": {"input_tokens": 1}}
            })),
            sse(&json!({
                "type": "content_block_delta", "index": 0,
                "delta": {"type": "text_delta", "text": "Xin chào, "}
            })),
            sse(&json!({
                "type": "message_delta",
                "delta": {"stop_reason": "unexpected_reason"},
                "usage": {"output_tokens": 1}
            })),
            sse(&json!({"type": "message_stop"})),
        ]
        .concat(),
        Proto::Gemini => sse(&json!({
            "candidates": [{
                "content": {"role": "model", "parts": [{"text": "Xin chào, "}]},
                "finishReason": "ERROR"
            }]
        })),
    }
}

fn raw_trailing_after_done(proto: Proto) -> String {
    let trailing = match proto {
        Proto::Chat => sse(&json!({
            "choices": [{"index": 0, "delta": {"content": "sau-done"}, "finish_reason": null}]
        })),
        Proto::Responses => sse(&json!({
            "type": "response.output_text.delta",
            "output_index": 0,
            "delta": "sau-done"
        })),
        Proto::Messages => sse(&json!({
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": "sau-done"}
        })),
        Proto::Gemini => sse(&json!({
            "candidates": [{"content": {"role": "model", "parts": [{"text": "sau-done"}]}}]
        })),
    };
    format!("{}{}", raw_valid_sse(proto, true), trailing)
}

async fn raw_response(proto: Proto, scenario: &str) -> Response {
    match scenario {
        "text-vi" => sse_text_response(raw_valid_sse(proto, true)),
        "byte-vi" => {
            // Byte boundaries trên đường mạng không đảm bảo tuyệt đối; phần
            // chia 1 byte tất định nằm ở các test adapter phía trên.
            let payload = raw_valid_sse(proto, true).into_bytes();
            let (sender, mut receiver) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(8);
            tokio::spawn(async move {
                for byte in payload {
                    if sender.send(Ok(Bytes::from(vec![byte]))).await.is_err() {
                        return;
                    }
                }
            });
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(futures_util::stream::poll_fn(
                    move |context| receiver.poll_recv(context),
                )))
                .expect("byte stream response")
        }
        "comment-vi" => sse_text_response(format!(
            ": OPENROUTER PROCESSING\r\n\r\n{}",
            raw_valid_sse(proto, true)
        )),
        "no-done" => sse_text_response(raw_valid_sse(proto, false)),
        "finish-error" => sse_text_response(raw_finish_error(proto)),
        "trailing-after-done" => sse_text_response(raw_trailing_after_done(proto)),
        "empty" => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::empty())
            .expect("empty response"),
        "html" => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html")
            .body(Body::from("<html><body>upstream error</body></html>"))
            .expect("html response"),
        "json-error" => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"error":{"message":"upstream exploded","type":"api_error"}}"#,
            ))
            .expect("json error response"),
        "cut-json" => {
            let cut = match proto {
                Proto::Chat => r#"data: {"choices":[{"index":0,"delta":{"content":"cut"#,
                Proto::Responses => r#"data: {"type":"response.output_text.delta","delta":"cut"#,
                Proto::Messages => {
                    r#"data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"cut"#
                }
                Proto::Gemini => r#"data: {"candidates":[{"content":{"parts":[{"text":"cut"#,
            };
            sse_text_response(cut.to_string())
        }
        "bad-utf8" => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(vec![
                b'd', b'a', b't', b'a', b':', b' ', 0xff, 0xfe, b'\n', b'\n',
            ]))
            .expect("bad utf8 response"),
        _ => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("unknown scenario"))
            .expect("unknown"),
    }
}

fn build_gateway(server: &Server, proto: Proto) -> (Gateway, TempDir) {
    let (protocol, auth, suffix) = match proto {
        Proto::Chat => ("openai_chat", "bearer", "chat"),
        Proto::Responses => ("openai_responses", "bearer", "resp"),
        Proto::Messages => ("anthropic_messages", "x-api-key", "msg"),
        Proto::Gemini => ("gemini_generate_content", "x-goog-api-key", "gemini"),
    };
    let provider_id = proto.provider_id();
    let models: Vec<Value> = SCENARIOS
        .iter()
        .map(|scenario| {
            json!({
                "provider_id": provider_id,
                "model_id": scenario,
                "display_name": format!("Raw {scenario}"),
                "context_window": 100_000,
                "supports_tools": true,
                "price": {"input_usd_per_mtok": "1", "output_usd_per_mtok": "2"}
            })
        })
        .collect();
    let catalog = json!({
        "providers": [{
            "id": provider_id,
            "name": format!("Raw {}", proto.name()),
            "protocol": protocol,
            "base_url": format!("{}/{suffix}", server.base_url),
            "auth": auth
        }],
        "models": models
    });
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().expect("catalog parent")).expect("catalog dir");
    std::fs::write(&path, catalog.to_string()).expect("catalog");
    let credentials = Arc::new(MemoryCredentials::new());
    credentials.insert(&ProviderId::from(provider_id), "raw-key");
    let policy = GatewayPolicy {
        adaptive_pacing: false,
        max_inflight_per_provider: 16,
        all_blocked_wait: Duration::ZERO,
        ..GatewayPolicy::default()
    };
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_idle_timeout(Duration::from_secs(2))
            .with_max_attempts(1)
            .with_policy(policy),
        credentials,
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    (gateway, temp)
}

async fn call_raw(
    gateway: &Gateway,
    proto: Proto,
    scenario: &str,
) -> (Vec<ModelEvent>, Option<GatewayError>) {
    let request = ModelRequest {
        call_id: CallId::new(format!("robust-{}-{scenario}", proto.name())),
        model: ModelRef {
            provider_id: ProviderId::from(proto.provider_id()),
            model_id: ModelId::from(scenario),
        },
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("ping".to_string())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(32),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let future = async {
        let mut stream = Box::pin(gateway.stream(request, CancellationToken::new()));
        let mut events = Vec::new();
        let mut error = None;
        while let Some(item) = stream.next().await {
            match item {
                Ok(event) => events.push(event),
                Err(item_error) => {
                    error = Some(item_error);
                    break;
                }
            }
        }
        (events, error)
    };
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .unwrap_or_else(|_| panic!("{} {scenario} bị treo", proto.name()))
}

// ---------------------------------------------------------------------------
// Gateway-level broken body tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn gateway_rejects_empty_200_bodies_for_all_protocols() {
    let server = start_mock().await;
    for proto in PROTOS {
        let (gateway, _temp) = build_gateway(&server, proto);
        let (events, error) = call_raw(&gateway, proto, "empty").await;
        assert!(
            matches!(error, Some(GatewayError::Server { status: 0 })),
            "{}: {error:?}",
            proto.name()
        );
        assert!(observe(&events).text.is_empty());
        assert!(observe(&events).finishes.is_empty());
    }
}

#[tokio::test]
async fn gateway_rejects_html_200_bodies_for_all_protocols() {
    let server = start_mock().await;
    for proto in PROTOS {
        let (gateway, _temp) = build_gateway(&server, proto);
        let (events, error) = call_raw(&gateway, proto, "html").await;
        assert!(
            matches!(error, Some(GatewayError::Network(_))),
            "{}: {error:?}",
            proto.name()
        );
        assert!(observe(&events).text.is_empty());
    }
}

#[tokio::test]
async fn gateway_rejects_json_error_200_bodies_for_all_protocols() {
    let server = start_mock().await;
    for proto in PROTOS {
        let (gateway, _temp) = build_gateway(&server, proto);
        let (events, error) = call_raw(&gateway, proto, "json-error").await;
        assert!(
            matches!(error, Some(GatewayError::Server { status: 500 })),
            "{}: {error:?}",
            proto.name()
        );
        assert!(observe(&events).text.is_empty());
    }
}

#[tokio::test]
async fn gateway_rejects_truncated_sse_json_and_invalid_utf8_for_all_protocols() {
    let server = start_mock().await;
    for proto in PROTOS {
        let (gateway, _temp) = build_gateway(&server, proto);
        for scenario in ["cut-json", "bad-utf8"] {
            let (events, error) = call_raw(&gateway, proto, scenario).await;
            assert!(
                matches!(error, Some(GatewayError::Network(_))),
                "{} {scenario}: {error:?}",
                proto.name()
            );
            assert!(
                observe(&events).text.is_empty(),
                "{} {scenario}",
                proto.name()
            );
        }
    }
}

#[tokio::test]
async fn gateway_decodes_one_byte_vietnamese_chunks_for_all_protocols() {
    let server = start_mock().await;
    for proto in PROTOS {
        let (gateway, _temp) = build_gateway(&server, proto);
        let (whole_events, whole_error) = call_raw(&gateway, proto, "text-vi").await;
        assert!(whole_error.is_none(), "{}: {whole_error:?}", proto.name());
        let (byte_events, byte_error) = call_raw(&gateway, proto, "byte-vi").await;
        assert!(byte_error.is_none(), "{}: {byte_error:?}", proto.name());
        let whole = observe(&whole_events);
        let byte = observe(&byte_events);
        assert_eq!(byte, whole, "{} {}", proto.name(), "text so khớp");
        assert_eq!(whole.text, "Xin chào, đây là câu trả lời 😀");
        assert_eq!(whole.finishes, vec![FinishReason::Stop]);
        assert_eq!(
            whole.usage.map(|usage| (usage.input, usage.output)),
            Some((4, 6)),
            "{} usage",
            proto.name()
        );
    }
}

#[tokio::test]
async fn gateway_ignores_openrouter_processing_comments_for_all_protocols() {
    let server = start_mock().await;
    for proto in PROTOS {
        let (gateway, _temp) = build_gateway(&server, proto);
        let (events, error) = call_raw(&gateway, proto, "comment-vi").await;
        assert!(error.is_none(), "{}: {error:?}", proto.name());
        let observed = observe(&events);
        assert_eq!(observed.text, "Xin chào, đây là câu trả lời 😀");
        assert_eq!(observed.finishes, vec![FinishReason::Stop]);
    }
}

#[tokio::test]
async fn gateway_ends_cleanly_without_done_after_finish_for_all_protocols() {
    let server = start_mock().await;
    for proto in PROTOS {
        let (gateway, _temp) = build_gateway(&server, proto);
        let (events, error) = call_raw(&gateway, proto, "no-done").await;
        assert!(error.is_none(), "{}: {error:?}", proto.name());
        let observed = observe(&events);
        assert_eq!(observed.text, "Xin chào, đây là câu trả lời 😀");
        assert_eq!(observed.finishes, vec![FinishReason::Stop]);
        assert_eq!(
            observed.usage.map(|usage| (usage.input, usage.output)),
            Some((4, 6)),
            "{} usage",
            proto.name()
        );
    }
}

#[tokio::test]
async fn gateway_maps_nonstandard_finish_reason_to_other_for_all_protocols() {
    let server = start_mock().await;
    for proto in PROTOS {
        let (gateway, _temp) = build_gateway(&server, proto);
        let (events, error) = call_raw(&gateway, proto, "finish-error").await;
        assert!(error.is_none(), "{}: {error:?}", proto.name());
        let observed = observe(&events);
        assert!(!observed.text.is_empty(), "{}", proto.name());
        assert_eq!(
            observed.finishes,
            vec![FinishReason::Other],
            "{}",
            proto.name()
        );
    }
}

#[tokio::test]
async fn gateway_stops_at_done_and_ignores_trailing_events_for_all_protocols() {
    let server = start_mock().await;
    for proto in PROTOS {
        let (gateway, _temp) = build_gateway(&server, proto);
        let (events, error) = call_raw(&gateway, proto, "trailing-after-done").await;
        assert!(error.is_none(), "{}: {error:?}", proto.name());
        let observed = observe(&events);
        assert_eq!(observed.text, "Xin chào, đây là câu trả lời 😀");
        assert!(
            !observed.text.contains("sau-done"),
            "{} đọc event sau [DONE]/kết thúc",
            proto.name()
        );
    }
}

#[test]
fn gemini_decoder_emits_usage_from_usage_only_chunk() {
    let body = [
        sse(&json!({
            "candidates": [{"content": {"role": "model", "parts": [{"text": "trả lời"}]}}]
        })),
        sse(&json!({
            "usageMetadata": {
                "promptTokenCount": 7,
                "candidatesTokenCount": 9,
                "thoughtsTokenCount": 2
            }
        })),
        sse(&json!({
            "candidates": [{"content": {"role": "model", "parts": []}, "finishReason": "STOP"}]
        })),
    ]
    .concat();
    let events = drive(Proto::Gemini, body.as_bytes(), &[body.len()]).expect("gemini usage");
    let observed = observe(&events);
    assert_eq!(observed.text, "trả lời");
    assert_eq!(observed.finishes, vec![FinishReason::Stop]);
    assert_eq!(
        observed.usage,
        Some(Usage {
            input: 7,
            output: 9,
            reasoning: Some(2),
            cache_read: None,
            cache_write: None,
        })
    );
}
