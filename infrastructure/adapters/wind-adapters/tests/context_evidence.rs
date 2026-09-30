//! P16 context evidence adapter: the agent port request maps onto the
//! `wind-context` domain, and the fixed evidence invariants are enforced at
//! the boundary.

use wind_adapters::agent::context::ContextCorePort;
use wind_agent::ports::context_port::{
    ContextAgentState, ContextAuthority, ContextEvidence, ContextEvidenceKind,
    ContextEvidenceSource, ContextFileState, ContextLimitsView, ContextObservation, ContextPort,
    ContextProvenance, ContextRequest, ContextTask, ContextVerification, ContextWorkingSet,
};
use wind_agent::ContextStrategy;
use wind_kernel::ErrorCode;
use wind_model::domain::ChatRole;

fn limits() -> ContextLimitsView {
    ContextLimitsView {
        context_limit: Some(4_000),
        reserved_output_tokens: 200,
        safety_reserve_tokens: 100,
        max_input_tokens: None,
    }
}

fn task() -> ContextTask {
    ContextTask {
        id: "turn_1".to_string(),
        description: "fix the bug".to_string(),
    }
}

fn working_set() -> ContextWorkingSet {
    ContextWorkingSet {
        task: Some(task()),
        active_files: vec![ContextFileState::observed("bug.rs", "edited ok", true)],
        active_symbols: Vec::new(),
        changed_files: vec![ContextFileState::observed("bug.rs", "edited ok", true)],
        observations: vec![ContextObservation {
            path: Some("bug.rs".to_string()),
            detail: "edited ok".to_string(),
            succeeded: true,
            mutating: true,
        }],
        failed_verifications: Vec::new(),
        resolved_questions: Vec::new(),
        unresolved_questions: Vec::new(),
        hypotheses: Vec::new(),
        effect_revision: 1,
    }
}

fn request() -> ContextRequest {
    ContextRequest {
        task: Some(task()),
        agent_state: ContextAgentState::Implement,
        product_instruction: "You are WindAgent.".to_string(),
        workspace_instruction: None,
        history: Vec::new(),
        working_set: working_set(),
        evidence: Vec::new(),
        current_input: "fix the bug".to_string(),
        limits: limits(),
        strategy: ContextStrategy::DropOldestHistory,
    }
}

fn evidence(source: ContextEvidenceSource, authority: ContextAuthority) -> ContextEvidence {
    ContextEvidence {
        id: "ev_l1".to_string(),
        kind: ContextEvidenceKind::File,
        source,
        authority,
        confidence: 0.9,
        provenance: ContextProvenance {
            workspace: Some("workspace".to_string()),
            path: Some("bug.rs".to_string()),
            content_hash: Some("e7f1".to_string()),
            symbol: None,
            retrieval_reason: Some("task touches the file".to_string()),
        },
        payload: "bug.rs contains the duplicate call".to_string(),
    }
}

#[test]
fn task_scoped_request_with_working_set_and_evidence_builds() {
    let mut request = request();
    request.evidence.push(evidence(
        ContextEvidenceSource::SourceAst,
        ContextAuthority::L1,
    ));
    let built = ContextPort::build(&ContextCorePort::default(), request).expect("context builds");
    assert_eq!(
        built.messages.first().expect("system").role,
        ChatRole::System
    );
    assert_eq!(built.messages.last().expect("input").role, ChatRole::User);
}

#[test]
fn authority_that_does_not_match_its_source_is_rejected() {
    let mut request = request();
    request.evidence.push(evidence(
        ContextEvidenceSource::ArchitectureInference,
        ContextAuthority::L1,
    ));
    let error = ContextPort::build(&ContextCorePort::default(), request).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidCommand);
    assert!(
        error.message_safe.contains("does not match"),
        "the mismatch must name the invariant: {}",
        error.message_safe
    );
}

#[test]
fn malformed_content_hashes_are_rejected() {
    let mut request = request();
    let mut unit = evidence(ContextEvidenceSource::SourceAst, ContextAuthority::L1);
    unit.provenance.content_hash = Some("   ".to_string());
    request.evidence.push(unit);
    let error = ContextPort::build(&ContextCorePort::default(), request).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidCommand);
}

#[test]
fn unknown_provenance_never_blocks_the_build() {
    let mut request = request();
    request.evidence.push(ContextEvidence {
        id: "ev_inference".to_string(),
        kind: ContextEvidenceKind::Architecture,
        source: ContextEvidenceSource::LlmInference,
        authority: ContextAuthority::L3,
        confidence: 0.5,
        provenance: ContextProvenance::default(),
        payload: "the agent owns the loop".to_string(),
    });
    assert!(ContextPort::build(&ContextCorePort::default(), request).is_ok());
}

/// P19.1/P19.4: the runtime working set reaches the model only through the
/// Context Pack rendered into the system message.
#[test]
fn working_set_reaches_the_model_through_the_context_pack() {
    let mut request = request();
    // P3.3: the pack reads `active_files` and splits it on `mutating`, because
    // that is the set the adapter fills from the tracker — `changed_files` is
    // its `mutating` subset (`agent/context.rs:225,232` map both from the same
    // `WorkingSet`). A fixture that filled only `changed_files` therefore
    // described a state the runtime cannot produce, and it kept passing only
    // because the pack used to read that field directly.
    let changed =
        ContextFileState::observed("bug.rs", "written ok", true).with_hash(Some("h1".to_string()));
    request.working_set.active_files = vec![changed.clone()];
    request.working_set.changed_files = vec![changed];
    request.working_set.failed_verifications = vec![ContextVerification {
        verification_id: "ver_9".to_string(),
        detail: "duplicate acceptance failed".to_string(),
    }];
    let built = ContextPort::build(&ContextCorePort::default(), request).expect("context builds");
    let system = match &built.messages[0].blocks[0] {
        wind_model::domain::ContentBlock::Text { text } => text.clone(),
        other => panic!("system must stay text: {other:?}"),
    };
    assert!(system.contains("Runtime context pack"));
    assert!(system.contains("## Changed state"));
    assert!(system.contains("bug.rs: written ok (hash h1)"));
    assert!(system.contains("## Failed verification"));
    assert!(system.contains("ver_9: duplicate acceptance failed"));
    assert!(
        !system.contains("tool state for this turn"),
        "the legacy tool-economy digest is gone"
    );
}
