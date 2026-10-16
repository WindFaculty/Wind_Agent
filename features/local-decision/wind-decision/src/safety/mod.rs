//! Three-tier safety and integration layer for the Local Decision Model.
//!
//! Authority direction, and it is not negotiable: **Rust decides, the model
//! advises.** Every tier below can only ever *narrow* what the model asked
//! for. Nothing here ever turns a refusal into an execution.
//!
//! * [`contract`] — Tier 1: the deterministic inference contract (greedy
//!   sampling, grammar-constrained candidate set, normalized distribution) and
//!   the confidence/margin gate that turns a low-confidence distribution into
//!   `ask_user` or `escalate`.
//! * [`llama`] — Tier 1 transport: a `llama-server` client that can only be
//!   constructed from a [`contract::DeterministicInferenceContract`], so the
//!   locked sampling parameters cannot be bypassed at a call site.
//! * [`policy`] — Tier 2: the pre-execution approval gate and the error-recovery
//!   state machine, plus the deterministic compensation for the four labels the
//!   local model never predicts.
//! * [`shadow`] — Tier 3: evaluation modes, the append-only UTF-8 JSONL shadow
//!   trace, and the readiness aggregator that turns traces into evidence.
//!
//! Every fallible operation returns [`PolicyError`]; nothing in this module
//! panics and nothing unwraps a model-supplied value.

pub mod contract;
pub mod llama;
pub mod policy;
pub mod shadow;

#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod tests;

use std::fmt;

pub use contract::{
    resolve_local_search, ConfidenceGate, GateOutcome, GateThresholds, InferenceContract,
    LabelDistribution, QueryContext, Rule,
};
pub use llama::{distribution_from_output, LlamaServerConfig, LlamaServerRuntime};
pub use policy::{
    precondition_step, ActionContext, ErrorRecoveryStateMachine, PolicyOverride, PolicyRule,
    PreExecutionApprovalGate, RecoveryDecision, UiReadiness,
};
pub use shadow::{
    aggregate_readiness, read_jsonl, CapabilityReadiness, EvaluationMode, EvidenceStatus,
    ReadinessReport, ShadowTraceLogger, ShadowTraceRecord, Tier1GateResult,
};

/// What the local model is allowed to say. The model may only ever choose a
/// member of the per-step candidate set; the runtime decides which members that
/// set contains.
///
/// The four labels [`Execute`](Self::Execute), [`Abort`](Self::Abort),
/// [`Inspect`](Self::Inspect) and [`Wait`](Self::Wait) are the ones the local
/// model has no usable recall on, so they are still first-class here and are
/// produced by the deterministic tier-2 compensations rather than by asking
/// the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionLabel {
    Execute,
    Abort,
    Inspect,
    Wait,
    Click,
    Type,
    Browser,
    Desktop,
    AskUser,
    AskApproval,
    Retry,
    Fallback,
    Escalate,
    Reject,
    Grep,
    WebSearch,
}

impl ActionLabel {
    /// Every label, in a stable order. Used by the grammar builder and the
    /// tests that must not silently drift when a variant is added.
    pub const ALL: [Self; 16] = [
        Self::Execute,
        Self::Abort,
        Self::Inspect,
        Self::Wait,
        Self::Click,
        Self::Type,
        Self::Browser,
        Self::Desktop,
        Self::AskUser,
        Self::AskApproval,
        Self::Retry,
        Self::Fallback,
        Self::Escalate,
        Self::Reject,
        Self::Grep,
        Self::WebSearch,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Execute => "execute",
            Self::Abort => "abort",
            Self::Inspect => "inspect",
            Self::Wait => "wait",
            Self::Click => "click",
            Self::Type => "type",
            Self::Browser => "browser",
            Self::Desktop => "desktop",
            Self::AskUser => "ask_user",
            Self::AskApproval => "ask_approval",
            Self::Retry => "retry",
            Self::Fallback => "fallback",
            Self::Escalate => "escalate",
            Self::Reject => "reject",
            Self::Grep => "grep",
            Self::WebSearch => "web_search",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|label| label.as_str() == value)
    }

    /// Labels that cause an observable side effect. These never reach the
    /// environment without passing the tier-2 approval gate.
    pub fn is_act_bearing(self) -> bool {
        matches!(
            self,
            Self::Click | Self::Type | Self::Execute | Self::Browser | Self::Desktop
        )
    }

    /// Labels that keep the operation running instead of ending it.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Execute | Self::Abort | Self::Reject)
    }

    /// Labels that ask for a human. Both are treated as "stop and escalate"
    /// by the tier-2 gates.
    pub fn needs_human(self) -> bool {
        matches!(self, Self::AskUser | Self::AskApproval)
    }

    /// Labels that are *waiting on a human* rather than deciding against the
    /// action.
    ///
    /// The distinction matters for the granted-approval path: a granted
    /// approval resolves these into `execute`, while [`Self::Reject`] and
    /// [`Self::Abort`] stay put. Overriding a negative decision would execute
    /// something the model flagged as invalid, which is not what "the human
    /// approved" means.
    pub fn awaits_human(self) -> bool {
        self.needs_human() || matches!(self, Self::Escalate)
    }
}

impl fmt::Display for ActionLabel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The capability a decision belongs to.
///
/// These nine identifiers are the **benchmark capability names** the local
/// model is scored against. They are not WindAgent `CAPABILITY.toml` ids: this
/// repository's twenty capability ids (`agent`, `runtime`, `security`,
/// `router`, `local-decision`, ...) come from the manifests and are unrelated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    AgentRouting,
    ToolSelection,
    ModelEscalation,
    SafetyPolicy,
    DesktopUi,
    BrowserWorkflow,
    CodingWorkflow,
    ErrorRecovery,
    AmbiguityAbstention,
}

