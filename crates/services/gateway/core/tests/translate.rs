//! Exact wire conformance for the protocol translation module (DES-G4-021).
//!
//! Every case is a real request/response/SSE fixture copied from P4. Stream
//! cases run upstream frames through the production adapter parser, then the
//! client encoder; request cases run the client decoder and the production
//! upstream request builder. Comparisons are exact JSON with only generated
//! ids/timestamps and the case's declared ignore paths normalised.

use std::path::PathBuf;

use serde_json::{Map, Value, json};
use windagent_gateway::adapters::{
    anthropic_messages, gemini_generate_content, openai_chat, openai_responses,
};
use windagent_gateway::translate::{
    DecodeContext, DecodedRequest, Frame, ResponseContext, TranslateError, chat, errors, messages,
    responses,
};
use windagent_gateway::{
    FinishReason, GatewayError, Message, ModelEvent, ModelRequest, Part, Provider, ReasoningReplay,
    Role, ToolKindIr, ToolSpec, Usage,
};
use windagent_gateway_api::{AuthKind, Protocol};
use windagent_types::{CallId, ModelId, ModelRef, ProviderId};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("translate_fixtures")
}

fn cases() -> Vec<(String, Value)> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(fixture_dir())
        .expect("fixture dir")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    paths.sort();
    let mut cases = Vec::new();
    for path in paths {
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read fixture case"))
                .expect("parse fixture case");
        if value.get("transform").is_none() {
            // The three raw P4 SSE fixtures are copied alongside the cases.
            continue;
        }
        cases.push((
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_string(),
            value,
        ));
    }
    cases
}

fn provider() -> Provider {
    Provider {
        id: ProviderId::new("translate-test"),
        name: "Translate Test".into(),
        protocol: Protocol::OpenaiChat,
        protocols: vec![Protocol::OpenaiChat],
        base_url: "http://127.0.0.1:1".into(),
        auth: AuthKind::Bearer,
        include_usage: true,
        reasoning_replay: None,
    }
}

fn decode_context(input: &Value, expected: &Value) -> DecodeContext {
    let alias = input
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let upstream = expected
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(alias.as_str())
        .to_string();
    DecodeContext {
        call_id: CallId::new("translate-test-call"),
        model: ModelRef {
            provider_id: ProviderId::new("translate-test"),
            model_id: ModelId::new(upstream),
        },
        model_alias: alias,
    }
}

fn find_model(value: &Value) -> Option<&str> {
    match value {
        Value::Object(object) => {
            if let Some(model) = object.get("model").and_then(Value::as_str) {
                return Some(model);
            }
            object.values().find_map(find_model)
        }
        Value::Array(values) => values.iter().find_map(find_model),
        _ => None,
    }
}

fn frame_to_value(frame: &Frame) -> Value {
    match frame {
        Frame::Data {
            event: Some(event),
            data,
        } => json!({"event": event, "data": data}),
        Frame::Data { event: None, data } => json!({"data": data}),
        Frame::Done => json!({"data": "[DONE]"}),
    }
}

fn event_value_to_sse(frame: &Value) -> windagent_gateway::sse::SseEvent {
    let data = &frame["data"];
    windagent_gateway::sse::SseEvent {
        event: frame
            .get("event")
            .and_then(Value::as_str)
            .map(str::to_string),
        data: match data {
            Value::String(data) => data.clone(),
            other => other.to_string(),
        },
    }
}

fn upstream_events(protocol: &str, frames: &[Value]) -> Vec<ModelEvent> {
    let mut events = Vec::new();
    match protocol {
        "chat" => {
            let mut state = openai_chat::ChatState::default();
            for frame in frames {
                let event = event_value_to_sse(frame);
                if event.data.trim() == "[DONE]" {
                    break;
                }
                let value: Value = serde_json::from_str(&event.data).expect("chat frame JSON");
                state
                    .dispatch(&value, &mut |event| events.push(event))
                    .expect("chat frame");
            }
            if !state.finish_emitted() {
                events.push(ModelEvent::Finish {
                    reason: FinishReason::Other,
                });
            }
        }
        "messages" => {
            let mut state = anthropic_messages::MessageState::default();
            for frame in frames {
                let event = event_value_to_sse(frame);
                if event.data.trim() == "[DONE]" {
                    break;
                }
                let value: Value = serde_json::from_str(&event.data).expect("messages frame JSON");
                let kind = value
                    .get("type")
                    .and_then(Value::as_str)
                    .or(event.event.as_deref())
                    .unwrap_or_default()
                    .to_string();
                let _ = state
                    .dispatch(&kind, &value, &mut |event| events.push(event))
                    .expect("messages frame");
            }
            if !state.finish_emitted() {
                events.push(ModelEvent::Finish {
                    reason: FinishReason::Other,
                });
            }
        }
        "responses" => {
            let mut state = openai_responses::ResponseState::default();
            for frame in frames {
                let event = event_value_to_sse(frame);
                if event.data.trim() == "[DONE]" {
                    break;
                }
                let value: Value = serde_json::from_str(&event.data).expect("responses frame JSON");
                let kind = value
                    .get("type")
                    .and_then(Value::as_str)
                    .or(event.event.as_deref())
                    .unwrap_or_default()
                    .to_string();
                state
                    .dispatch(&kind, &value, &mut |event| events.push(event))
                    .expect("responses frame");
            }
            if !state.finish_emitted() {
                events.push(ModelEvent::Finish {
                    reason: FinishReason::Other,
                });
            }
        }
        other => panic!("unknown upstream protocol {other}"),
    }
    events
}

fn chat_finish_reason(reason: &str) -> FinishReason {
    match reason {
        "length" => FinishReason::Length,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        "content_filter" => FinishReason::ContentFilter,
        "stop" => FinishReason::Stop,
        _ => FinishReason::Other,
    }
}

fn chat_usage(value: &Value) -> Usage {
    let field = |path: &[&str]| -> Option<u64> {
        let mut current = value;
        for key in path {
            current = current.get(*key)?;
        }
        current.as_u64()
    };
    Usage {
        input: field(&["prompt_tokens"]).unwrap_or(0),
        output: field(&["completion_tokens"]).unwrap_or(0),
        reasoning: field(&["completion_tokens_details", "reasoning_tokens"]),
        cache_read: field(&["prompt_tokens_details", "cached_tokens"]),
        cache_write: field(&["prompt_tokens_details", "cache_write_tokens"]),
    }
}

fn events_from_chat_response(value: &Value) -> Vec<ModelEvent> {
    let mut events = Vec::new();
    events.push(ModelEvent::Started {
        provider_request_id: value.get("id").and_then(Value::as_str).map(str::to_string),
        model_actual: value
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_string),
    });
    if let Some(choice) = value.get("choices").and_then(|choices| choices.get(0)) {
        if let Some(message) = choice.get("message") {
            for field in ["reasoning_content", "reasoning"] {
                if let Some(text) = message
                    .get(field)
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                {
                    events.push(ModelEvent::ReasoningDelta {
                        text: text.to_string(),
                        signature: None,
                    });
                    break;
                }
            }
            if let Some(text) = message
                .get("content")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                events.push(ModelEvent::TextDelta(text.to_string()));
            }
            for (index, call) in message
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let function = call.get("function");
                events.push(ModelEvent::ToolCallStart {
                    index: index as u32,
                    id: call
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    name: function
                        .and_then(|function| function.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                });
                events.push(ModelEvent::ToolCallArgsDelta {
                    index: index as u32,
                    delta: function
                        .and_then(|function| function.get("arguments"))
                        .and_then(Value::as_str)
                        .unwrap_or("{}")
                        .to_string(),
                });
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            events.push(ModelEvent::Finish {
                reason: chat_finish_reason(reason),
            });
        }
    }
    if let Some(usage) = value.get("usage").filter(|usage| usage.is_object()) {
        events.push(ModelEvent::Usage(chat_usage(usage)));
    }
    events
}

