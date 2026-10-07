//! The two engine doubles this branch ships.
//!
//! * [`UnavailableRuntime`] is the production default: nothing is installed,
//!   and every operation answers the typed `not_configured` error with a
//!   reason. It is registered by the composition root.
//! * [`ScriptedRuntime`] is a deterministic test double. It performs **no
//!   inference** and must never be registered by the production composition
//!   root; tests register it to exercise the lifecycle and fallback paths.

use std::sync::Mutex;

use crate::domain::{DecisionKind, LocalRuntimeInfo, LocalRuntimeState, RuntimeLoadQuery};
use crate::ports::{
    DecisionError, DecisionRequest, DecisionResponse, LocalModelRuntime, RuntimeProbe,
    TelemetrySample,
};

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Honest "nothing installed" runtime.
#[derive(Debug, Clone)]
pub struct UnavailableRuntime {
    reason: String,
}

impl UnavailableRuntime {
    pub fn new() -> Self {
        Self {
            reason: "no local model runtime has been selected; the engine is chosen by the \
                     Wave C benchmark"
                .to_string(),
        }
    }

    pub fn with_reason(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl Default for UnavailableRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalModelRuntime for UnavailableRuntime {
    fn name(&self) -> &str {
        "unavailable"
    }

    fn probe(&self) -> RuntimeProbe {
        RuntimeProbe {
            label: "unavailable".to_string(),
            available: false,
            reason: Some(self.reason.clone()),
            device: None,
            vram_mb: None,
            context_window: None,
            default_model: None,
        }
    }

    fn load(&self, _request: &RuntimeLoadQuery) -> Result<LocalRuntimeInfo, DecisionError> {
        Err(DecisionError::NotConfigured {
            reason: self.reason.clone(),
        })
    }

    fn unload(&self) -> Result<LocalRuntimeInfo, DecisionError> {
        Err(DecisionError::NotConfigured {
            reason: self.reason.clone(),
        })
    }

    fn decide(&self, _request: &DecisionRequest) -> Result<DecisionResponse, DecisionError> {
        Err(DecisionError::NotConfigured {
            reason: self.reason.clone(),
        })
    }

    fn telemetry(&self) -> TelemetrySample {
        TelemetrySample::default()
    }
}

/// Deterministic decision double for tests. No inference happens anywhere in
/// this type.
#[derive(Debug)]
pub struct ScriptedRuntime {
    model: Mutex<Option<String>>,
}

impl ScriptedRuntime {
    pub fn new() -> Self {
        Self {
            model: Mutex::new(None),
        }
    }

    fn output_for(kind: DecisionKind) -> &'static str {
        match kind {
            DecisionKind::ToolSelection => r#"{"tool":"file_read","reason":"scripted double"}"#,
            DecisionKind::BrowserAction => r#"{"action":"click","selector":"[data-testid=scripted]"}"#,
            DecisionKind::DesktopAction => r#"{"action":"focus_window","title":"scripted"}"#,
            DecisionKind::UiDecision => r#"{"decision":"show","variant":"scripted"}"#,
            DecisionKind::Classification => r#"{"label":"scripted"}"#,
        }
    }
}

impl Default for ScriptedRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalModelRuntime for ScriptedRuntime {
    fn name(&self) -> &str {
        "scripted"
    }

    fn probe(&self) -> RuntimeProbe {
        RuntimeProbe {
            label: "scripted (test double)".to_string(),
            available: true,
            reason: None,
            device: Some("cpu".to_string()),
            vram_mb: None,
            context_window: Some(4096),
            default_model: Some("scripted-model".to_string()),
        }
    }

    fn load(&self, request: &RuntimeLoadQuery) -> Result<LocalRuntimeInfo, DecisionError> {
        let model = request
            .model_path
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("scripted-model")
            .to_string();
        *self.model.lock().expect("scripted runtime lock") = Some(model.clone());
        Ok(LocalRuntimeInfo {
            runtime: Some("scripted (test double)".to_string()),
            status: LocalRuntimeState::Ready,
            loaded_model: Some(model),
            device: Some("cpu".to_string()),
            vram_mb: None,
            vram_used_mb: None,
            context_window: Some(4096),
            last_loaded_at: Some(now_ms()),
            message: None,
        })
    }

    fn unload(&self) -> Result<LocalRuntimeInfo, DecisionError> {
        *self.model.lock().expect("scripted runtime lock") = None;
        Ok(LocalRuntimeInfo {
            runtime: Some("scripted (test double)".to_string()),
            status: LocalRuntimeState::Unloaded,
            loaded_model: None,
            device: Some("cpu".to_string()),
            vram_mb: None,
            vram_used_mb: None,
            context_window: None,
            last_loaded_at: None,
            message: Some("scripted test double unloaded".to_string()),
        })
    }

    fn decide(&self, request: &DecisionRequest) -> Result<DecisionResponse, DecisionError> {
        if self.model.lock().expect("scripted runtime lock").is_none() {
            return Err(DecisionError::Runtime {
                reason: "scripted runtime is not loaded".to_string(),
            });
        }
        Ok(DecisionResponse {
            output: Self::output_for(request.kind).to_string(),
            confidence: Some(0.9),
            result: crate::domain::DecisionResult::Accepted,
            latency_ms: 0,
            telemetry: Some(self.telemetry()),
        })
    }

    fn telemetry(&self) -> TelemetrySample {
        TelemetrySample {
            decode_tps: Some(42.0),
            prefill_tps: Some(120.0),
            context_used_pct: Some(12.5),
            vram_used_mb: None,
        }
    }
}
