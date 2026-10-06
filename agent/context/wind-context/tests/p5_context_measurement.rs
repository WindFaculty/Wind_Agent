//! P5 measurement instrumentation acceptance.
//!
//! The point of these tests is the discipline, not the arithmetic: every rate
//! must carry its denominator, an empty denominator must read as UNKNOWN
//! rather than `0.0`, a **missing** fact must read as UNKNOWN rather than as
//! the opposite fact (no captured hash is not "the content did not move"), an
//! **unattributable** fact must also read as UNKNOWN rather than as a guess (a
//! rejected write is not proof the file stayed as it was — it may still have
//! applied), and the metrics must move only when the read model they read
//! moves.

use wind_context::{
    build_pack, AgentPhase, AttributionUnavailable, ContentHash, ContextMeasurement, ContextPack,
    DuplicateReads, Evidence, EvidenceKind, EvidenceSet, EvidenceSource, FreshnessCoverage,
    MutationRefresh, PackBudget, PackChurn, PackRequest, Provenance, Rate, RuntimeObservation,
    TaskScope, UsefulContextRatio, WorkingSet, WorkingSetChurn,
};

fn hash(value: &str) -> ContentHash {
    ContentHash::new(value).expect("non-empty hash")
}

fn test_task() -> TaskScope {
    TaskScope::new("turn_1", "fix duplicate tool execution")
}

fn read(path: &str) -> RuntimeObservation {
    RuntimeObservation {
        path: Some(path.to_string()),
        detail: "read ok".to_string(),
        succeeded: true,
        mutating: false,
    }
}

fn write(path: &str) -> RuntimeObservation {
    RuntimeObservation {
        path: Some(path.to_string()),
        detail: "edited ok".to_string(),
        succeeded: true,
        mutating: true,
    }
}

/// A mutating observation the runtime rejected.
///
/// The rejection is the only fact available here: it is *not* evidence that
/// nothing reached the file, so every metric that depends on attributing a
/// later read must treat the window as uncertain.
fn failed_write(path: &str) -> RuntimeObservation {
    RuntimeObservation {
        path: Some(path.to_string()),
        detail: "edit rejected".to_string(),
        succeeded: false,
        mutating: true,
    }
}

fn pack_of(task: &str, working_set: &WorkingSet, evidence: &EvidenceSet) -> ContextPack {
    build_pack(PackRequest {
        task: task.to_string(),
        phase: AgentPhase::Implement,
        scope: None,
        intent: None,
        risk_high: false,
        plan: None,
        architecture: None,
        evidence,
        working_set: Some(working_set),
        budget: PackBudget::for_available(4_000),
    })
}

fn code_evidence(id: &str, path: &str, content_hash: &str) -> Evidence {
    Evidence::new(
        id,
        EvidenceKind::File,
        EvidenceSource::SourceAst,
        Provenance::complete("workspace", path, hash(content_hash)),
        format!("fn main() in {path}"),
    )
}

fn unbounded_evidence(id: &str, path: &str) -> Evidence {
    Evidence::new(
        id,
        EvidenceKind::Architecture,
        EvidenceSource::LlmInference,
        Provenance::unknown(),
        format!("an inference about {path}"),
    )
}

// --- duplicate reads --------------------------------------------------------

#[test]
fn a_second_read_of_the_same_path_is_counted_against_the_read_denominator() {
    let observations = vec![
        read("a.rs"),
        read("b.rs"),
        read("a.rs"),
        read("a.rs"),
        read("c.rs"),
    ];
    let measured = DuplicateReads::of(&observations);
    assert_eq!(
        measured.read_observations, 5,
        "the denominator is every successful read, named explicitly"
    );
    assert_eq!(measured.duplicate_read_observations, 2);
    assert_eq!(measured.distinct_paths, 3);
    assert_eq!(measured.paths_read_more_than_once, 1);
    let rate = measured.rate();
    assert_eq!(rate.numerator(), 2);
    assert_eq!(rate.denominator(), 5);
    assert!((rate.value().expect("known rate") - 0.4).abs() < 1e-9);
}

#[test]
fn a_read_after_a_mutation_is_a_refresh_not_a_duplicate() {
    let observations = vec![read("a.rs"), write("a.rs"), read("a.rs"), read("a.rs")];
    let measured = DuplicateReads::of(&observations);
    assert_eq!(measured.read_observations, 3);
    assert_eq!(measured.paths_read_more_than_once, 1);
    assert_eq!(
        measured.duplicate_read_observations, 1,
        "the read right after the write exists because the content moved; only the \
         third read repeats context the run already had"
    );
}

#[test]
fn total_read_count_survives_a_mutation_epoch_reset() {
    let measured = DuplicateReads::of(&[read("a.rs"), write("a.rs"), read("a.rs")]);
    assert_eq!(measured.duplicate_read_observations, 0);
    assert_eq!(measured.paths_read_more_than_once, 1);
}

