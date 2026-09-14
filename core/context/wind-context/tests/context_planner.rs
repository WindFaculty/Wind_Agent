//! P18 Context Planner acceptance.
//!
//! Exit gate:
//!
//! ```text
//! planner deterministic input:       same facts -> same plan
//! high-risk mutation:                L1 verification required
//! architecture conflicts:            L1/L2 wins
//! LLM L3 without evidence:           rejected
//! dynamic state mix (P18.7):         phase drives primary levels
//! ```
//!
//! The P14 primary-capability routing gate runs over the real workspace index
//! in `wind-adapters/tests/planner_routing.rs`.

use wind_context::planner::{
    analyze_task, build_plan, reconcile_claim, tokens, validate_inference, ArchitectureFacts,
    ArchitectureInference, ArchitectureModel, CapabilityFacts, ClaimStatus, FactDocument, FactFile,
    FactResponsibility, FactSymbol, PlanRequest, RiskLevel, ScopeLevel, TaskIntent, TaskRequest,
};
use wind_context::{
    AgentPhase, Authority, ContentHash, Evidence, EvidenceKind, EvidenceSet, EvidenceSource,
    Provenance,
};

fn file(path: &str) -> FactFile {
    FactFile {
        path: path.to_string(),
        content_hash: "e7f1".to_string(),
        test: false,
    }
}

fn symbol(name: &str, path: &str) -> FactSymbol {
    FactSymbol {
        name: name.to_string(),
        qualified_name: name.to_string(),
        path: path.to_string(),
        test: false,
    }
}

fn model_with_agent_capability() -> ArchitectureModel {
    let mut facts = ArchitectureFacts::new("ws");
    facts.capabilities.push(CapabilityFacts {
        package: "wind-agent".to_string(),
        area: "core/agent".to_string(),
        root: "core/agent/wind-agent".to_string(),
        dependencies: vec!["wind-model".to_string()],
        imports: Vec::new(),
        calls: Vec::new(),
        modules: vec![
            "core/agent/wind-agent/src/completion".to_string(),
            "core/agent/wind-agent/src/termination".to_string(),
        ],
        files: vec![
            file("core/agent/wind-agent/src/completion/classifier.rs"),
            file("core/agent/wind-agent/src/termination/termination_policy.rs"),
            file("core/agent/wind-agent/src/lib.rs"),
        ],
        symbols: vec![symbol(
            "try_complete",
            "core/agent/wind-agent/src/termination/termination_policy.rs",
        )],
        documents: vec![FactDocument {
            path: "core/agent/wind-agent/README.md".to_string(),
            headings: vec!["wind-agent".to_string()],
            responsibilities: vec![
                FactResponsibility {
                    label: "Completion decision".to_string(),
                    targets: vec!["core/agent/wind-agent/src/termination/termination_policy.rs"
                        .to_string()],
                },
                FactResponsibility {
                    label: "README guidance".to_string(),
                    targets: vec!["core/agent/wind-agent/README.md".to_string()],
                },
            ],
            invariants: vec![
                "The agent never decides a task complete from model text.".to_string()
            ],
        }],
        entry_points: vec!["core/agent/wind-agent/src/lib.rs".to_string()],
    });

    let mut session = CapabilityFacts {
        package: "wind-session".to_string(),
        area: "core/session".to_string(),
        root: "core/session/wind-session".to_string(),
        dependencies: vec!["wind-agent".to_string()],
        imports: Vec::new(),
        calls: Vec::new(),
        modules: vec!["core/session/wind-session/src/recovery".to_string()],
        files: vec![file(
            "core/session/wind-session/src/recovery/coordinator.rs",
        )],
        symbols: vec![symbol(
            "recover_interrupted",
            "core/session/wind-session/src/recovery/coordinator.rs",
        )],
        documents: vec![FactDocument {
            path: "core/session/wind-session/README.md".to_string(),
            headings: vec!["wind-session".to_string()],
            responsibilities: vec![FactResponsibility {
                label: "Startup recovery coordinator".to_string(),
                targets: vec!["core/session/wind-session/src/recovery/coordinator.rs".to_string()],
            }],
            invariants: Vec::new(),
        }],
        entry_points: Vec::new(),
    };
    session
        .files
        .push(file("core/session/wind-session/src/lib.rs"));
    facts.capabilities.push(session);

    ArchitectureModel::derive(facts)
}

#[test]
fn same_facts_produce_the_same_analysis_and_plan() {
    let first = model_with_agent_capability();
    let second = model_with_agent_capability();
    for prompt in [
        "fix completion decision",
        "refactor try_complete",
        "fix README guidance",
        "explain recovery coordinator",
    ] {
        let request = TaskRequest::new(prompt);
        let first_analysis = analyze_task(&first, &request);
        let second_analysis = analyze_task(&second, &request);
        assert_eq!(
            first_analysis, second_analysis,
            "analysis changed: {prompt}"
        );

        for phase in AgentPhase::ALL {
            let plan_request = PlanRequest {
                phase,
                failure: false,
                architectural_surprise: false,
            };
            assert_eq!(
                build_plan(&first_analysis, plan_request),
                build_plan(&second_analysis, plan_request),
                "plan changed: {prompt} / {phase}"
            );
        }
    }
}

