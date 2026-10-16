//! The decision service: selection, lifecycle, fallback, persistence.
//!
//! Engines plug in through [`LocalModelRuntime`]; the locked production engine
//! is [`crate::safety::LlamaServerRuntime`] (Deem-9B-v1 Q4_K_M over
//! `llama-server`). Every other path (telemetry, fallback, durable trace,
//! metrics) already works once an engine is registered and selected. Nothing
//! here performs inference.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use crate::domain::{
    BenchmarkRun, DecisionLogEntry, DecisionLogsQuery, DecisionMetrics, DecisionRecord,
    DecisionRecordsQuery, DecisionResult, LocalModelStatus, LocalRuntimeInfo, LocalRuntimeState,
    LogLevel, RuntimeLoadQuery,
};
use crate::ports::{
    DecisionError, DecisionRequest, DecisionTraceStore, LocalModelRuntime, TraceError,
};

/// Reason reported while no runtime is selected at all.
pub const NO_RUNTIME_SELECTED: &str = "no local model runtime has been selected";

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Typed outcome of one decision request: either the engine decided, or the
/// service recorded a fallback with the reason. There is no third "silent
/// success" variant.
#[derive(Debug, Clone, PartialEq)]
pub enum DecisionOutcome {
    Decided(DecisionRecord),
    Fallback(DecisionRecord),
}

impl DecisionOutcome {
    pub fn record(&self) -> &DecisionRecord {
        match self {
            Self::Decided(record) | Self::Fallback(record) => record,
        }
    }

    pub fn is_fallback(&self) -> bool {
        matches!(self, Self::Fallback(_))
    }
}

/// Local Decision Model orchestrator over the engine port and the trace port.
pub struct LocalDecisionService {
    store: Arc<dyn DecisionTraceStore>,
    runtimes: BTreeMap<String, Arc<dyn LocalModelRuntime>>,
    selected: Option<String>,
    state: LocalRuntimeState,
    info: LocalRuntimeInfo,
    error: Option<String>,
    counter: u64,
}

impl LocalDecisionService {
    pub fn new(store: Arc<dyn DecisionTraceStore>) -> Self {
        Self {
            store,
            runtimes: BTreeMap::new(),
            selected: None,
            state: LocalRuntimeState::NotConfigured,
            info: LocalRuntimeInfo::not_configured(NO_RUNTIME_SELECTED),
            error: None,
            counter: 0,
        }
    }

    /// Register an engine under its own name. The production composition root
    /// registers only [`crate::UnavailableRuntime`]; tests add doubles.
    pub fn register_runtime(&mut self, runtime: Arc<dyn LocalModelRuntime>) {
        self.runtimes.insert(runtime.name().to_string(), runtime);
    }

    pub fn available_runtimes(&self) -> Vec<String> {
        self.runtimes.keys().cloned().collect()
    }

