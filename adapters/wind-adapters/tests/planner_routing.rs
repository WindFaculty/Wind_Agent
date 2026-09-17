//! P18 exit gate: the Context Planner routes the eight P14 acceptance cases
//! to the correct primary capability, using the real workspace index.
//!
//! The corpus is the P14 navigation manifest (`tests/architecture/ai_navigation.rs`):
//! eight prompts, each with the capability that owns the fix. The planner
//! never sees those expectations; it only sees the L3 model derived from the
//! indexed workspace (`ArchitectureFacts`). Routing is deterministic, so the
//! same facts always produce the same primary capability.

use std::path::Path;

use wind_adapters::intelligence::architecture::{architecture_facts, workspace_member_roots};
use wind_adapters::intelligence::index::WorkspaceIntelligence;
use wind_code_intelligence::CodeIntelligencePort;
use wind_context::planner::{analyze_task, ArchitectureModel, FlowKind, TaskRequest};

struct Case {
    id: &'static str,
    prompt: &'static str,
    primary: &'static str,
}

/// P14 acceptance corpus: 8 cases (`wind_agnet_v2.md` P14 §Test Case 1-4 plus
/// the contract cases); `code-intelligence-index` is P17's ninth case and is
/// covered by the intelligence suite.
const CASES: &[Case] = &[
    Case {
        id: "agent-no-terminate",
        prompt: "Agent không terminate sau khi đã có valid completion.",
        primary: "capabilities/agent",
    },
    Case {
        id: "reasoning-stream-timeout",
        prompt: "Reasoning stream vẫn hoạt động nhưng gateway timeout.",
        primary: "services/router",
    },
    Case {
        id: "provider-parser-bug",
        prompt: "Provider parser bug (response sai schema).",
        primary: "adapters",
    },
    Case {
        id: "session-recovery-bug",
        prompt: "Session recovery bug sau restart.",
        primary: "capabilities/agent/session",
    },
    Case {
        id: "protected-file-violation",
        prompt: "Tool gọi đúng nhưng protected file bị sửa.",
        primary: "capabilities/security",
    },
    Case {
        id: "wrong-context-history",
        prompt: "Sai context/history đưa vào model.",
        primary: "capabilities/intelligence/context",
    },
    Case {
        id: "cancelled-request-completed",
        prompt: "Cancelled request lại chuyển COMPLETED.",
        primary: "capabilities/agent",
    },
    Case {
        id: "duplicate-tool-calls",
        prompt: "Agent gọi lặp cùng một tool.",
        primary: "capabilities/agent",
    },
];

fn workspace_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("adapters live at <root>/adapters/wind-adapters")
        .to_path_buf()
}

#[test]
fn p14_cases_route_to_the_primary_capability() {
    let root = workspace_root();
    let service = WorkspaceIntelligence::open(&root).expect("open workspace index");
    let report = service.refresh().expect("refresh workspace index");
    println!(
        "[P18] indexed {} files ({} parsed) -> {} symbols, {} edges",
        report.scanned, report.parsed, report.symbols, report.edges
    );
    let index = service.index().expect("index snapshot");

    let members = workspace_member_roots(&root).expect("workspace members");
    assert!(
        members.len() >= 10,
        "workspace members must be discovered, found {members:?}"
    );
    let first = ArchitectureModel::derive(architecture_facts(&index, "wind-agent", &members));
    let second = ArchitectureModel::derive(architecture_facts(&index, "wind-agent", &members));

    let mut failures = Vec::new();
    for case in CASES {
        let analysis = analyze_task(&first, &TaskRequest::new(case.prompt));
        let ranked: Vec<(&str, f64)> = analysis
            .matches
            .iter()
            .take(3)
            .map(|matched| (matched.area.as_str(), matched.score))
            .collect();
        println!(
            "[P18] {}: \"{}\" -> {:?} (expected {})",
            case.id, case.prompt, ranked, case.primary
        );
        if analysis.primary_capability() != Some(case.primary) {
            failures.push(format!(
                "{}: routed to {:?}, expected {}",
                case.id,
                analysis.primary_capability(),
                case.primary
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "P18 primary capability routing failed ({} of {}):\n{}",
        failures.len(),
        CASES.len(),
        failures.join("\n")
    );

    // P18 exit gate: same facts -> same plan input (deterministic routing).
    for case in CASES {
        let first_routes = first.route(case.prompt);
        let second_routes = second.route(case.prompt);
        let first_rank: Vec<&str> = first_routes
            .iter()
            .map(|matched| matched.area.as_str())
            .collect();
        let second_rank: Vec<&str> = second_routes
            .iter()
            .map(|matched| matched.area.as_str())
            .collect();
        assert_eq!(
            first_rank, second_rank,
            "{}: routing order changed",
            case.id
        );
    }
    assert_eq!(first.capabilities(), second.capabilities());
    assert_eq!(first.flows(), second.flows());
    assert_eq!(first.invariants(), second.invariants());

    // P18.4: the derived model carries real architecture, not just routing.
    let agent = first
        .capability("capabilities/agent")
        .expect("capabilities/agent");
    assert!(
        agent.depends_on.contains(&"services/router".to_string()),
        "wind-agent depends on wind-model: {:?}",
        agent.depends_on
    );
    assert!(first.flows().iter().any(|flow| {
        flow.from == "capabilities/agent"
            && flow.to == "services/router"
            && flow.kind == FlowKind::DependsOn
    }));
    assert!(
        first
            .flows()
            .iter()
            .any(|flow| flow.kind == FlowKind::Calls),
        "cross-capability call flows must be derived from L2 edges; flows={:?}",
        first.flows()
    );
    assert!(
        first
            .entry_points()
            .iter()
            .any(|entry| entry.path == "capabilities/agent/wind-agent/src/lib.rs"),
        "crate entry points are part of the model"
    );
    assert!(
        !first.invariants().is_empty(),
        "ARCHITECTURE.md invariants are part of the model"
    );
}