#[test]
fn analysis_resolves_targets_and_derives_intent_scope_and_risk() {
    let model = model_with_agent_capability();
    let analysis = analyze_task(&model, &TaskRequest::new("fix completion decision"));
    assert_eq!(analysis.primary_capability(), Some("core/agent"));
    assert_eq!(analysis.intent, TaskIntent::Fix);
    assert!(
        analysis
            .targets
            .iter()
            .any(|target| target.value.ends_with("termination_policy.rs")),
        "responsibility target must resolve: {:?}",
        analysis.targets
    );
    assert!(
        analysis
            .unresolved_tokens
            .iter()
            .all(|token| token != "completion"),
        "completion is a known token"
    );
}

#[test]
fn high_risk_mutation_requires_targeted_l1_verification() {
    let model = model_with_agent_capability();
    let analysis = analyze_task(
        &model,
        &TaskRequest::new("fix the CAS race in the durable recovery coordinator"),
    );
    assert_eq!(analysis.primary_capability(), Some("core/session"));
    assert_eq!(analysis.risk.concurrency, RiskLevel::High);
    assert_eq!(analysis.risk.persistence, RiskLevel::High);
    assert!(analysis.risk.requires_l1_verification());
    assert_eq!(analysis.scope, ScopeLevel::File);

    let plan = build_plan(
        &analysis,
        PlanRequest {
            phase: AgentPhase::Repair,
            failure: false,
            architectural_surprise: false,
        },
    );
    assert!(
        !plan.verification.is_empty(),
        "high-risk mutation must demand L1 verification"
    );
    assert!(
        plan.verification
            .iter()
            .all(|need| need.mandatory && need.level == Authority::L1),
        "every verification need is mandatory L1: {:?}",
        plan.verification
    );
    assert!(
        plan.verification
            .iter()
            .any(|need| need.target.contains("coordinator.rs")),
        "verification is targeted at the changed file: {:?}",
        plan.verification
    );
}

#[test]
fn documentation_only_fix_is_low_risk_without_forced_verification() {
    let model = model_with_agent_capability();
    let analysis = analyze_task(&model, &TaskRequest::new("fix README guidance typo"));
    assert_eq!(analysis.intent, TaskIntent::Fix);
    assert_eq!(analysis.risk.severity(), RiskLevel::Low);
    let plan = build_plan(&analysis, PlanRequest::default());
    assert!(plan.verification.is_empty());
}

#[test]
fn l1_and_l2_facts_beat_conflicting_l3_claims() {
    let mut evidence = EvidenceSet::new();
    evidence.insert(Evidence::new(
        "ev_l3",
        EvidenceKind::Architecture,
        EvidenceSource::ArchitectureInference,
        Provenance::complete("ws", "core/agent", ContentHash::new("h3").unwrap()),
        "belongs to subsystem X",
    ));
    evidence.insert(Evidence::new(
        "ev_l1",
        EvidenceKind::Architecture,
        EvidenceSource::SourceAst,
        Provenance::complete("ws", "core/agent", ContentHash::new("h1").unwrap()),
        "belongs to subsystem Y",
    ));
    let resolution = reconcile_claim(&evidence, "ev_l3").expect("scoped claim");
    assert_eq!(resolution.status, ClaimStatus::Conflicted);
    assert_eq!(resolution.winner, "ev_l1");
    assert_eq!(resolution.overridden, vec!["ev_l3"]);
}

#[test]
fn llm_l3_without_evidence_is_rejected() {
    let empty = EvidenceSet::new();
    assert!(validate_inference(
        &ArchitectureInference {
            statement: "the agent owns the loop".to_string(),
            confidence: 0.9,
            evidence: Vec::new(),
        },
        &empty
    )
    .is_err());

    let mut evidence = EvidenceSet::new();
    evidence.insert(Evidence::new(
        "ev_l1",
        EvidenceKind::Architecture,
        EvidenceSource::SourceAst,
        Provenance::complete("ws", "core/agent", ContentHash::new("h1").unwrap()),
        "belongs to subsystem Y",
    ));
    let accepted = validate_inference(
        &ArchitectureInference {
            statement: "capability boundary confirmed".to_string(),
            confidence: 0.84,
            evidence: vec!["ev_l1".to_string()],
        },
        &evidence,
    )
    .expect("grounded inference");
    assert_eq!(accepted.confidence, 0.84);
}

#[test]
fn dynamic_state_mix_follows_the_phase_and_surprise() {
    let model = model_with_agent_capability();
    let analysis = analyze_task(&model, &TaskRequest::new("fix completion decision"));

    let understand = build_plan(
        &analysis,
        PlanRequest {
            phase: AgentPhase::Understand,
            ..PlanRequest::default()
        },
    );
    assert_eq!(
        understand
            .primary
            .iter()
            .map(|need| need.level)
            .collect::<Vec<_>>(),
        vec![Authority::L3, Authority::L2]
    );

    let implement = build_plan(
        &analysis,
        PlanRequest {
            phase: AgentPhase::Implement,
            ..PlanRequest::default()
        },
    );
    assert_eq!(implement.primary[0].level, Authority::L2);
    assert_eq!(implement.primary[1].level, Authority::L1);

    let repair = build_plan(
        &analysis,
        PlanRequest {
            phase: AgentPhase::Repair,
            failure: true,
            architectural_surprise: true,
        },
    );
    assert_eq!(
        repair.primary[0].level,
        Authority::L3,
        "surprise refreshes L3"
    );
    assert!(
        repair
            .primary
            .iter()
            .any(|need| need.reason.contains("failed")),
        "failure expands L2: {:?}",
        repair.primary
    );
    assert_eq!(repair.depth, analysis.scope.depth() + 1);
}

#[test]
fn tokenizer_keeps_vietnamese_words_for_intent() {
    assert!(tokens("sửa lỗi completion").contains(&"sửa".to_string()));
}
