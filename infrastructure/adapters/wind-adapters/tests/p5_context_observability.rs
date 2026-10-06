//! P5 context measurement tap â€” adapter-level acceptance.
//!
//! The tap is attached to the production `ContextCorePort`, so the only thing
//! these tests may assert about behaviour is that attaching it changes nothing:
//! same messages, same token estimate, same drop count, same error. Everything
//! else here is about what the tap is allowed to *say* â€” that an empty
//! denominator is UNKNOWN rather than zero, that one task can never be compared
//! against another, that its state is bounded and its loss counted, and that
//! nothing derived from prompt content survives in it.
//!
//! ```text
//! cargo test -p wind-adapters --test p5_context_observability -- --test-threads=1
//! ```

use wind_adapters::agent::context::ContextCorePort;
use wind_adapters::agent::context_measurement::{
    ChurnUnavailable, ContextMeasurementSnapshot, ContextMeasurementTap, MeasurementBounds,
};
use wind_agent::ports::context_port::{
    BuiltContextView, ContextAgentState, ContextAuthority, ContextEvidence, ContextEvidenceKind,
    ContextEvidenceSource, ContextFileState, ContextLimitsView, ContextObservation, ContextPort,
    ContextProvenance, ContextRequest, ContextTask, ContextVerification, ContextWorkingSet,
};
use wind_agent::ContextStrategy;
use wind_context::AttributionUnavailable;
use wind_kernel::{ErrorCode, RuntimeError};

/// Markers that must never survive into retained telemetry. Each one is real
/// prompt content, so a snapshot carrying any of them is carrying the prompt.
const PRODUCT_MARKER: &str = "PRODUCT_INSTRUCTION_MARKER_7f3a";
const EVIDENCE_MARKER: &str = "EVIDENCE_PAYLOAD_MARKER_91c2";
const INPUT_MARKER: &str = "CURRENT_INPUT_MARKER_b4e8";
const DETAIL_MARKER: &str = "OBSERVATION_DETAIL_MARKER_2d55";
const VERIFICATION_MARKER: &str = "VERIFICATION_DETAIL_MARKER_c077";

fn limits() -> ContextLimitsView {
    ContextLimitsView {
        context_limit: Some(4_000),
        reserved_output_tokens: 200,
        safety_reserve_tokens: 100,
        max_input_tokens: None,
    }
}

fn task(id: &str) -> ContextTask {
    ContextTask {
        id: id.to_string(),
        description: format!("fix the bug in {id}"),
    }
}

fn read(path: &str, detail: &str) -> ContextObservation {
    ContextObservation {
        path: Some(path.to_string()),
        detail: detail.to_string(),
        succeeded: true,
        mutating: false,
    }
}

fn write(path: &str) -> ContextObservation {
    ContextObservation {
        path: Some(path.to_string()),
        detail: "edited ok".to_string(),
        succeeded: true,
        mutating: true,
    }
}

fn evidence(path: &str) -> ContextEvidence {
    ContextEvidence {
        id: format!("ev_{path}"),
        kind: ContextEvidenceKind::File,
        source: ContextEvidenceSource::SourceAst,
        authority: ContextAuthority::L1,
        confidence: 0.9,
        provenance: ContextProvenance {
            workspace: Some("workspace".to_string()),
            path: Some(path.to_string()),
            content_hash: Some("h1".to_string()),
            symbol: None,
            retrieval_reason: Some("task touches the file".to_string()),
        },
        payload: format!("{EVIDENCE_MARKER}: {path} calls the retry path"),
    }
}

/// The latest action per path, exactly what the runtime's tracker hands the
/// port: one entry per path, most recent wins.
fn latest_per_path(observations: &[ContextObservation]) -> Vec<ContextFileState> {
    let mut files: Vec<ContextFileState> = Vec::new();
    for observation in observations {
        let Some(path) = observation.path.clone() else {
            continue;
        };
        let state = ContextFileState {
            path: path.clone(),
            detail: observation.detail.clone(),
            succeeded: observation.succeeded,
            mutating: observation.mutating,
            hash: Some("h1".to_string()),
        };
        files.retain(|known| known.path != path);
        files.push(state);
    }
    files
}