#[test]
fn a_rejected_mutation_ends_the_content_epoch_and_leaves_the_rate_unknown() {
    // A rejected edit is not proof the file stayed as it was — the write may
    // have applied before the runtime turned it down. So the epoch closes
    // conservatively (the next read cannot be *called* a duplicate) and the
    // rate refuses to guess in either direction. Treating the rejection as
    // "nothing changed" would measure less waste than may have happened.
    let measured = DuplicateReads::of(&[read("a.rs"), failed_write("a.rs"), read("a.rs")]);
    assert_eq!(measured.read_observations, 2);
    assert_eq!(
        measured.duplicate_read_observations, 0,
        "the read after the rejected write may have been a refresh; it is not \
         countable as waste, and not countable as a non-waste either"
    );
    assert_eq!(measured.failed_mutating_observations, 1);
    assert_eq!(measured.uncertain_mutating_paths, vec!["a.rs"]);
    assert!(measured.rate_is_unknown());
    let rate = measured.rate();
    assert!(!rate.is_available());
    assert_eq!(
        rate.denominator(),
        2,
        "the observed denominator is kept, never faked to zero"
    );
    assert_eq!(rate.numerator(), 0);
    assert_eq!(rate.value(), None, "unknown, not 0.0");

    // A known-successful write settles what the rejected one left open: the
    // content did move, at a known point, so the rate becomes measurable again.
    let measured = DuplicateReads::of(&[
        read("a.rs"),
        failed_write("a.rs"),
        read("a.rs"),
        write("a.rs"),
        read("a.rs"),
    ]);
    assert_eq!(measured.read_observations, 3);
    assert_eq!(measured.duplicate_read_observations, 0);
    assert_eq!(measured.failed_mutating_observations, 1);
    assert!(
        measured.uncertain_mutating_paths.is_empty(),
        "the successful write is proof of movement, so the window is settled"
    );
    assert!(!measured.rate_is_unknown());
    assert_eq!(measured.rate().value(), Some(0.0));
}

#[test]
fn an_unavailable_rate_keeps_its_counts_and_refuses_a_value() {
    let unavailable = Rate::unavailable(3, 7);
    assert!(!unavailable.is_available());
    assert_eq!(unavailable.numerator(), 3);
    assert_eq!(unavailable.denominator(), 7);
    assert!(
        unavailable.has_denominator(),
        "the counts were observed; only the ratio is refused"
    );
    assert_eq!(unavailable.value(), None);
    assert!(
        !Rate::unavailable(0, 0).has_denominator(),
        "an empty observation window is still an empty denominator"
    );

    // The known cases are untouched: an available bounded rate divides, and an
    // empty denominator stays unknown.
    let known = Rate::new(1, 4);
    assert!(known.is_available());
    assert_eq!(known.value(), Some(0.25));
    assert_eq!(Rate::new(0, 0).value(), None);
    assert_eq!(Rate::multiple(3, 2).value(), Some(1.5));
}

#[test]
fn foreign_task_working_sets_do_not_form_a_churn_sample() {
    let previous = WorkingSet::new(TaskScope::new("other", "another task"));
    let current = WorkingSet::new(test_task());
    let measured = ContextMeasurement::of_with_previous(
        &current,
        &EvidenceSet::new(),
        Some(&previous),
        None,
        None,
    );
    assert!(measured.working_set_churn.is_none());
}

#[test]
fn failed_and_pathless_observations_stay_out_of_the_denominator() {
    let failed = RuntimeObservation {
        path: Some("a.rs".to_string()),
        detail: "read failed".to_string(),
        succeeded: false,
        mutating: false,
    };
    let pathless = RuntimeObservation {
        path: None,
        detail: "process exited 1".to_string(),
        succeeded: false,
        mutating: false,
    };
    let measured = DuplicateReads::of(&[failed, pathless, read("a.rs")]);
    assert_eq!(measured.read_observations, 1);
    assert_eq!(measured.failed_read_observations, 1);
    assert_eq!(measured.pathless_observations, 1);
}

#[test]
fn the_two_slash_spellings_of_one_path_are_one_path() {
    // `WorkingSet::apply_observation` normalizes `\` to `/` before storing the
    // file state, so a measurement that did not normalize would report two
    // distinct paths for the same file and miss every duplicate.
    let windows = read("agent\\context\\a.rs");
    let forward = read("agent/context/a.rs");
    let measured = DuplicateReads::of(&[windows, forward]);
    assert_eq!(measured.distinct_paths, 1);
    assert_eq!(measured.duplicate_read_observations, 1);
}

#[test]
fn no_read_is_unknown_never_zero() {
    let measured = DuplicateReads::of(&[write("a.rs"), write("b.rs")]);
    assert_eq!(measured.read_observations, 0);
    let rate = measured.rate();
    assert_eq!(rate.denominator(), 0);
    assert!(!rate.has_denominator());
    assert!(
        rate.is_available(),
        "nothing about this run is unattributable — the rate is unknown only \
         because the denominator is empty, which is a different refusal from \
         Rate::unavailable"
    );
    assert_eq!(
        rate.value(),
        None,
        "a run that only mutated has no duplicate-read rate — reporting 0.0 would \
         claim the property was measured"
    );
}

#[test]
fn a_rate_whose_numerator_cannot_be_true_is_unknown() {
    let impossible = Rate::new(3, 2);
    assert_eq!(impossible.value(), None);
    let legitimate_multiple = Rate::multiple(3, 2);
    assert!(
        (legitimate_multiple
            .value()
            .expect("a multiple may exceed 1.0")
            - 1.5)
            .abs()
            < 1e-9
    );
}

// --- refresh after mutation -------------------------------------------------

#[test]
fn a_mutation_nobody_reads_back_is_named_in_the_unrefreshed_list() {
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), write("a.rs"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), write("b.rs"))
        .unwrap();

    let measured = MutationRefresh::of_working_set(working_set.observations(), &working_set);
    assert_eq!(measured.mutated_paths, vec!["a.rs", "b.rs"]);
    assert!(
        measured.refreshed_paths.is_empty(),
        "reading a file before editing it does not refresh anything after the edit"
    );
    assert_eq!(measured.unrefreshed_paths, vec!["a.rs", "b.rs"]);
    assert_eq!(measured.refresh_rate().value(), Some(0.0));
    assert_eq!(measured.refresh_rate().denominator(), 2);
}