fn events_from_responses_response(value: &Value) -> Vec<ModelEvent> {
    let mut events = vec![ModelEvent::Started {
        provider_request_id: value.get("id").and_then(Value::as_str).map(str::to_string),
        model_actual: value
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_string),
    }];
    let mut has_function_call = false;
    for (index, item) in value
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let index = index as u32;
        match item.get("type").and_then(Value::as_str) {
            Some("reasoning") => {
                let text: String = item
                    .get("summary")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .collect();
                if !text.is_empty() {
                    events.push(ModelEvent::ReasoningDelta {
                        text,
                        signature: None,
                    });
                }
            }
            Some("message") => {
                let text: String = item
                    .get("content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .collect();
                if !text.is_empty() {
                    events.push(ModelEvent::TextDelta(text));
                }
            }
            Some("function_call" | "custom_tool_call") => {
                has_function_call = true;
                events.push(ModelEvent::ToolCallStart {
                    index,
                    id: item
                        .get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    name: item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                });
                events.push(ModelEvent::ToolCallArgsDelta {
                    index,
                    delta: item
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}")
                        .to_string(),
                });
            }
            _ => {}
        }
    }
    let incomplete = value.get("status").and_then(Value::as_str) == Some("incomplete");
    events.push(ModelEvent::Finish {
        reason: if incomplete {
            FinishReason::Length
        } else if has_function_call {
            FinishReason::ToolCalls
        } else {
            FinishReason::Stop
        },
    });
    if let Some(usage) = value.get("usage").filter(|usage| usage.is_object()) {
        events.push(ModelEvent::Usage(Usage {
            input: usage
                .get("input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            output: usage
                .get("output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            reasoning: usage
                .get("output_tokens_details")
                .and_then(|details| details.get("reasoning_tokens"))
                .and_then(Value::as_u64),
            cache_read: usage
                .get("input_tokens_details")
                .and_then(|details| details.get("cached_tokens"))
                .and_then(Value::as_u64),
            cache_write: None,
        }));
    }
    events
}

fn encoded_frames(protocol: &str, context: &ResponseContext<'_>, events: &[ModelEvent]) -> Value {
    let frames = match protocol {
        "chat" => {
            let mut encoder = chat::StreamEncoder::new(context);
            let mut frames = Vec::new();
            for event in events {
                frames.extend(encoder.encode(event));
            }
            frames.extend(encoder.finish());
            frames
        }
        "messages" => {
            let mut encoder = messages::StreamEncoder::new(context);
            let mut frames = Vec::new();
            for event in events {
                frames.extend(encoder.encode(event));
            }
            frames.extend(encoder.finish());
            frames
        }
        "responses" => {
            let mut encoder = responses::StreamEncoder::new(context);
            let mut frames = Vec::new();
            for event in events {
                frames.extend(encoder.encode(event));
            }
            frames.extend(encoder.finish());
            frames
        }
        other => panic!("unknown client protocol {other}"),
    };
    Value::Array(frames.iter().map(frame_to_value).collect())
}

fn ignore_paths(case: &Value) -> Vec<String> {
    case.get("ignore")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn diff(expected: &Value, actual: &Value, path: &str, ignore: &[String], out: &mut Vec<String>) {
    if ignore.iter().any(|ignored| ignored == path) {
        return;
    }
    match expected {
        Value::String(expected) => {
            if let Some(prefix) = expected
                .strip_prefix("<generated:")
                .and_then(|value| value.strip_suffix('>'))
            {
                match actual.as_str() {
                    Some(actual) if actual.starts_with(prefix) => {}
                    _ => out.push(format!(
                        "{path}: expected generated id {prefix}*, got {actual}"
                    )),
                }
            } else if expected == "<timestamp>" {
                if actual.as_u64().is_none() {
                    out.push(format!("{path}: expected timestamp number, got {actual}"));
                }
            } else if actual != expected {
                out.push(format!("{path}: expected {expected:?}, got {actual:?}"));
            }
        }
        Value::Number(expected) => {
            let expected = expected.as_f64().unwrap_or_default();
            let actual_number = actual.as_f64();
            if actual_number.is_none_or(|actual| (actual - expected).abs() > 1e-6) {
                out.push(format!("{path}: expected {expected}, got {actual}"));
            }
        }
        Value::Bool(expected) => {
            if actual.as_bool() != Some(*expected) {
                out.push(format!("{path}: expected {expected}, got {actual}"));
            }
        }
        Value::Null => {
            if !actual.is_null() {
                out.push(format!("{path}: expected null, got {actual}"));
            }
        }
        Value::Array(expected) => {
            let Some(actual) = actual.as_array() else {
                out.push(format!("{path}: expected an array, got {actual}"));
                return;
            };
            if expected.len() != actual.len() {
                out.push(format!(
                    "{path}: expected {} items, got {}",
                    expected.len(),
                    actual.len()
                ));
                return;
            }
            for (index, (expected, actual)) in expected.iter().zip(actual).enumerate() {
                diff(expected, actual, &format!("{path}/{index}"), ignore, out);
            }
        }
        Value::Object(expected) => {
            let Some(actual) = actual.as_object() else {
                out.push(format!("{path}: expected an object, got {actual}"));
                return;
            };
            for (key, expected) in expected {
                let child = format!("{path}/{key}");
                match actual.get(key) {
                    Some(actual) => diff(expected, actual, &child, ignore, out),
                    None => out.push(format!("{child}: missing")),
                }
            }
            for key in actual.keys() {
                if expected.contains_key(key) {
                    continue;
                }
                let child = format!("{path}/{key}");
                if !ignore.iter().any(|ignored| ignored == &child) {
                    out.push(format!("{child}: unexpected value {}", actual[key]));
                }
            }
        }
    }
}

fn run_case(name: &str, case: &Value) {
    let transform = case["transform"].as_str().expect("transform");
    let input = &case["input"];
    let expected = &case["expected"];
    let ignore = ignore_paths(case);
    let actual = match transform {
        "messages_request_to_chat" => {
            let decoded = messages::decode_request(input, &decode_context(input, expected))
                .expect("decode messages request");
            openai_chat::request_body(&provider(), &decoded.request)
        }
        "responses_request_to_chat" => {
            let decoded = responses::decode_request(input, &decode_context(input, expected))
                .expect("decode responses request");
            openai_chat::request_body(&provider(), &decoded.request)
        }
        "chat_response_to_messages" => {
            let events = events_from_chat_response(input);
            let model = find_model(expected).unwrap_or_default();
            messages::encode_response(&ResponseContext { model, tools: &[] }, &events)
        }
        "chat_response_to_responses" => {
            let events = events_from_chat_response(input);
            let model = find_model(expected).unwrap_or_default();
            responses::encode_response(&ResponseContext { model, tools: &[] }, &events)
        }
        "chat_stream_to_messages" => {
            let events = upstream_events("chat", input["frames"].as_array().expect("frames"));
            let model = find_model(expected).unwrap_or_default();
            encoded_frames("messages", &ResponseContext { model, tools: &[] }, &events)
        }
        "chat_stream_to_responses" => {
            let events = upstream_events("chat", input["frames"].as_array().expect("frames"));
            let model = find_model(expected).unwrap_or_default();
            encoded_frames("responses", &ResponseContext { model, tools: &[] }, &events)
        }
        "messages_stream_to_chat" => {
            let events = upstream_events("messages", input["frames"].as_array().expect("frames"));
            let model = find_model(expected).unwrap_or_default();
            encoded_frames("chat", &ResponseContext { model, tools: &[] }, &events)
        }
        "responses_stream_to_chat" => {
            let events = upstream_events("responses", input["frames"].as_array().expect("frames"));
            let model = find_model(expected).unwrap_or_default();
            encoded_frames("chat", &ResponseContext { model, tools: &[] }, &events)
        }
        "responses_response_to_chat" => {
            let events = events_from_responses_response(input);
            let model = find_model(expected).unwrap_or_default();
            chat::encode_response(&ResponseContext { model, tools: &[] }, &events)
        }
        "chat_error_to_messages" => {
            let status = input["status"].as_u64().unwrap_or(500) as u16;
            let body = input["body"].to_string();
            let error = windagent_gateway::error::from_response(status, &Default::default(), &body);
            errors::encode(errors::ErrorProtocol::Messages, &error).body
        }
        other => panic!("unhandled transform {other}"),
    };

    let target = expected.get("frames").unwrap_or(expected);
    let mut differences = Vec::new();
    diff(target, &actual, "", &ignore, &mut differences);
    assert!(
        differences.is_empty(),
        "{name} ({transform}) mismatched:\n{}\nexpected: {}\nactual: {}",
        differences.join("\n"),
        serde_json::to_string_pretty(target).unwrap_or_default(),
        serde_json::to_string_pretty(&actual).unwrap_or_default()
    );
}

#[test]
fn every_p4_case_translates_to_the_exact_wire_shape() {
    let cases = cases();
    assert_eq!(cases.len(), 24, "P4 has 24 cases");
    let mut failures = Vec::new();
    for (name, case) in &cases {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_case(name, case);
        }));
        if result.is_err() {
            failures.push(name.clone());
        }
    }
    assert!(failures.is_empty(), "failed cases: {failures:?}");
}

