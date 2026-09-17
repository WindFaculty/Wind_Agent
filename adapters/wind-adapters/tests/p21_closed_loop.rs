//! P21.1 closed-loop context acceptance: the real planner/index feeds the
//! Context Pack (L3 architecture + retrieval plan + L1/L2 evidence) and a full
//! deterministic rebuild always produces the same model-facing representation.
//!
//! ```text
//! TASK ──► analyze ──► plan ──► evidence resolver ──► Context Pack ──► MODEL
//! ```
//!
//! The truth is the reconstructible full pack (P21.1): losing the planning
//! cache may cost time, never semantic output.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use wind_adapters::agent::context::ContextCorePort;
use wind_adapters::agent::planner::IntelligencePlanner;
use wind_adapters::intelligence::index::WorkspaceIntelligence;
use wind_agent::ports::context_port::{
    BuiltContextView, ContextAgentState, ContextAuthority, ContextEvidence, ContextEvidenceKind,
    ContextEvidenceSource, ContextFileState, ContextLimitsView, ContextPort, ContextProvenance,
    ContextRequest, ContextTask, ContextVerification, ContextWorkingSet,
};
use wind_agent::ContextStrategy;
use wind_code_intelligence::CodeIntelligencePort;
use wind_model::domain::ContentBlock;

const TASK: &str = "Fix duplicate tool execution in the coding loop";
const LOOP_FILE: &str = "capabilities/agent/wind-agent/src/execution/execution_loop.rs";

type Workspace = (Arc<WorkspaceIntelligence>, Arc<IntelligencePlanner>);

static WORKSPACE: OnceLock<Workspace> = OnceLock::new();

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("adapters live at <root>/adapters/wind-adapters")
        .to_path_buf()
}

fn workspace() -> Workspace {
    WORKSPACE
        .get_or_init(|| {
            let root = workspace_root();
            let service =
                Arc::new(WorkspaceIntelligence::open(&root).expect("open workspace index"));
            service.refresh().expect("refresh workspace index");
            let planner = Arc::new(
                IntelligencePlanner::new(Arc::clone(&service), "wind-agent").expect("planner"),
            );
            (service, planner)
        })
        .clone()
}

fn limits() -> ContextLimitsView {
    ContextLimitsView {
        context_limit: Some(20_000),
        reserved_output_tokens: 512,
        safety_reserve_tokens: 256,
        max_input_tokens: None,
    }
}

fn task() -> ContextTask {
    ContextTask {
        id: "turn_p21".to_string(),
        description: TASK.to_string(),
    }
}

fn working_set(hash: Option<String>, failed: bool) -> ContextWorkingSet {
    ContextWorkingSet {
        task: Some(task()),
        active_files: vec![ContextFileState::observed(LOOP_FILE, "read ok", false).with_hash(hash)],
        active_symbols: Vec::new(),
        changed_files: Vec::new(),
        observations: Vec::new(),
        failed_verifications: if failed {
            vec![ContextVerification {
                verification_id: "ver_p21".to_string(),
                detail: "duplicate acceptance failed".to_string(),
            }]
        } else {
            Vec::new()
        },
        resolved_questions: Vec::new(),
        unresolved_questions: Vec::new(),
        hypotheses: Vec::new(),
        effect_revision: 0,
    }
}

fn request(phase: ContextAgentState, hash: Option<String>, failed: bool) -> ContextRequest {
    ContextRequest {
        task: Some(task()),
        agent_state: phase,
        product_instruction: "You are WindAgent.".to_string(),
        workspace_instruction: None,
        history: Vec::new(),
        working_set: working_set(hash, failed),
        evidence: Vec::new(),
        current_input: TASK.to_string(),
        limits: limits(),
        strategy: ContextStrategy::DropOldestHistory,
    }
}

fn system_text(built: &BuiltContextView) -> String {
    match &built.messages[0].blocks[0] {
        ContentBlock::Text { text } => text.clone(),
        other => panic!("the system message must stay text: {other:?}"),
    }
}

