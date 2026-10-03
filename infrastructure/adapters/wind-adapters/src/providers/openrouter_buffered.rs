//! Map a complete OpenAI-compatible JSON response into canonical stream events.

use serde_json::Value;
use wind_model::domain::{CancelToken, ModelStreamEvent, ProviderError, ProviderErrorKind, Usage};
use wind_model::ports::StreamSink;

use super::adapter::malformed;
use super::openrouter::wait_for_cancel;
use super::openrouter_parse::{map_transport_error, process_payload};

const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

pub(crate) async fn consume(
    mut response: reqwest::Response,
    sink: &mut dyn StreamSink,
    cancel: &CancelToken,
) -> Result<(), ProviderError> {
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::select! {
            _ = wait_for_cancel(cancel) => return Err(ProviderError::cancelled()),
            result = response.chunk() => result.map_err(map_transport_error)?,
        };
        let Some(chunk) = chunk else { break };
        if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(malformed("buffered provider response exceeds 8 MiB"));
        }
        bytes.extend_from_slice(&chunk);
    }
    if cancel.is_cancelled() {
        return Err(ProviderError::cancelled());
    }
    emit_completion(&bytes, sink)
}

fn emit_completion(bytes: &[u8], sink: &mut dyn StreamSink) -> Result<(), ProviderError> {
    let mut value: Value =
        serde_json::from_slice(bytes).map_err(|_| malformed("invalid buffered completion JSON"))?;
    if value.get("error").is_none_or(Value::is_null) {
        let choices = value
            .get_mut("choices")
            .and_then(Value::as_array_mut)
            .filter(|choices| choices.len() == 1)
            .ok_or_else(|| malformed("buffered completion requires exactly one choice"))?;
        let choice = choices[0]
            .as_object_mut()
            .ok_or_else(|| malformed("invalid completion choice"))?;
        let reason = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty())
            .ok_or_else(|| malformed("buffered completion is missing finish_reason"))?;
        if reason == "error" {
            return Err(ProviderError::new(
                ProviderErrorKind::ProviderInternal,
                "buffered completion ended with error",
            ));
        }
        let mut message = choice
            .remove("message")
            .filter(Value::is_object)
            .ok_or_else(|| malformed("buffered completion is missing message"))?;
        if let Some(calls) = message.get_mut("tool_calls") {
            let calls = calls
                .as_array_mut()
                .ok_or_else(|| malformed("tool_calls must be an array"))?;
            for (index, call) in calls.iter_mut().enumerate() {
                let valid_string = |value: Option<&Value>| {
                    value.and_then(Value::as_str).is_some_and(|v| !v.is_empty())
                };
                if !valid_string(call.get("id")) || !valid_string(call.pointer("/function/name")) {
                    return Err(malformed("buffered tool call is missing id or name"));
                }
                let args = call
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .ok_or_else(|| malformed("buffered tool arguments must be a string"))?;
                serde_json::from_str::<Value>(args)
                    .map_err(|_| malformed("invalid buffered tool arguments JSON"))?;
                call.as_object_mut()
                    .ok_or_else(|| malformed("invalid tool call"))?
                    .insert("index".into(), Value::from(index));
            }
        }
        choice.insert("delta".into(), message);
    }
    // Validate the full envelope before emitting any visible output. Never
    // expose a partial JSON response and then retry it as a new completion.
    let mut finish = None;
    let mut usage = Usage::default();
    let mut provider_request_id = None;
    process_payload(
        &value.to_string(),
        &mut finish,
        &mut usage,
        &mut provider_request_id,
        &mut false,
        &mut false,
        sink,
    )?;
    let finish_reason =
        finish.ok_or_else(|| malformed("buffered completion has no finish reason"))?;
    sink.emit(ModelStreamEvent::Completed {
        finish_reason,
        usage: usage.reconciled(),
        provider_request_id,
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_model::ports::SinkOutcome;

    #[derive(Default)]
    struct Sink(Vec<ModelStreamEvent>);
    impl StreamSink for Sink {
        fn emit(&mut self, event: ModelStreamEvent) -> Result<SinkOutcome, ProviderError> {
            self.0.push(event);
            Ok(SinkOutcome::Continue)
        }
    }

    #[test]
    fn buffered_completion_keeps_distinct_tool_indices_and_usage() {
        let mut sink = Sink::default();
        emit_completion(br#"{"id":"r1","choices":[{"message":{"role":"assistant","content":null,"reasoning_content":"plan","tool_calls":[{"id":"a","function":{"name":"shell","arguments":"{}"}},{"id":"b","function":{"name":"read","arguments":"{}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":12,"completion_tokens":3}}"#, &mut sink).unwrap();
        assert!(sink.0.iter().any(|e| matches!(e, ModelStreamEvent::ToolCallStarted { index: 0, provider_call_id: Some(id), .. } if id == "a")));
        assert!(sink.0.iter().any(|e| matches!(e, ModelStreamEvent::ToolCallStarted { index: 1, provider_call_id: Some(id), .. } if id == "b")));
        assert_eq!(
            sink.0
                .iter()
                .filter(|e| matches!(e, ModelStreamEvent::ReasoningDelta { .. }))
                .count(),
            1
        );
        assert!(
            matches!(sink.0.last(), Some(ModelStreamEvent::Completed { usage, .. }) if usage.input_tokens == Some(12) && usage.output_tokens == Some(3))
        );
    }

    #[test]
    fn incomplete_or_malformed_completion_never_emits_output() {
        for bytes in [
            br#"{"choices":[{"message":{"content":"partial"}}]}"#.as_slice(),
            br#"{"choices":[{"finish_reason":"tool_calls","message":{"content":"partial","tool_calls":[{"id":"a","function":{"name":"shell","arguments":"{"}}]}}]}"#.as_slice(),
            b"{",
        ] {
            let mut sink = Sink::default();
            assert!(emit_completion(bytes, &mut sink).is_err());
            assert!(sink.0.is_empty());
        }
    }
}
