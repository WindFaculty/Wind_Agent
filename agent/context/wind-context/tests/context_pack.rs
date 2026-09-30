//! P19 Context Pack + durable working set acceptance (exit gate).
//!
//! ```text
//! wrong-context acceptance           100%
//! tool call/result pairing           100%
//! stale evidence in ContextPack      0
//! minimum sufficient context         section budgets hold
//! duplicate context evidence         < 5%
//! P14 locality target                primary files <= 6 without a plan
//! restart revalidation               stale working-set entries invalidated
//! ```

use wind_context::{
    build_context, build_pack, compact_candidates, compact_units, estimate_tokens, render_pack,
    units_from_history, AgentPhase, CandidateSubject, ContentHash, ContextBuildRequest,
    ContextLimits, Evidence, EvidenceKind, EvidenceSet, EvidenceSource, FileState, HistoryMessage,
    Hypothesis, InstructionScope, InstructionSet, PackBudget, PackCandidate, PackEntry,
    PackRequest, PackSectionKind, Provenance, RuntimeObservation, TaskScope, TruncationStrategy,
    UnitError, VerificationObservation, WorkingSet, WorkingSetInvalidation,
};
use wind_model::domain::{ChatRole, ContentBlock};

fn hash(value: &str) -> ContentHash {
    ContentHash::new(value).expect("non-empty hash")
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

fn task() -> TaskScope {
    TaskScope::new("turn_1", "fix duplicate tool execution")
}

fn working_set() -> WorkingSet {
    let task = task();
    let mut working_set = WorkingSet::new(task.clone());
    working_set
        .apply_observation(
            &task,
            RuntimeObservation {
                path: Some("execution_loop.rs".to_string()),
                detail: "edited ok".to_string(),
                succeeded: true,
                mutating: true,
            },
        )
        .expect("fresh observation");
    working_set
        .apply_verification(
            &task,
            VerificationObservation {
                verification_id: "ver_p15_duplicate".to_string(),
                passed: false,
                detail: "duplicate acceptance failed".to_string(),
            },
        )
        .expect("fresh verification");
    working_set
        .ask_question(&task, "which path does the duplicate take?")
        .expect("fresh question");
    working_set
        .note_hypothesis(
            &task,
            Hypothesis {
                statement: "the retry path re-executes".to_string(),
                confidence: 0.6,
                evidence: vec!["ev_edge_17".to_string()],
            },
        )
        .expect("fresh hypothesis");
    working_set
        .activate_symbol(
            &task,
            wind_context::SymbolRef {
                name: "CodingLoop::try_complete".to_string(),
                path: Some("execution_loop.rs".to_string()),
            },
        )
        .expect("fresh symbol");
    working_set
}

fn pack_of(
    evidence: &EvidenceSet,
    working_set: Option<&WorkingSet>,
    available: u64,
) -> wind_context::ContextPack {
    build_pack(PackRequest {
        task: "fix duplicate tool execution".to_string(),
        phase: AgentPhase::Implement,
        scope: None,
        intent: None,
        risk_high: false,
        plan: None,
        architecture: None,
        evidence,
        working_set,
        budget: PackBudget::for_available(available),
    })
}

fn base_request(pack: Option<wind_context::ContextPack>) -> ContextBuildRequest {
    let mut instructions = InstructionSet::new();
    instructions
        .push(InstructionScope::Product, "You are WindAgent.", None)
        .expect("non-empty instruction");
    ContextBuildRequest {
        task: Some(task()),
        agent_state: AgentPhase::Implement,
        instructions,
        history: Vec::new(),
        working_set: Some(working_set()),
        evidence: EvidenceSet::new(),
        pack,
        current_input: "Fix the duplicate tool execution".to_string(),
        limits: ContextLimits {
            context_limit: Some(2_000),
            reserved_output_tokens: 100,
            safety_reserve_tokens: 100,
            max_input_tokens: None,
        },
        strategy: TruncationStrategy::DropOldestHistory,
    }
}

#[test]
fn wrong_context_never_enters_the_pack() {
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
    let stale = code_evidence(
        "ev_stale",
        EvidenceKind::File,
        EvidenceSource::SourceAst,
        "stale.rs",
        "stale payload",
        "before",
    )
    .revalidate(&hash("after"));
    let unknown = Evidence::new(
        "ev_unknown",
        EvidenceKind::Architecture,
        EvidenceSource::LlmInference,
        Provenance::unknown(),
        "unsupported speculation",
    );

    let mut evidence = EvidenceSet::new();
    for unit in [unknown, stale, l3, l1] {
        evidence.insert(unit);
    }
    let pack = pack_of(&evidence, Some(&working_set()), 4_000);
    let rendered = render_pack(&pack);

    assert!(rendered.contains("belongs to subsystem Y"), "L1 wins");
    assert!(
        !rendered.contains("subsystem X"),
        "conflicting L3 is dropped"
    );
    assert!(
        !rendered.contains("stale payload"),
        "stale evidence is dropped"
    );
    assert!(
        !rendered.contains("unsupported speculation"),
        "unknown provenance is dropped"
    );
    assert!(pack.dropped_entries() == 0);
}

#[test]
fn pack_is_deterministic_for_the_same_facts() {
    let units = [
        code_evidence(
            "ev_a",
            EvidenceKind::File,
            EvidenceSource::SourceAst,
            "a.rs",
            "fn a",
            "h1",
        ),
        code_evidence(
            "ev_b",
            EvidenceKind::Relation,
            EvidenceSource::StaticRelation,
            "b.rs",
            "b -> a",
            "h2",
        ),
        code_evidence(
            "ev_c",
            EvidenceKind::Documentation,
            EvidenceSource::SourceAst,
            "README.md",
            "routing row",
            "h3",
        ),
    ];
    let mut first = EvidenceSet::new();
    for unit in units.iter().cloned() {
        first.insert(unit);
    }
    let mut second = EvidenceSet::new();
    for unit in units.iter().rev().cloned() {
        second.insert(unit);
    }
    let first = pack_of(&first, Some(&working_set()), 4_000);
    let second = pack_of(&second, Some(&working_set()), 4_000);
    assert_eq!(first, second, "insertion order never changes the pack");
    assert_eq!(render_pack(&first), render_pack(&second));
}

#[test]
fn minimum_sufficient_context_respects_the_section_budget() {
    let mut evidence = EvidenceSet::new();
    for index in 0..40 {
        evidence.insert(code_evidence(
            &format!("ev_{index}"),
            EvidenceKind::File,
            EvidenceSource::SourceAst,
            &format!("src/file_{index}.rs"),
            &format!("file {index} exists"),
            &format!("h{index}"),
        ));
    }
    let budget = PackBudget::for_available(100);
    let pack = pack_of(&evidence, None, 100);
    let primary = pack
        .section(PackSectionKind::Primary)
        .expect("primary section");
    assert!(
        primary.token_estimate() <= budget.source,
        "the source section never exceeds its own share"
    );
    assert!(
        pack.dropped_entries() > 0,
        "the selector drops what does not fit"
    );
}

#[test]
fn source_budget_is_not_eaten_by_history() {
    let mut evidence = EvidenceSet::new();
    evidence.insert(code_evidence(
        "ev_l1",
        EvidenceKind::File,
        EvidenceSource::SourceAst,
        "execution_loop.rs",
        "CodingLoop::try_complete decides completion",
        "h1",
    ));
    let pack = pack_of(&evidence, Some(&working_set()), 2_000);
    let mut request = base_request(Some(pack));
    request.history = (0..20)
        .map(|index| HistoryMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: format!("old turn {index} {}", "x".repeat(400)),
            }],
        })
        .collect();
    let built = build_context(request).expect("history is droppable");
    assert!(built.dropped_history > 0, "old history is sacrificed first");
    assert!(built.pack_tokens > 0);
    match &built.messages[0].blocks[0] {
        ContentBlock::Text { text } => {
            assert!(text.contains("execution_loop.rs"));
            assert!(text.contains("CodingLoop::try_complete decides completion"));
        }
        other => panic!("the system message must stay text: {other:?}"),
    }
    assert_eq!(
        built
            .messages
            .last()
            .and_then(|message| message.blocks.first()),
        Some(&ContentBlock::Text {
            text: "Fix the duplicate tool execution".to_string()
        })
    );
}