#[test]
fn only_the_last_mutation_of_a_path_decides_whether_it_is_refreshed() {
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), write("a.rs"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), write("a.rs"))
        .unwrap();

    let measured = MutationRefresh::of_working_set(working_set.observations(), &working_set);
    assert_eq!(measured.mutated_paths, vec!["a.rs"]);
    assert!(
        measured.refreshed_paths.is_empty(),
        "the second edit invalidated the refresh the read had earned"
    );
    assert_eq!(measured.unrefreshed_paths, vec!["a.rs"]);
}

#[test]
fn a_read_after_the_edit_refreshes_the_path() {
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), write("a.rs"))
        .unwrap();
    working_set
        .record_hash(&test_task(), "a.rs", hash("before"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    working_set
        .record_hash(&test_task(), "a.rs", hash("after"))
        .unwrap();

    let measured = MutationRefresh::of_working_set(working_set.observations(), &working_set);
    assert_eq!(measured.refreshed_paths, vec!["a.rs"]);
    assert!(measured.unrefreshed_paths.is_empty());
    assert_eq!(measured.refresh_rate().value(), Some(1.0));
    assert_eq!(measured.with_captured_hash, 1);
    assert_eq!(measured.without_captured_hash, 0);
    assert_eq!(measured.hash_coverage().value(), Some(1.0));
}

#[test]
fn mutation_invalidation_keeps_the_refresh_honest() {
    // The mutation path and the freshness path are separate contracts and the
    // measurement must not let one stand in for the other: `revalidate` drops
    // the stale entry, and the measurement says the path was never read back.
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), write("a.rs"))
        .unwrap();
    working_set
        .record_hash(&test_task(), "a.rs", hash("before"))
        .unwrap();

    let mut measured = MutationRefresh::of_working_set(working_set.observations(), &working_set);
    assert_eq!(measured.hash_coverage().value(), Some(1.0));

    let invalidation = working_set
        .revalidate(&test_task(), &mut |path| {
            (path == "a.rs").then(|| hash("after"))
        })
        .expect("the owning task may revalidate");
    assert_eq!(invalidation.stale_files, vec!["a.rs"]);

    measured = MutationRefresh::of_working_set(working_set.observations(), &working_set);
    assert!(
        measured.refreshed_paths.is_empty(),
        "invalidation is not a read: nothing observed the new content"
    );
    assert!(
        working_set.active_files().is_empty(),
        "the stale entry is gone from the working set, exactly as before this change"
    );
}

#[test]
fn hash_coverage_is_unknown_until_a_working_set_supplies_it() {
    let observations = vec![write("a.rs")];
    let unmeasured = MutationRefresh::of(&observations);
    assert!(unmeasured.hash_coverage_is_unknown());
    assert_eq!(unmeasured.hash_coverage().value(), None);
    assert_eq!(
        unmeasured.refresh_rate().value(),
        Some(0.0),
        "the refresh rate is still measured: the run mutated and never read back"
    );

    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), write("a.rs"))
        .expect("owning task");
    let measured = MutationRefresh::of_working_set(working_set.observations(), &working_set);
    assert_eq!(
        measured.hash_coverage().value(),
        Some(0.0),
        "a mutated path with no captured hash is unknown-fresh, never fresh"
    );
}

#[test]
fn a_rejected_mutation_is_reported_but_is_never_a_known_mutation_to_refresh() {
    let measured = MutationRefresh::of(&[failed_write("a.rs")]);
    assert!(
        measured.mutated_paths.is_empty(),
        "a rejected write is not a known mutation: whether the file moved is \
         UNKNOWN, and only a known mutation can open the denominator"
    );
    assert_eq!(measured.failed_mutated_paths, vec!["a.rs"]);
    assert_eq!(measured.uncertain_mutating_paths, vec!["a.rs"]);
    assert!(measured.refresh_rate_is_unknown());
    assert_eq!(
        measured.refresh_rate().value(),
        None,
        "no mutated path means no denominator, not 100% refresh"
    );
    assert_eq!(measured.hash_coverage().value(), None);
}

#[test]
fn a_rejected_mutation_cannot_certify_content_that_was_already_read() {
    // The read did refresh the context *at that moment*. A rejection afterwards
    // does not prove the file is still as the read found it, so the earlier
    // refresh cannot certify the content of the file at the end of the run.
    let measured = MutationRefresh::of(&[write("a.rs"), read("a.rs"), failed_write("a.rs")]);
    assert_eq!(measured.mutated_paths, vec!["a.rs"]);
    assert!(
        measured.refreshed_paths.is_empty(),
        "a rejected write may have applied: the read cannot certify what the \
         file holds now"
    );
    assert_eq!(measured.unrefreshed_paths, vec!["a.rs"]);
    assert!(
        measured.failed_mutated_paths.is_empty(),
        "the path was mutated successfully elsewhere in the run, so it is not \
         reported as a failed mutation"
    );
    assert_eq!(measured.uncertain_mutating_paths, vec!["a.rs"]);
    let rate = measured.refresh_rate();
    assert!(measured.refresh_rate_is_unknown());
    assert!(!rate.is_available());
    assert_eq!(
        rate.denominator(),
        1,
        "the known mutation is still counted; only the ratio is refused"
    );
    assert_eq!(rate.value(), None);

    // A later successful read observes the file as it is now, which settles the
    // question the rejection left open — so the rate becomes measurable again.
    let measured = MutationRefresh::of(&[
        write("a.rs"),
        read("a.rs"),
        failed_write("a.rs"),
        read("a.rs"),
    ]);
    assert_eq!(measured.refreshed_paths, vec!["a.rs"]);
    assert!(measured.uncertain_mutating_paths.is_empty());
    assert!(!measured.refresh_rate_is_unknown());
    assert_eq!(measured.refresh_rate().value(), Some(1.0));
}

