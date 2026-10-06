//! Context adapter: maps the agent context port (P16.5/P19) into the context
//! engine and back.
//!
//! The agent supplies curated evidence and a task-scoped working set; this
//! adapter maps the port views onto the `wind-context` domain, validates the
//! fixed invariants (authority derived from source, mandatory provenance,
//! working set owned by the turn), builds the P19 Context Pack and renders it
//! through the canonical builder.
//!
//! P21.1: when the code intelligence planner is attached the adapter derives
//! the retrieval plan, the L3 architecture model and the L1/L2 evidence for
//! the task targets itself (deterministically, from the index and the working
//! set). The context engine still receives only curated evidence.
//!
//! P5: an opt-in measurement tap ([`super::context_measurement`]) reads the same
//! working set, evidence set and pack this file builds, and records counts after
//! a successful build. It is observational: every message, every pack choice and
//! every error below is the context engine's, untouched.

use std::sync::Arc;

use wind_agent::ports::context_port::{
    BuiltContextView, ContextAgentState, ContextAuthority, ContextEvidence, ContextEvidenceKind,
    ContextEvidenceSource, ContextFileState, ContextHypothesis, ContextObservation, ContextPort,
    ContextProvenance, ContextRequest, ContextVerification, ContextWorkingSet,
};
use wind_agent::ContextStrategy;
use wind_context::{
    build_context, build_pack, AgentPhase, Authority, ContentHash, ContextBuildRequest,
    ContextLimits, Evidence, EvidenceKind, EvidenceSet, EvidenceSource, FileState, HistoryMessage,
    Hypothesis, InstructionScope, InstructionSet, PackBudget, PackRequest, Provenance,
    RuntimeObservation, SymbolRef, TaskScope, TruncationStrategy, VerificationObservation,
    WorkingSet, WorkingSetParts,
};
use wind_kernel::{ErrorCode, RuntimeError};

use super::context_measurement::{
    BuildOutcome, ContextMeasurementTap, ContextTapInput, MeasurementBounds,
};
use super::planner::IntelligencePlanner;

/// The context engine port. The planner is optional: without a code index the
/// pack keeps the pre-P21 shape (task, working set, externally supplied
/// evidence).
#[derive(Default)]
pub struct ContextCorePort {
    planner: Option<Arc<IntelligencePlanner>>,
    /// P5: the observational measurement tap. `None` unless a caller asks for
    /// telemetry, and it can never change what `build` returns.
    measurement: Option<Arc<ContextMeasurementTap>>,
}

impl ContextCorePort {
    pub fn new(planner: Option<Arc<IntelligencePlanner>>) -> Self {
        Self {
            planner,
            measurement: None,
        }
    }

    /// P5: build the port with a fresh measurement tap, and hand the tap back so
    /// a facade can read a snapshot of it.
    ///
    /// The tap is created here, at the one place the port is composed, and
    /// returned rather than kept private: an observer nobody can read is not
    /// measurement, and a global would be a second owner of the same state. The
    /// tap observes; it never decides anything the builder decides.
    pub fn with_measurement(
        planner: Option<Arc<IntelligencePlanner>>,
    ) -> (Self, Arc<ContextMeasurementTap>) {
        Self::with_measurement_bounds(planner, MeasurementBounds::DEFAULT)
    }

    /// P5: the same, with caller-chosen bounds.
    ///
    /// Production attaches [`MeasurementBounds::DEFAULT`]. The bounds are a
    /// parameter rather than a constant so eviction can actually be exercised:
    /// a collector whose loss path is only described in a comment is a loss path
    /// nobody has run.
    pub fn with_measurement_bounds(
        planner: Option<Arc<IntelligencePlanner>>,
        bounds: MeasurementBounds,
    ) -> (Self, Arc<ContextMeasurementTap>) {
        let measurement = Arc::new(ContextMeasurementTap::with_bounds(bounds));
        (
            Self {
                planner,
                measurement: Some(Arc::clone(&measurement)),
            },
            measurement,
        )
    }
}