#[test]
fn history_never_exceeds_its_declared_share() {
    let mut evidence = EvidenceSet::new();
    evidence.insert(code_evidence(
        "ev_l1",
        EvidenceKind::File,
        EvidenceSource::SourceAst,
        "execution_loop.rs",
        "CodingLoop::try_complete decides completion",
        "h1",
    ));
    let pack = pack_of(&evidence, Some(&working_set()), 2_000);
    let history_share = pack.budget().history_cap();
    let mut request = base_request(Some(pack));
    request.history = (0..20)
        .map(|index| HistoryMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: format!("old turn {index} {}", "x".repeat(400)),
            }],
        })
        .collect();
    let built = build_context(request).expect("history is droppable");

    let system = match &built.messages[0].blocks[0] {
        ContentBlock::Text { text } => text.clone(),
        other => panic!("the system message must stay text: {other:?}"),
    };
    let fixed = estimate_tokens(&system) + estimate_tokens("Fix the duplicate tool execution");
    let history_tokens = built.estimated_input_tokens.saturating_sub(fixed);
    assert!(
        history_tokens <= history_share,
        "history kept {history_tokens} tokens but its declared share is {history_share}"
    );
}

#[test]
fn working_set_state_and_hypotheses_are_preserved() {
    let evidence = EvidenceSet::new();
    let working_set = working_set();
    let pack = pack_of(&evidence, Some(&working_set), 400);
    let rendered = render_pack(&pack);
    assert!(rendered.contains("execution_loop.rs: edited ok"));
    assert!(rendered.contains("ver_p15_duplicate"));
    assert!(rendered.contains("which path does the duplicate take?"));
    assert!(rendered.contains("hypothesis=true confidence=0.60 evidence=[ev_edge_17]"));
    assert!(rendered.contains("CodingLoop::try_complete"));

    // Mandatory working-set lines survive even a zero budget.
    let starved = pack_of(&evidence, Some(&working_set), 0);
    let starved = render_pack(&starved);
    assert!(starved.contains("ver_p15_duplicate"));
    assert!(starved.contains("hypothesis=true"));
}