#[test]
fn hash_coverage_counts_a_hash_stored_in_either_file_list() {
    // `record_hash` writes both `active_files` and `changed_files`, but a later
    // non-mutating observation upserts a fresh `FileState { hash: None }` into
    // `active_files` only (`WorkingSet::apply_observation`). The changed-state
    // copy still holds the hash the runtime captured, so a lookup that stops at
    // the `active_files` match — `find(..).and_then(..)` — reports the coverage
    // of a file that *is* tied to a captured hash as UNKNOWN.
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), write("a.rs"))
        .unwrap();
    working_set
        .record_hash(&test_task(), "a.rs", hash("h1"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    assert_eq!(
        working_set.active_files()[0].hash,
        None,
        "the later read rewrote the active entry without a hash"
    );
    assert!(
        working_set.changed_files()[0].hash.is_some(),
        "the changed-state copy still holds the hash that was captured"
    );

    let measured = MutationRefresh::of_working_set(working_set.observations(), &working_set);
    assert_eq!(measured.mutated_paths, vec!["a.rs"]);
    assert_eq!(measured.with_captured_hash, 1);
    assert_eq!(measured.without_captured_hash, 0);
    assert_eq!(
        measured.hash_coverage().value(),
        Some(1.0),
        "this is *stored* coverage — can the path be tied to a captured hash at \
         all — not a claim that the hash describes the file as it is now"
    );
}

#[test]
fn a_stale_changed_hash_never_stands_in_for_a_missing_current_hash() {
    // The same read model as the stored-coverage test, read as *freshness*: the
    // previous step captured `h1`, the current step's latest observation carries
    // no hash, and the `changed_files` copy still holds that same `h1`. Falling
    // back to it would compare `h1` with `h1` and report "the content did not
    // move" out of two hashes that describe the same past moment.
    let mut previous = WorkingSet::new(test_task());
    previous
        .apply_observation(&test_task(), write("a.rs"))
        .unwrap();
    previous
        .record_hash(&test_task(), "a.rs", hash("h1"))
        .expect("a.rs was observed");

    let mut current = previous.clone();
    current
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    assert_eq!(
        current.active_files()[0].hash,
        None,
        "the current step's latest observation of a.rs carries no hash"
    );
    assert!(
        current.changed_files()[0].hash.is_some(),
        "and the stale copy of h1 is still there to be misused"
    );

    let measured = WorkingSetChurn::between(&previous, &current);
    assert!(measured.is_comparable(), "both sides are the same task");
    assert!(
        measured.hash_moved_paths.is_empty(),
        "nothing was shown to move"
    );
    assert_eq!(
        measured.hash_comparable_paths, 0,
        "the comparison was impossible: the current hash is unknown"
    );
    assert_eq!(measured.hash_move().denominator(), 0);
    assert_eq!(
        measured.hash_move().value(),
        None,
        "comparing the stale copy against itself would report a fabricated \
         freshness of 0.0"
    );
    assert_eq!(
        measured.hash_coverage().value(),
        Some(0.0),
        "the step held a path and could check none of it: that part is measured"
    );
}

#[test]
fn a_run_that_mutated_nothing_has_no_refresh_rate() {
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    let measured = MutationRefresh::of_working_set(working_set.observations(), &working_set);
    assert!(measured.mutated_paths.is_empty());
    assert_eq!(measured.refresh_rate().value(), None);
    assert_eq!(measured.hash_coverage().value(), None);
}

// --- stale / fresh evidence coverage ---------------------------------------

#[test]
fn freshness_coverage_separates_stale_from_unknown_and_from_authoritative() {
    let mut evidence = EvidenceSet::new();
    evidence.insert(code_evidence("fresh", "a.rs", "h1"));
    evidence.insert(code_evidence("stale", "b.rs", "h1").revalidate(&hash("h2")));
    evidence.insert(unbounded_evidence("guess", "core/agent"));

    let measured = FreshnessCoverage::of(&evidence);
    assert_eq!(measured.total_units, 3);
    assert_eq!(measured.fresh_units, 1);
    assert_eq!(measured.stale_units, 1);
    assert_eq!(measured.unknown_units, 1);
    assert_eq!(measured.complete_provenance_units, 2);
    assert_eq!(
        measured.authoritative_units, 1,
        "only the fresh unit with complete provenance may enter the pack"
    );
    assert!((measured.coverage().value().expect("known") - 1.0 / 3.0).abs() < 1e-9);
    assert_eq!(
        measured.verifiable_coverage().value(),
        Some(0.5),
        "unknown freshness leaves the denominator instead of counting as stale"
    );
    assert!((measured.authoritative_share().value().expect("known") - 1.0 / 3.0).abs() < 1e-9);
}

#[test]
fn stale_evidence_on_a_path_this_run_changed_is_reported_not_hidden() {
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), read("b.rs"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), write("a.rs"))
        .unwrap();

    let mut evidence = EvidenceSet::new();
    evidence.insert(code_evidence("changed", "a.rs", "h1").revalidate(&hash("h2")));
    evidence.insert(code_evidence("read_only", "b.rs", "h1").revalidate(&hash("h2")));

    let measured = FreshnessCoverage::of_with_working_set(&evidence, Some(&working_set));
    assert_eq!(measured.stale_units, 2);
    assert_eq!(measured.stale_units_on_changed_paths, 1);
    assert_eq!(measured.stale_units_on_read_paths, 1);
    assert_eq!(
        measured.coverage().value(),
        Some(0.0),
        "a stale unit never counts as fresh, whatever the run did to the file"
    );
}