impl ContextPort for ContextCorePort {
    fn build(&self, request: ContextRequest) -> Result<BuiltContextView, RuntimeError> {
        let ContextRequest {
            task,
            agent_state,
            product_instruction,
            workspace_instruction,
            history,
            working_set,
            evidence,
            current_input,
            limits,
            strategy,
        } = request;

        let mut instructions = InstructionSet::new();
        instructions
            .push(InstructionScope::Product, &product_instruction, None)
            .map_err(invalid_command)?;
        if let Some(workspace) = &workspace_instruction {
            instructions
                .push(InstructionScope::Workspace, workspace, None)
                .map_err(invalid_command)?;
        }
        let history = history
            .into_iter()
            .map(|message| HistoryMessage {
                role: message.role,
                blocks: message.blocks,
            })
            .collect();

        let task = task.map(|task| TaskScope::new(task.id, task.description));
        let working_set = task
            .as_ref()
            .map(|task| working_set_from_view(&working_set, task));
        let mut evidence = map_evidence(evidence)?;

        let limits = ContextLimits {
            context_limit: limits.context_limit,
            reserved_output_tokens: limits.reserved_output_tokens,
            safety_reserve_tokens: limits.safety_reserve_tokens,
            max_input_tokens: limits.max_input_tokens,
        };
        // P21.1: the planner derives the L3 model, the retrieval plan and the
        // L1/L2 evidence for the task targets. A failing planner degrades to
        // the pre-P21 pack rather than failing the model step: the index is an
        // optimization, never a blocker.
        let planned = match (self.planner.as_ref(), task.as_ref()) {
            (Some(planner), Some(scope)) => {
                let failure = working_set
                    .as_ref()
                    .is_some_and(|working_set| !working_set.failed_verifications().is_empty());
                match planner.context(
                    scope.description(),
                    map_phase(agent_state),
                    failure,
                    working_set.as_ref(),
                ) {
                    Ok(context) => Some(context),
                    Err(error) => {
                        tracing::warn!(
                            component = "wind-adapters",
                            event = "context.planning_failed",
                            error = %error,
                            "context planner unavailable; building the pack without a plan"
                        );
                        None
                    }
                }
            }
            _ => None,
        };
        if let Some(planned) = &planned {
            for unit in planned.evidence.items() {
                evidence.insert(unit.clone());
            }
        }

        // P19.1/P21.1: the pack is built from what the runtime holds. The
        // planner, when present, adds routing, the retrieval plan, the L3
        // architecture model and the resolved evidence; without it the pack
        // still owns the task and working-set lines.
        let pack = task.as_ref().map(|task| {
            let budget = PackBudget::for_available(limits.available_input_tokens().unwrap_or(0));
            build_pack(PackRequest {
                task: task.description().to_string(),
                phase: map_phase(agent_state),
                scope: planned.as_ref().map(|planned| planned.plan.scope),
                intent: planned.as_ref().map(|planned| planned.plan.intent),
                risk_high: planned
                    .as_ref()
                    .is_some_and(|planned| planned.plan.risk.requires_l1_verification()),
                plan: planned.as_ref().map(|planned| &planned.plan),
                architecture: planned
                    .as_ref()
                    .map(|planned| planned.architecture.as_ref()),
                evidence: &evidence,
                working_set: working_set.as_ref(),
                budget,
            })
        });

        // P5 measurement tap: prepared from the very models this build uses,
        // while they are still owned here. It is a pure read of read models, and
        // it is recorded below only when the builder accepted them.
        let prepared = self.measurement.as_ref().and_then(|measurement| {
            measurement.prepare(ContextTapInput {
                task_id: task.as_ref().map(|task| task.id()),
                working_set: working_set.as_ref(),
                evidence: &evidence,
                pack: pack.as_ref(),
            })
        });

        let built = build_context(ContextBuildRequest {
            task,
            agent_state: map_phase(agent_state),
            instructions,
            history,
            working_set,
            evidence,
            pack,
            current_input,
            limits,
            strategy: match strategy {
                ContextStrategy::Reject => TruncationStrategy::Reject,
                ContextStrategy::DropOldestHistory => TruncationStrategy::DropOldestHistory,
            },
        })
        .map_err(invalid_command)?;

        // Only a successful build is recorded: the numbers would otherwise
        // describe a prompt that was never sent. The builder already decided
        // every message and every error above; nothing below can change them.
        if let (Some(measurement), Some(prepared)) = (self.measurement.as_ref(), prepared) {
            measurement.record(
                prepared,
                BuildOutcome {
                    message_count: built.messages.len() as u64,
                    estimated_input_tokens: built.estimated_input_tokens,
                    dropped_history: built.dropped_history,
                },
            );
        }

        Ok(BuiltContextView {
            messages: built.messages,
            estimated_input_tokens: built.estimated_input_tokens,
            dropped_history: built.dropped_history,
        })
    }
}

