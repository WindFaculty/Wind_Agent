//! Context assembly port.
//!
//! The agent supplies trusted instructions, durable history, the current input
//! and — from P16 — the task scope, its phase, the task-scoped working set and
//! curated evidence units; the port returns the canonical model-facing message
//! list and its budget accounting. Instruction sources and storage stay behind
//! this port.
//!
//! The agent never sees raw L1/L2/L3: evidence arrives already curated, each
//! unit carrying its source, authority, confidence and provenance. The port
//! types mirror the `wind-context` domain; the composition-root adapter owns
//! the mapping.

use crate::domain::agent::ContextStrategy;
use wind_kernel::RuntimeError;
use wind_model::domain::{ChatMessage, ChatRole, ContentBlock};

/// One durable history message to render into the prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextHistoryMessage {
    pub role: ChatRole,
    pub blocks: Vec<ContentBlock>,
}

/// Budget input for one turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextLimitsView {
    /// Model context window. `None` means UNKNOWN; the port must not guess.
    pub context_limit: Option<u64>,
    pub reserved_output_tokens: u64,
    pub safety_reserve_tokens: u64,
    /// Explicit gateway input cap, if any.
    pub max_input_tokens: Option<u64>,
}

/// P16.5: task/session identity of the context being built. A working set
/// never crosses tasks (P16.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextTask {
    pub id: String,
    pub description: String,
}

/// P16.5: where the coding run is in its state machine. Drives the context
/// level mix (P18.7); it is not the durable actor lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContextAgentState {
    #[default]
    Understand,
    Plan,
    Implement,
    Verify,
    Repair,
}

/// P16.1: intelligence authority of one evidence unit: `L1 > L2 > L3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextAuthority {
    L1,
    L2,
    L3,
}

/// P16.1: where one evidence unit came from, in fixed precedence order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextEvidenceSource {
    RuntimeVerification,
    CompilerLsp,
    SourceAst,
    StaticRelation,
    ArchitectureInference,
    LlmInference,
}

/// P16.1: what one evidence unit asserts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextEvidenceKind {
    File,
    Symbol,
    Import,
    Test,
    Config,
    Documentation,
    Relation,
    Architecture,
    Runtime,
    Verification,
}

/// P16.2: provenance of one code evidence unit. Workspace, path and content
/// hash are the mandatory minimum for authoritative code evidence; without
/// them a unit can never enter the model context as authority.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContextProvenance {
    pub workspace: Option<String>,
    pub path: Option<String>,
    pub content_hash: Option<String>,
    pub symbol: Option<String>,
    pub retrieval_reason: Option<String>,
}

/// P16.5: one curated evidence unit handed to the context port.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextEvidence {
    pub id: String,
    pub kind: ContextEvidenceKind,
    pub source: ContextEvidenceSource,
    /// Must agree with the fixed authority of `source`.
    pub authority: ContextAuthority,
    /// `0.0 ..= 1.0`.
    pub confidence: f64,
    pub provenance: ContextProvenance,
    pub payload: String,
}

/// P16.4/P16.6: one runtime observation recorded by the tool runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextObservation {
    /// File the observation is about, when it is about one.
    pub path: Option<String>,
    /// Short deterministic detail (`read ok`, `edited ok`, `process exited 1`).
    pub detail: String,
    pub succeeded: bool,
    /// True when the observed action changed workspace state.
    pub mutating: bool,
}

/// P19.3: one observed file and its latest state, with the last seen content
/// hash when the runtime captured one. The hash is what makes a working-set
/// entry verifiable after a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextFileState {
    pub path: String,
    /// Short deterministic detail (`read ok`, `edited ok`).
    pub detail: String,
    pub succeeded: bool,
    pub mutating: bool,
    pub hash: Option<String>,
}

impl ContextFileState {
    /// A file state without a captured hash.
    pub fn observed(path: impl Into<String>, detail: impl Into<String>, mutating: bool) -> Self {
        Self {
            path: path.into(),
            detail: detail.into(),
            succeeded: true,
            mutating,
            hash: None,
        }
    }

    pub fn with_hash(mut self, hash: Option<String>) -> Self {
        self.hash = hash;
        self
    }
}

/// P19.3: one failed deterministic verification kept as working-set state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextVerification {
    pub verification_id: String,
    pub detail: String,
}

/// P16.4: a working hypothesis always carries confidence and evidence refs.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextHypothesis {
    pub statement: String,
    pub confidence: f64,
    pub evidence: Vec<String>,
}

/// P16.4/P19.3: task-scoped working-set contract.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContextWorkingSet {
    pub task: Option<ContextTask>,
    pub active_files: Vec<ContextFileState>,
    pub active_symbols: Vec<String>,
    pub changed_files: Vec<ContextFileState>,
    pub observations: Vec<ContextObservation>,
    pub failed_verifications: Vec<ContextVerification>,
    pub resolved_questions: Vec<String>,
    pub unresolved_questions: Vec<String>,
    pub hypotheses: Vec<ContextHypothesis>,
    /// State-changing actions observed; gates verification reuse (P15.3).
    pub effect_revision: u64,
}

/// P16.5: task-scoped state the runtime passes into one model step.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContextStepState {
    /// Working set the tool runtime accumulated so far (task assigned by the
    /// turn, not by the caller).
    pub working_set: ContextWorkingSet,
    /// Externally curated evidence. Empty by default: the P21 context adapter
    /// resolves index evidence itself from the planner (P21.1).
    pub evidence: Vec<ContextEvidence>,
    /// P21.1: agent phase of this step. `None` keeps the pre-P21 default
    /// (`Implement` for a task-ful step, `Understand` otherwise).
    pub phase: Option<ContextAgentState>,
}

/// Everything the context port needs for one model step.
#[derive(Debug, Clone)]
pub struct ContextRequest {
    /// Task/session scope; `None` for a task-less direct turn.
    pub task: Option<ContextTask>,
    /// Agent phase for this step.
    pub agent_state: ContextAgentState,
    pub product_instruction: String,
    pub workspace_instruction: Option<String>,
    pub history: Vec<ContextHistoryMessage>,
    /// Task-scoped working set; the port validates it against `task`.
    pub working_set: ContextWorkingSet,
    /// Curated evidence units; never raw level dumps.
    pub evidence: Vec<ContextEvidence>,
    pub current_input: String,
    pub limits: ContextLimitsView,
    pub strategy: ContextStrategy,
}

/// The built prompt plus its accounting.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltContextView {
    pub messages: Vec<ChatMessage>,
    pub estimated_input_tokens: u64,
    pub dropped_history: u64,
}

/// Port implemented by the composition root.
pub trait ContextPort: Send + Sync {
    fn build(&self, request: ContextRequest) -> Result<BuiltContextView, RuntimeError>;
}