#[test]
fn an_overridden_fresh_unit_is_not_counted_as_pack_ready() {
    // Two fresh units on one subject: both pass `is_authoritative`, but the pack
    // renders the winner only, so counting both would overstate what the model
    // can actually use.
    let mut evidence = EvidenceSet::new();
    evidence.insert(code_evidence("l1", "a.rs", "h1"));
    evidence.insert(Evidence::new(
        "l3",
        EvidenceKind::File,
        EvidenceSource::ArchitectureInference,
        Provenance::complete("workspace", "a.rs", hash("h1")),
        "a guess about a.rs",
    ));

    let measured = FreshnessCoverage::of(&evidence);
    assert_eq!(measured.total_units, 2);
    assert_eq!(measured.fresh_units, 2);
    assert_eq!(evidence.authoritative().len(), 1);
    assert_eq!(
        measured.authoritative_units, 1,
        "the dominated unit can never enter the pack, however fresh it is"
    );
    assert_eq!(measured.authoritative_share().value(), Some(0.5));
    assert_eq!(measured.coverage().value(), Some(1.0));
}

#[test]
fn a_stale_unit_on_a_path_the_run_changed_and_then_read_is_reported_as_changed_only() {
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), write("a.rs"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();

    let mut evidence = EvidenceSet::new();
    evidence.insert(code_evidence("stale", "a.rs", "h1").revalidate(&hash("h2")));

    let measured = FreshnessCoverage::of_with_working_set(&evidence, Some(&working_set));
    assert_eq!(measured.stale_units, 1);
    assert_eq!(measured.stale_units_on_changed_paths, 1);
    assert_eq!(
        measured.stale_units_on_read_paths, 0,
        "the two counters are disjoint: the change is the cause the run itself \
         created, and whether the path was read back afterwards is \
         MutationRefresh's question"
    );
}

#[test]
fn a_rejected_mutation_is_neither_a_known_change_nor_a_read_of_that_path() {
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), failed_write("a.rs"))
        .unwrap();

    let mut evidence = EvidenceSet::new();
    evidence.insert(code_evidence("stale", "a.rs", "h1").revalidate(&hash("h2")));

    let measured = FreshnessCoverage::of_with_working_set(&evidence, Some(&working_set));
    assert_eq!(measured.stale_units, 1);
    assert_eq!(
        measured.stale_units_on_changed_paths, 0,
        "the working set lists the rejected edit under changed_files, but a \
         rejected edit is not a *known* change: it may not have reached the \
         file at all, and it may still have"
    );
    assert_eq!(
        measured.stale_units_on_read_paths, 0,
        "the latest observation of a.rs failed, so the run obtained no content"
    );
}

#[test]
fn an_empty_evidence_set_has_no_coverage() {
    let measured = FreshnessCoverage::of(&EvidenceSet::new());
    assert_eq!(measured.coverage().value(), None);
    assert_eq!(measured.authoritative_share().value(), None);
}

// --- churn ------------------------------------------------------------------

#[test]
fn working_set_churn_names_what_entered_and_what_left() {
    let mut previous = WorkingSet::new(test_task());
    previous
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    previous
        .apply_observation(&test_task(), read("b.rs"))
        .unwrap();
    previous
        .record_hash(&test_task(), "a.rs", hash("h1"))
        .expect("a.rs was observed");

    let mut current = previous.clone();
    current
        .apply_observation(&test_task(), read("c.rs"))
        .unwrap();
    current
        .apply_observation(&test_task(), write("b.rs"))
        .unwrap();
    current
        .record_hash(&test_task(), "a.rs", hash("h2"))
        .expect("a.rs was observed");

    let measured = WorkingSetChurn::between(&previous, &current);
    assert_eq!(measured.previous_active_paths, 2);
    assert_eq!(measured.entered_paths, vec!["c.rs"]);
    assert!(measured.left_paths.is_empty());
    assert_eq!(measured.changed_entered_paths, vec!["b.rs"]);
    assert_eq!(
        measured.hash_moved_paths,
        vec!["a.rs"],
        "the same path with a different captured hash moved content"
    );
    assert_eq!(
        measured.churn().value(),
        Some(0.5),
        "one path entered, per two held before"
    );
    // `b.rs` was held on both sides but carries no hash on either, so the
    // comparison was impossible for it. The rate is per *comparable* path, and
    // the coverage is what makes the gap visible instead of silently counting
    // an unchecked path as content that did not move.
    assert_eq!(measured.hash_comparable_paths, 1);
    assert_eq!(measured.hash_move().value(), Some(1.0));
    assert_eq!(measured.hash_coverage().value(), Some(0.5));
}

