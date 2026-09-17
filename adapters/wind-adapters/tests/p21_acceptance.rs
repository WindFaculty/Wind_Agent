//! P21.3 internal acceptance suite: 24 tasks over the real WindAgent workspace.
//!
//! ```text
//! category                       tasks
//! Local bug                          4
//! Multi-file bug                     4
//! New feature                        4
//! Refactor                           4
//! Architecture/cross-capability      4
//! Regression/debug                   4
//! ```
//!
//! Every task must route to the correct primary capability, resolve at least
//! one retrieval target with authoritative L1 evidence, and stay inside the
//! P14 locality budget for its scope. The required situations (wrong
//! architecture doc, stale index, dirty file, rename symbol, cross-capability
//! flow, failed test repair, provider-side bug, context/history bug, tool
//! runtime bug, protected path, restart, large tool result) are all covered by
//! the corpus.
//!
//! This suite runs deterministically against the code index: it never calls a
//! model, so it is a routing/evidence gate, not a benchmark.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use wind_adapters::agent::planner::{IntelligencePlanner, PlannerContext};
use wind_adapters::intelligence::index::WorkspaceIntelligence;
use wind_context::{AgentPhase, Authority};

/// How many tasks each category carries (P21.3).
const CATEGORY_TASKS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    LocalBug,
    MultiFileBug,
    NewFeature,
    Refactor,
    Architecture,
    Regression,
}

impl Category {
    const ALL: [Self; 6] = [
        Self::LocalBug,
        Self::MultiFileBug,
        Self::NewFeature,
        Self::Refactor,
        Self::Architecture,
        Self::Regression,
    ];

    const fn as_str(self) -> &'static str {
        match self {
            Self::LocalBug => "local-bug",
            Self::MultiFileBug => "multi-file-bug",
            Self::NewFeature => "new-feature",
            Self::Refactor => "refactor",
            Self::Architecture => "architecture-cross-capability",
            Self::Regression => "regression-debug",
        }
    }
}

struct AcceptanceTask {
    id: &'static str,
    category: Category,
    situation: &'static [&'static str],
    prompt: &'static str,
    primary: &'static str,
}

/// The twelve situations the corpus must cover (P21.3).
const REQUIRED_SITUATIONS: &[&str] = &[
    "wrong-architecture-doc",
    "stale-index",
    "dirty-file",
    "rename-symbol",
    "cross-capability-flow",
    "failed-test-repair",
    "provider-side-bug",
    "context-history-bug",
    "tool-runtime-bug",
    "security-protected-path",
    "restart-during-task",
    "large-tool-result",
];