// ---------------------------------------------------------------------------
// Property-ish round trips: the client-visible frames carry back the same
// text, tool call, reasoning and usage that went in.
// ---------------------------------------------------------------------------

fn sample_events() -> Vec<ModelEvent> {
    vec![
        ModelEvent::Started {
            provider_request_id: Some("up-1".into()),
            model_actual: Some("upstream-model".into()),
        },
        ModelEvent::ReasoningDelta {
            text: "plan ".into(),
            signature: None,
        },
        ModelEvent::ReasoningDelta {
            text: "more".into(),
            signature: Some("sig-1".into()),
        },
        ModelEvent::TextDelta("hello ".into()),
        ModelEvent::TextDelta("world".into()),
        ModelEvent::ToolCallStart {
            index: 7,
            id: "call_1".into(),
            name: "get_weather".into(),
        },
        ModelEvent::ToolCallArgsDelta {
            index: 7,
            delta: "{\"city\":".into(),
        },
        ModelEvent::ToolCallArgsDelta {
            index: 7,
            delta: "\"Hanoi\"}".into(),
        },
        ModelEvent::Usage(Usage {
            input: 10,
            output: 5,
            reasoning: Some(2),
            cache_read: Some(1),
            cache_write: None,
        }),
        ModelEvent::Finish {
            reason: FinishReason::Stop,
        },
    ]
}

#[derive(Debug, Default, PartialEq)]
struct RoundTrip {
    text: String,
    reasoning: String,
    reasoning_signature: Option<String>,
    tool_name: String,
    tool_arguments: String,
    usage: Usage,
    finish: Option<FinishReason>,
}

fn decode_chat_frames(frames: &[Frame]) -> RoundTrip {
    let mut trip = RoundTrip::default();
    for frame in frames {
        let Frame::Data { data, .. } = frame else {
            continue;
        };
        if let Some(usage) = data.get("usage").filter(|usage| usage.is_object()) {
            trip.usage = chat_usage(usage);
        }
        for choice in data
            .get("choices")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                trip.finish = Some(chat_finish_reason(reason));
            }
            let Some(delta) = choice.get("delta") else {
                continue;
            };
            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                trip.text.push_str(text);
            }
            if let Some(text) = delta.get("reasoning_content").and_then(Value::as_str) {
                trip.reasoning.push_str(text);
            }
            for call in delta
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(name) = call
                    .get("function")
                    .and_then(|function| function.get("name"))
                    .and_then(Value::as_str)
                {
                    trip.tool_name = name.to_string();
                }
                if let Some(arguments) = call
                    .get("function")
                    .and_then(|function| function.get("arguments"))
                    .and_then(Value::as_str)
                {
                    trip.tool_arguments.push_str(arguments);
                }
            }
        }
    }
    trip
}

fn decode_messages_frames(frames: &[Frame]) -> RoundTrip {
    let mut trip = RoundTrip::default();
    for frame in frames {
        let Frame::Data { data, .. } = frame else {
            continue;
        };
        match data.get("type").and_then(Value::as_str) {
            Some("content_block_start") => {
                let block = &data["content_block"];
                if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                    trip.tool_name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                }
            }
            Some("content_block_delta") => {
                let delta = &data["delta"];
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => trip.text.push_str(
                        delta
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    ),
                    Some("thinking_delta") => trip.reasoning.push_str(
                        delta
                            .get("thinking")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    ),
                    Some("signature_delta") => {
                        trip.reasoning_signature = delta
                            .get("signature")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                    }
                    Some("input_json_delta") => trip.tool_arguments.push_str(
                        delta
                            .get("partial_json")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    ),
                    _ => {}
                }
            }
            Some("message_delta") => {
                if let Some(reason) = data["delta"].get("stop_reason").and_then(Value::as_str) {
                    trip.finish = Some(match reason {
                        "max_tokens" => FinishReason::Length,
                        "tool_use" => FinishReason::ToolCalls,
                        "refusal" => FinishReason::ContentFilter,
                        _ => FinishReason::Stop,
                    });
                }
                if let Some(usage) = data.get("usage") {
                    trip.usage = Usage {
                        input: usage
                            .get("input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        output: usage
                            .get("output_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        reasoning: None,
                        cache_read: usage.get("cache_read_input_tokens").and_then(Value::as_u64),
                        cache_write: usage
                            .get("cache_creation_input_tokens")
                            .and_then(Value::as_u64),
                    };
                }
            }
            _ => {}
        }
    }
    trip
}