#[test]
fn a_missing_current_hash_is_unknown_not_a_moved_hash() {
    // The previous step captured a hash; the current step recorded none. Nothing
    // here says the content moved — and nothing says it did not. Reporting a
    // moved hash would fabricate the fact the measurement exists to establish.
    let mut previous = WorkingSet::new(test_task());
    previous
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    previous
        .record_hash(&test_task(), "a.rs", hash("h1"))
        .expect("a.rs was observed");

    let mut current = previous.clone();
    current
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();

    let measured = WorkingSetChurn::between(&previous, &current);
    assert!(measured.is_comparable(), "both sides are the same task");
    assert!(
        measured.hash_moved_paths.is_empty(),
        "a path whose current hash is unknown has not been shown to move"
    );
    assert_eq!(measured.hash_comparable_paths, 0);
    assert_eq!(measured.hash_move().denominator(), 0);
    assert_eq!(
        measured.hash_move().value(),
        None,
        "nothing comparable means unknown, never 0.0 — that would claim the \
         content did not move"
    );
    assert_eq!(
        measured.hash_coverage().value(),
        Some(0.0),
        "the step held a path and could check nothing: that part is measured"
    );

    // Once the current step captures a hash, the same comparison resolves.
    current
        .record_hash(&test_task(), "a.rs", hash("h2"))
        .expect("a.rs was observed");
    let measured = WorkingSetChurn::between(&previous, &current);
    assert_eq!(measured.hash_moved_paths, vec!["a.rs"]);
    assert_eq!(measured.hash_comparable_paths, 1);
    assert_eq!(measured.hash_move().value(), Some(1.0));
    assert_eq!(measured.hash_coverage().value(), Some(1.0));
}

#[test]
fn the_churn_primitive_refuses_a_foreign_task_on_its_own() {
    let first = TaskScope::new("turn_1", "fix duplicate tool execution");
    let other = TaskScope::new("turn_2", "another task");

    let mut previous = WorkingSet::new(first.clone());
    previous.apply_observation(&first, read("a.rs")).unwrap();
    let mut current = WorkingSet::new(other.clone());
    current.apply_observation(&other, read("z.rs")).unwrap();

    let measured = WorkingSetChurn::between(&previous, &current);
    assert!(!measured.is_comparable());
    assert_eq!(measured.previous_active_paths, 0);
    assert!(
        measured.entered_paths.is_empty(),
        "z.rs is not turnover of the other task's step"
    );
    assert!(measured.hash_moved_paths.is_empty());
    assert_eq!(measured.churn().value(), None);
    assert_eq!(measured.hash_move().value(), None);
}

#[test]
fn churn_against_an_empty_previous_step_is_unknown_not_zero() {
    let mut current = WorkingSet::new(test_task());
    current
        .apply_observation(&test_task(), read("a.rs"))
        .expect("owning task");
    let previous = WorkingSet::new(test_task());
    let measured = WorkingSetChurn::between(&previous, &current);
    assert_eq!(measured.previous_active_paths, 0);
    assert_eq!(measured.entered_paths, vec!["a.rs"]);
    assert_eq!(
        measured.churn().value(),
        None,
        "one path entering an empty working set is a real observation with no \
         denominator, not a churn of zero"
    );
}

#[test]
fn pack_churn_reads_only_the_working_set_sections() {
    let evidence = {
        let mut set = EvidenceSet::new();
        set.insert(code_evidence("ev", "src/lib.rs", "h1"));
        set
    };
    let build = |working_set: &WorkingSet| {
        build_pack(PackRequest {
            task: "fix duplicate tool execution".to_string(),
            phase: AgentPhase::Implement,
            scope: None,
            intent: None,
            risk_high: false,
            plan: None,
            architecture: None,
            evidence: &evidence,
            working_set: Some(working_set),
            budget: PackBudget::for_available(4_000),
        })
    };

    let mut previous = WorkingSet::new(test_task());
    previous
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    let previous_pack = build(&previous);

    let mut current = previous.clone();
    current
        .apply_observation(&test_task(), read("c.rs"))
        .unwrap();
    let current_pack = build(&current);

    let measured = PackChurn::between_scoped(&previous_pack, &current_pack, "turn_1", "turn_1");
    assert!(measured.is_comparable());
    assert_eq!(measured.previous_entries, 1);
    assert_eq!(
        measured.entered_entries,
        vec!["c.rs: read ok".to_string()],
        "only the files-in-play section moved; the task and evidence lines did not"
    );
    assert!(measured.left_entries.is_empty());
    assert_eq!(measured.churn().value(), Some(1.0));
}

#[test]
fn a_new_line_that_renders_like_an_old_one_is_still_pack_churn() {
    // An open question that repeats a file line is still a *new* entry in a
    // different section: the model sees a line it did not see before. Keying
    // entries on their rendered text alone collapsed the two into one and
    // reported zero churn for a step that really did add a line.
    let evidence = {
        let mut set = EvidenceSet::new();
        set.insert(code_evidence("ev", "src/lib.rs", "h1"));
        set
    };
    let mut previous = WorkingSet::new(test_task());
    previous
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    let previous_pack = pack_of("fix duplicate tool execution", &previous, &evidence);

    let mut current = previous.clone();
    current
        .ask_question(&test_task(), "a.rs: read ok")
        .expect("owning task");
    let current_pack = pack_of("fix duplicate tool execution", &current, &evidence);

    let measured = PackChurn::between_scoped(&previous_pack, &current_pack, "turn_1", "turn_1");
    assert!(measured.is_comparable());
    assert_eq!(measured.previous_entries, 1);
    assert_eq!(
        measured.entered_entries,
        vec!["a.rs: read ok".to_string()],
        "one new line, rendered like a line the model already had"
    );
    assert_eq!(measured.churn().value(), Some(1.0));
}