/// The planner feeds routing, plan and evidence into the pack the model sees.
#[test]
fn the_planner_reaches_the_model_as_gathered_context() {
    let (service, planner) = workspace();
    let hash = service
        .index()
        .expect("index")
        .snapshot()
        .file(LOOP_FILE)
        .expect("loop file indexed")
        .content_hash
        .to_string();
    let port = ContextCorePort::new(Some(planner));
    let built = ContextPort::build(
        &port,
        request(ContextAgentState::Implement, Some(hash), false),
    )
    .expect("context builds");
    let system = system_text(&built);

    assert!(
        system.contains("Runtime context pack"),
        "pack header must render"
    );
    assert!(
        system.contains("## Relevant architecture")
            && system.contains("CAPABILITY capabilities/agent"),
        "L3 routing must reach the pack:\n{system}"
    );
    assert!(
        system.contains("## Primary implementation") && system.contains("execution_loop.rs"),
        "the retrieval plan must name the primary implementation:\n{system}"
    );
    assert!(
        system.contains("[L1 source_ast"),
        "L1 evidence with provenance must be tagged:\n{system}"
    );
    assert!(
        !system.contains("llm_inference"),
        "no unsupported L3 claim may enter the pack"
    );
}

/// P21.1: the full rebuild is the truth. A brand-new planner (no cache, same
/// index) renders exactly the same messages.
#[test]
fn a_cache_loss_rebuilds_the_same_context() {
    let (service, planner) = workspace();
    let fresh = Arc::new(
        IntelligencePlanner::new(Arc::clone(&service), "wind-agent").expect("second planner"),
    );
    let first = ContextPort::build(
        &ContextCorePort::new(Some(planner)),
        request(ContextAgentState::Implement, None, false),
    )
    .expect("context builds");
    let second = ContextPort::build(
        &ContextCorePort::new(Some(fresh)),
        request(ContextAgentState::Implement, None, false),
    )
    .expect("context builds");
    assert_eq!(
        first.messages, second.messages,
        "a full rebuild must be semantically identical"
    );
    assert_eq!(first.estimated_input_tokens, second.estimated_input_tokens);
}

/// The failure state expands relations and keeps the failing verification
/// visible (P18.7/P19.5).
#[test]
fn a_failing_verification_produces_the_repair_context() {
    let (_, planner) = workspace();
    let port = ContextCorePort::new(Some(planner));
    let built = ContextPort::build(&port, request(ContextAgentState::Repair, None, true))
        .expect("context builds");
    let system = system_text(&built);
    assert!(
        system.contains("## Failed verification") && system.contains("ver_p21"),
        "the failing verification must survive into the repair pack:\n{system}"
    );
}

/// Externally supplied evidence merges with the resolved index evidence; an
/// L3 unit with unknown provenance can never become authoritative (P16.2).
#[test]
fn resolved_evidence_and_external_evidence_merge_with_authority_rules() {
    let (_, planner) = workspace();
    let mut request = request(ContextAgentState::Implement, None, false);
    request.evidence.push(ContextEvidence {
        id: "ev_external_l1".to_string(),
        kind: ContextEvidenceKind::File,
        source: ContextEvidenceSource::RuntimeVerification,
        authority: ContextAuthority::L1,
        confidence: 1.0,
        provenance: ContextProvenance {
            workspace: Some("wind-agent".to_string()),
            path: Some(LOOP_FILE.to_string()),
            content_hash: Some("a".repeat(64)),
            symbol: None,
            retrieval_reason: Some("verification of the loop".to_string()),
        },
        payload: "runtime verification: duplicate suppression test passed".to_string(),
    });
    request.evidence.push(ContextEvidence {
        id: "ev_unsupported".to_string(),
        kind: ContextEvidenceKind::Architecture,
        source: ContextEvidenceSource::LlmInference,
        authority: ContextAuthority::L3,
        confidence: 0.91,
        provenance: ContextProvenance::default(),
        payload: "UNSUPPORTED-CLAIM the loop belongs to wind-tooling".to_string(),
    });
    let built =
        ContextPort::build(&ContextCorePort::new(Some(planner)), request).expect("context builds");
    let system = system_text(&built);
    assert!(
        system.contains("runtime verification: duplicate suppression test passed"),
        "authoritative external evidence must enter the pack"
    );
    assert!(
        !system.contains("UNSUPPORTED-CLAIM"),
        "evidence without provenance can never enter the pack"
    );
}

/// Messages keep the canonical shape: system first, current input last.
#[test]
fn the_closed_loop_context_keeps_the_canonical_shape() {
    let (_, planner) = workspace();
    let built = ContextPort::build(
        &ContextCorePort::new(Some(planner)),
        request(ContextAgentState::Understand, None, false),
    )
    .expect("context builds");
    assert_eq!(
        built.messages.first().map(|m| m.role),
        Some(wind_model::domain::ChatRole::System)
    );
    assert_eq!(
        built.messages.last().map(|m| m.role),
        Some(wind_model::domain::ChatRole::User)
    );
}
