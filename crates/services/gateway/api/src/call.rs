//! Canonical model types (DES-G3-050).
//!
//! Every adapter translates from these types to a provider payload and back,
//! so the agent loop never depends on a provider protocol.

use std::future::Future;
use std::pin::Pin;

use futures_core::Stream;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_types::{CallId, ModelRef, SessionId, TurnId};

use crate::{CallerKind, Cause, GatewayError, ModelTier, Protocol, RoutingSource};

/// Origin of a gateway call for usage accounting and audit (DES-G4-022).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    #[default]
    Internal,
    ExternalAgent,
}

impl UsageSource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::ExternalAgent => "external_agent",
        }
    }
}

/// Optional attribution attached to a gateway call (used by the loopback
/// gateway to attribute external-agent calls to a child session and turn).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CallMeta {
    pub source: UsageSource,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
}

/// Longest [`AutoResolveInput::context_summary`] that is read.
pub const MAX_CONTEXT_SUMMARY_CHARS: usize = 2_000;

/// Turn inputs passed from the agent loop to auto model resolution.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AutoResolveInput {
    /// Who is calling the model, for rule conditions.
    pub caller: CallerKind,
    pub user_prompt: String,
    pub context_summary: String,
    pub has_tools: bool,
    pub estimated_tokens: u64,
}

/// Concrete model and decision metadata emitted as `SessionUpdate::RoutingDecided`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AutoResolution {
    pub chosen: ModelRef,
    pub protocol: Protocol,
    pub tier: ModelTier,
    pub task_type: String,
    pub source: RoutingSource,
    pub classifier: Option<ModelRef>,
    pub confidence: Option<String>,
    pub latency_ms: u64,
    pub note: Option<String>,
    /// Model cùng tầng (và tầng kế khi tầng đó chỉ có một model) để thử trước
    /// khi rơi xuống chuỗi dự phòng suy ra từ catalog (quality guard).
    pub fallback_models: Vec<ModelRef>,
    /// Which routing rule, tier or fallback picked the first model; `None`
    /// when no routing config was saved (legacy path).
    pub route: Option<Cause>,
}

/// Company/department/project/employee/task identity carried by a session's
/// company context (Phase 6); scoped budgets bind when `scope_id` equals the
/// matching field.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SpendScope {
    pub department_id: Option<String>,
    pub project_id: Option<String>,
    pub employee_id: Option<String>,
    pub task_id: Option<String>,
    pub goal_id: Option<String>,
}

/// One model call requested by the agent loop.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelRequest {
    pub call_id: CallId,
    pub model: ModelRef,
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub tool_choice: ToolChoice,
    pub max_output_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Provider stop sequences, in client order.
    pub stop: Vec<String>,
    /// Call-context tag set by the host for background-run sessions
    /// (DES-G5-309): `Background`-scope budgets only charge tagged calls,
    /// while `Total` budgets charge every call.
    pub background: bool,
    /// Company-tier spend scope from the session's company context; `None`
    /// for ordinary interactive sessions.
    pub spend_scope: Option<SpendScope>,
    /// Raw stable identities of budget action keys already approved by the
    /// owner for this background run (one-shot approval exemption).
    pub budget_exemptions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Named(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
}

impl ReasoningEffort {
    /// The effort named by `raw`; `None` when it names none.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    /// Anthropic thinking budget for each canonical effort.
    #[must_use]
    pub const fn anthropic_budget_tokens(self) -> u32 {
        match self {
            Self::Low => 1024,
            Self::Medium => 4096,
            Self::High => 16_384,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Message {
    pub role: Role,
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Part {
    Text(String),
    /// Thinking goes back to providers that take it: Anthropic with its
    /// signature, Chat Completions per `Provider::reasoning_replay`.
    Reasoning {
        text: String,
        signature: Option<String>,
    },
    ToolCall {
        id: String,
        name: String,
        arguments_json: String,
    },
    ToolResult {
        tool_call_id: String,
        content: String,
        is_error: bool,
    },
    Image {
        media_type: String,
        source: ImageSource,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ImageSource {
    Base64(String),
    Url(String),
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema of the tool arguments.
    pub parameters: Value,
    pub kind: ToolKindIr,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ToolKindIr {
    /// A regular JSON-schema function tool.
    #[default]
    Function,
    /// A freeform custom tool (Codex `apply_patch`); `format` is the client's
    /// grammar hint.
    Custom { format: Option<Value> },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ModelEvent {
    /// The scheduler switched to another candidate model. Usually arrives
    /// before `Started`; a mid-stream switch can follow `Started`, reasoning
    /// and usage events, but never text, a tool-call delta or `Finish`.
    Rerouted {
        from: ModelRef,
        to: ModelRef,
        cause: RerouteCause,
    },
    /// The scheduler is waiting before retrying the same candidate after a
    /// pre-first-byte transient failure (timeout, 429, 5xx, network).
    Retrying {
        model: ModelRef,
        attempt: u32,
        max_attempts: Option<u32>,
        delay_ms: u64,
        reason: String,
    },
    Started {
        provider_request_id: Option<String>,
        model_actual: Option<String>,
    },
    TextDelta(String),
    /// `signature` carries Anthropic `signature_delta` so the agent can keep
    /// it on the reasoning part for the next turn.
    ReasoningDelta {
        text: String,
        signature: Option<String>,
    },
    ToolCallStart {
        index: u32,
        id: String,
        name: String,
    },
    ToolCallArgsDelta {
        index: u32,
        delta: String,
    },
    Usage(Usage),
    Finish {
        reason: FinishReason,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub reasoning: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
}

impl Usage {
    /// Keeps the largest value seen per field; providers may split usage
    /// across several events (Anthropic `message_start` + `message_delta`).
    pub fn merge(&mut self, other: &Self) {
        self.input = self.input.max(other.input);
        self.output = self.output.max(other.output);
        self.reasoning = self.reasoning.max(other.reasoning);
        self.cache_read = self.cache_read.max(other.cache_read);
        self.cache_write = self.cache_write.max(other.cache_write);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RerouteCause {
    Failover,
    BudgetDowngrade,
    QualityDowngrade,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
    Other,
}

/// The single contract every model call goes through.
pub trait ModelGateway {
    fn stream(
        &self,
        req: ModelRequest,
        cancel: CancellationToken,
    ) -> impl Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static;

    /// Starts a model call with session/turn attribution metadata (used by the
    /// agent loop for usage tracking and OpenCode `x-opencode-session` headers).
    fn stream_with_meta(
        &self,
        req: ModelRequest,
        _meta: CallMeta,
        cancel: CancellationToken,
    ) -> impl Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        self.stream(req, cancel)
    }

    /// Resolves `ModelRef::auto()` before the first model call of a turn.
    fn resolve_auto(
        &self,
        _input: AutoResolveInput,
    ) -> impl Future<Output = Result<AutoResolution, GatewayError>> + Send {
        std::future::ready(Err(GatewayError::Client {
            status: 400,
            body: "Chế độ tự động (Auto) chưa được cấu hình trên gateway này.".to_string(),
        }))
    }
}

pub type ModelStream = Pin<Box<dyn Stream<Item = Result<ModelEvent, GatewayError>> + Send>>;