/// A request whose visible strings carry markers, so a leaked payload is
/// detectable rather than merely plausible.
fn request(task_id: &str, active: &[ContextObservation]) -> ContextRequest {
    let files = latest_per_path(active);
    let changed = files.iter().filter(|file| file.mutating).cloned().collect();
    ContextRequest {
        task: Some(task(task_id)),
        agent_state: ContextAgentState::Implement,
        product_instruction: format!("You are WindAgent. {PRODUCT_MARKER}"),
        workspace_instruction: None,
        history: Vec::new(),
        working_set: ContextWorkingSet {
            task: Some(task(task_id)),
            active_files: files,
            active_symbols: Vec::new(),
            changed_files: changed,
            observations: active.to_vec(),
            failed_verifications: vec![ContextVerification {
                verification_id: "ver_1".to_string(),
                detail: format!("{VERIFICATION_MARKER} tests failed"),
            }],
            resolved_questions: Vec::new(),
            unresolved_questions: Vec::new(),
            hypotheses: Vec::new(),
            effect_revision: 1,
        },
        evidence: vec![evidence("bug.rs")],
        current_input: format!("fix the bug. {INPUT_MARKER}"),
        limits: limits(),
        strategy: ContextStrategy::DropOldestHistory,
    }
}

fn tapped() -> (ContextCorePort, std::sync::Arc<ContextMeasurementTap>) {
    ContextCorePort::with_measurement(None)
}

fn bounded(bounds: MeasurementBounds) -> (ContextCorePort, std::sync::Arc<ContextMeasurementTap>) {
    ContextCorePort::with_measurement_bounds(None, bounds)
}

type Build = Result<BuiltContextView, RuntimeError>;

/// Build through a tapped port, then read what the tap retained.
fn build_tapped(
    port: &ContextCorePort,
    tap: &ContextMeasurementTap,
    request: ContextRequest,
) -> (Build, ContextMeasurementSnapshot) {
    let result = ContextPort::build(port, request);
    (result, tap.snapshot())
}

// --- behaviour is unchanged --------------------------------------------------

/// The whole contract of a measurement tap: attaching it must not move a single
/// byte of the prompt or a single number of the accounting.
#[test]
fn attaching_the_tap_leaves_the_built_context_identical() {
    let reference = ContextCorePort::default();
    let (port, tap) = tapped();
    let plain = ContextPort::build(&reference, request("turn_a", &[read("bug.rs", "read ok")]))
        .expect("the reference build succeeds");
    let (observed, snapshot) =
        build_tapped(&port, &tap, request("turn_a", &[read("bug.rs", "read ok")]));

    let observed = observed.expect("the tapped build succeeds");
    assert_eq!(
        observed.messages, plain.messages,
        "the pack and the prompt are byte-identical with and without the tap"
    );
    assert_eq!(
        observed.estimated_input_tokens,
        plain.estimated_input_tokens
    );
    assert_eq!(observed.dropped_history, plain.dropped_history);
    assert_eq!(snapshot.observed_builds, 1);
}

/// Errors stay the builder's, unchanged and in the same place â€” and a rejected
/// build is never recorded, because its numbers would describe a prompt that was
/// never sent.
#[test]
fn an_error_is_unchanged_and_is_not_recorded_as_a_sample() {
    let reference = ContextCorePort::default();
    let (port, tap) = tapped();

    let mut mismatched_authority = request("turn_a", &[read("bug.rs", "read ok")]);
    mismatched_authority.evidence[0].authority = ContextAuthority::L3;
    let mut unknown_limit = request("turn_a", &[read("bug.rs", "read ok")]);
    unknown_limit.limits.context_limit = None;

    for rejected in [mismatched_authority, unknown_limit] {
        let plain = ContextPort::build(&reference, rejected.clone()).unwrap_err();
        let (observed, snapshot) = build_tapped(&port, &tap, rejected);
        let observed = observed.expect_err("the same request must still be rejected");
        assert_eq!(observed.code, plain.code);
        assert_eq!(observed.message_safe, plain.message_safe);
        assert_eq!(
            snapshot.observed_builds, 0,
            "a rejected build describes no prompt, so it is not measured"
        );
        assert_eq!(snapshot.loss.measurement_panics, 0);
    }
}

/// The invariant that proves the tap sits *after* the port's own validation
/// rather than beside it.
#[test]
fn the_port_invariants_still_run_before_any_measurement() {
    let (port, tap) = tapped();
    let mut blank_hash = request("turn_a", &[read("bug.rs", "read ok")]);
    blank_hash.evidence[0].provenance.content_hash = Some("   ".to_string());

    let (observed, snapshot) = build_tapped(&port, &tap, blank_hash);
    let error = observed.expect_err("a blank content hash is still rejected");
    assert_eq!(error.code, ErrorCode::InvalidCommand);
    assert_eq!(snapshot.observed_builds, 0);
}