#[test]
fn duplicate_context_evidence_stays_below_five_percent() {
    let subject = CandidateSubject::new(
        "fn try_complete()",
        Some("execution_loop.rs".to_string()),
        None,
    );
    let entry = PackEntry::new("fn try_complete()");
    let distinct = CandidateSubject::new(
        "fn dispatch()",
        Some("duplicate_calls.rs".to_string()),
        None,
    );
    let candidates = vec![
        PackCandidate::new(PackSectionKind::Primary, entry.clone(), subject.clone())
            .with_identity("ev_1")
            .scored(3.0),
        PackCandidate::new(PackSectionKind::Primary, entry.clone(), subject.clone())
            .with_identity("ev_1")
            .scored(1.0),
        PackCandidate::new(PackSectionKind::Primary, entry.clone(), subject.clone())
            .with_identity("ev_2")
            .scored(2.0),
        PackCandidate::new(PackSectionKind::Primary, entry, distinct)
            .with_identity("ev_3")
            .scored(2.5),
    ];
    let compacted = compact_candidates(candidates);
    assert_eq!(compacted.len(), 2, "one per distinct subject survives");
    assert!(compacted
        .iter()
        .any(|candidate| candidate.identity.as_deref() == Some("ev_1")));
    assert!(compacted
        .iter()
        .any(|candidate| candidate.identity.as_deref() == Some("ev_3")));

    let pack = pack_of(&EvidenceSet::new(), Some(&working_set()), 4_000);
    let mut total = 0usize;
    let mut duplicates = 0usize;
    let mut seen = std::collections::BTreeSet::new();
    for section in pack.sections() {
        if section.kind == PackSectionKind::Evidence {
            continue;
        }
        for entry in &section.entries {
            total += 1;
            if !seen.insert((section.kind, entry.text.clone())) {
                duplicates += 1;
            }
        }
    }
    let ratio = duplicates as f64 / total.max(1) as f64;
    assert!(
        ratio < 0.05,
        "duplicate context evidence ratio {ratio} must stay under 5%"
    );
}