    pub fn selected_runtime(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Persisted selection is applied here on startup; an unknown persisted
    /// name is refused instead of silently ignored.
    pub fn select(&mut self, name: Option<&str>) -> Result<(), DecisionError> {
        let Some(name) = name else {
            self.selected = None;
            self.state = LocalRuntimeState::NotConfigured;
            self.error = None;
            self.info = LocalRuntimeInfo::not_configured(NO_RUNTIME_SELECTED);
            return Ok(());
        };
        let runtime = self
            .runtimes
            .get(name)
            .cloned()
            .ok_or_else(|| DecisionError::UnknownRuntime {
                name: name.to_string(),
            })?;
        let probe = runtime.probe();
        self.selected = Some(name.to_string());
        self.error = None;
        self.state = if probe.available {
            LocalRuntimeState::Unloaded
        } else {
            LocalRuntimeState::NotConfigured
        };
        self.info = LocalRuntimeInfo {
            runtime: Some(probe.label),
            status: self.state,
            loaded_model: None,
            device: probe.device,
            vram_mb: probe.vram_mb,
            vram_used_mb: None,
            context_window: probe.context_window,
            last_loaded_at: None,
            message: probe.reason,
        };
        Ok(())
    }

    /// Header status for the feature. Honest: `configured` is false whenever
    /// the selected engine reports itself unavailable, and unknown values are
    /// `None`, never a fabricated number.
    pub fn status(&self) -> LocalModelStatus {
        let Some(name) = self.selected.as_deref() else {
            return LocalModelStatus {
                configured: false,
                model_name: None,
                quantization: None,
                runtime: None,
                state: LocalRuntimeState::NotConfigured,
                context_window: None,
                vram_mb: None,
                runtime_available: false,
                reason: Some(NO_RUNTIME_SELECTED.to_string()),
            };
        };
        let probe = self
            .runtimes
            .get(name)
            .map(|runtime| runtime.probe())
            .unwrap_or_else(|| crate::ports::RuntimeProbe {
                label: name.to_string(),
                available: false,
                reason: Some(format!("runtime `{name}` is not installed")),
                device: None,
                vram_mb: None,
                context_window: None,
                default_model: None,
            });
        let reason = if !probe.available {
            probe.reason.clone()
        } else if self.state == LocalRuntimeState::Error {
            self.error.clone()
        } else {
            None
        };
        LocalModelStatus {
            configured: probe.available,
            model_name: self
                .info
                .loaded_model
                .clone()
                .or_else(|| probe.default_model.clone()),
            quantization: None,
            runtime: Some(probe.label),
            state: self.state,
            context_window: self.info.context_window.or(probe.context_window),
            vram_mb: self.info.vram_mb.or(probe.vram_mb),
            runtime_available: probe.available,
            reason,
        }
    }

    pub fn runtime_info(&self) -> LocalRuntimeInfo {
        self.info.clone()
    }

    /// Load the selected engine. Refuses with the typed `NotConfigured` error
    /// when the engine is not available; records `loading` and the terminal
    /// result to the durable log so the transition is auditable.
    pub fn load(&mut self, query: &RuntimeLoadQuery) -> Result<LocalRuntimeInfo, DecisionError> {
        let (name, runtime) = self.resolve_selected_runtime()?;
        let probe = runtime.probe();
        if !probe.available {
            let reason = probe
                .reason
                .unwrap_or_else(|| format!("runtime `{name}` is not available"));
            self.state = LocalRuntimeState::NotConfigured;
            self.info.status = LocalRuntimeState::NotConfigured;
            self.info.message = Some(reason.clone());
            self.log(LogLevel::Warn, &format!("load refused: {reason}"))?;
            return Err(DecisionError::NotConfigured { reason });
        }

        let model = query
            .model_path
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| probe.default_model.clone())
            .unwrap_or_else(|| "local-model".to_string());
        self.state = LocalRuntimeState::Loading;
        self.info.status = LocalRuntimeState::Loading;
        self.info.runtime = Some(probe.label.clone());
        self.info.message = Some(format!("Loading {model}…"));
        self.log(LogLevel::Info, &format!("loading model: {model}"))?;

        match runtime.load(query) {
            Ok(mut info) => {
                if info.runtime.is_none() {
                    info.runtime = Some(probe.label);
                }
                let loaded = info
                    .loaded_model
                    .clone()
                    .unwrap_or_else(|| model.clone());
                self.info = info;
                self.state = self.info.status;
                self.error = None;
                self.log(LogLevel::Info, &format!("model loaded: {loaded}"))?;
                Ok(self.info.clone())
            }
            Err(error) => {
                self.fail(&error.to_string());
                self.log(LogLevel::Error, &format!("model load failed: {error}"))?;
                Err(error)
            }
        }
    }

    /// Unload the selected engine. A runtime that is not available answers the
    /// typed `NotConfigured` error and stays `not_configured`.
    pub fn unload(&mut self) -> Result<LocalRuntimeInfo, DecisionError> {
        let (name, runtime) = self.resolve_selected_runtime()?;
        let probe = runtime.probe();
        if !probe.available {
            let reason = probe
                .reason
                .unwrap_or_else(|| format!("runtime `{name}` is not available"));
            return Err(DecisionError::NotConfigured { reason });
        }
        match runtime.unload() {
            Ok(info) => {
                self.info = info;
                self.state = LocalRuntimeState::Unloaded;
                self.error = None;
                self.log(LogLevel::Info, "model unloaded")?;
                Ok(self.info.clone())
            }
            Err(error) => {
                self.fail(&error.to_string());
                self.log(LogLevel::Error, &format!("model unload failed: {error}"))?;
                Err(error)
            }
        }
    }