// --- UNKNOWN, never zero -----------------------------------------------------

/// Every rate here has an empty denominator. Reporting `0.0` would claim the
/// property was measured.
#[test]
fn an_empty_denominator_is_unknown_not_zero() {
    let (port, tap) = tapped();
    let mut empty = request("turn_a", &[]);
    empty.working_set.observations.clear();
    empty.working_set.failed_verifications.clear();
    empty.evidence.clear();

    let (observed, snapshot) = build_tapped(&port, &tap, empty);
    observed.expect("an empty turn still builds");
    let sample = snapshot.recent.first().expect("one sample");

    let reads = sample
        .duplicate_reads
        .as_ref()
        .expect("a working set exists, so reads were measured");
    assert_eq!(reads.rate.denominator(), 0);
    assert_eq!(
        reads.rate.value(),
        None,
        "no read means unknown, never \"no duplicates\""
    );

    let refresh = sample
        .mutation_refresh
        .as_ref()
        .expect("refresh was measured");
    assert_eq!(refresh.mutated_paths, 0);
    assert_eq!(
        refresh.refresh_rate.value(),
        None,
        "nothing was mutated, so refresh coverage is unknown and not 0%"
    );

    let freshness = sample.freshness.as_ref().expect("coverage was measured");
    assert_eq!(freshness.coverage.value(), None, "no evidence: unknown");
    assert_eq!(freshness.authoritative_share.value(), None);

    assert_eq!(
        sample.useful_context_ratio_unavailable,
        AttributionUnavailable::NoDownstreamConsumer,
        "nothing downstream can attribute a packed entry, so it stays unavailable"
    );
    assert_eq!(
        sample.pack_churn_unavailable,
        ChurnUnavailable::PreviousPackNotRetained,
        "pack churn is UNKNOWN because no prompt text is retained"
    );
}

/// The first step of a task has no previous step: churn is UNKNOWN, and the loss
/// counter says how often that happened instead of the number quietly reading
/// zero.
#[test]
fn the_first_sample_of_a_task_has_unknown_churn() {
    let (port, tap) = tapped();
    let (_, snapshot) = build_tapped(&port, &tap, request("turn_a", &[read("bug.rs", "read ok")]));
    let sample = snapshot.recent.first().expect("one sample");
    assert_eq!(sample.working_set_churn, None);
    assert_eq!(
        sample.working_set_churn_unavailable,
        Some(ChurnUnavailable::NoRetainedPreviousStep)
    );
    assert_eq!(snapshot.loss.churn_unknown_without_previous_step, 1);
}

/// A task-less direct turn has no working set at all, so nothing about it can be
/// measured except the builder's own accounting.
#[test]
fn a_task_less_build_records_tokens_and_unknown_churn() {
    let (port, tap) = tapped();
    let mut task_less = request("turn_a", &[read("bug.rs", "read ok")]);
    task_less.task = None;
    task_less.working_set.task = None;
    task_less.working_set.active_files.clear();
    task_less.working_set.changed_files.clear();
    task_less.working_set.observations.clear();
    task_less.working_set.failed_verifications.clear();
    task_less.evidence.clear();

    let (observed, snapshot) = build_tapped(&port, &tap, task_less);
    let built = observed.expect("a task-less turn still builds");
    let sample = snapshot.recent.first().expect("one sample");
    assert_eq!(sample.task_id, None);
    assert_eq!(sample.duplicate_reads, None);
    assert_eq!(sample.working_set_churn, None);
    assert_eq!(
        sample.working_set_churn_unavailable,
        Some(ChurnUnavailable::NoTask)
    );
    assert_eq!(
        sample.estimated_input_tokens, built.estimated_input_tokens,
        "the tap records what the builder decided, not its own token math"
    );
    assert_eq!(snapshot.loss.builds_without_task, 1);
}

// --- task isolation ----------------------------------------------------------

/// The second step of a task is compared against that task's own first step.
#[test]
fn a_second_step_is_compared_against_its_own_task() {
    let (port, tap) = tapped();
    build_tapped(&port, &tap, request("turn_a", &[read("a.rs", "read ok")]))
        .0
        .unwrap();
    let (_, snapshot) = build_tapped(
        &port,
        &tap,
        request(
            "turn_a",
            &[read("a.rs", "read ok"), read("b.rs", "read ok")],
        ),
    );

    let churn = snapshot.recent[1]
        .working_set_churn
        .as_ref()
        .expect("the previous step of this task is retained");
    assert_eq!(churn.previous_active_paths, 1);
    assert_eq!(churn.entered_paths, 1, "b.rs entered the working set");
    assert_eq!(churn.left_paths, 0);
    assert_eq!(churn.churn.numerator(), 1);
    assert_eq!(churn.churn.denominator(), 1);
}