#[test]
fn a_huge_working_set_cannot_overflow_its_section_budget() {
    let task = task();
    let mut working_set = WorkingSet::new(task.clone());
    for index in 0..50 {
        working_set
            .apply_observation(
                &task,
                RuntimeObservation {
                    path: Some(format!("src/file_{index}.rs")),
                    detail: format!("edited ok {}", "d".repeat(200)),
                    succeeded: true,
                    mutating: true,
                },
            )
            .expect("fresh observation");
    }
    let budget = PackBudget::for_available(2_000);
    let pack = pack_of(&EvidenceSet::new(), Some(&working_set), 2_000);
    let changed = pack
        .section(PackSectionKind::ChangedState)
        .expect("the changed state section");
    let cap = budget.mandatory_cap(PackSectionKind::ChangedState);
    assert!(
        changed.token_estimate() <= cap,
        "50 changed files occupy {} tokens against a mandatory quota of {cap}",
        changed.token_estimate()
    );
    assert!(
        pack.dropped_entries() > 0,
        "the lines the quota left out are reported, not silently lost"
    );
}

#[test]
fn tool_call_result_pairing_survives_compaction() {
    let history = vec![
        HistoryMessage {
            role: ChatRole::Assistant,
            blocks: vec![ContentBlock::ToolCall {
                provider_call_id: Some("call_1".to_string()),
                tool_name: "read_file".to_string(),
                arguments: serde_json::json!({"path": "bug.rs"}),
            }],
        },
        HistoryMessage {
            role: ChatRole::Tool,
            blocks: vec![ContentBlock::ToolResult {
                tool_call_id: "call_1".to_string(),
                content: "fn main()".to_string(),
            }],
        },
        HistoryMessage {
            role: ChatRole::Assistant,
            blocks: vec![ContentBlock::ToolCall {
                provider_call_id: Some("call_2".to_string()),
                tool_name: "read_file".to_string(),
                arguments: serde_json::json!({"path": "bug.rs"}),
            }],
        },
        HistoryMessage {
            role: ChatRole::Tool,
            blocks: vec![ContentBlock::ToolResult {
                tool_call_id: "call_2".to_string(),
                content: "fn main()".to_string(),
            }],
        },
    ];
    let units = units_from_history(&history).expect("paired history");
    let compacted = compact_units(units);
    assert_eq!(
        compacted.len(),
        1,
        "the identical repeated exchange collapses"
    );
    let messages = compacted[0].to_messages();
    assert_eq!(messages.len(), 2, "a call is never split from its result");
    assert_eq!(messages[0].role, ChatRole::Assistant);
    assert_eq!(messages[1].role, ChatRole::Tool);

    assert_eq!(
        units_from_history(&history[..1]).unwrap_err(),
        UnitError::UnpairedToolCall {
            call_id: "call_1".to_string()
        }
    );
}

#[test]
fn locality_target_holds_without_a_plan() {
    let mut evidence = EvidenceSet::new();
    for index in 0..10 {
        evidence.insert(code_evidence(
            &format!("ev_{index}"),
            EvidenceKind::File,
            EvidenceSource::SourceAst,
            &format!("src/file_{index}.rs"),
            &format!("file {index}"),
            &format!("h{index}"),
        ));
    }
    let pack = pack_of(&evidence, None, 10_000);
    let primary = pack
        .section(PackSectionKind::Primary)
        .map(|section| section.entries.len())
        .unwrap_or(0);
    assert!(
        primary <= 6,
        "the P14 locality baseline caps primary files at 6, got {primary}"
    );
}

#[test]
fn restart_revalidation_invalidates_stale_working_set_entries() {
    let mut working_set = working_set();
    let owner = working_set.task().clone();
    working_set
        .record_hash(&owner, "execution_loop.rs", hash("before"))
        .expect("observed file");
    let snapshot = working_set.snapshot();

    let mut restored = WorkingSet::restore(snapshot).expect("restorable");
    let owner = restored.task().clone();
    let invalidation: WorkingSetInvalidation = restored
        .revalidate(&owner, &mut |path| match path {
            "execution_loop.rs" => Some(hash("after")),
            _ => None,
        })
        .expect("same task");
    assert_eq!(invalidation.stale_files, vec!["execution_loop.rs"]);
    assert!(
        restored.changed_files().is_empty(),
        "a file that moved while suspended is never current state"
    );
    assert_eq!(
        restored.unresolved_questions(),
        working_set.unresolved_questions(),
        "questions survive revalidation"
    );
    assert_eq!(restored.failed_verifications().len(), 1);
}