fn decode_responses_frames(frames: &[Frame]) -> RoundTrip {
    let mut trip = RoundTrip::default();
    for frame in frames {
        let Frame::Data { data, .. } = frame else {
            continue;
        };
        match data.get("type").and_then(Value::as_str) {
            Some("response.output_text.delta") => trip.text.push_str(
                data.get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
            Some("response.reasoning_summary_text.delta") => trip.reasoning.push_str(
                data.get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
            Some("response.output_item.added") => {
                let item = &data["item"];
                if item.get("type").and_then(Value::as_str) == Some("function_call") {
                    trip.tool_name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                }
            }
            Some("response.function_call_arguments.delta") => trip.tool_arguments.push_str(
                data.get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
            Some("response.completed") => {
                if let Some(usage) = data["response"].get("usage") {
                    trip.usage = Usage {
                        input: usage
                            .get("input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        output: usage
                            .get("output_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        reasoning: None,
                        cache_read: None,
                        cache_write: None,
                    };
                }
                trip.finish = Some(FinishReason::Stop);
            }
            _ => {}
        }
    }
    trip
}

#[test]
fn chat_round_trip_preserves_text_tools_reasoning_and_usage() {
    let events = sample_events();
    let mut encoder = chat::StreamEncoder::new(&ResponseContext {
        model: "client-model",
        tools: &[],
    });
    let mut frames = Vec::new();
    for event in &events {
        frames.extend(encoder.encode(event));
    }
    frames.extend(encoder.finish());
    let trip = decode_chat_frames(&frames);
    assert_eq!(trip.text, "hello world");
    assert_eq!(trip.reasoning, "plan more");
    assert_eq!(trip.tool_name, "get_weather");
    assert_eq!(trip.tool_arguments, "{\"city\":\"Hanoi\"}");
    assert_eq!(trip.usage.input, 10);
    assert_eq!(trip.usage.output, 5);
    assert_eq!(trip.finish, Some(FinishReason::ToolCalls));
}

#[test]
fn messages_round_trip_preserves_text_tools_reasoning_and_usage() {
    let events = sample_events();
    let mut encoder = messages::StreamEncoder::new(&ResponseContext {
        model: "client-model",
        tools: &[],
    });
    let mut frames = Vec::new();
    for event in &events {
        frames.extend(encoder.encode(event));
    }
    frames.extend(encoder.finish());
    let trip = decode_messages_frames(&frames);
    assert_eq!(trip.text, "hello world");
    assert_eq!(trip.reasoning, "plan more");
    assert_eq!(trip.reasoning_signature.as_deref(), Some("sig-1"));
    assert_eq!(trip.tool_name, "get_weather");
    assert_eq!(trip.tool_arguments, "{\"city\":\"Hanoi\"}");
    assert_eq!(trip.usage.input, 10);
    assert_eq!(trip.usage.output, 5);
    assert_eq!(trip.finish, Some(FinishReason::ToolCalls));
}

#[test]
fn responses_round_trip_preserves_text_tools_reasoning_and_usage() {
    let events = sample_events();
    let mut encoder = responses::StreamEncoder::new(&ResponseContext {
        model: "client-model",
        tools: &[],
    });
    let mut frames = Vec::new();
    for event in &events {
        frames.extend(encoder.encode(event));
    }
    frames.extend(encoder.finish());
    let trip = decode_responses_frames(&frames);
    assert_eq!(trip.text, "hello world");
    assert_eq!(trip.reasoning, "plan more");
    assert_eq!(trip.tool_name, "get_weather");
    assert_eq!(trip.tool_arguments, "{\"city\":\"Hanoi\"}");
    assert_eq!(trip.usage.input, 10);
    assert_eq!(trip.usage.output, 5);
    assert_eq!(trip.finish, Some(FinishReason::Stop));
}

#[test]
fn input_json_kept_in_the_same_upstream_chunk_as_the_tool_name() {
    let events = vec![
        ModelEvent::ToolCallStart {
            index: 3,
            id: "call_9".into(),
            name: "get_time".into(),
        },
        ModelEvent::ToolCallArgsDelta {
            index: 3,
            delta: "{\"city\":\"Hanoi\"}".into(),
        },
        ModelEvent::Finish {
            reason: FinishReason::ToolCalls,
        },
    ];
    let mut encoder = messages::StreamEncoder::new(&ResponseContext {
        model: "client-model",
        tools: &[],
    });
    let mut frames = Vec::new();
    for event in &events {
        frames.extend(encoder.encode(event));
    }
    frames.extend(encoder.finish());
    assert!(
        frames.iter().any(|frame| matches!(
            frame,
            Frame::Data { data, .. }
                if data.get("type").and_then(Value::as_str) == Some("content_block_delta")
                    && data["delta"]["partial_json"] == "{\"city\":\"Hanoi\"}"
        )),
        "arguments in the same chunk as the name were dropped"
    );
}

#[test]
fn custom_tool_call_unwraps_back_to_freeform_input() {
    let tools = vec![ToolSpec {
        name: "apply_patch".into(),
        description: "Apply a patch".into(),
        parameters: json!({"type": "object", "properties": {}}),
        kind: ToolKindIr::Custom {
            format: Some(json!({"type": "grammar"})),
        },
    }];
    let raw = "*** Begin Patch\n*** End Patch";
    let events = vec![
        ModelEvent::ToolCallStart {
            index: 0,
            id: "call_patch".into(),
            name: "apply_patch".into(),
        },
        ModelEvent::ToolCallArgsDelta {
            index: 0,
            delta: json!({"input": raw}).to_string(),
        },
        ModelEvent::Finish {
            reason: FinishReason::ToolCalls,
        },
    ];
    let mut encoder = responses::StreamEncoder::new(&ResponseContext {
        model: "codex",
        tools: &tools,
    });
    let mut frames = Vec::new();
    for event in &events {
        frames.extend(encoder.encode(event));
    }
    frames.extend(encoder.finish());
    let input = frames.iter().find_map(|frame| match frame {
        Frame::Data { data, .. }
            if data.get("type").and_then(Value::as_str) == Some("response.output_item.done")
                && data["item"]["type"].as_str() == Some("custom_tool_call") =>
        {
            data["item"]["input"].as_str().map(str::to_string)
        }
        _ => None,
    });
    assert_eq!(input.as_deref(), Some(raw));
}

#[test]
fn stream_error_is_a_native_frame_not_a_broken_stream() {
    let events = vec![ModelEvent::TextDelta("partial".into())];
    for protocol in ["chat", "messages", "responses"] {
        let actual = encoded_frames(
            protocol,
            &ResponseContext {
                model: "client-model",
                tools: &[],
            },
            &events,
        );
        assert!(
            actual.as_array().is_some_and(|frames| !frames.is_empty()),
            "{protocol}: no prefix frames"
        );
        let error = GatewayError::RateLimited {
            retry_after: std::time::Duration::from_secs(7),
        };
        let frames = match protocol {
            "chat" => {
                let mut encoder = chat::StreamEncoder::new(&ResponseContext {
                    model: "m",
                    tools: &[],
                });
                let mut frames = encoder.encode(&events[0]);
                frames.extend(encoder.error(&error));
                frames
            }
            "messages" => {
                let mut encoder = messages::StreamEncoder::new(&ResponseContext {
                    model: "m",
                    tools: &[],
                });
                let mut frames = encoder.encode(&events[0]);
                frames.extend(encoder.error(&error));
                frames
            }
            _ => {
                let mut encoder = responses::StreamEncoder::new(&ResponseContext {
                    model: "m",
                    tools: &[],
                });
                let mut frames = encoder.encode(&events[0]);
                frames.extend(encoder.error(&error));
                frames
            }
        };
        assert!(
            matches!(
                frames.last(),
                Some(Frame::Data { data, .. }) if data.get("type").and_then(Value::as_str) == Some("error")
                    || data.get("error").is_some()
            ),
            "{protocol}: last frame was not an error: {frames:?}"
        );
    }
}

#[test]
fn chat_request_decoding_reaches_every_upstream_shape() {
    let input = json!({
        "model": "alias",
        "max_tokens": 64,
        "stop": ["a", "b"],
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": "look"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AQID"}},
            ],
        }],
        "tools": [{
            "type": "function",
            "function": {"name": "get_time", "description": "", "parameters": {"type": "object"}},
        }],
        "tool_choice": {"type": "function", "function": {"name": "get_time"}},
    });
    let context = DecodeContext {
        call_id: CallId::new("chat-decode"),
        model: ModelRef {
            provider_id: ProviderId::new("p"),
            model_id: ModelId::new("upstream"),
        },
        model_alias: "alias".into(),
    };
    let decoded = chat::decode_request(&input, &context).expect("chat request");
    assert_eq!(decoded.request.max_output_tokens, Some(64));
    assert_eq!(decoded.request.stop, ["a", "b"]);

    let chat_body = openai_chat::request_body(&provider(), &decoded.request);
    assert_eq!(
        chat_body["tool_choice"],
        json!({"type": "function", "function": {"name": "get_time"}})
    );
    assert_eq!(chat_body["stop"], json!(["a", "b"]));
    assert_eq!(
        chat_body["messages"][0]["content"][1]["image_url"]["url"],
        "data:image/png;base64,AQID"
    );

    let messages_body = anthropic_messages::request_body(&decoded.request);
    assert_eq!(
        messages_body["tool_choice"],
        json!({"type": "tool", "name": "get_time"})
    );
    assert_eq!(messages_body["stop_sequences"], json!(["a", "b"]));
    assert_eq!(
        messages_body["messages"][0]["content"][1]["source"]["type"],
        "base64"
    );

    let responses_body = openai_responses::request_body(&decoded.request);
    assert_eq!(
        responses_body["tool_choice"],
        json!({"type": "function", "name": "get_time"})
    );
    assert_eq!(
        responses_body["input"][0]["content"][1]["type"],
        "input_image"
    );

    let mut custom = decoded.request;
    custom.tools = vec![ToolSpec {
        name: "apply_patch".into(),
        description: "Apply a patch".into(),
        parameters: json!({"type": "object", "properties": {}}),
        kind: ToolKindIr::Custom {
            format: Some(json!({"type": "grammar"})),
        },
    }];
    let responses_body = openai_responses::request_body(&custom);
    assert_eq!(responses_body["tools"][0]["type"], "custom");
    assert_eq!(
        responses_body["tools"][0]["format"],
        json!({"type": "grammar"})
    );
}