/// Map the port working set onto the engine parts (task identity is assigned
/// by the caller: the turn for a build, the row key for persistence).
pub(crate) fn working_set_parts(view: &ContextWorkingSet) -> WorkingSetParts {
    WorkingSetParts {
        active_files: view.active_files.iter().map(map_file_state).collect(),
        active_symbols: view
            .active_symbols
            .iter()
            .map(|name| SymbolRef {
                name: name.clone(),
                path: None,
            })
            .collect(),
        changed_files: view.changed_files.iter().map(map_file_state).collect(),
        observations: view.observations.iter().map(map_observation).collect(),
        failed_verifications: view
            .failed_verifications
            .iter()
            .map(map_verification)
            .collect(),
        resolved_questions: view.resolved_questions.clone(),
        unresolved_questions: view.unresolved_questions.clone(),
        hypotheses: view
            .hypotheses
            .iter()
            .map(|hypothesis| Hypothesis {
                statement: hypothesis.statement.clone(),
                confidence: hypothesis.confidence,
                evidence: hypothesis.evidence.clone(),
            })
            .collect(),
        effect_revision: view.effect_revision,
    }
}

fn working_set_from_view(view: &ContextWorkingSet, task: &TaskScope) -> WorkingSet {
    WorkingSet::from_parts(task.clone(), working_set_parts(view))
}

/// Map the engine working set back onto the port view (P19.3 persistence).
pub(crate) fn working_set_to_view(working_set: &WorkingSet) -> ContextWorkingSet {
    let file_state = |file: &FileState| ContextFileState {
        path: file.path.clone(),
        detail: file.detail.clone(),
        succeeded: file.succeeded,
        mutating: file.mutating,
        hash: file.hash.as_ref().map(ContentHash::to_string),
    };
    ContextWorkingSet {
        task: None,
        active_files: working_set.active_files().iter().map(file_state).collect(),
        active_symbols: working_set
            .active_symbols()
            .iter()
            .map(|symbol| symbol.name.clone())
            .collect(),
        changed_files: working_set.changed_files().iter().map(file_state).collect(),
        observations: working_set
            .observations()
            .iter()
            .map(|observation| ContextObservation {
                path: observation.path.clone(),
                detail: observation.detail.clone(),
                succeeded: observation.succeeded,
                mutating: observation.mutating,
            })
            .collect(),
        failed_verifications: working_set
            .failed_verifications()
            .iter()
            .map(|verification| ContextVerification {
                verification_id: verification.verification_id.clone(),
                detail: verification.detail.clone(),
            })
            .collect(),
        resolved_questions: working_set.resolved_questions().to_vec(),
        unresolved_questions: working_set.unresolved_questions().to_vec(),
        hypotheses: working_set
            .hypotheses()
            .iter()
            .map(|hypothesis| ContextHypothesis {
                statement: hypothesis.statement.clone(),
                confidence: hypothesis.confidence,
                evidence: hypothesis.evidence.clone(),
            })
            .collect(),
        effect_revision: working_set.effect_revision(),
    }
}

fn map_file_state(view: &ContextFileState) -> FileState {
    FileState {
        path: view.path.replace('\\', "/"),
        detail: view.detail.clone(),
        succeeded: view.succeeded,
        mutating: view.mutating,
        hash: view
            .hash
            .as_deref()
            .and_then(|hash| ContentHash::new(hash).ok()),
    }
}