#[test]
fn stale_evidence_can_never_be_packed_after_revalidation() {
    let evidence = code_evidence(
        "ev_l1",
        EvidenceKind::File,
        EvidenceSource::SourceAst,
        "execution_loop.rs",
        "fn try_complete()",
        "before",
    );
    let mut set = EvidenceSet::new();
    set.insert(evidence.revalidate(&hash("after")));
    let pack = pack_of(&set, None, 4_000);
    assert!(
        pack.section(PackSectionKind::Primary).is_none()
            && pack.section(PackSectionKind::Evidence).is_none(),
        "only the task line remains"
    );
    assert!(!render_pack(&pack).contains("try_complete"));
}

#[test]
fn file_state_stays_wire_stable_for_persistence() {
    let state = FileState::observed("a.rs", "read ok", false).with_hash(Some(hash("h1")));
    let json = serde_json::to_string(&state).expect("serializable");
    assert!(json.contains("\"path\":\"a.rs\""));
    assert!(json.contains("\"hash\":\"h1\""));
    let round_tripped: FileState = serde_json::from_str(&json).expect("deserializable");
    assert_eq!(round_tripped, state);
}

/// A working set holding one file the run read and one it wrote.
fn read_and_written_working_set() -> WorkingSet {
    let task = task();
    let mut working_set = WorkingSet::new(task.clone());
    working_set
        .apply_observation(
            &task,
            RuntimeObservation {
                path: Some("src/dispatch.rs".to_string()),
                detail: "read ok".to_string(),
                succeeded: true,
                // The read half: no mutation, so this is context and not a
                // change. Before P3.3 it reached no section at all.
                mutating: false,
            },
        )
        .expect("fresh observation");
    working_set
        .apply_observation(
            &task,
            RuntimeObservation {
                path: Some("src/duplicate.rs".to_string()),
                detail: "edited ok".to_string(),
                succeeded: true,
                mutating: true,
            },
        )
        .expect("fresh observation");
    working_set
        .record_hash(&task, "src/dispatch.rs", hash("h-read"))
        .expect("the file was observed");
    working_set
}

/// P3.3: a file the run *read* reaches the pack.
///
/// This is the capability. The pack used to read `changed_files()` alone, so a
/// `read_file` left no trace in the next step's context — the model read four
/// files and the pack it was handed on the next step did not say which.
#[test]
fn a_file_the_run_only_read_still_reaches_the_pack() {
    let pack = pack_of(
        &EvidenceSet::new(),
        Some(&read_and_written_working_set()),
        4_000,
    );
    let in_play = pack
        .section(PackSectionKind::ActiveFiles)
        .expect("the read half of the working set is packed");
    assert!(
        in_play
            .entries
            .iter()
            .any(|entry| entry.text.contains("src/dispatch.rs: read ok")),
        "the read file is missing from the pack: {:?}",
        in_play.entries
    );
    assert!(
        in_play
            .entries
            .iter()
            .any(|entry| entry.text.contains("hash h-read")),
        "the content hash rides along, which is the one field `observations` drops"
    );
}

/// A file the run *wrote* says so, in the section that claims changes — and
/// says it exactly once. Reading `active_files` and keeping the old
/// `changed_files` loop would render it twice; calling the read half "changed
/// state" would render a lie.
#[test]
fn a_changed_file_is_reported_once_and_only_as_changed() {
    let pack = pack_of(
        &EvidenceSet::new(),
        Some(&read_and_written_working_set()),
        4_000,
    );
    let changed = pack
        .section(PackSectionKind::ChangedState)
        .expect("the write half of the working set is packed");
    assert_eq!(
        changed.entries.len(),
        1,
        "exactly one file mutated, so the changed section carries exactly one line"
    );
    assert!(changed.entries[0]
        .text
        .contains("src/duplicate.rs: edited ok"));

    let in_play = pack
        .section(PackSectionKind::ActiveFiles)
        .expect("the read half is packed");
    assert!(
        !in_play
            .entries
            .iter()
            .any(|entry| entry.text.contains("src/duplicate.rs")),
        "a mutated file must not also appear as merely 'in play'"
    );

    let rendered = render_pack(&pack);
    assert_eq!(
        rendered.matches("src/duplicate.rs").count(),
        1,
        "a mutated file is rendered once across the whole pack, not once per section"
    );
}

