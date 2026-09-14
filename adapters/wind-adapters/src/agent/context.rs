//! Context adapter: maps the agent context port (P16.5) into the context
//! engine and back.
//!
//! The agent supplies curated evidence and a task-scoped working set; this
//! adapter maps the port views onto the `wind-context` domain, validating the
//! fixed invariants (authority derived from source, mandatory provenance,
//! working set owned by the turn) before the builder sees them.

use wind_agent::ports::context_port::{
    BuiltContextView, ContextAgentState, ContextAuthority, ContextEvidence, ContextEvidenceKind,
    ContextEvidenceSource, ContextObservation, ContextPort, ContextProvenance, ContextRequest,
    ContextWorkingSet,
};
use wind_agent::ContextStrategy;
use wind_context::{
    build_context, AgentPhase, Authority, ContentHash, ContextBuildRequest, ContextLimits,
    Evidence, EvidenceKind, EvidenceSet, EvidenceSource, FileState, HistoryMessage, Hypothesis,
    InstructionScope, InstructionSet, Provenance, RuntimeObservation, SymbolRef, TaskScope,
    TruncationStrategy, VerificationObservation, WorkingSet, WorkingSetParts,
};
use wind_kernel::{ErrorCode, RuntimeError};

pub struct ContextCorePort;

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
        let working_set = map_working_set(&working_set, task.as_ref());
        let evidence = map_evidence(evidence)?;

        let built = build_context(ContextBuildRequest {
            task,
            agent_state: map_phase(agent_state),
            instructions,
            history,
            working_set,
            evidence,
            current_input,
            limits: ContextLimits {
                context_limit: limits.context_limit,
                reserved_output_tokens: limits.reserved_output_tokens,
                safety_reserve_tokens: limits.safety_reserve_tokens,
                max_input_tokens: limits.max_input_tokens,
            },
            strategy: match strategy {
                ContextStrategy::Reject => TruncationStrategy::Reject,
                ContextStrategy::DropOldestHistory => TruncationStrategy::DropOldestHistory,
            },
        })
        .map_err(invalid_command)?;
        Ok(BuiltContextView {
            messages: built.messages,
            estimated_input_tokens: built.estimated_input_tokens,
            dropped_history: built.dropped_history,
        })
    }
}

/// A working set belongs to a task; a task-less request carries none.
fn map_working_set(view: &ContextWorkingSet, task: Option<&TaskScope>) -> Option<WorkingSet> {
    let task = task?;
    let parts = WorkingSetParts {
        active_files: view
            .active_files
            .iter()
            .map(|path| file_state(path, false))
            .collect(),
        active_symbols: view
            .active_symbols
            .iter()
            .map(|name| SymbolRef {
                name: name.clone(),
                path: None,
            })
            .collect(),
        changed_files: view
            .changed_files
            .iter()
            .map(|path| file_state(path, true))
            .collect(),
        observations: view.observations.iter().map(map_observation).collect(),
        failed_verifications: view
            .failed_verifications
            .iter()
            .map(|verification_id| VerificationObservation {
                verification_id: verification_id.clone(),
                passed: false,
                detail: "failed".to_string(),
            })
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
    };
    Some(WorkingSet::from_parts(task.clone(), parts))
}

fn file_state(path: &str, mutating: bool) -> FileState {
    FileState {
        path: path.replace('\\', "/"),
        detail: if mutating { "changed" } else { "active" }.to_string(),
        succeeded: true,
        mutating,
        hash: None,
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

fn invalid_command(error: impl std::fmt::Display) -> RuntimeError {
    RuntimeError::new(ErrorCode::InvalidCommand, error.to_string(), "corr_agent")
}