/// Guards the public decode surface against panics on malformed client input.
#[test]
fn malformed_requests_are_errors_not_panics() {
    let context = DecodeContext {
        call_id: CallId::new("bad"),
        model: ModelRef {
            provider_id: ProviderId::new("p"),
            model_id: ModelId::new("m"),
        },
        model_alias: "m".into(),
    };
    let empty = Map::new();
    for decode in [
        chat::decode_request as fn(&Value, &DecodeContext) -> Result<_, TranslateError>,
        responses::decode_request,
        messages::decode_request,
    ] {
        let decoded = decode(&Value::Object(empty.clone()), &context);
        assert!(decoded.is_ok(), "{decoded:?}");
        let decoded = decode(&Value::Array(Vec::new()), &context);
        assert!(decoded.is_err(), "a non-object body must be rejected");
    }
}

/// api.meta.ai accepts only `tool_choice: "auto"`: a `none` choice must leave
/// both `tools` and `tool_choice` out of the Chat body (with or without tools).
#[test]
fn chat_body_omits_tools_and_choice_for_tool_choice_none() {
    let context = DecodeContext {
        call_id: CallId::new("chat-none"),
        model: ModelRef {
            provider_id: ProviderId::new("p"),
            model_id: ModelId::new("upstream"),
        },
        model_alias: "alias".into(),
    };
    let with_tools = json!({
        "model": "alias",
        "messages": [{"role": "user", "content": "hi"}],
        "tools": [{
            "type": "function",
            "function": {"name": "get_time", "description": "", "parameters": {"type": "object"}},
        }],
        "tool_choice": "none",
    });
    let decoded = chat::decode_request(&with_tools, &context).expect("chat request");
    let body = openai_chat::request_body(&provider(), &decoded.request);
    assert!(body.get("tool_choice").is_none(), "{body}");
    assert!(body.get("tools").is_none(), "{body}");

    let without_tools = json!({
        "model": "alias",
        "messages": [{"role": "user", "content": "hi"}],
        "tool_choice": "none",
    });
    let decoded = chat::decode_request(&without_tools, &context).expect("chat request");
    let body = openai_chat::request_body(&provider(), &decoded.request);
    assert!(body.get("tool_choice").is_none(), "{body}");

    // `auto` with tools is unchanged.
    let mut auto = with_tools.clone();
    auto["tool_choice"] = json!("auto");
    let decoded = chat::decode_request(&auto, &context).expect("chat request");
    let body = openai_chat::request_body(&provider(), &decoded.request);
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(body["tools"][0]["function"]["name"], "get_time");
}

fn thinking(text: &str, signature: Option<&str>) -> Part {
    Part::Reasoning {
        text: text.into(),
        signature: signature.map(Into::into),
    }
}

/// One user message, then the given assistant parts, one message each.
fn thinking_request(assistants: Vec<Vec<Part>>) -> ModelRequest {
    let context = DecodeContext {
        call_id: CallId::new("reasoning-replay"),
        model: ModelRef {
            provider_id: ProviderId::new("p"),
            model_id: ModelId::new("upstream"),
        },
        model_alias: "alias".into(),
    };
    let body = json!({"model": "alias", "messages": [{"role": "user", "content": "hi"}]});
    let mut request = chat::decode_request(&body, &context)
        .expect("chat request")
        .request;
    request
        .messages
        .extend(assistants.into_iter().map(|parts| Message {
            role: Role::Assistant,
            parts,
        }));
    request
}

fn call(id: &str) -> Part {
    Part::ToolCall {
        id: id.into(),
        name: "list_dir".into(),
        arguments_json: "{}".into(),
    }
}

#[test]
fn thinking_goes_back_only_to_chat_providers_that_take_it() {
    let request = thinking_request(vec![vec![thinking("plan A", None), call("c1")]]);
    let mut provider = provider();
    let sent =
        |provider: &Provider| openai_chat::request_body(provider, &request)["messages"][1].clone();

    let entry = sent(&provider);
    assert!(entry.get("reasoning").is_none(), "{entry}");
    assert!(entry.get("reasoning_content").is_none(), "{entry}");

    // OpenRouter by host, not by provider id or by a look-alike host.
    provider.base_url = "https://openrouter.ai/api/v1".into();
    let entry = sent(&provider);
    assert_eq!(entry["reasoning"], "plan A");
    assert_eq!(entry["tool_calls"][0]["id"], "c1");
    let mut signed = request.clone();
    signed.model.model_id = ModelId::new("anthropic/claude-sonnet-5.6");
    let body = openai_chat::request_body(&provider, &signed);
    assert!(body["messages"][1].get("reasoning").is_none(), "{body}");
    provider.base_url = "https://openrouter.ai.example.com/v1".into();
    assert!(sent(&provider).get("reasoning").is_none());

    provider.reasoning_replay = Some(ReasoningReplay::ReasoningContent);
    let entry = sent(&provider);
    assert_eq!(entry["reasoning_content"], "plan A");
    assert!(entry.get("reasoning").is_none());

    provider.base_url = "https://openrouter.ai/api/v1".into();
    provider.reasoning_replay = Some(ReasoningReplay::Off);
    assert!(sent(&provider).get("reasoning").is_none());
}

#[test]
fn signed_thinking_of_another_provider_is_not_replayed_on_chat() {
    let mut provider = provider();
    provider.reasoning_replay = Some(ReasoningReplay::Reasoning);
    let request = thinking_request(vec![vec![thinking("secret", Some("sig")), call("c1")]]);
    let body = openai_chat::request_body(&provider, &request);
    assert!(body["messages"][1].get("reasoning").is_none(), "{body}");
}

#[test]
fn old_thinking_is_dropped_in_rare_steps_and_the_newest_stays() {
    let mut provider = provider();
    provider.reasoning_replay = Some(ReasoningReplay::Reasoning);
    let block = "x".repeat(10 * 1024);
    let kept = |blocks: usize| -> Vec<bool> {
        let request = thinking_request(
            (0..blocks)
                .map(|index| vec![thinking(&block, None), call(&format!("c{index}"))])
                .collect(),
        );
        openai_chat::request_body(&provider, &request)["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .skip(1)
            .map(|entry| entry.get("reasoning").is_some())
            .collect()
    };
    assert!(kept(12).iter().all(|kept| *kept));
    let mut drops = 0;
    for blocks in 12..40 {
        let (before, after) = (kept(blocks), kept(blocks + 1));
        assert_eq!(after.last(), Some(&true));
        assert!(after.iter().filter(|kept| **kept).count() <= 12);
        if before != after[..blocks] {
            drops += 1;
        }
    }
    assert!((1..=5).contains(&drops), "prefix changed {drops} times");

    // One block over the limit is still sent whole.
    let huge = "y".repeat(200 * 1024);
    let request = thinking_request(vec![
        vec![thinking(&block, None), call("a")],
        vec![thinking(&huge, None), call("b")],
    ]);
    let body = openai_chat::request_body(&provider, &request);
    assert!(body["messages"][1].get("reasoning").is_none());
    assert_eq!(body["messages"][2]["reasoning"], json!(huge));
}

// ---------------------------------------------------------------------------
// P6 translation robustness matrix
// ---------------------------------------------------------------------------

fn robustness_context() -> DecodeContext {
    DecodeContext {
        call_id: CallId::new("translate-robust"),
        model: ModelRef {
            provider_id: ProviderId::new("translate-test"),
            model_id: ModelId::new("upstream-model"),
        },
        model_alias: "alias".into(),
    }
}

fn nested_arguments() -> Value {
    json!({
        "truy_vấn": {
            "món": ["phở", "bánh mì"],
            "sâu": {"cờ": true}
        },
        "giới_hạn": 3
    })
}

fn upstream_bodies(request: &ModelRequest) -> [(&'static str, Value); 4] {
    [
        ("chat", openai_chat::request_body(&provider(), request)),
        ("responses", openai_responses::request_body(request)),
        ("messages", anthropic_messages::request_body(request)),
        ("gemini", gemini_generate_content::request_body(request)),
    ]
}

fn assert_upstreams_contain(request: &ModelRequest, needles: &[&str]) {
    for (name, body) in upstream_bodies(request) {
        assert!(body.is_object(), "{name}: thân request phải là object");
        let encoded = body.to_string();
        for needle in needles {
            assert!(
                encoded.contains(needle),
                "{name} mất nội dung {needle:?}: {encoded}"
            );
        }
    }
}

fn assert_decoded_tool_arguments(request: &ModelRequest) {
    let arguments = request
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            Part::ToolCall { arguments_json, .. } => Some(arguments_json),
            _ => None,
        })
        .expect("decoded request phải có tool call");
    assert_eq!(
        serde_json::from_str::<Value>(arguments).expect("arguments JSON"),
        nested_arguments()
    );
}