/// T.13: `observations` is the same table as `active_files` with the content
/// hash dropped, so packing both would render it twice for less. This fails if
/// anyone wires the observation list into the pack.
#[test]
fn the_working_set_is_not_rendered_twice_through_observations() {
    let working_set = read_and_written_working_set();
    assert!(
        !working_set.observations().is_empty(),
        "the fixture must carry observations, or this proves nothing"
    );
    let pack = pack_of(&EvidenceSet::new(), Some(&working_set), 4_000);
    let rendered = render_pack(&pack);
    assert_eq!(
        rendered.matches("src/dispatch.rs: read ok").count(),
        1,
        "the read file reaches the pack through `active_files` alone"
    );
    assert_eq!(
        rendered.matches("src/duplicate.rs: edited ok").count(),
        1,
        "`observations` is a lossy copy of the same two files and adds nothing"
    );
}

/// The read half draws on the working-set share like every other working-set
/// section, so a run that reads many files cannot grow the pack past the split.
#[test]
fn a_working_set_of_reads_only_cannot_overflow_its_section_budget() {
    let task = task();
    let mut working_set = WorkingSet::new(task.clone());
    for index in 0..50 {
        working_set
            .apply_observation(
                &task,
                RuntimeObservation {
                    path: Some(format!("src/read_{index}.rs")),
                    detail: format!("read ok {}", "d".repeat(200)),
                    succeeded: true,
                    mutating: false,
                },
            )
            .expect("fresh observation");
    }
    let budget = PackBudget::for_available(2_000);
    let pack = pack_of(&EvidenceSet::new(), Some(&working_set), 2_000);
    let in_play = pack
        .section(PackSectionKind::ActiveFiles)
        .expect("50 read files are packed");
    let cap = budget.section_cap(PackSectionKind::ActiveFiles);
    assert!(
        in_play.token_estimate() <= cap,
        "50 read files occupy {} tokens against a share of {cap}",
        in_play.token_estimate()
    );
    assert!(
        pack.dropped_entries() > 0,
        "the lines the quota left out are reported, not silently lost"
    );
    assert!(
        pack.section(PackSectionKind::ChangedState).is_none(),
        "a run that only read has changed nothing, and says so by omission"
    );
}

/// P3.3: reading a file back after editing it does not erase the edit.
///
/// This is the case the other P3.3 tests cannot reach, because they observe
/// two *disjoint* paths. Here the same path is written and then read, which is
/// the ordinary "did my edit land?" step. `apply_observation` upserts into
/// `active_files` on every observation but into `changed_files` only for a
/// mutating one (`working_set/mod.rs:237-240`), so the read leaves the two
/// lists disagreeing: `active_files` says the file is no longer mutating,
/// `changed_files` still holds the write. A pack that split `active_files` on
/// its own `mutating` flag would report the run as having changed nothing, and
/// the line that replaced the change is droppable, so a starved pack would
/// lose the fact entirely.
#[test]
fn reading_a_file_back_does_not_erase_the_edit_that_produced_it() {
    let task = task();
    let mut working_set = WorkingSet::new(task.clone());
    for (detail, mutating) in [("edited ok", true), ("read ok", false)] {
        working_set
            .apply_observation(
                &task,
                RuntimeObservation {
                    path: Some("src/edited.rs".to_string()),
                    detail: detail.to_string(),
                    succeeded: true,
                    mutating,
                },
            )
            .expect("fresh observation");
    }

    // The disagreement the pack has to survive, asserted before the pack sees
    // it — otherwise a fix to the ingress would quietly make this test pass
    // for the wrong reason.
    let active = working_set.active_files();
    assert!(
        !active[0].mutating,
        "the last observation of a path is the one `active_files` keeps"
    );
    assert_eq!(
        working_set.changed_files().len(),
        1,
        "`changed_files` still holds the write the read did not erase"
    );

    let pack = pack_of(&EvidenceSet::new(), Some(&working_set), 4_000);
    let changed = pack
        .section(PackSectionKind::ChangedState)
        .expect("the edit is still reported after the read");
    assert!(
        changed
            .entries
            .iter()
            .any(|entry| entry.text.contains("edited ok")),
        "the change half must keep the write, not the read that followed it: {:?}",
        changed.entries
    );
    assert!(
        pack.section(PackSectionKind::ActiveFiles).is_none(),
        "a path the run edited is not also filed as merely read"
    );
}
