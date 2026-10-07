//! Wire DTOs for the Local Decision Model.
//!
//! These types are the Rust side of the frozen renderer contract in
//! `apps/desktop-app/src/shared/types/localDecision.ts`; field names serialize
//! `camelCase` and every nullable field is `Option<T>` written as JSON `null`
//! (never omitted, never `0` for "unknown").

use serde::{Deserialize, Serialize};

/// Runtime lifecycle state (frozen union).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalRuntimeState {
    NotConfigured,
    Unloaded,
    Loading,
    Ready,
    Error,
}

impl LocalRuntimeState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "not_configured",
            Self::Unloaded => "unloaded",
            Self::Loading => "loading",
            Self::Ready => "ready",
            Self::Error => "error",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "not_configured" => Self::NotConfigured,
            "unloaded" => Self::Unloaded,
            "loading" => Self::Loading,
            "ready" => Self::Ready,
            "error" => Self::Error,
            _ => return None,
        })
    }
}

/// Header status for the Local Decision feature (frozen DTO).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModelStatus {
    pub configured: bool,
    pub model_name: Option<String>,
    pub quantization: Option<String>,
    pub runtime: Option<String>,
    pub state: LocalRuntimeState,
    pub context_window: Option<i64>,
    pub vram_mb: Option<i64>,
    pub runtime_available: bool,
    pub reason: Option<String>,
}

/// What the local model was asked to decide (frozen union).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    ToolSelection,
    BrowserAction,
    DesktopAction,
    UiDecision,
    Classification,
}

impl DecisionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ToolSelection => "tool_selection",
            Self::BrowserAction => "browser_action",
            Self::DesktopAction => "desktop_action",
            Self::UiDecision => "ui_decision",
            Self::Classification => "classification",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "tool_selection" => Self::ToolSelection,
            "browser_action" => Self::BrowserAction,
            "desktop_action" => Self::DesktopAction,
            "ui_decision" => Self::UiDecision,
            "classification" => Self::Classification,
            _ => return None,
        })
    }
}

/// Terminal result recorded for a decision (frozen union).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionResult {
    Accepted,
    Rejected,
    Unknown,
}

impl DecisionResult {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "accepted" => Self::Accepted,
            "rejected" => Self::Rejected,
            "unknown" => Self::Unknown,
            _ => return None,
        })
    }
}

/// One durable decision trace row (frozen DTO).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionRecord {
    pub id: String,
    /// Epoch milliseconds.
    pub at: i64,
    pub kind: DecisionKind,
    pub input: String,
    pub output: String,
    pub confidence: Option<f64>,
    pub latency_ms: i64,
    pub fallback: bool,
    pub fallback_reason: Option<String>,
    pub result: DecisionResult,
}

/// Severity of one durable runtime log line (frozen union).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "debug" => Self::Debug,
            "info" => Self::Info,
            "warn" => Self::Warn,
            "error" => Self::Error,
            _ => return None,
        })
    }
}

/// One durable log line; `seq` is assigned by the store (monotonic).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionLogEntry {
    pub seq: i64,
    pub at: i64,
    pub level: LogLevel,
    pub message: String,
}

/// Aggregated telemetry (frozen DTO). `None` means "not measured", never `0`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionMetrics {
    pub requests: Option<u64>,
    pub decision_latency_p50_ms: Option<f64>,
    pub decision_latency_p95_ms: Option<f64>,
    pub decode_tps: Option<f64>,
    pub prefill_tps: Option<f64>,
    pub context_used_pct: Option<f64>,
    pub vram_used_mb: Option<i64>,
    pub success_rate: Option<f64>,
    pub fallback_rate: Option<f64>,
}

/// Loaded runtime info (frozen DTO).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalRuntimeInfo {
    pub runtime: Option<String>,
    pub status: LocalRuntimeState,
    pub loaded_model: Option<String>,
    pub device: Option<String>,
    pub vram_mb: Option<i64>,
    pub vram_used_mb: Option<i64>,
    pub context_window: Option<i64>,
    pub last_loaded_at: Option<i64>,
    pub message: Option<String>,
}

impl LocalRuntimeInfo {
    /// Honest "nothing is installed/selected" answer.
    pub fn not_configured(reason: impl Into<String>) -> Self {
        Self {
            runtime: None,
            status: LocalRuntimeState::NotConfigured,
            loaded_model: None,
            device: None,
            vram_mb: None,
            vram_used_mb: None,
            context_window: None,
            last_loaded_at: None,
            message: Some(reason.into()),
        }
    }
}

impl Default for LocalRuntimeInfo {
    fn default() -> Self {
        Self {
            runtime: None,
            status: LocalRuntimeState::NotConfigured,
            loaded_model: None,
            device: None,
            vram_mb: None,
            vram_used_mb: None,
            context_window: None,
            last_loaded_at: None,
            message: None,
        }
    }
}

/// One benchmark run. Honestly empty until `desktop/14` produces real runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkRun {
    pub id: String,
    pub at: i64,
    pub model: String,
    pub runtime: String,
    pub load_time_ms: i64,
    pub vram_mb: i64,
    pub ram_mb: i64,
    pub prefill_tps: f64,
    pub decode_tps: f64,
    pub decision_latency_p50_ms: f64,
    pub tool_selection_accuracy: f64,
    pub browser_action_accuracy: f64,
    pub stability_score: f64,
    pub cpu_pct: f64,
    pub gpu_pct: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionRecordsQuery {
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub kind: Option<DecisionKind>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionLogsQuery {
    #[serde(default)]
    pub after_seq: Option<i64>,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeLoadQuery {
    #[serde(default)]
    pub model_path: Option<String>,
}
