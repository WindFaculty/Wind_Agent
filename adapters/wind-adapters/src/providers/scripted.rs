//! Deterministic scripted provider (G03-04).
//!
//! CI must not depend on the internet, credentials, provider uptime or pricing;
//! the scripted adapter is the test oracle for the gateway, the assembler,
//! commitment, cancellation and the agent runtime. Scenario declarations live
//! in [`crate::providers::scripted_scenarios`] (split at P05).

use crate::providers::adapter::malformed;
use crate::providers::scripted_scenarios::{ScriptedScenario, ScriptedStep};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use wind_model::domain::{
    CancelToken, CredentialMaterial, FinishReason, ModelStreamEvent, ProviderError,
    ProviderErrorKind, Usage,
};
use wind_model::ports::{AdapterRequest, ProviderPort, StreamSink};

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

impl ProviderPort for ScriptedAdapter {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn protocol(&self) -> wind_model::catalog::ProviderProtocol {
        wind_model::catalog::ProviderProtocol::Scripted
    }

    fn stream(
        &self,
        request: &AdapterRequest,
        _credential: Option<&CredentialMaterial>,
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
            at: wind_model::domain::Timestamp::now_utc(),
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
                    return Err(malformed("scripted provider emitted a malformed chunk"));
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
                ScriptedStep::ProviderFailure {
                    error_kind,
                    message,
                    http_status,
                    provider_code,
                    retry_after_ms,
                } => {
                    let mut error = ProviderError::new(
                        *error_kind,
                        message
                            .clone()
                            .unwrap_or_else(|| format!("scripted provider failure {error_kind:?}")),
                    );
                    if let Some(status) = http_status {
                        error = error.with_status(*status);
                    }
                    if let Some(code) = provider_code {
                        error = error.with_provider_code(code.clone());
                    }
                    if let Some(retry_after) = retry_after_ms {
                        error = error.with_retry_after_ms(*retry_after);
                    }
                    return Err(error);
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
    use crate::providers::adapter::SinkOutcome;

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
            provider_instance_id: wind_model::domain::ProviderInstanceId::new("scripted-main"),
            endpoint: None,
            protocol: wind_model::catalog::ProviderProtocol::Scripted,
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