#[test]
fn pack_churn_needs_a_unique_task_id_and_refuses_an_empty_one() {
    // A pack renders a task *description*. Two unrelated tasks may share that
    // text, so equality of the rendered line is not proof of scope (P16.4) —
    // only a unique id is.
    let evidence = {
        let mut set = EvidenceSet::new();
        set.insert(code_evidence("ev", "src/lib.rs", "h1"));
        set
    };
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();

    let first = pack_of("fix duplicate tool execution", &working_set, &evidence);
    let second = pack_of("fix duplicate tool execution", &working_set, &evidence);

    let scoped = PackChurn::between_scoped(&first, &second, "turn_1", "turn_1");
    assert!(
        scoped.is_comparable(),
        "one id on both sides is the proof the churn sample needs"
    );
    assert_eq!(scoped.churn().value(), Some(0.0));

    let different_ids = PackChurn::between_scoped(&first, &second, "turn_1", "turn_2");
    assert!(
        !different_ids.is_comparable(),
        "identical descriptions, different ids: two tasks that render alike"
    );
    assert_eq!(different_ids.previous_entries, 0);
    assert!(different_ids.entered_entries.is_empty());
    assert!(different_ids.left_entries.is_empty());
    assert_eq!(
        different_ids.churn().value(),
        None,
        "identical working-set lines in two unrelated packs are not churn"
    );

    for (previous_id, current_id) in [("", "turn_1"), ("turn_1", ""), ("", "")] {
        let empty = PackChurn::between_scoped(&first, &second, previous_id, current_id);
        assert!(
            !empty.is_comparable(),
            "an empty id is not an identity: {previous_id:?} vs {current_id:?}"
        );
        assert_eq!(empty.churn().value(), None);
    }

    let unscoped = PackChurn::between(&first, &second);
    assert!(
        !unscoped.is_comparable(),
        "without an id the pack pair is refused even when the two packs are the \
         very same pack"
    );
    assert_eq!(unscoped.previous_entries, 0);
    assert!(unscoped.entered_entries.is_empty());
    assert!(unscoped.left_entries.is_empty());
    assert_eq!(unscoped.churn().value(), None);
}

#[test]
fn pack_churn_follows_the_task_id_not_the_rendered_task_line() {
    let evidence = {
        let mut set = EvidenceSet::new();
        set.insert(code_evidence("ev", "src/lib.rs", "h1"));
        set
    };
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();

    let first = pack_of("fix duplicate tool execution", &working_set, &evidence);
    let second = pack_of("write the release notes", &working_set, &evidence);

    // Nothing in a pack identifies its task uniquely, so without an id the pair
    // is refused even though the two working-set sections are byte-identical.
    let unscoped = PackChurn::between(&first, &second);
    assert!(!unscoped.is_comparable());
    assert_eq!(unscoped.previous_entries, 0);
    assert_eq!(
        unscoped.churn().value(),
        None,
        "identical working-set lines in two packs of unproven relation are not \
         measured churn"
    );

    // With the id the caller already holds, the same pair compares: the id
    // decides, and the rendered description is not a second opinion that can
    // invent or refuse a sample.
    let scoped = PackChurn::between_scoped(&first, &second, "turn_1", "turn_1");
    assert!(scoped.is_comparable());
    assert_eq!(scoped.previous_entries, 1);
    assert!(scoped.entered_entries.is_empty());
    assert!(scoped.left_entries.is_empty());
    assert_eq!(scoped.churn().value(), Some(0.0));
}

#[test]
fn pack_churn_ignores_the_byte_stable_prefix() {
    let evidence = {
        let mut set = EvidenceSet::new();
        set.insert(code_evidence("ev", "src/lib.rs", "h1"));
        set
    };
    let empty = build_pack(PackRequest {
        task: "same task".to_string(),
        phase: AgentPhase::Implement,
        scope: None,
        intent: None,
        risk_high: false,
        plan: None,
        architecture: None,
        evidence: &evidence,
        working_set: None,
        budget: PackBudget::for_available(4_000),
    });
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    let with_state = build_pack(PackRequest {
        task: "same task".to_string(),
        phase: AgentPhase::Implement,
        scope: None,
        intent: None,
        risk_high: false,
        plan: None,
        architecture: None,
        evidence: &evidence,
        working_set: Some(&working_set),
        budget: PackBudget::for_available(4_000),
    });
    let measured = PackChurn::between_scoped(&empty, &with_state, "turn_1", "turn_1");
    assert!(measured.is_comparable());
    assert_eq!(
        measured.entered_entries,
        vec!["a.rs: read ok".to_string()],
        "a task line and an evidence line that are unchanged are not churn"
    );
    assert!(measured.left_entries.is_empty());
}

// --- the aggregate and useful_context_ratio --------------------------------

#[test]
fn the_measurement_set_is_unavailable_for_useful_context_ratio() {
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    let evidence = {
        let mut set = EvidenceSet::new();
        set.insert(code_evidence("ev", "a.rs", "h1"));
        set
    };

    let measured = ContextMeasurement::of(&working_set, &evidence);
    assert_eq!(measured.duplicate_reads.rate().value(), Some(0.5));
    assert_eq!(measured.freshness.coverage().value(), Some(1.0));
    assert_eq!(measured.working_set_churn, None);
    assert_eq!(measured.pack_churn, None);
    assert_eq!(
        measured.useful_context_ratio,
        UsefulContextRatio::Unavailable(AttributionUnavailable::NoDownstreamConsumer),
        "nothing in this crate can say what the model later used"
    );
    assert!(!measured.useful_context_ratio.is_measured());
    assert_eq!(measured.useful_context_ratio.rate(), None);
}