/// The counterweight: a second task must NOT inherit the first task's cursor.
/// Interleaving the two is the shape a shared runtime actually produces.
#[test]
fn a_task_never_borrows_another_tasks_previous_step() {
    let (port, tap) = tapped();
    build_tapped(&port, &tap, request("turn_a", &[read("a.rs", "read ok")]))
        .0
        .unwrap();
    build_tapped(&port, &tap, request("turn_b", &[read("z.rs", "read ok")]))
        .0
        .unwrap();

    let snapshot = tap.snapshot();
    let task_b = snapshot.recent.last().expect("the second build");
    assert_eq!(task_b.task_id.as_deref(), Some("turn_b"));
    assert_eq!(
        task_b.working_set_churn, None,
        "turn_b's first step must be UNKNOWN, never a diff against turn_a"
    );
    assert_eq!(
        task_b.working_set_churn_unavailable,
        Some(ChurnUnavailable::NoRetainedPreviousStep)
    );
    assert_eq!(snapshot.retained_task_cursors, 2);

    // turn_a resumes and is compared against turn_a again, not against turn_b.
    build_tapped(&port, &tap, request("turn_a", &[read("b.rs", "read ok")]))
        .0
        .unwrap();
    let snapshot = tap.snapshot();
    let resumed = snapshot
        .tasks
        .iter()
        .find(|task| task.task_id == "turn_a")
        .expect("turn_a keeps its own cursor");
    let churn = resumed
        .latest
        .working_set_churn
        .as_ref()
        .expect("turn_a has a previous step of its own");
    assert_eq!(churn.left_paths, 1, "a.rs left turn_a's working set");
    assert_eq!(churn.entered_paths, 1, "b.rs entered turn_a's working set");
    assert_eq!(churn.previous_active_paths, 1, "one path was held before");
    assert_eq!(resumed.steps, 2);
}

// --- bounds and loss ---------------------------------------------------------

/// The tail is bounded: an old sample leaves the reader's view and the loss
/// counter grows by exactly the number that left.
#[test]
fn the_tail_is_bounded_and_its_loss_is_counted() {
    let (port, tap) = bounded(MeasurementBounds {
        max_samples: 2,
        max_task_cursors: 8,
    });
    for index in 0..5 {
        let id = format!("turn_{index}");
        build_tapped(&port, &tap, request(&id, &[read("bug.rs", "read ok")]))
            .0
            .unwrap();
    }
    let snapshot = tap.snapshot();
    assert_eq!(snapshot.observed_builds, 5, "the builds still happened");
    assert_eq!(snapshot.retained_samples, 2);
    assert_eq!(snapshot.loss.samples_evicted, 3);
    assert_eq!(
        snapshot.recent.first().map(|sample| sample.sequence),
        Some(4),
        "the tail keeps the newest samples, oldest first"
    );
}

/// A tight cursor bound must produce counted evictions and UNKNOWN churn
/// afterwards, never a comparison against whichever task survived.
#[test]
fn an_evicted_task_cursor_makes_the_next_step_unknown_again() {
    let (port, tap) = bounded(MeasurementBounds {
        max_samples: 64,
        max_task_cursors: 1,
    });
    build_tapped(&port, &tap, request("turn_a", &[read("a.rs", "read ok")]))
        .0
        .unwrap();
    build_tapped(&port, &tap, request("turn_b", &[read("b.rs", "read ok")]))
        .0
        .unwrap();

    let snapshot = tap.snapshot();
    assert_eq!(snapshot.loss.task_cursors_evicted, 1);
    assert_eq!(snapshot.retained_task_cursors, 1);
    assert_eq!(
        snapshot.retained_samples, 2,
        "a cursor eviction must not drop an already recorded sample"
    );

    build_tapped(&port, &tap, request("turn_a", &[read("c.rs", "read ok")]))
        .0
        .unwrap();
    let snapshot = tap.snapshot();
    let sample = snapshot.recent.last().expect("the third build");
    assert_eq!(
        sample.working_set_churn, None,
        "turn_a's cursor was evicted, so its churn is UNKNOWN and not a diff \
         against turn_b"
    );
    assert_eq!(
        sample.working_set_churn_unavailable,
        Some(ChurnUnavailable::NoRetainedPreviousStep)
    );
    assert_eq!(snapshot.loss.churn_unknown_without_previous_step, 3);
}