fn encode_stream(protocol: &str, events: &[ModelEvent]) -> Vec<Frame> {
    let context = ResponseContext {
        model: "client-model",
        tools: &[],
    };
    match protocol {
        "chat" => {
            let mut encoder = chat::StreamEncoder::new(&context);
            let mut frames = Vec::new();
            for event in events {
                frames.extend(encoder.encode(event));
            }
            frames.extend(encoder.finish());
            frames
        }
        "messages" => {
            let mut encoder = messages::StreamEncoder::new(&context);
            let mut frames = Vec::new();
            for event in events {
                frames.extend(encoder.encode(event));
            }
            frames.extend(encoder.finish());
            frames
        }
        _ => {
            let mut encoder = responses::StreamEncoder::new(&context);
            let mut frames = Vec::new();
            for event in events {
                frames.extend(encoder.encode(event));
            }
            frames.extend(encoder.finish());
            frames
        }
    }
}

#[test]
fn chat_request_matrix_preserves_unicode_empty_and_nested_tool_calls() {
    let input = json!({
        "model": "alias",
        "max_tokens": 128,
        "messages": [
            {"role": "system", "content": "Hệ thống 🚀"},
            {"role": "user", "content": ""},
            {
                "role": "user",
                "content": [
                    {"type": "text", "text": "Xin chào 👋"},
                    {"type": "text", "text": ""}
                ]
            },
            {
                "role": "assistant",
                "content": "Đang nghĩ",
                "reasoning_content": "suy nghĩ 🤔",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {
                        "name": "tra_cứu",
                        "arguments": nested_arguments().to_string()
                    }
                }]
            },
            {"role": "tool", "tool_call_id": "call_1", "content": "kết quả ✅"}
        ],
        "tools": [{
            "type": "function",
            "function": {
                "name": "tra_cứu",
                "description": "Tìm kiếm 🔎",
                "parameters": {"type": "object", "properties": {"truy_vấn": {"type": "object"}}}
            }
        }],
        "tool_choice": "auto"
    });
    let decoded = chat::decode_request(&input, &robustness_context()).expect("chat decode");
    assert_eq!(decoded.request.system, "Hệ thống 🚀");
    assert!(decoded.request.messages.iter().any(|message| {
        message
            .parts
            .iter()
            .any(|part| matches!(part, Part::Text(text) if text == "Xin chào 👋"))
    }));
    assert!(decoded.request.messages.iter().any(|message| {
        message
            .parts
            .iter()
            .any(|part| matches!(part, Part::Reasoning { text, .. } if text == "suy nghĩ 🤔"))
    }));
    assert_decoded_tool_arguments(&decoded.request);
    assert_upstreams_contain(
        &decoded.request,
        &[
            "Hệ thống 🚀",
            "Xin chào 👋",
            "tra_cứu",
            "Tìm kiếm 🔎",
            "phở",
            "bánh mì",
            "kết quả ✅",
        ],
    );
}

#[test]
fn messages_request_matrix_preserves_unicode_empty_and_nested_tool_calls() {
    let input = json!({
        "model": "alias",
        "max_tokens": 256,
        "system": [
            {"type": "text", "text": "Hệ thống 🚀"},
            {"type": "text", "text": ""}
        ],
        "messages": [
            {
                "role": "user",
                "content": [
                    {"type": "text", "text": "Xin chào 👋"},
                    {"type": "text", "text": ""}
                ]
            },
            {
                "role": "assistant",
                "content": [
                    {"type": "thinking", "thinking": "suy nghĩ 🤔", "signature": "sig-🤔"},
                    {"type": "text", "text": "Đang nghĩ"},
                    {
                        "type": "tool_use",
                        "id": "call_1",
                        "name": "tra_cứu",
                        "input": nested_arguments()
                    }
                ]
            },
            {
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call_1",
                    "content": [{"type": "text", "text": "kết quả ✅"}]
                }]
            }
        ],
        "tools": [{
            "name": "tra_cứu",
            "description": "Tìm kiếm 🔎",
            "input_schema": {"type": "object", "properties": {"truy_vấn": {"type": "object"}}}
        }],
        "tool_choice": {"type": "auto"}
    });
    let decoded = messages::decode_request(&input, &robustness_context()).expect("messages decode");
    assert_eq!(decoded.request.system, "Hệ thống 🚀");
    assert!(decoded.request.messages.iter().any(|message| {
        message.parts.iter().any(|part| {
            matches!(
                part,
                Part::Reasoning {
                    text,
                    signature: Some(signature)
                } if text == "suy nghĩ 🤔" && signature == "sig-🤔"
            )
        })
    }));
    assert_decoded_tool_arguments(&decoded.request);
    assert_upstreams_contain(
        &decoded.request,
        &[
            "Hệ thống 🚀",
            "Xin chào 👋",
            "tra_cứu",
            "Tìm kiếm 🔎",
            "phở",
            "bánh mì",
            "kết quả ✅",
        ],
    );
    let messages_body = anthropic_messages::request_body(&decoded.request).to_string();
    assert!(messages_body.contains("suy nghĩ 🤔"), "{messages_body}");
    assert!(messages_body.contains("sig-🤔"), "{messages_body}");
}

#[test]
fn responses_request_matrix_preserves_unicode_empty_and_nested_tool_calls() {
    let input = json!({
        "model": "alias",
        "max_output_tokens": 256,
        "instructions": "Hệ thống 🚀",
        "input": [
            {
                "role": "user",
                "content": [
                    {"type": "input_text", "text": "Xin chào 👋"},
                    {"type": "input_text", "text": ""}
                ]
            },
            {"type": "reasoning", "summary": [{"type": "summary_text", "text": "suy nghĩ 🤔"}]},
            {
                "role": "assistant",
                "content": [{"type": "output_text", "text": "Đang nghĩ"}]
            },
            {
                "type": "function_call",
                "call_id": "call_1",
                "name": "tra_cứu",
                "arguments": nested_arguments().to_string()
            },
            {
                "type": "function_call_output",
                "call_id": "call_1",
                "output": "kết quả ✅"
            }
        ],
        "tools": [{
            "type": "function",
            "name": "tra_cứu",
            "description": "Tìm kiếm 🔎",
            "parameters": {"type": "object", "properties": {"truy_vấn": {"type": "object"}}}
        }],
        "tool_choice": "auto"
    });
    let decoded =
        responses::decode_request(&input, &robustness_context()).expect("responses decode");
    assert_eq!(decoded.request.system, "Hệ thống 🚀");
    assert!(decoded.request.messages.iter().any(|message| {
        message
            .parts
            .iter()
            .any(|part| matches!(part, Part::Reasoning { text, .. } if text == "suy nghĩ 🤔"))
    }));
    assert_decoded_tool_arguments(&decoded.request);
    assert_upstreams_contain(
        &decoded.request,
        &[
            "Hệ thống 🚀",
            "Xin chào 👋",
            "tra_cứu",
            "Tìm kiếm 🔎",
            "phở",
            "bánh mì",
            "kết quả ✅",
        ],
    );
}

