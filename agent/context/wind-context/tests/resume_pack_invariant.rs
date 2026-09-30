//! P3.3's last clause: **a resumed turn must produce the same pack as the
//! turn it resumed.**
//!
//! Two facts meet here and are easy to conflate. The pack is rendered from
//! `active_files`, `changed_files`, active symbols, questions and hypotheses;
//! it is deliberately *not* rendered from `observations`, which carry the same
//! fields as the file-state table minus the content hash and would print that
//! table twice. The observation trail is also not durable across a snapshot.
//! So resume loses something real, and the pack is unaffected by it.
//!
//! Both halves are pinned below, because a test that only asserted pack
//! equality would still pass if resume lost every field the pack happens not
//! to render -- and that is exactly the failure this file exists to make
//! visible rather than to rediscover later.

use wind_context::{
    build_pack, render_pack, AgentPhase, ContentHash, EvidenceSet, Hypothesis, PackBudget,
    PackRequest, RuntimeObservation, SymbolRef, TaskScope, WorkingSet,
};

fn task() -> TaskScope {
    TaskScope::new("turn_1", "fix duplicate tool execution")
}

fn hash(value: &str) -> ContentHash {
    ContentHash::new(value).expect("non-empty hash")
}

/// A working set that has actually been used: a file edited, a file read, a
/// symbol pointed at, a question asked and not answered, a hash recorded.
/// Every one of those feeds a section the pack can render, so a pack built
/// from this set cannot be an empty one by accident.
fn worked_on() -> WorkingSet {
    let task = task();
    let mut set = WorkingSet::new(task.clone());
    for (path, detail, mutating) in [
        ("execution_loop.rs", "edited ok", true),
        ("response_commit.rs", "read ok", false),
    ] {
        set.apply_observation(
            &task,
            RuntimeObservation {
                path: Some(path.to_string()),
                detail: detail.to_string(),
                succeeded: true,
                mutating,
            },
        )
        .expect("fresh observation");
    }
    set.record_hash(&task, "execution_loop.rs", hash("abc123"))
        .expect("fresh hash");
    set.activate_symbol(
        &task,
        SymbolRef {
            name: "execute_turn".to_string(),
            path: Some("execution_loop.rs".to_string()),
        },
    )
    .expect("symbol");
    set.ask_question(&task, "is the ledger durable?")
        .expect("question");
    set.note_hypothesis(
        &task,
        Hypothesis {
            statement: "the retry path re-enters commit".to_string(),
            confidence: 0.4,
            evidence: vec!["e1".to_string()],
        },
    )
    .expect("hypothesis");
    set
}

fn pack_of(set: &WorkingSet) -> String {
    let evidence = EvidenceSet::new();
    let pack = build_pack(PackRequest {
        task: "fix duplicate tool execution".to_string(),
        phase: AgentPhase::Implement,
        scope: None,
        intent: None,
        risk_high: false,
        plan: None,
        architecture: None,
        evidence: &evidence,
        working_set: Some(set),
        budget: PackBudget::for_available(8_000),
    });
    render_pack(&pack)
}

/// The invariant P3.3 asked for. A resumed turn renders the pack it resumed
/// from, byte for byte -- which is what makes a resume invisible to the model.
#[test]
fn a_resumed_turn_renders_the_pack_it_resumed_from() {
    let before = worked_on();
    let after = WorkingSet::restore(before.snapshot()).expect("snapshot restores");

    // A pack-equal assertion alone would be satisfied by two empty packs, so
    // first prove the render path actually had something to render.
    let rendered = pack_of(&before);
    assert!(
        rendered.contains("execution_loop.rs"),
        "the pack must mention the edited file, or this test proves nothing: {rendered}"
    );
    assert!(
        !before.observations().is_empty(),
        "the set under test must carry an observation, else there is no trail \
         to lose and the second test below is vacuous"
    );

    // The equality below is only worth anything if the pack actually responds
    // to the working set. A different set must render differently, or
    // "resume changed nothing" would be true of any two packs at all.
    assert_ne!(
        rendered,
        pack_of(&WorkingSet::new(task())),
        "the pack ignores the working set entirely, so comparing two of them \
         proves nothing"
    );

    assert_eq!(
        rendered,
        pack_of(&after),
        "resume changed the pack content"
    );
}

/// The other half, and the reason the first test is not enough: resume keeps
/// the two file tables and drops the observation trail.
///
/// This asserts the behaviour as it stands so that the boundary is written
/// down. If the trail is ever made durable, **this assertion is the one to
/// flip** -- that is the point of naming it rather than leaving the loss
/// implicit in a comment.
#[test]
fn a_resume_keeps_the_file_tables_and_drops_the_observation_trail() {
    let before = worked_on();
    let after = WorkingSet::restore(before.snapshot()).expect("snapshot restores");

    assert!(
        !after.active_files().is_empty(),
        "active_files is durable state and must survive a resume"
    );
    assert!(
        !after.changed_files().is_empty(),
        "changed_files is durable state and must survive a resume"
    );
    assert!(
        after.active_symbols().len() == before.active_symbols().len()
            && after.unresolved_questions() == before.unresolved_questions()
            && after.hypotheses() == before.hypotheses(),
        "everything the pack renders from must survive a resume"
    );

    assert_eq!(
        before.observations().len(),
        2,
        "the fixture is expected to record two observations"
    );
    assert!(
        after.observations().is_empty(),
        "KNOWN GAP, not a desired property: resume drops the observation \
         trail (snapshot.rs treats observations as non-durable). If this ever \
         fails because they ARE restored, the trail became durable -- flip \
         this assertion to assert_eq!(after.observations().len(), 2) and note \
         it in docs/codex-adoption-plan.md P3.3."
    );
}