const TASKS: &[AcceptanceTask] = &[
    // ---- Local bug -------------------------------------------------------
    AcceptanceTask {
        id: "local-no-terminate",
        category: Category::LocalBug,
        situation: &["failed-test-repair"],
        prompt: "Agent không terminate sau khi đã có valid completion.",
        primary: "capabilities/agent",
    },
    AcceptanceTask {
        id: "local-stream-timeout",
        category: Category::LocalBug,
        situation: &["provider-side-bug"],
        prompt: "Reasoning stream vẫn hoạt động nhưng gateway timeout.",
        primary: "services/router",
    },
    AcceptanceTask {
        id: "local-wrong-history",
        category: Category::LocalBug,
        situation: &["context-history-bug"],
        prompt: "Sai context/history đưa vào model.",
        primary: "capabilities/intelligence/context",
    },
    AcceptanceTask {
        id: "local-tool-result-summary",
        category: Category::LocalBug,
        situation: &["tool-runtime-bug"],
        prompt: "Fix malformed tool call normalization in the adapter registry.",
        primary: "adapters",
    },
    // ---- Multi-file bug --------------------------------------------------
    AcceptanceTask {
        id: "multi-provider-parser",
        category: Category::MultiFileBug,
        situation: &["provider-side-bug"],
        prompt: "Provider parser bug (response sai schema).",
        primary: "adapters",
    },
    AcceptanceTask {
        id: "multi-session-recovery",
        category: Category::MultiFileBug,
        situation: &["restart-during-task"],
        prompt: "Session recovery bug sau restart.",
        primary: "capabilities/agent/session",
    },
    AcceptanceTask {
        id: "multi-working-set-hash",
        category: Category::MultiFileBug,
        situation: &["context-history-bug", "stale-index"],
        prompt: "Fix working set hash revalidation after a file changes on disk.",
        primary: "capabilities/intelligence/context",
    },
    AcceptanceTask {
        id: "multi-provider-fallback",
        category: Category::MultiFileBug,
        situation: &["provider-side-bug"],
        prompt: "Fix provider fallback attempt bookkeeping across retries in the gateway.",
        primary: "services/router",
    },
    // ---- New feature -----------------------------------------------------
    AcceptanceTask {
        id: "feature-python-symbols",
        category: Category::NewFeature,
        situation: &[],
        prompt: "Add Python class and method symbol extraction to the language pack.",
        primary: "capabilities/intelligence",
    },
    AcceptanceTask {
        id: "feature-context-delta",
        category: Category::NewFeature,
        situation: &["stale-index"],
        prompt: "Add an incremental context delta cache over the deterministic context rebuild.",
        primary: "capabilities/intelligence/context",
    },
    AcceptanceTask {
        id: "feature-repository-tree",
        category: Category::NewFeature,
        situation: &["cross-capability-flow"],
        prompt: "Add a repository tree query tool backed by the code index.",
        primary: "adapters",
    },
    AcceptanceTask {
        id: "feature-artifact-spill-budget",
        category: Category::NewFeature,
        situation: &["large-tool-result"],
        prompt: "Add a spill budget for large tool results in the adapter artifact store.",
        primary: "adapters",
    },
    // ---- Refactor --------------------------------------------------------
    AcceptanceTask {
        id: "refactor-turn-repository-ports",
        category: Category::Refactor,
        situation: &[],
        prompt: "Refactor the agent turn repository port trait into focused read and write ports.",
        primary: "capabilities/agent",
    },
    AcceptanceTask {
        id: "refactor-rename-event-publisher",
        category: Category::Refactor,
        situation: &["rename-symbol"],
        prompt: "Rename the EventPublisher agent port to EventSink.",
        primary: "capabilities/agent",
    },
    AcceptanceTask {
        id: "refactor-persistence-stores",
        category: Category::Refactor,
        situation: &[],
        prompt: "Split the persistence repository into per-aggregate stores.",
        primary: "adapters",
    },
    AcceptanceTask {
        id: "refactor-pack-ranking",
        category: Category::Refactor,
        situation: &[],
        prompt: "Extract the context pack candidate ranking into its own module.",
        primary: "capabilities/intelligence/context",
    },
    // ---- Architecture / cross-capability ---------------------------------
    AcceptanceTask {
        id: "arch-duplicate-tool-flow",
        category: Category::Architecture,
        situation: &["cross-capability-flow", "tool-runtime-bug"],
        prompt: "Agent gọi lặp cùng một tool.",
        primary: "capabilities/agent",
    },
    AcceptanceTask {
        id: "arch-protected-file",
        category: Category::Architecture,
        situation: &["cross-capability-flow", "security-protected-path"],
        prompt: "Tool gọi đúng nhưng protected file bị sửa.",
        primary: "capabilities/security",
    },
    AcceptanceTask {
        id: "arch-cancelled-completed",
        category: Category::Architecture,
        situation: &["cross-capability-flow", "restart-during-task"],
        prompt: "Cancelled request lại chuyển COMPLETED.",
        primary: "capabilities/agent",
    },
    AcceptanceTask {
        id: "arch-intelligence-doc",
        category: Category::Architecture,
        situation: &["wrong-architecture-doc", "cross-capability-flow"],
        prompt: "Reconcile the architecture document with the source graph for code intelligence.",
        primary: "capabilities/intelligence",
    },
    // ---- Regression / debug ----------------------------------------------
    AcceptanceTask {
        id: "reg-dirty-index",
        category: Category::Regression,
        situation: &["stale-index", "dirty-file"],
        prompt: "Fix stale code index facts after an external edit of a dirty file.",
        primary: "capabilities/intelligence",
    },
    AcceptanceTask {
        id: "reg-failed-targeted-test",
        category: Category::Regression,
        situation: &["failed-test-repair", "context-history-bug"],
        prompt: "Repair the failing targeted verification test for the coding loop.",
        primary: "capabilities/agent",
    },
    AcceptanceTask {
        id: "reg-resume-task",
        category: Category::Regression,
        situation: &["restart-during-task"],
        prompt: "Resume a suspended coding task after a restart.",
        primary: "capabilities/agent",
    },
    AcceptanceTask {
        id: "reg-large-tool-result",
        category: Category::Regression,
        situation: &["large-tool-result", "tool-runtime-bug"],
        prompt: "Fix artifact spill of a large tool result in the tool pipeline.",
        primary: "adapters",
    },
];