#[test]
fn the_same_read_model_measures_identically_every_time() {
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), write("a.rs"))
        .unwrap();
    let evidence = {
        let mut set = EvidenceSet::new();
        set.insert(code_evidence("ev", "a.rs", "h1"));
        set
    };
    let first = ContextMeasurement::of(&working_set, &evidence);
    let second = ContextMeasurement::of(&working_set, &evidence);
    assert_eq!(first, second, "measurement must not depend on call order");
}

#[test]
fn churn_is_only_reported_when_a_previous_step_was_supplied() {
    let mut previous = WorkingSet::new(test_task());
    previous
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();

    let mut current = WorkingSet::new(test_task());
    current
        .apply_observation(&test_task(), read("b.rs"))
        .unwrap();

    let evidence = EvidenceSet::new();
    let measured =
        ContextMeasurement::of_with_previous(&current, &evidence, Some(&previous), None, None);
    let churn = measured
        .working_set_churn
        .expect("a previous step was supplied");
    assert_eq!(churn.entered_paths, vec!["b.rs"]);
    assert_eq!(churn.left_paths, vec!["a.rs"]);
    assert_eq!(measured.pack_churn, None);

    let without_previous = ContextMeasurement::of(&current, &evidence);
    assert_eq!(
        without_previous.working_set_churn, None,
        "no previous step means unknown churn, not zero churn"
    );
}

#[test]
fn pack_churn_needs_matching_task_ids_not_matching_task_lines() {
    // The pack carries a task *description*; the working set carries the unique
    // id. Two packs that render the identical description of two different
    // tasks are exactly the case description comparison cannot catch, so the
    // aggregate must refuse them — and must accept them once the ids agree.
    let evidence = {
        let mut set = EvidenceSet::new();
        set.insert(code_evidence("ev", "src/lib.rs", "h1"));
        set
    };
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();

    // Same description on both sides, different unique ids.
    let other_task = TaskScope::new("turn_2", "fix duplicate tool execution");
    let mut other_working_set = WorkingSet::new(other_task.clone());
    other_working_set
        .apply_observation(&other_task, read("a.rs"))
        .unwrap();

    let first = pack_of("fix duplicate tool execution", &working_set, &evidence);
    let second = pack_of(
        "fix duplicate tool execution",
        &other_working_set,
        &evidence,
    );

    let foreign = ContextMeasurement::of_with_previous(
        &working_set,
        &evidence,
        Some(&other_working_set),
        Some(&first),
        Some(&second),
    );
    assert!(
        foreign.pack_churn.is_none(),
        "the rendered task lines are identical, so only the ids can refuse this \
         pair — and they disagree"
    );
    assert!(
        foreign.working_set_churn.is_none(),
        "a previous step of another task is not a previous step of this one"
    );

    // Same packs, ids in agreement: the measurement is now available.
    let same_task = ContextMeasurement::of_with_previous(
        &working_set,
        &evidence,
        Some(&working_set.clone()),
        Some(&first),
        Some(&second),
    );
    let churn = same_task
        .pack_churn
        .expect("one task id on both sides is a proof of scope");
    assert_eq!(churn.previous_entries, 1);
    assert!(churn.entered_entries.is_empty());
    assert!(churn.left_entries.is_empty());
    assert_eq!(
        churn.churn().value(),
        Some(0.0),
        "one task id, two packs whose working-set sections agree: measured, and \
         not zero-by-refusal"
    );

    // No previous working set means no id, so no pack churn — even though both
    // packs are supplied.
    let without_id = ContextMeasurement::of_with_previous(
        &working_set,
        &evidence,
        None,
        Some(&first),
        Some(&second),
    );
    assert!(without_id.pack_churn.is_none());
}

#[test]
fn the_aggregate_surfaces_the_uncertainty_a_rejected_write_leaves() {
    let mut working_set = WorkingSet::new(test_task());
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), write("a.rs"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), read("a.rs"))
        .unwrap();
    working_set
        .apply_observation(&test_task(), failed_write("b.rs"))
        .unwrap();

    let measured = ContextMeasurement::of(&working_set, &EvidenceSet::new());
    assert_eq!(
        measured.duplicate_reads.uncertain_mutating_paths,
        vec!["b.rs"]
    );
    assert!(measured.duplicate_reads.rate_is_unknown());
    assert_eq!(
        measured.duplicate_reads.rate().value(),
        None,
        "the duplicate rate cannot be decided for a window that contains an \
         unattributable mutation"
    );
    assert_eq!(
        measured.mutation_refresh.uncertain_mutating_paths,
        vec!["b.rs"]
    );
    assert!(measured.mutation_refresh.refresh_rate_is_unknown());
    assert_eq!(measured.mutation_refresh.refresh_rate().value(), None);

    // The known half of the run is still counted: refusing a ratio is not the
    // same as erasing the observation.
    assert_eq!(measured.duplicate_reads.read_observations, 2);
    assert_eq!(measured.duplicate_reads.failed_mutating_observations, 1);
    assert_eq!(measured.mutation_refresh.mutated_paths, vec!["a.rs"]);
    assert_eq!(measured.mutation_refresh.failed_mutated_paths, vec!["b.rs"]);
    assert_eq!(
        measured.mutation_refresh.refresh_rate().denominator(),
        1,
        "the known mutation is still in the denominator"
    );
}