    /// Answer one decision request. When the runtime is not `ready` — or when
    /// the engine fails — a fallback record (`fallback = true` plus a reason)
    /// is persisted and returned; there is no silent success path.
    pub fn decide(
        &mut self,
        request: &DecisionRequest,
    ) -> Result<DecisionOutcome, DecisionError> {
        let at = now_ms();
        let id = self.next_id();
        if self.state != LocalRuntimeState::Ready {
            let reason = self.fallback_reason();
            let record = DecisionRecord {
                id,
                at,
                kind: request.kind,
                input: request.input.clone(),
                output: "{}".to_string(),
                confidence: None,
                latency_ms: 0,
                fallback: true,
                fallback_reason: Some(reason.clone()),
                result: DecisionResult::Unknown,
            };
            self.persist(
                &record,
                LogLevel::Warn,
                &format!("fallback ({}): {reason}", record.id),
            )?;
            return Ok(DecisionOutcome::Fallback(record));
        }

        let (_, runtime) = self.resolve_selected_runtime()?;
        let started = Instant::now();
        match runtime.decide(request) {
            Ok(response) => {
                let latency_ms = started.elapsed().as_millis() as i64;
                let record = DecisionRecord {
                    id: id.clone(),
                    at,
                    kind: request.kind,
                    input: request.input.clone(),
                    output: response.output,
                    confidence: response.confidence,
                    latency_ms,
                    fallback: false,
                    fallback_reason: None,
                    result: response.result,
                };
                self.persist(
                    &record,
                    LogLevel::Info,
                    &format!(
                        "decision {}: {} ({id}) in {latency_ms} ms",
                        record.result.as_str(),
                        record.kind.as_str()
                    ),
                )?;
                if let Some(sample) = response.telemetry {
                    self.store
                        .append_telemetry(at, &sample)
                        .map_err(store_error)?;
                }
                Ok(DecisionOutcome::Decided(record))
            }
            Err(error) => {
                let latency_ms = started.elapsed().as_millis() as i64;
                let reason = format!("local model runtime failed: {error}");
                let record = DecisionRecord {
                    id,
                    at,
                    kind: request.kind,
                    input: request.input.clone(),
                    output: "{}".to_string(),
                    confidence: None,
                    latency_ms,
                    fallback: true,
                    fallback_reason: Some(reason.clone()),
                    result: DecisionResult::Unknown,
                };
                self.persist(&record, LogLevel::Warn, &format!("fallback: {reason}"))?;
                Ok(DecisionOutcome::Fallback(record))
            }
        }
    }

    pub fn records(
        &self,
        query: &DecisionRecordsQuery,
    ) -> Result<Vec<DecisionRecord>, DecisionError> {
        self.store.list_decisions(query).map_err(store_error)
    }

    pub fn logs(&self, query: &DecisionLogsQuery) -> Result<Vec<DecisionLogEntry>, DecisionError> {
        self.store.list_logs(query).map_err(store_error)
    }

    pub fn metrics(&self) -> Result<DecisionMetrics, DecisionError> {
        self.store.metrics().map_err(store_error)
    }

    /// No benchmark table exists yet: `desktop/14` produces the runs. An empty
    /// list is the honest answer until then.
    pub fn benchmarks(&self) -> Vec<BenchmarkRun> {
        Vec::new()
    }

    fn resolve_selected_runtime(
        &self,
    ) -> Result<(String, Arc<dyn LocalModelRuntime>), DecisionError> {
        let name = self
            .selected
            .clone()
            .ok_or_else(|| DecisionError::NotConfigured {
                reason: NO_RUNTIME_SELECTED.to_string(),
            })?;
        let runtime = self
            .runtimes
            .get(&name)
            .cloned()
            .ok_or_else(|| DecisionError::UnknownRuntime { name: name.clone() })?;
        Ok((name, runtime))
    }

    fn fallback_reason(&self) -> String {
        match self.state {
            LocalRuntimeState::NotConfigured => self
                .selected
                .as_deref()
                .and_then(|name| self.runtimes.get(name))
                .and_then(|runtime| runtime.probe().reason)
                .unwrap_or_else(|| NO_RUNTIME_SELECTED.to_string()),
            LocalRuntimeState::Unloaded => "local model runtime is not loaded".to_string(),
            LocalRuntimeState::Loading => "local model runtime is still loading".to_string(),
            LocalRuntimeState::Error => self
                .error
                .clone()
                .unwrap_or_else(|| "local model runtime is in an error state".to_string()),
            LocalRuntimeState::Ready => "local model runtime is ready".to_string(),
        }
    }

    fn fail(&mut self, reason: &str) {
        self.state = LocalRuntimeState::Error;
        self.info.status = LocalRuntimeState::Error;
        self.info.message = Some(reason.to_string());
        self.error = Some(reason.to_string());
    }

    fn persist(
        &self,
        record: &DecisionRecord,
        level: LogLevel,
        message: &str,
    ) -> Result<(), DecisionError> {
        self.store.append_decision(record).map_err(store_error)?;
        self.store
            .append_log(record.at, level, message)
            .map_err(store_error)
    }

    fn log(&self, level: LogLevel, message: &str) -> Result<(), DecisionError> {
        self.store
            .append_log(now_ms(), level, message)
            .map_err(store_error)
    }

    fn next_id(&mut self) -> String {
        self.counter += 1;
        format!("dec-{}-{}", now_ms(), self.counter)
    }
}

fn store_error(error: TraceError) -> DecisionError {
    DecisionError::Store(error.to_string())
}

#[cfg(test)]
mod tests;
