//! P16 context evidence foundation acceptance.
//!
//! The exit gate for P16:
//!
//! ```text
//! tool call/result cannot be split
//! L3 evidence cannot override conflicting L1 evidence
//! stale hash marks evidence stale
//! unknown provenance cannot become authoritative
//! current user input cannot be removed
//! working set remains task-scoped
//! same evidence produces deterministic ordering
//! ```

use wind_context::{
    build_context, drop_oldest_units, units_from_history, AgentPhase, ContentHash,
    ContextBuildRequest, ContextError, ContextLimits, Evidence, EvidenceKind, EvidenceOutcome,
    EvidenceSet, EvidenceSource, HistoryMessage, InstructionScope, InstructionSet, Provenance,
    RuntimeObservation, TaskScope, TruncationStrategy, UnitError, WorkingSet, WorkingSetError,
};
use wind_model::domain::{ChatRole, ContentBlock};

fn hash(value: &str) -> ContentHash {
    ContentHash::new(value).expect("non-empty hash")
}

fn task(id: &str) -> TaskScope {
    TaskScope::new(id, "fix the bug")
}

fn code_evidence(
    id: &str,
    kind: EvidenceKind,
    source: EvidenceSource,
    path: &str,
    payload: &str,
    content_hash: &str,
) -> Evidence {
    Evidence::new(
        id,
        kind,
        source,
        Provenance::complete("workspace", path, hash(content_hash)),
        payload,
    )
}

fn evidence_ids<'a>(evidence: impl IntoIterator<Item = &'a Evidence>) -> Vec<&'a str> {
    evidence.into_iter().map(Evidence::id).collect()
}

fn base_request() -> ContextBuildRequest {
    let mut instructions = InstructionSet::new();
    instructions
        .push(InstructionScope::Product, "You are WindAgent.", None)
        .expect("non-empty instruction");
    ContextBuildRequest {
        task: None,
        agent_state: AgentPhase::Understand,
        instructions,
        history: Vec::new(),
        working_set: None,
        pack: None,
        evidence: EvidenceSet::new(),
        current_input: "Fix the bug".to_string(),
        limits: ContextLimits {
            context_limit: Some(2_000),
            reserved_output_tokens: 100,
            safety_reserve_tokens: 100,
            max_input_tokens: None,
        },
        strategy: TruncationStrategy::DropOldestHistory,
    }
}

fn user_message(text: &str) -> HistoryMessage {
    HistoryMessage {
        role: ChatRole::User,
        blocks: vec![ContentBlock::Text {
            text: text.to_string(),
        }],
    }
}

fn assistant_call(call_id: &str, tool_name: &str) -> HistoryMessage {
    HistoryMessage {
        role: ChatRole::Assistant,
        blocks: vec![ContentBlock::ToolCall {
            provider_call_id: Some(call_id.to_string()),
            tool_name: tool_name.to_string(),
            arguments: serde_json::json!({"path": "bug.rs"}),
        }],
    }
}

fn tool_result(call_id: &str, content: &str) -> HistoryMessage {
    HistoryMessage {
        role: ChatRole::Tool,
        blocks: vec![ContentBlock::ToolResult {
            tool_call_id: call_id.to_string(),
            content: content.to_string(),
        }],
    }
}

#[test]
fn tool_call_result_cannot_be_split() {
    let history = vec![
        assistant_call("call_1", "read_file"),
        tool_result("call_1", "fn main() {}"),
    ];
    let units = units_from_history(&history).expect("paired history");
    assert_eq!(units.len(), 1, "one call and its result are one unit");
    let exchange = units[0].tool_exchange().expect("a tool exchange");
    assert_eq!(exchange.call().tool_call_id, "call_1");
    assert_eq!(exchange.result().tool_call_id, "call_1");
    assert_eq!(exchange.result().content, "fn main() {}");

    assert_eq!(
        units_from_history(&history[..1]).unwrap_err(),
        UnitError::UnpairedToolCall {
            call_id: "call_1".to_string()
        },
        "a call alone is not a context unit"
    );
    assert_eq!(
        units_from_history(&history[1..]).unwrap_err(),
        UnitError::UnpairedToolResult {
            call_id: "call_1".to_string()
        },
        "a result alone is not a context unit"
    );

    let mut units = units_from_history(&history).unwrap();
    let dropped = drop_oldest_units(&mut units, 0, 0);
    assert_eq!(dropped, 1);
    assert!(
        units.is_empty(),
        "compaction drops the exchange as a whole, never a half"
    );
}

#[test]
fn l3_evidence_cannot_override_conflicting_l1() {
    let l1 = code_evidence(
        "ev_l1",
        EvidenceKind::Architecture,
        EvidenceSource::SourceAst,
        "core/agent",
        "belongs to subsystem Y",
        "h1",
    );
    let l3 = code_evidence(
        "ev_l3",
        EvidenceKind::Architecture,
        EvidenceSource::ArchitectureInference,
        "core/agent",
        "belongs to subsystem X",
        "h2",
    );

    for order in [[l3.clone(), l1.clone()], [l1.clone(), l3.clone()]] {
        let mut set = EvidenceSet::new();
        for evidence in order {
            set.insert(evidence);
        }
        assert_eq!(
            evidence_ids(set.authoritative()),
            vec!["ev_l1"],
            "the L1 unit wins regardless of insertion order"
        );
        let mut request = base_request();
        request.evidence = set;
        let built = build_context(request).expect("context builds");
        assert_eq!(
            evidence_ids(&built.authoritative_evidence),
            vec!["ev_l1"],
            "build_context never promotes the overridden L3 unit"
        );
    }
}