#[test]
fn empty_string_content_requests_decode_without_panicking_for_all_clients() {
    let cases: [(&str, Value); 3] = [
        (
            "chat",
            json!({
                "model": "alias",
                "messages": [
                    {"role": "user", "content": ""},
                    {"role": "user", "content": [{"type": "text", "text": ""}]}
                ]
            }),
        ),
        (
            "messages",
            json!({
                "model": "alias",
                "system": "",
                "messages": [
                    {"role": "user", "content": ""},
                    {"role": "user", "content": [{"type": "text", "text": ""}]}
                ]
            }),
        ),
        (
            "responses",
            json!({
                "model": "alias",
                "instructions": "",
                "input": "",
                "tools": []
            }),
        ),
    ];
    for (name, input) in cases {
        let decoded = match name {
            "chat" => chat::decode_request(&input, &robustness_context()),
            "messages" => messages::decode_request(&input, &robustness_context()),
            _ => responses::decode_request(&input, &robustness_context()),
        }
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(decoded.request.system.is_empty(), "{name}");
        for (target, body) in upstream_bodies(&decoded.request) {
            assert!(body.is_object(), "{name} -> {target}: {body}");
        }
    }
}

const LARGE_INPUT: u64 = 9_007_199_254_740_993;
const LARGE_OUTPUT: u64 = 123_456_789_012_345;

fn special_events() -> Vec<ModelEvent> {
    let arguments = nested_arguments().to_string();
    let split = arguments.len() / 2;
    vec![
        ModelEvent::Started {
            provider_request_id: Some("up-vi".into()),
            model_actual: Some("upstream-model".into()),
        },
        ModelEvent::ReasoningDelta {
            text: "suy nghĩ 🤔".into(),
            signature: Some("sig-🤔".into()),
        },
        ModelEvent::TextDelta("Xin chào ".into()),
        ModelEvent::TextDelta("đây là câu trả lời 😀".into()),
        ModelEvent::ToolCallStart {
            index: 7,
            id: "call_1".into(),
            name: "tra_cứu".into(),
        },
        ModelEvent::ToolCallArgsDelta {
            index: 7,
            delta: arguments[..split].to_string(),
        },
        ModelEvent::ToolCallArgsDelta {
            index: 7,
            delta: arguments[split..].to_string(),
        },
        ModelEvent::Usage(Usage {
            input: LARGE_INPUT,
            output: LARGE_OUTPUT,
            reasoning: Some(7),
            cache_read: Some(1),
            cache_write: Some(2),
        }),
        ModelEvent::Finish {
            reason: FinishReason::Stop,
        },
    ]
}