// --- what may be retained ----------------------------------------------------

/// The retained telemetry must carry counts, denominators and the task id, and
/// nothing that came out of the prompt, the evidence, an observation or a
/// verification.
#[test]
fn the_snapshot_retains_no_prompt_source_or_reasoning_text() {
    let (port, tap) = tapped();
    let (observed, snapshot) = build_tapped(
        &port,
        &tap,
        request("turn_a", &[read("bug.rs", DETAIL_MARKER)]),
    );
    let built = observed.expect("the build succeeds");

    // The markers really are prompt content, so this is not a vacuous check.
    let rendered = serde_json::to_string(&built.messages).expect("messages serialize");
    for marker in [
        PRODUCT_MARKER,
        EVIDENCE_MARKER,
        INPUT_MARKER,
        DETAIL_MARKER,
        VERIFICATION_MARKER,
    ] {
        assert!(rendered.contains(marker), "{marker} must reach the model");
    }

    for marker in [
        PRODUCT_MARKER,
        EVIDENCE_MARKER,
        INPUT_MARKER,
        DETAIL_MARKER,
        VERIFICATION_MARKER,
        "call the retry path",
        "tests failed",
        "fix the bug",
    ] {
        assert!(
            !format!("{snapshot:?}").contains(marker),
            "retained telemetry must not carry prompt or source text ({marker})"
        );
    }
    assert_eq!(
        snapshot.recent[0].task_id.as_deref(),
        Some("turn_a"),
        "the task identifier is the only identity the sample keeps"
    );
}

/// The limits are part of the answer, not a footnote: a reader must be told that
/// these numbers are proxies and that two of them are unavailable.
#[test]
fn the_snapshot_declares_what_it_cannot_observe() {
    let (port, tap) = tapped();
    let (_, snapshot) = build_tapped(&port, &tap, request("turn_a", &[read("a.rs", "read ok")]));
    let scope = snapshot.scope;
    assert!(scope.duplicate_reads_are_path_observation_proxy);
    assert!(scope.observation_log_is_latest_action_per_path);
    assert!(
        !scope.refresh_lag_milliseconds_available,
        "no timestamp is invented for a read or a mutation"
    );
    assert!(!scope.useful_context_ratio_available);
    assert!(!scope.previous_pack_retained);
    assert!(
        !scope.tokens_are_provider_billing,
        "the token counts are the context engine's own estimate, never billing"
    );
}

/// The duplicate-read number is a property of the observation log the port was
/// given. The runtime's own tracker keeps the latest action per path, so a
/// repeated read of one path inside a turn leaves ONE observation behind it â€”
/// the snapshot says so rather than implying it counted reads.
#[test]
fn duplicate_reads_report_the_observation_log_not_a_read_count() {
    let (port, tap) = tapped();
    let (_, snapshot) = build_tapped(
        &port,
        &tap,
        request(
            "turn_a",
            &[
                read("a.rs", "read ok"),
                read("a.rs", "read ok"),
                read("b.rs", "read ok"),
            ],
        ),
    );
    let reads = snapshot.recent[0]
        .duplicate_reads
        .as_ref()
        .expect("a working set exists");
    assert_eq!(reads.read_observations, 3);
    assert_eq!(reads.distinct_paths, 2);
    assert_eq!(reads.paths_read_more_than_once, 1);
    assert_eq!(
        reads.duplicate_read_observations, 1,
        "the repeated read is visible in the log this build was handed"
    );
    assert!(snapshot.scope.observation_log_is_latest_action_per_path);
}

/// A mutation nobody read back stays visible in the refresh numbers instead of
/// disappearing into a zero.
#[test]
fn a_mutation_nobody_reads_back_is_visible_in_the_refresh_rate() {
    let (port, tap) = tapped();
    let (_, snapshot) = build_tapped(&port, &tap, request("turn_a", &[write("bug.rs")]));
    let refresh = snapshot.recent[0]
        .mutation_refresh
        .as_ref()
        .expect("refresh was measured");
    assert_eq!(refresh.mutated_paths, 1);
    assert_eq!(refresh.refreshed_paths, 0);
    assert_eq!(refresh.unrefreshed_paths, 1);
    assert_eq!(refresh.refresh_rate.denominator(), 1);
    assert_eq!(refresh.refresh_rate.value(), Some(0.0));
    assert!(
        !refresh.hash_coverage_unavailable,
        "the working set carried a hash, so hash coverage is measured, not unknown"
    );
}