/// Map the curated evidence and enforce the fixed invariants: authority is
/// derived from the source and provenance hashes must be well-formed.
fn map_evidence(evidence: Vec<ContextEvidence>) -> Result<EvidenceSet, RuntimeError> {
    let mut set = EvidenceSet::new();
    for unit in evidence {
        let source = map_source(unit.source);
        let authority = map_authority(unit.authority);
        if authority != source.authority() {
            return Err(invalid_command(format!(
                "evidence {}: authority {} does not match source {}",
                unit.id, authority, source
            )));
        }
        let provenance = map_provenance(unit.provenance)?;
        set.insert(
            Evidence::new(
                unit.id,
                map_kind(unit.kind),
                source,
                provenance,
                unit.payload,
            )
            .with_confidence(unit.confidence),
        );
    }
    Ok(set)
}

fn map_provenance(view: ContextProvenance) -> Result<Provenance, RuntimeError> {
    let content_hash = view
        .content_hash
        .map(ContentHash::new)
        .transpose()
        .map_err(invalid_command)?;
    Ok(Provenance {
        workspace: view.workspace,
        path: view.path,
        content_hash,
        symbol: view.symbol,
        range: None,
        retrieval_reason: view.retrieval_reason,
    })
}

fn map_phase(phase: ContextAgentState) -> AgentPhase {
    match phase {
        ContextAgentState::Understand => AgentPhase::Understand,
        ContextAgentState::Plan => AgentPhase::Plan,
        ContextAgentState::Implement => AgentPhase::Implement,
        ContextAgentState::Verify => AgentPhase::Verify,
        ContextAgentState::Repair => AgentPhase::Repair,
    }
}

fn map_authority(authority: ContextAuthority) -> Authority {
    match authority {
        ContextAuthority::L1 => Authority::L1,
        ContextAuthority::L2 => Authority::L2,
        ContextAuthority::L3 => Authority::L3,
    }
}

fn map_source(source: ContextEvidenceSource) -> EvidenceSource {
    match source {
        ContextEvidenceSource::RuntimeVerification => EvidenceSource::RuntimeVerification,
        ContextEvidenceSource::CompilerLsp => EvidenceSource::CompilerLsp,
        ContextEvidenceSource::SourceAst => EvidenceSource::SourceAst,
        ContextEvidenceSource::StaticRelation => EvidenceSource::StaticRelation,
        ContextEvidenceSource::ArchitectureInference => EvidenceSource::ArchitectureInference,
        ContextEvidenceSource::LlmInference => EvidenceSource::LlmInference,
    }
}

fn map_kind(kind: ContextEvidenceKind) -> EvidenceKind {
    match kind {
        ContextEvidenceKind::File => EvidenceKind::File,
        ContextEvidenceKind::Symbol => EvidenceKind::Symbol,
        ContextEvidenceKind::Import => EvidenceKind::Import,
        ContextEvidenceKind::Test => EvidenceKind::Test,
        ContextEvidenceKind::Config => EvidenceKind::Config,
        ContextEvidenceKind::Documentation => EvidenceKind::Documentation,
        ContextEvidenceKind::Relation => EvidenceKind::Relation,
        ContextEvidenceKind::Architecture => EvidenceKind::Architecture,
        ContextEvidenceKind::Runtime => EvidenceKind::Runtime,
        ContextEvidenceKind::Verification => EvidenceKind::Verification,
    }
}

fn map_observation(observation: &ContextObservation) -> RuntimeObservation {
    RuntimeObservation {
        path: observation.path.clone(),
        detail: observation.detail.clone(),
        succeeded: observation.succeeded,
        mutating: observation.mutating,
    }
}

fn map_verification(verification: &ContextVerification) -> VerificationObservation {
    VerificationObservation {
        verification_id: verification.verification_id.clone(),
        passed: false,
        detail: verification.detail.clone(),
    }
}

fn invalid_command(error: impl std::fmt::Display) -> RuntimeError {
    RuntimeError::new(ErrorCode::InvalidCommand, error.to_string(), "corr_agent")
}