#[test]
fn stale_hash_marks_evidence_stale() {
    let evidence = code_evidence(
        "ev_l1",
        EvidenceKind::Symbol,
        EvidenceSource::SourceAst,
        "src/lib.rs",
        "fn try_complete",
        "hash_before",
    );
    assert!(evidence.freshness().is_fresh());
    assert!(evidence.is_authoritative());

    let unchanged = evidence.revalidate(&hash("hash_before"));
    assert!(unchanged.freshness().is_fresh());

    let stale = evidence.revalidate(&hash("hash_after"));
    assert!(stale.freshness().is_stale());
    assert!(!stale.is_authoritative(), "stale evidence is not authority");

    let mut set = EvidenceSet::new();
    set.insert(stale);
    assert!(set.authoritative().is_empty());
}

#[test]
fn unknown_provenance_cannot_become_authoritative() {
    let inference = Evidence::new(
        "ev_inference",
        EvidenceKind::Architecture,
        EvidenceSource::LlmInference,
        Provenance::unknown(),
        "the agent owns the loop",
    );
    assert!(!inference.is_authoritative());

    let mut set = EvidenceSet::new();
    assert_eq!(set.insert(inference), EvidenceOutcome::Unscoped);
    assert!(set.authoritative().is_empty());

    let mut request = base_request();
    request.evidence = set;
    let built = build_context(request).expect("context builds");
    assert!(built.authoritative_evidence.is_empty());
}

#[test]
fn current_user_input_cannot_be_removed() {
    let history = vec![
        user_message(&"a".repeat(400)),
        user_message(&"b".repeat(400)),
    ];

    // History is droppable; the input is not. It stays the last message.
    let mut request = base_request();
    request.history = history.clone();
    request.current_input = "the current request".to_string();
    request.limits = ContextLimits {
        context_limit: Some(80),
        reserved_output_tokens: 10,
        safety_reserve_tokens: 10,
        max_input_tokens: None,
    };
    let built = build_context(request).expect("history can be dropped");
    assert_eq!(built.dropped_history, 2, "all droppable history is gone");
    assert_eq!(
        built.messages.last().expect("input message").role,
        ChatRole::User
    );
    match &built.messages.last().unwrap().blocks[0] {
        ContentBlock::Text { text } => assert_eq!(text, "the current request"),
        other => panic!("the input must remain text, got {other:?}"),
    }

    // An input that cannot fit fails the build instead of being truncated.
    let mut request = base_request();
    request.history = history;
    request.current_input = "x".repeat(400);
    request.limits = ContextLimits {
        context_limit: Some(20),
        reserved_output_tokens: 10,
        safety_reserve_tokens: 5,
        max_input_tokens: None,
    };
    assert!(matches!(
        build_context(request).unwrap_err(),
        ContextError::BudgetExceeded { .. }
    ));
}

#[test]
fn working_set_remains_task_scoped() {
    let owner = task("turn_1");
    let mut working_set = WorkingSet::new(owner.clone());

    let error = working_set
        .apply_observation(
            &task("turn_2"),
            RuntimeObservation {
                path: Some("bug.rs".to_string()),
                detail: "edited ok".to_string(),
                succeeded: true,
                mutating: true,
            },
        )
        .unwrap_err();
    assert_eq!(
        error,
        WorkingSetError::ForeignTask {
            expected: "turn_1".to_string(),
            found: "turn_2".to_string(),
        }
    );
    assert!(working_set.observations().is_empty());
    assert_eq!(working_set.effect_revision(), 0);

    working_set
        .apply_observation(
            &owner,
            RuntimeObservation {
                path: Some("bug.rs".to_string()),
                detail: "edited ok".to_string(),
                succeeded: true,
                mutating: true,
            },
        )
        .expect("the owning task may contribute");
    assert_eq!(working_set.effect_revision(), 1);
    assert_eq!(working_set.changed_files().len(), 1);

    // A request never mixes tasks: the builder rejects a foreign working set.
    let mut request = base_request();
    request.task = Some(owner);
    request.working_set = Some(WorkingSet::new(task("turn_3")));
    assert!(matches!(
        build_context(request).unwrap_err(),
        ContextError::TaskScopeMismatch { .. }
    ));
}

#[test]
fn same_evidence_produces_deterministic_ordering() {
    let l1 = code_evidence(
        "ev_a",
        EvidenceKind::File,
        EvidenceSource::SourceAst,
        "a.rs",
        "exists",
        "h1",
    );
    let l2 = code_evidence(
        "ev_c",
        EvidenceKind::Relation,
        EvidenceSource::StaticRelation,
        "b.rs",
        "imports a",
        "h2",
    );
    let l3 = code_evidence(
        "ev_b",
        EvidenceKind::Architecture,
        EvidenceSource::ArchitectureInference,
        "c.rs",
        "belongs to the agent",
        "h3",
    );

    let mut first = EvidenceSet::new();
    first.insert(l1.clone());
    first.insert(l2.clone());
    first.insert(l3.clone());
    let mut second = EvidenceSet::new();
    second.insert(l3);
    second.insert(l1);
    second.insert(l2);

    assert_eq!(
        evidence_ids(first.ordered()),
        evidence_ids(second.ordered())
    );
    assert_eq!(
        evidence_ids(first.authoritative()),
        evidence_ids(second.authoritative())
    );
    assert_eq!(
        evidence_ids(first.authoritative()),
        vec!["ev_a", "ev_c", "ev_b"],
        "L1, then L2, then L3"
    );

    let mut first_request = base_request();
    first_request.evidence = first;
    let mut second_request = base_request();
    second_request.evidence = second;
    assert_eq!(
        build_context(first_request).expect("first build"),
        build_context(second_request).expect("second build"),
        "the same facts build the same context"
    );
}
