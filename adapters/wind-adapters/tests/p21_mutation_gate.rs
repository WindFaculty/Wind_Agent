//! P21.2 anti-hallucination gate acceptance: a coding mutation dispatches only
//! when the planner identified the target, knows its current hash, has
//! authoritative L1 evidence for it and classified the risk; high-risk and
//! cross-system mutations additionally carry an L2 impact analysis.
//!
//! The suite runs against the real workspace index. The P21 quality gates are
//! expressed here:
//!
//! ```text
//! mutation based on stale L1 evidence dispatched   0  (blocked)
//! unsupported architectural claims                 0  (planner-only evidence)
//! ```

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use wind_adapters::agent::planner::IntelligencePlanner;
use wind_adapters::intelligence::index::WorkspaceIntelligence;
use wind_agent::ports::mutation_gate::{
    GateRequirement, MutationGatePort, MutationGateRequest, MutationVerdict,
};
use wind_agent::ContextAgentState;
use wind_code_intelligence::CodeIntelligencePort;

const LOOP_FILE: &str = "capabilities/agent/wind-agent/src/execution/execution_loop.rs";

type Workspace = (Arc<WorkspaceIntelligence>, Arc<IntelligencePlanner>);

/// The workspace index is opened and refreshed once for the whole suite.
static WORKSPACE: OnceLock<Workspace> = OnceLock::new();

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("adapters live at <root>/adapters/wind-adapters")
        .to_path_buf()
}

fn planner() -> Workspace {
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

fn index_hash(service: &WorkspaceIntelligence, path: &str) -> String {
    let index = service.index().expect("index snapshot");
    index
        .snapshot()
        .file(path)
        .expect("file is indexed")
        .content_hash
        .to_string()
}

fn request(task: &str, path: &str, observed: Option<&str>) -> MutationGateRequest {
    MutationGateRequest {
        task: task.to_string(),
        tool_name: "write_file".to_string(),
        path: path.to_string(),
        symbol: None,
        phase: ContextAgentState::Implement,
        failure: false,
        observed: observed.is_some(),
        observed_hash: observed.map(str::to_string),
    }
}

/// The most common hallucination: writing to an indexed file the task never
/// read.
#[test]
fn blind_write_to_an_indexed_file_is_blocked() {
    let (service, planner) = planner();
    let hash = index_hash(&service, LOOP_FILE);
    assert!(!hash.is_empty());
    let verdict = planner
        .gate(&request(
            "Fix the context pack evidence ordering",
            LOOP_FILE,
            None,
        ))
        .expect("gate runs");
    match verdict {
        MutationVerdict::Block { missing, reason } => {
            assert!(
                missing.contains(&GateRequirement::TargetIdentified),
                "missing={missing:?}"
            );
            assert!(reason.contains("not identified"), "reason: {reason}");
        }
        MutationVerdict::Allow { .. } => {
            panic!("an unread indexed target must be blocked, got {verdict:?}")
        }
    }
}

/// A read that captured a hash which no longer matches the index is stale
/// evidence; the mutation must be blocked, never dispatched.
#[test]
fn stale_l1_evidence_never_dispatches_a_mutation() {
    let (_, planner) = planner();
    let verdict = planner
        .gate(&request(
            "Fix the context pack evidence ordering",
            LOOP_FILE,
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
        ))
        .expect("gate runs");
    match verdict {
        MutationVerdict::Block { missing, reason } => {
            assert!(
                missing.contains(&GateRequirement::FreshHash),
                "missing={missing:?}"
            );
            assert!(reason.contains("stale"), "reason: {reason}");
        }
        MutationVerdict::Allow { .. } => panic!("stale evidence must block the mutation"),
    }
}

/// A read whose captured hash is current makes the mutation safe to dispatch.
#[test]
fn a_fresh_read_authorizes_the_mutation() {
    let (service, planner) = planner();
    let hash = index_hash(&service, LOOP_FILE);
    let verdict = planner
        .gate(&request(
            "Fix the context pack evidence ordering",
            LOOP_FILE,
            Some(&hash),
        ))
        .expect("gate runs");
    assert!(
        verdict.is_allowed(),
        "a fresh read must authorize the mutation: {verdict:?}"
    );
}

/// A read that failed to capture a hash leaves freshness unknown.
#[test]
fn a_failed_read_leaves_freshness_unknown() {
    let (_, planner) = planner();
    let mut gate_request = request("Fix the context pack evidence ordering", LOOP_FILE, None);
    gate_request.observed = true;
    let verdict = planner.gate(&gate_request).expect("gate runs");
    match verdict {
        MutationVerdict::Block { missing, reason } => {
            assert!(
                missing.contains(&GateRequirement::FreshHash),
                "missing={missing:?}"
            );
            assert!(reason.contains("unknown freshness"), "reason: {reason}");
        }
        MutationVerdict::Allow { .. } => panic!("an unhashed observation must not authorize"),
    }
}

/// A path the index has never seen is a creation, not a blind overwrite.
#[test]
fn creating_an_unindexed_path_is_allowed() {
    let (_, planner) = planner();
    let verdict = planner
        .gate(&request(
            "Fix the context pack evidence ordering",
            "scratch/notes.txt",
            None,
        ))
        .expect("gate runs");
    assert!(
        verdict.is_allowed(),
        "creating an unindexed path must be allowed: {verdict:?}"
    );
}

/// High-risk mutations carry the L2 impact analysis with the verdict.
#[test]
fn high_risk_mutations_report_the_l2_impact() {
    let (service, planner) = planner();
    let target = "adapters/wind-adapters/src/persistence/agent/repository.rs";
    let hash = index_hash(&service, target);
    let verdict = planner
        .gate(&request(
            "Fix the TurnRepository CAS race in the persistence repository",
            target,
            Some(&hash),
        ))
        .expect("gate runs");
    let impact = verdict.impact();
    assert!(
        verdict.is_allowed(),
        "a fresh high-risk target must pass: {verdict:?}"
    );
    assert!(
        !impact.is_empty(),
        "a persisted/concurrent target must have an L2 impact analysis: {verdict:?}"
    );
}

/// The gate is deterministic: the same request yields the same verdict.
#[test]
fn gate_decisions_are_deterministic() {
    let (_, planner) = planner();
    let request = request("Fix the context pack evidence ordering", LOOP_FILE, None);
    let first = planner.gate(&request).expect("gate runs");
    let second = planner.gate(&request).expect("gate runs");
    assert_eq!(first, second);
}