type Workspace = (Arc<WorkspaceIntelligence>, Arc<IntelligencePlanner>);

static WORKSPACE: OnceLock<Workspace> = OnceLock::new();

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("adapters live at <root>/adapters/wind-adapters")
        .to_path_buf()
}

fn planner() -> Arc<IntelligencePlanner> {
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
        .1
        .clone()
}

fn analyze(planner: &IntelligencePlanner, task: &AcceptanceTask) -> PlannerContext {
    planner
        .context(task.prompt, AgentPhase::Understand, false, None)
        .expect("the planner resolves the task")
}

/// The corpus is exactly the P21.3 shape and covers every required situation.
#[test]
fn internal_acceptance_corpus_is_complete() {
    assert_eq!(TASKS.len(), CATEGORY_TASKS * Category::ALL.len());
    let mut ids = std::collections::BTreeSet::new();
    for task in TASKS {
        assert!(ids.insert(task.id), "duplicate task id {}", task.id);
    }
    for category in Category::ALL {
        let count = TASKS
            .iter()
            .filter(|task| task.category == category)
            .count();
        assert_eq!(
            count,
            CATEGORY_TASKS,
            "category {} carries {count} tasks",
            category.as_str()
        );
    }
    for situation in REQUIRED_SITUATIONS {
        assert!(
            TASKS.iter().any(|task| task.situation.contains(situation)),
            "no acceptance task covers {situation}"
        );
    }
}