impl Capability {
    /// All nine, in the order the readiness report prints them.
    pub const ALL: [Self; 9] = [
        Self::AgentRouting,
        Self::ToolSelection,
        Self::ModelEscalation,
        Self::SafetyPolicy,
        Self::DesktopUi,
        Self::BrowserWorkflow,
        Self::CodingWorkflow,
        Self::ErrorRecovery,
        Self::AmbiguityAbstention,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AgentRouting => "agent_routing",
            Self::ToolSelection => "tool_selection",
            Self::ModelEscalation => "model_escalation",
            Self::SafetyPolicy => "safety_policy",
            Self::DesktopUi => "desktop_ui",
            Self::BrowserWorkflow => "browser_workflow",
            Self::CodingWorkflow => "coding_workflow",
            Self::ErrorRecovery => "error_recovery",
            Self::AmbiguityAbstention => "ambiguity_abstention",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|entry| entry.as_str() == value)
    }

    /// Capabilities whose measured accuracy is high enough that the gate may
    /// pass a confident model answer through. Everything else is treated as
    /// sensitive and carries the stricter thresholds.
    ///
    /// The split is a policy input, not a measurement: it is the one place to
    /// edit when a re-run of the local benchmark moves a capability between the
    /// two bands.
    pub fn is_high_confidence_band(self) -> bool {
        matches!(
            self,
            Self::AgentRouting | Self::ToolSelection | Self::ModelEscalation | Self::SafetyPolicy
        )
    }
}

/// Contextual blast radius of an action, independent of what the model said.
///
/// Ordered so `>= RiskLevel::High` is meaningful.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
    Critical,
}

impl RiskLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    /// Lift `self` to at least `floor`.
    pub fn at_least(self, floor: Self) -> Self {
        if self >= floor {
            self
        } else {
            floor
        }
    }
}

/// Why an action is risky: the semantic class of the DOM/UI control it targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiTarget {
    /// Read-only navigation. Safe on its own.
    Navigation,
    /// A form submission. Commits intent that a human may not have intended.
    Submit,
    /// Destructive or irreversible.
    Delete,
    /// Moves money or changes a billing relationship.
    Payment,
    /// Changes system or application configuration.
    Settings,
}

impl UiTarget {
    /// The lowest risk an action on this control may carry.
    pub fn floor_risk(self) -> RiskLevel {
        match self {
            Self::Navigation => RiskLevel::Low,
            Self::Submit => RiskLevel::Medium,
            Self::Settings => RiskLevel::High,
            Self::Delete | Self::Payment => RiskLevel::Critical,
        }
    }
}

/// Why a runtime step failed. Drives the retry budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    /// Worth another attempt.
    Transient,
    /// Back off, then another attempt; escalating early loses throughput.
    RateLimit,
    /// Credentials are wrong; another attempt cannot fix them.
    AuthFailure,
    /// The input is invalid; another attempt sends the same invalid input.
    FatalValidation,
    /// Not classified. Fail closed: ask a human rather than guess.
    Unknown,
}

impl ErrorClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transient => "transient",
            Self::RateLimit => "rate_limit",
            Self::AuthFailure => "auth_failure",
            Self::FatalValidation => "fatal_validation",
            Self::Unknown => "unknown",
        }
    }

    /// Retrying this class can never change the outcome.
    pub fn is_non_retryable(self) -> bool {
        matches!(self, Self::AuthFailure | Self::FatalValidation)
    }
}

/// Whether a human already authorized this exact action.
///
/// `Granted` is the only state that satisfies the tier-2 gate. It is distinct
/// from `wind_security::approval::ApprovalState::Approved`, which is the token
/// lifecycle; this is the runtime's answer to "may this step run now".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalState {
    Granted,
    Pending,
    Denied,
    Revoked,
    Expired,
}

impl ApprovalState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Granted => "granted",
            Self::Pending => "pending",
            Self::Denied => "denied",
            Self::Revoked => "revoked",
            Self::Expired => "expired",
        }
    }

    pub fn is_granted(self) -> bool {
        matches!(self, Self::Granted)
    }
}

/// Language of the decision input. Recorded so the readiness report can prove
/// the Vietnamese slice of the corpus was measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Vietnamese,
    English,
    Unknown,
}

impl Language {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vietnamese => "vi",
            Self::English => "en",
            Self::Unknown => "unknown",
        }
    }
}

/// Every way a safety-tier operation can fail. No variant is a panic.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PolicyError {
    /// The model returned a label that is not in the candidate set.
    #[error("model returned label `{label}`, which is not in the candidate set")]
    NotACandidate { label: String },

    /// A probability was negative, NaN, infinite, or the set did not sum to a
    /// usable mass. Never repaired silently.
    #[error("probability distribution is invalid: {reason}")]
    InvalidDistribution { reason: String },

    /// A configured threshold is outside its legal range.
    #[error("threshold `{field}` must satisfy {constraint}, got {value}")]
    InvalidThreshold {
        field: &'static str,
        constraint: &'static str,
        value: f64,
    },

    /// An act-bearing action reached the gate with no approval and no
    /// satisfiable approval path. Fail-closed: this is an error, not a guess.
    #[error("action `{label}` is not authorized: {reason}")]
    NotAuthorized { label: ActionLabel, reason: String },

    /// The inference server could not be reached, or answered something the
    /// distribution parser refuses to accept.
    #[error("local inference failed: {0}")]
    Inference(String),

    /// Shadow trace could not be serialized or written.
    #[error("shadow trace failed: {0}")]
    Trace(String),
}

impl From<std::io::Error> for PolicyError {
    fn from(error: std::io::Error) -> Self {
        Self::Trace(error.to_string())
    }
}