#[test]
fn response_matrix_preserves_unicode_tool_calls_reasoning_and_large_usage() {
    let events = special_events();
    let context = ResponseContext {
        model: "client-model",
        tools: &[],
    };

    let chat_response = chat::encode_response(&context, &events);
    let message = &chat_response["choices"][0]["message"];
    assert_eq!(message["content"], "Xin chào đây là câu trả lời 😀");
    assert_eq!(message["reasoning_content"], "suy nghĩ 🤔");
    assert_eq!(message["tool_calls"][0]["function"]["name"], "tra_cứu");
    let chat_args: Value = serde_json::from_str(
        message["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .expect("chat arguments string"),
    )
    .expect("chat arguments JSON");
    assert_eq!(chat_args, nested_arguments());
    assert_eq!(chat_response["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        chat_response["usage"]["prompt_tokens"].as_u64(),
        Some(LARGE_INPUT)
    );
    assert_eq!(
        chat_response["usage"]["completion_tokens"].as_u64(),
        Some(LARGE_OUTPUT)
    );

    let messages_response = messages::encode_response(&context, &events);
    let content = messages_response["content"]
        .as_array()
        .expect("messages content");
    assert_eq!(content[0]["type"], "thinking");
    assert_eq!(content[0]["thinking"], "suy nghĩ 🤔");
    assert_eq!(content[0]["signature"], "sig-🤔");
    assert_eq!(content[1]["type"], "text");
    assert_eq!(content[1]["text"], "Xin chào đây là câu trả lời 😀");
    assert_eq!(content[2]["type"], "tool_use");
    assert_eq!(content[2]["name"], "tra_cứu");
    assert_eq!(content[2]["input"], nested_arguments());
    assert_eq!(messages_response["stop_reason"], "tool_use");
    assert_eq!(
        messages_response["usage"]["input_tokens"].as_u64(),
        Some(LARGE_INPUT)
    );
    assert_eq!(
        messages_response["usage"]["output_tokens"].as_u64(),
        Some(LARGE_OUTPUT)
    );

    let responses_response = responses::encode_response(&context, &events);
    let output = responses_response["output"]
        .as_array()
        .expect("responses output");
    assert_eq!(output[0]["type"], "reasoning");
    assert_eq!(output[0]["summary"][0]["text"], "suy nghĩ 🤔");
    assert_eq!(output[1]["type"], "message");
    assert_eq!(
        output[1]["content"][0]["text"],
        "Xin chào đây là câu trả lời 😀"
    );
    assert_eq!(output[2]["type"], "function_call");
    assert_eq!(output[2]["name"], "tra_cứu");
    let responses_args: Value = serde_json::from_str(
        output[2]["arguments"]
            .as_str()
            .expect("responses arguments"),
    )
    .expect("responses arguments JSON");
    assert_eq!(responses_args, nested_arguments());
    assert_eq!(
        responses_response["usage"]["input_tokens"].as_u64(),
        Some(LARGE_INPUT)
    );
    assert_eq!(
        responses_response["usage"]["output_tokens"].as_u64(),
        Some(LARGE_OUTPUT)
    );
}

#[test]
fn response_stream_matrix_preserves_unicode_reasoning_tools_and_large_usage() {
    let events = special_events();
    let chat_trip = decode_chat_frames(&encode_stream("chat", &events));
    assert_eq!(chat_trip.text, "Xin chào đây là câu trả lời 😀");
    assert_eq!(chat_trip.reasoning, "suy nghĩ 🤔");
    assert_eq!(chat_trip.tool_name, "tra_cứu");
    assert_eq!(
        serde_json::from_str::<Value>(&chat_trip.tool_arguments).expect("chat trip args"),
        nested_arguments()
    );
    assert_eq!(chat_trip.usage.input, LARGE_INPUT);
    assert_eq!(chat_trip.usage.output, LARGE_OUTPUT);
    assert_eq!(chat_trip.finish, Some(FinishReason::ToolCalls));

    let messages_trip = decode_messages_frames(&encode_stream("messages", &events));
    assert_eq!(messages_trip.text, "Xin chào đây là câu trả lời 😀");
    assert_eq!(messages_trip.reasoning, "suy nghĩ 🤔");
    assert_eq!(messages_trip.reasoning_signature.as_deref(), Some("sig-🤔"));
    assert_eq!(messages_trip.tool_name, "tra_cứu");
    assert_eq!(
        serde_json::from_str::<Value>(&messages_trip.tool_arguments).expect("messages trip args"),
        nested_arguments()
    );
    assert_eq!(messages_trip.usage.input, LARGE_INPUT);
    assert_eq!(messages_trip.usage.output, LARGE_OUTPUT);
    assert_eq!(messages_trip.finish, Some(FinishReason::ToolCalls));

    let responses_trip = decode_responses_frames(&encode_stream("responses", &events));
    assert_eq!(responses_trip.text, "Xin chào đây là câu trả lời 😀");
    assert_eq!(responses_trip.reasoning, "suy nghĩ 🤔");
    assert_eq!(responses_trip.tool_name, "tra_cứu");
    assert_eq!(
        serde_json::from_str::<Value>(&responses_trip.tool_arguments).expect("responses trip args"),
        nested_arguments()
    );
    assert_eq!(responses_trip.usage.input, LARGE_INPUT);
    assert_eq!(responses_trip.usage.output, LARGE_OUTPUT);
    assert_eq!(responses_trip.finish, Some(FinishReason::Stop));
}

#[test]
fn stream_encoders_preserve_arguments_split_across_many_unicode_chunks() {
    let arguments = "{\"câu\":\"Xin chào 😀\",\"mảng\":[\"một\",\"hai\"],\"cờ\":true}";
    let expected: Value = serde_json::from_str(arguments).expect("expected args");
    let deltas: Vec<String> = arguments
        .chars()
        .collect::<Vec<_>>()
        .chunks(3)
        .map(|chunk| chunk.iter().collect())
        .collect();
    assert!(deltas.len() > 8, "arguments phải bị chia thành nhiều chunk");
    let mut events = vec![
        ModelEvent::TextDelta("Xin chào 😀".into()),
        ModelEvent::ReasoningDelta {
            text: "nghĩ 🤔".into(),
            signature: Some("sig".into()),
        },
        ModelEvent::ToolCallStart {
            index: 2,
            id: "call_split".into(),
            name: "tra_cứu".into(),
        },
    ];
    for delta in deltas {
        events.push(ModelEvent::ToolCallArgsDelta { index: 2, delta });
    }
    events.push(ModelEvent::Finish {
        reason: FinishReason::ToolCalls,
    });

    let chat_trip = decode_chat_frames(&encode_stream("chat", &events));
    assert_eq!(chat_trip.text, "Xin chào 😀");
    assert_eq!(chat_trip.tool_arguments, arguments);
    assert_eq!(
        serde_json::from_str::<Value>(&chat_trip.tool_arguments).expect("chat split args"),
        expected
    );

    let messages_trip = decode_messages_frames(&encode_stream("messages", &events));
    assert_eq!(messages_trip.text, "Xin chào 😀");
    assert_eq!(messages_trip.reasoning, "nghĩ 🤔");
    assert_eq!(messages_trip.tool_arguments, arguments);
    assert_eq!(
        serde_json::from_str::<Value>(&messages_trip.tool_arguments).expect("messages split args"),
        expected
    );

    let responses_trip = decode_responses_frames(&encode_stream("responses", &events));
    assert_eq!(responses_trip.text, "Xin chào 😀");
    assert_eq!(responses_trip.reasoning, "nghĩ 🤔");
    assert_eq!(responses_trip.tool_arguments, arguments);
    assert_eq!(
        serde_json::from_str::<Value>(&responses_trip.tool_arguments)
            .expect("responses split args"),
        expected
    );
}

#[test]
fn invalid_json_and_malformed_bodies_return_typed_errors_for_all_decoders() {
    assert!(
        serde_json::from_str::<Value>("{không phải json").is_err(),
        "serde phải từ chối JSON hỏng"
    );
    let context = robustness_context();
    type Decoder = fn(&Value, &DecodeContext) -> Result<DecodedRequest, TranslateError>;
    let decoders: [Decoder; 3] = [
        chat::decode_request,
        messages::decode_request,
        responses::decode_request,
    ];
    for decode in decoders {
        for bad in [json!([1, 2, 3]), json!("chuỗi"), json!(null), json!(true)] {
            let error = decode(&bad, &context).expect_err("body không phải object phải lỗi");
            assert!(
                matches!(error, TranslateError::Invalid { field: "body", .. }),
                "phải là lỗi typed: {error:?}"
            );
            assert!(error.to_string().contains("invalid"));
        }
        for malformed in [
            json!({"messages": "nope", "tools": 123, "input": 5}),
            json!({"messages": [{"role": "user", "content": [{"type": "text", "text": 5}]}]}),
            json!({"messages": [{"role": "assistant", "tool_calls": [{"function": {}}]}]}),
            json!({"input": [{"type": "function_call", "call_id": 7, "arguments": null}], "tools": [{"type": "function", "name": 9}]}),
        ] {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                decode(&malformed, &context)
            }));
            assert!(outcome.is_ok(), "decoder panic trên {malformed}");
            if let Ok(Err(error)) = outcome {
                assert!(matches!(error, TranslateError::Invalid { .. }), "{error:?}");
            }
        }
    }
}

#[test]
fn usage_total_saturates_instead_of_overflowing_in_chat_and_responses() {
    let events = vec![
        ModelEvent::TextDelta("x".into()),
        ModelEvent::Usage(Usage {
            input: u64::MAX,
            output: 10,
            reasoning: None,
            cache_read: None,
            cache_write: None,
        }),
        ModelEvent::Finish {
            reason: FinishReason::Stop,
        },
    ];
    let context = ResponseContext {
        model: "m",
        tools: &[],
    };
    let chat_response = chat::encode_response(&context, &events);
    assert_eq!(
        chat_response["usage"]["total_tokens"].as_u64(),
        Some(u64::MAX)
    );
    let responses_response = responses::encode_response(&context, &events);
    assert_eq!(
        responses_response["usage"]["total_tokens"].as_u64(),
        Some(u64::MAX)
    );
    let messages_response = messages::encode_response(&context, &events);
    assert_eq!(
        messages_response["usage"]["input_tokens"].as_u64(),
        Some(u64::MAX)
    );
    assert_eq!(
        messages_response["usage"]["output_tokens"].as_u64(),
        Some(10)
    );

    let chat_stream = encode_stream("chat", &events);
    let chat_total = chat_stream.iter().find_map(|frame| match frame {
        Frame::Data { data, .. } => data.pointer("/usage/total_tokens").and_then(Value::as_u64),
        Frame::Done => None,
    });
    assert_eq!(chat_total, Some(u64::MAX));
    let responses_stream = encode_stream("responses", &events);
    let responses_total = responses_stream.iter().find_map(|frame| match frame {
        Frame::Data { data, .. } => data
            .pointer("/response/usage/total_tokens")
            .and_then(Value::as_u64),
        Frame::Done => None,
    });
    assert_eq!(responses_total, Some(u64::MAX));
    let messages_stream = encode_stream("messages", &events);
    let messages_input = messages_stream.iter().find_map(|frame| match frame {
        Frame::Data { data, .. } => data.pointer("/usage/input_tokens").and_then(Value::as_u64),
        Frame::Done => None,
    });
    assert_eq!(messages_input, Some(u64::MAX));
}

#[test]
fn empty_response_events_encode_without_panicking_for_all_clients() {
    let events = vec![
        ModelEvent::Started {
            provider_request_id: Some("empty".into()),
            model_actual: Some("m".into()),
        },
        ModelEvent::Usage(Usage::default()),
        ModelEvent::Finish {
            reason: FinishReason::Stop,
        },
    ];
    let context = ResponseContext {
        model: "m",
        tools: &[],
    };
    let chat_response = chat::encode_response(&context, &events);
    assert_eq!(chat_response["choices"][0]["message"]["content"], "");
    assert_eq!(chat_response["choices"][0]["finish_reason"], "stop");
    let messages_response = messages::encode_response(&context, &events);
    assert_eq!(messages_response["content"], json!([]));
    let responses_response = responses::encode_response(&context, &events);
    assert_eq!(responses_response["output"], json!([]));
    for protocol in ["chat", "messages", "responses"] {
        let frames = encode_stream(protocol, &events);
        assert!(!frames.is_empty(), "{protocol}");
    }
}