/// Every task routes to its primary capability, targets real files and
/// resolves authoritative L1 evidence without any model participation.
#[test]
fn every_acceptance_task_plans_with_authoritative_evidence() {
    let planner = planner();
    let mut failures = Vec::new();
    for task in TASKS {
        let context = analyze(&planner, task);
        let primary = context.analysis.primary_capability().unwrap_or("<none>");
        let authority = context.plan.primary.first().map(|need| need.level);
        println!(
            "[P21] {:<32} {:<32} -> {:<16} targets={} evidence={} risk={} scope={}",
            task.id,
            task.prompt,
            primary,
            context.analysis.targets.len(),
            context.evidence.authoritative().len(),
            context.plan.risk.severity().as_str(),
            context.plan.scope.as_str(),
        );
        if primary != task.primary {
            failures.push(format!(
                "{}: routed to {primary}, expected {}",
                task.id, task.primary
            ));
        }
        if context.analysis.targets.is_empty() {
            failures.push(format!("{}: no retrieval target", task.id));
        }
        if context.evidence.authoritative().is_empty() {
            failures.push(format!("{}: no authoritative L1/L2 evidence", task.id));
        }
        assert_eq!(
            authority,
            Some(Authority::L3),
            "{}: an UNDERSTAND step must lead with L3 (P18.7)",
            task.id
        );
        if context.plan.budget.max_files > 24 {
            failures.push(format!(
                "{}: plan budget {} exceeds the P14 hard ceiling 24",
                task.id, context.plan.budget.max_files
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "P21 acceptance failures ({} of {}):\n{}",
        failures.len(),
        TASKS.len(),
        failures.join("\n")
    );
}

/// The architecture/cross-capability category must actually reach two areas.
#[test]
fn cross_capability_tasks_match_more_than_one_area() {
    let planner = planner();
    for task in TASKS
        .iter()
        .filter(|task| task.category == Category::Architecture)
    {
        let context = analyze(&planner, task);
        assert!(
            context.analysis.matches.len() >= 2,
            "{}: cross-capability task matched only {:?}",
            task.id,
            context
                .analysis
                .matches
                .iter()
                .map(|matched| matched.area.as_str())
                .collect::<Vec<_>>()
        );
    }
}

/// Same facts, same plans: two independent planners over one index agree.
#[test]
fn acceptance_planning_is_deterministic() {
    let (service, first) = WORKSPACE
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
        .clone();
    let second = Arc::new(
        IntelligencePlanner::new(Arc::clone(&service), "wind-agent").expect("second planner"),
    );
    for task in TASKS {
        let first = analyze(&first, task);
        let second = analyze(&second, task);
        assert_eq!(first.plan, second.plan, "{}: plan changed", task.id);
        assert_eq!(
            first.analysis, second.analysis,
            "{}: analysis changed",
            task.id
        );
        assert_eq!(
            first.evidence.authoritative().len(),
            second.evidence.authoritative().len(),
            "{}: evidence changed",
            task.id
        );
    }
}

/// P21.2 acceptance: an architecture doc claim contradicted by source facts is
/// reported as conflicted, never silently merged (P18.6).
#[test]
fn a_wrong_architecture_doc_never_overrides_source_truth() {
    use wind_context::planner::{reconcile_claim, validate_inference, ClaimStatus};
    use wind_context::{ArchitectureInference, ContentHash, Evidence, EvidenceSource, Provenance};

    let planner = planner();
    let task = TASKS
        .iter()
        .find(|task| task.id == "arch-intelligence-doc")
        .expect("the intelligence task exists");
    let context = analyze(&planner, task);
    let mut evidence = context.evidence;
    // The source fact the claim contradicts: one authoritative L1 symbol.
    let anchor = evidence
        .authoritative()
        .into_iter()
        .find(|unit| unit.provenance().symbol.is_some())
        .expect("the task resolves at least one symbol fact");
    let subject = anchor.subject().expect("the anchor has a subject");
    let anchor_id = anchor.id().to_string();

    // P18.5: an architecture interpretation must cite the deterministic
    // evidence it is derived from.
    let inference = ArchitectureInference {
        statement: "the intelligence capability belongs to adapters".to_string(),
        confidence: 0.9,
        evidence: vec![anchor_id.clone()],
    };
    assert!(
        validate_inference(&inference, &evidence).is_ok(),
        "a claim backed by authoritative evidence passes the gate"
    );

    // The wrong architecture document claims the same subject belongs
    // somewhere else. L3 can never override the L1 fact (P18.6).
    let mut provenance = Provenance::complete(
        "wind-agent",
        subject.path.clone(),
        ContentHash::new("a".repeat(64)).expect("hash"),
    );
    if let Some(symbol) = &subject.symbol {
        provenance = provenance.with_symbol(symbol.clone());
    }
    evidence.insert(Evidence::new(
        "l3_claim:wrong-owner",
        subject.kind,
        EvidenceSource::ArchitectureInference,
        provenance,
        "the code intelligence capability belongs to adapters",
    ));
    let resolution =
        reconcile_claim(&evidence, "l3_claim:wrong-owner").expect("the claim reconciles");
    assert_eq!(
        resolution.status,
        ClaimStatus::Conflicted,
        "source truth must win over the architecture claim: {resolution:?}"
    );
    assert_ne!(
        resolution.winner, "l3_claim:wrong-owner",
        "the stale architecture claim must never win: {resolution:?}"
    );
    assert_eq!(resolution.winner, anchor_id);
}
