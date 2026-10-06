//! P5 runtime MEASUREMENT tap: observational instrumentation on the real
//! `ContextPort::build`.
//!
//! This is a **tap**, not a second context engine. It is attached to the
//! production [`ContextCorePort`](super::context::ContextCorePort) and reads the
//! very working set, evidence set and context pack that one build already
//! produced. Every number it keeps is derived through `wind_context::measurement`,
//! which owns the metric semantics; this module owns nothing but *where the
//! samples go* and *what may be kept*.
//!
//! Four rules are enforced by construction, not left to the reader:
//!
//! 1. **Behaviour is untouched.** The tap prepares its read model *before* the
//!    builder consumes those models and records *only* after the builder returned
//!    `Ok`. Prompt text, pack selection, truncation, budget and every error stay
//!    exactly what `build_context` decided.
//! 2. **Nothing derived from content is retained.** A retained sample holds
//!    counts, denominators, rates and the task identifier. No message, no
//!    rendered pack entry, no evidence payload, no hypothesis text, no
//!    reasoning. The per-task cursor keeps normalized paths and captured hashes
//!    only, because that is the whole read model `WorkingSetChurn` compares.
//! 3. **State is bounded and its loss is counted.** The sample tail and the
//!    per-task cursor map both have a fixed capacity; whatever falls out of them
//!    is counted in [`MeasurementLoss`], never silently dropped.
//! 4. **Measurement can never fail a model step.** A poisoned lock is recovered
//!    (and counted) and a panic inside the measurement path is caught (and
//!    counted). Neither reaches the caller, because a telemetry tap that can
//!    break a turn is worse than no telemetry at all.

use std::collections::{BTreeMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::{Mutex, MutexGuard};
use wind_context::{
    AttributionUnavailable, ContextMeasurement, ContextPack, DuplicateReads, EvidenceSet,
    FileState, FreshnessCoverage, MutationRefresh, Rate, WorkingSet, WorkingSetChurn,
    WorkingSetParts,
};

/// Fixed capacities of the collector, so a long or wide turn cannot grow process
/// memory without bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasurementBounds {
    /// Recent samples kept for a reader. Older samples are dropped and counted.
    pub max_samples: usize,
    /// Tasks whose previous-step cursor is kept for churn. A task whose cursor
    /// falls out of this bound gets UNKNOWN churn on its next step, never a
    /// comparison against whatever task happens to be resident.
    pub max_task_cursors: usize,
}

impl MeasurementBounds {
    /// The bounds the composition root installs.
    pub const DEFAULT: Self = Self {
        max_samples: 64,
        max_task_cursors: 8,
    };
}

/// What this tap can and cannot say, restated inside every snapshot.
///
/// Each flag is a limitation of this call site, not a wish: every one of them
/// names something the adapter genuinely cannot observe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasurementScope {
    /// `DuplicateReads` counts successful, non-mutating observations that carry
    /// a path. That is a path-observation proxy, never a count of physical
    /// reads.
    pub duplicate_reads_are_path_observation_proxy: bool,
    /// The working set the agent hands the port keeps the LATEST action per
    /// path and is bounded by the loop's working-set limit. Two reads of one
    /// path inside a turn therefore collapse into a single observation, so the
    /// proxy read here cannot observe a repeat read at all. What is reported
    /// describes the observation log this build was given — never lifetime read
    /// calls.
    pub observation_log_is_latest_action_per_path: bool,
    /// Refresh is measured as coverage of mutated paths. No observation carries
    /// a timestamp, so a lag in milliseconds is unavailable — not zero.
    pub refresh_lag_milliseconds_available: bool,
    /// Nothing downstream of a build maps a packed entry to what a consumer did
    /// with it, so `useful_context_ratio` stays unavailable.
    pub useful_context_ratio_available: bool,
    /// A context pack holds rendered, model-facing text. The tap never retains
    /// one, so pack churn is UNKNOWN rather than diffed against a stored prompt.
    pub previous_pack_retained: bool,
    /// `estimated_input_tokens` / `dropped_history` are the context engine's own
    /// bytes/4 estimate over a successful build. They are neither provider
    /// reported usage nor billing.
    pub tokens_are_provider_billing: bool,
}

impl MeasurementScope {
    /// The scope this call site can honestly claim.
    pub const fn observed() -> Self {
        Self {
            duplicate_reads_are_path_observation_proxy: true,
            observation_log_is_latest_action_per_path: true,
            refresh_lag_milliseconds_available: false,
            useful_context_ratio_available: false,
            previous_pack_retained: false,
            tokens_are_provider_billing: false,
        }
    }
}

/// Why a churn number is missing. UNKNOWN is a value here, never `0.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChurnUnavailable {
    /// The build carried no task, so no working set exists and nothing to
    /// compare exists either.
    NoTask,
    /// The first step of this task, or the previous step's cursor fell out of the
    /// bound. Churn is UNKNOWN, and never a comparison with another task.
    NoRetainedPreviousStep,
    /// Pack churn stays UNKNOWN because retaining a context pack would mean
    /// retaining model-facing prompt text.
    PreviousPackNotRetained,
}

/// Duplicate retrieval, reduced to counts and one rate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateReadsSample {
    pub rate: Rate,
    pub read_observations: u64,
    pub duplicate_read_observations: u64,
    pub distinct_paths: u64,
    pub paths_read_more_than_once: u64,
    pub failed_read_observations: u64,
    pub pathless_observations: u64,
}

/// Refresh after mutation, reduced to counts and two rates. No millisecond lag:
/// an observation carries no timestamp, so none is invented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationRefreshSample {
    pub refresh_rate: Rate,
    pub hash_coverage: Rate,
    pub hash_coverage_unavailable: bool,
    pub mutated_paths: u64,
    pub refreshed_paths: u64,
    pub unrefreshed_paths: u64,
    pub with_captured_hash: u64,
    pub without_captured_hash: u64,
}

/// Stale / fresh / unknown evidence coverage, reduced to counts and rates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshnessSample {
    pub coverage: Rate,
    pub verifiable_coverage: Rate,
    pub authoritative_share: Rate,
    pub total_units: u64,
    pub fresh_units: u64,
    pub stale_units: u64,
    pub unknown_units: u64,
    pub complete_provenance_units: u64,
    pub authoritative_units: u64,
    pub stale_units_on_changed_paths: u64,
    pub stale_units_on_read_paths: u64,
}

/// Working-set turnover between two steps of the SAME task, reduced to counts
/// and two rates. Path lists are deliberately dropped: a sample is telemetry,
/// not a working-set copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingSetChurnSample {
    pub churn: Rate,
    pub hash_move: Rate,
    pub previous_active_paths: u64,
    pub entered_paths: u64,
    pub left_paths: u64,
    pub changed_entered_paths: u64,
    pub changed_left_paths: u64,
    pub hash_moved_paths: u64,
}

fn duplicate_reads_sample(measured: &DuplicateReads) -> DuplicateReadsSample {
    DuplicateReadsSample {
        rate: measured.rate(),
        read_observations: measured.read_observations,
        duplicate_read_observations: measured.duplicate_read_observations,
        distinct_paths: measured.distinct_paths,
        paths_read_more_than_once: measured.paths_read_more_than_once,
        failed_read_observations: measured.failed_read_observations,
        pathless_observations: measured.pathless_observations,
    }
}

fn mutation_refresh_sample(measured: &MutationRefresh) -> MutationRefreshSample {
    MutationRefreshSample {
        refresh_rate: measured.refresh_rate(),
        hash_coverage: measured.hash_coverage(),
        hash_coverage_unavailable: measured.hash_coverage_is_unknown(),
        mutated_paths: measured.mutated_paths.len() as u64,
        refreshed_paths: measured.refreshed_paths.len() as u64,
        unrefreshed_paths: measured.unrefreshed_paths.len() as u64,
        with_captured_hash: measured.with_captured_hash,
        without_captured_hash: measured.without_captured_hash,
    }
}

fn freshness_sample(measured: &FreshnessCoverage) -> FreshnessSample {
    FreshnessSample {
        coverage: measured.coverage(),
        verifiable_coverage: measured.verifiable_coverage(),
        authoritative_share: measured.authoritative_share(),
        total_units: measured.total_units,
        fresh_units: measured.fresh_units,
        stale_units: measured.stale_units,
        unknown_units: measured.unknown_units,
        complete_provenance_units: measured.complete_provenance_units,
        authoritative_units: measured.authoritative_units,
        stale_units_on_changed_paths: measured.stale_units_on_changed_paths,
        stale_units_on_read_paths: measured.stale_units_on_read_paths,
    }
}

fn working_set_churn_sample(measured: &WorkingSetChurn) -> WorkingSetChurnSample {
    WorkingSetChurnSample {
        churn: measured.churn(),
        hash_move: measured.hash_move(),
        previous_active_paths: measured.previous_active_paths,
        entered_paths: measured.entered_paths.len() as u64,
        left_paths: measured.left_paths.len() as u64,
        changed_entered_paths: measured.changed_entered_paths.len() as u64,
        changed_left_paths: measured.changed_left_paths.len() as u64,
        hash_moved_paths: measured.hash_moved_paths.len() as u64,
    }
}

/// One successful context build, as this tap is allowed to remember it.
///
/// `Option` means UNKNOWN, never zero: `duplicate_reads` is `None` for a build
/// with no working set, and `working_set_churn` is `None` when no matching
/// previous step was retained.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextBuildSample {
    /// Process-local monotonic counter of recorded builds. It counts builds this
    /// tap observed, not durable rows and not model calls.
    pub sequence: u64,
    pub task_id: Option<String>,
    pub message_count: u64,
    /// The context engine's own estimate (bytes/4) for this build. Not a
    /// provider count, not billing — see [`MeasurementScope`].
    pub estimated_input_tokens: u64,
    pub dropped_history: u64,
    pub duplicate_reads: Option<DuplicateReadsSample>,
    pub mutation_refresh: Option<MutationRefreshSample>,
    pub freshness: Option<FreshnessSample>,
    pub working_set_churn: Option<WorkingSetChurnSample>,
    pub working_set_churn_unavailable: Option<ChurnUnavailable>,
    pub pack_churn_unavailable: ChurnUnavailable,
    pub useful_context_ratio_unavailable: AttributionUnavailable,
}

/// Everything the tap could not keep, or could not do, counted rather than
/// hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MeasurementLoss {
    /// Samples pushed out of the bounded tail.
    pub samples_evicted: u64,
    /// Task cursors dropped to stay inside the bound.
    pub task_cursors_evicted: u64,
    /// Steps whose churn was UNKNOWN because no previous step of that task was
    /// still retained.
    pub churn_unknown_without_previous_step: u64,
    /// Successful builds that carried no task at all.
    pub builds_without_task: u64,
    /// Measurement code panicked; the build result itself was already decided.
    pub measurement_panics: u64,
    /// A poisoned lock was recovered instead of propagated into a model step.
    pub lock_poison_recoveries: u64,
}

/// Per-task view. Churn is only ever reported inside one task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSnapshot {
    pub task_id: String,
    /// Steps recorded since this task's cursor was (re)created. It restarts
    /// after an eviction, and that eviction is counted in [`MeasurementLoss`].
    pub steps: u64,
    pub last_sequence: u64,
    pub latest: ContextBuildSample,
}

/// A read-only view of everything the tap currently holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMeasurementSnapshot {
    pub scope: MeasurementScope,
    pub bounds: MeasurementBounds,
    /// Successful builds recorded by this tap in this process. Not a durable
    /// count, not a lifetime read count, not a billing figure.
    pub observed_builds: u64,
    pub retained_samples: usize,
    pub retained_task_cursors: usize,
    pub loss: MeasurementLoss,
    pub tasks: Vec<TaskSnapshot>,
    /// The bounded tail, oldest first.
    pub recent: Vec<ContextBuildSample>,
}

/// The read models one build produced, handed over for preparation.
pub struct ContextTapInput<'a> {
    pub task_id: Option<&'a str>,
    /// `None` for a task-less direct turn — the adapter only builds a working
    /// set when the request carries a task.
    pub working_set: Option<&'a WorkingSet>,
    pub evidence: &'a EvidenceSet,
    /// The pack THIS build assembled. Borrowed for the measurement call and
    /// never retained.
    pub pack: Option<&'a ContextPack>,
}

/// The builder's own accounting for a successful build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildOutcome {
    pub message_count: u64,
    pub estimated_input_tokens: u64,
    pub dropped_history: u64,
}

/// What [`ContextMeasurementTap::prepare`] computed before the builder consumed
/// its models. Opaque to callers: the only thing to do with it is hand it back
/// to [`ContextMeasurementTap::record`] after the build succeeded.
pub struct PreparedMeasurement {
    task_id: Option<String>,
    duplicate_reads: Option<DuplicateReadsSample>,
    mutation_refresh: Option<MutationRefreshSample>,
    freshness: Option<FreshnessSample>,
    working_set_churn: Option<WorkingSetChurnSample>,
    churn_unavailable: Option<ChurnUnavailable>,
    cursor: Option<WorkingSet>,
}

/// The reduced read model the next step of one task is compared against.
///
/// `WorkingSetChurn` reads active paths, changed paths and captured hashes, so
/// this cursor keeps exactly those: no observation detail, no question, no
/// hypothesis statement, no rendered pack entry.
struct TaskCursor {
    task_id: String,
    sequence: u64,
    steps: u64,
    latest: ContextBuildSample,
    previous_working_set: WorkingSet,
}

#[derive(Default)]
struct TapState {
    observed_builds: u64,
    sequence: u64,
    loss: MeasurementLoss,
    recent: VecDeque<ContextBuildSample>,
    cursors: BTreeMap<String, TaskCursor>,
}

/// The bounded, observational collector attached to the production context
/// port. Cheap to hold, never able to fail a turn.
pub struct ContextMeasurementTap {
    bounds: MeasurementBounds,
    scope: MeasurementScope,
    state: Mutex<TapState>,
}

impl Default for ContextMeasurementTap {
    fn default() -> Self {
        Self::new()
    }
}

impl ContextMeasurementTap {
    /// A tap with [`MeasurementBounds::DEFAULT`].
    pub fn new() -> Self {
        Self::with_bounds(MeasurementBounds::DEFAULT)
    }

    /// A tap with explicit bounds. A zero bound is raised to one: a collector
    /// that cannot hold even one sample could only report its own emptiness.
    pub fn with_bounds(bounds: MeasurementBounds) -> Self {
        Self {
            bounds: MeasurementBounds {
                max_samples: bounds.max_samples.max(1),
                max_task_cursors: bounds.max_task_cursors.max(1),
            },
            scope: MeasurementScope::observed(),
            state: Mutex::new(TapState::default()),
        }
    }

    pub fn bounds(&self) -> MeasurementBounds {
        self.bounds
    }

    pub fn scope(&self) -> MeasurementScope {
        self.scope
    }

    /// Measure one build's read models. Call this while the models are still
    /// owned by the caller, before the builder consumes them. Returns `None`
    /// only when the measurement itself failed; that is counted, and the build
    /// proceeds exactly as if the tap did not exist.
    pub fn prepare(&self, input: ContextTapInput<'_>) -> Option<PreparedMeasurement> {
        match std::panic::catch_unwind(AssertUnwindSafe(|| self.prepare_inner(input))) {
            Ok(prepared) => prepared,
            Err(_) => {
                self.count_panic();
                None
            }
        }
    }

    /// Record a build that returned `Ok`. A failed build is never recorded: the
    /// numbers would describe a prompt that was never sent.
    pub fn record(&self, prepared: PreparedMeasurement, outcome: BuildOutcome) {
        if std::panic::catch_unwind(AssertUnwindSafe(|| self.record_inner(prepared, outcome)))
            .is_err()
        {
            self.count_panic();
        }
    }

    /// Everything the tap holds right now, and everything it lost getting here.
    pub fn snapshot(&self) -> ContextMeasurementSnapshot {
        let state = self.lock();
        let mut tasks: Vec<TaskSnapshot> = state
            .cursors
            .values()
            .map(|cursor| TaskSnapshot {
                task_id: cursor.task_id.clone(),
                steps: cursor.steps,
                last_sequence: cursor.sequence,
                latest: cursor.latest.clone(),
            })
            .collect();
        tasks.sort_by(|left, right| left.task_id.cmp(&right.task_id));
        ContextMeasurementSnapshot {
            scope: self.scope,
            bounds: self.bounds,
            observed_builds: state.observed_builds,
            retained_samples: state.recent.len(),
            retained_task_cursors: state.cursors.len(),
            loss: state.loss,
            tasks,
            recent: state.recent.iter().cloned().collect(),
        }
    }

    fn prepare_inner(&self, input: ContextTapInput<'_>) -> Option<PreparedMeasurement> {
        let Some(working_set) = input.working_set else {
            return Some(PreparedMeasurement {
                task_id: input.task_id.map(str::to_string),
                duplicate_reads: None,
                mutation_refresh: None,
                freshness: None,
                working_set_churn: None,
                churn_unavailable: Some(ChurnUnavailable::NoTask),
                cursor: None,
            });
        };
        let task_id = input
            .task_id
            .map(str::to_string)
            .unwrap_or_else(|| working_set.task().id().to_string());
        // The cursor is keyed by the task id the read model carries, and
        // `ContextMeasurement::of_with_previous` re-checks that identity before
        // it forms a churn sample. A foreign task therefore cannot be compared
        // even if a caller reached this path.
        let previous_working_set = self
            .lock()
            .cursors
            .get(&task_id)
            .map(|cursor| cursor.previous_working_set.clone());
        let measurement = ContextMeasurement::of_with_previous(
            working_set,
            input.evidence,
            previous_working_set.as_ref(),
            // The previous pack is never retained (see `MeasurementScope`), so
            // pack churn is UNKNOWN rather than diffed against a stored prompt.
            None,
            input.pack,
        );
        Some(PreparedMeasurement {
            task_id: Some(task_id),
            duplicate_reads: Some(duplicate_reads_sample(&measurement.duplicate_reads)),
            mutation_refresh: Some(mutation_refresh_sample(&measurement.mutation_refresh)),
            freshness: Some(freshness_sample(&measurement.freshness)),
            working_set_churn: measurement
                .working_set_churn
                .as_ref()
                .map(working_set_churn_sample),
            churn_unavailable: if measurement.working_set_churn.is_some() {
                None
            } else {
                Some(ChurnUnavailable::NoRetainedPreviousStep)
            },
            cursor: Some(reduced_cursor(working_set)),
        })
    }

    fn record_inner(&self, prepared: PreparedMeasurement, outcome: BuildOutcome) {
        let mut state = self.lock();
        state.observed_builds += 1;
        state.sequence += 1;
        let sequence = state.sequence;
        let sample = ContextBuildSample {
            sequence,
            task_id: prepared.task_id.clone(),
            message_count: outcome.message_count,
            estimated_input_tokens: outcome.estimated_input_tokens,
            dropped_history: outcome.dropped_history,
            duplicate_reads: prepared.duplicate_reads,
            mutation_refresh: prepared.mutation_refresh,
            freshness: prepared.freshness,
            working_set_churn: prepared.working_set_churn,
            working_set_churn_unavailable: prepared.churn_unavailable,
            pack_churn_unavailable: ChurnUnavailable::PreviousPackNotRetained,
            useful_context_ratio_unavailable: AttributionUnavailable::NoDownstreamConsumer,
        };
        if prepared.churn_unavailable == Some(ChurnUnavailable::NoRetainedPreviousStep) {
            state.loss.churn_unknown_without_previous_step += 1;
        }
        match prepared.cursor {
            Some(cursor) => {
                if let Some(task_id) = prepared.task_id {
                    self.remember(&mut state, task_id, sequence, sample.clone(), cursor);
                }
            }
            None => state.loss.builds_without_task += 1,
        }
        state.recent.push_back(sample);
        while state.recent.len() > self.bounds.max_samples {
            state.recent.pop_front();
            state.loss.samples_evicted += 1;
        }
    }

    /// Store this step as the previous step of its task, evicting the oldest
    /// cursor when the bound is reached. Eviction is what makes the next step of
    /// that task UNKNOWN; it is counted, never silent.
    fn remember(
        &self,
        state: &mut TapState,
        task_id: String,
        sequence: u64,
        latest: ContextBuildSample,
        previous_working_set: WorkingSet,
    ) {
        let steps = state
            .cursors
            .get(&task_id)
            .map_or(0, |cursor| cursor.steps)
            .saturating_add(1);
        state.cursors.insert(
            task_id.clone(),
            TaskCursor {
                task_id,
                sequence,
                steps,
                latest,
                previous_working_set,
            },
        );
        while state.cursors.len() > self.bounds.max_task_cursors {
            let Some(oldest) = state
                .cursors
                .values()
                .min_by_key(|cursor| cursor.sequence)
                .map(|cursor| cursor.task_id.clone())
            else {
                break;
            };
            state.cursors.remove(&oldest);
            state.loss.task_cursors_evicted += 1;
        }
    }

    /// Take the lock, recovering from poisoning instead of propagating it.
    ///
    /// A poisoned lock means some earlier holder panicked; the state it guards is
    /// plain counters and bounded buffers, so recovering is safe, and a
    /// telemetry tap that can fail a model step would be a bug of its own.
    fn lock(&self) -> MutexGuard<'_, TapState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                self.state.clear_poison();
                guard.loss.lock_poison_recoveries += 1;
                guard
            }
        }
    }

    fn count_panic(&self) {
        self.lock().loss.measurement_panics += 1;
    }
}

/// Keep only what `WorkingSetChurn` compares: paths and captured hashes.
fn reduced_cursor(working_set: &WorkingSet) -> WorkingSet {
    let file = |state: &FileState| FileState {
        path: state.path.clone(),
        // The detail is observation text the next step does not compare.
        detail: String::new(),
        succeeded: state.succeeded,
        mutating: state.mutating,
        hash: state.hash.clone(),
    };
    WorkingSet::from_parts(
        wind_context::TaskScope::new(working_set.task().id(), ""),
        WorkingSetParts {
            active_files: working_set.active_files().iter().map(file).collect(),
            changed_files: working_set.changed_files().iter().map(file).collect(),
            ..WorkingSetParts::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_context::{RuntimeObservation, TaskScope};

    fn working_set(task: &str, observations: &[(&str, bool)]) -> WorkingSet {
        let scope = TaskScope::new(task, "fix the bug");
        let mut set = WorkingSet::new(scope.clone());
        for (path, mutating) in observations {
            set.apply_observation(
                &scope,
                RuntimeObservation {
                    path: Some((*path).to_string()),
                    detail: if *mutating { "edited ok" } else { "read ok" }.to_string(),
                    succeeded: true,
                    mutating: *mutating,
                },
            )
            .expect("owning task");
        }
        set
    }

    fn outcome() -> BuildOutcome {
        BuildOutcome {
            message_count: 2,
            estimated_input_tokens: 128,
            dropped_history: 0,
        }
    }

    /// The whole point of the tap: a poisoned telemetry lock must not be able to
    /// fail the build it is observing.
    #[test]
    fn a_poisoned_lock_never_fails_a_build() {
        let tap = std::sync::Arc::new(ContextMeasurementTap::new());
        let poisoner = std::sync::Arc::clone(&tap);
        let panicked = std::thread::spawn(move || {
            let _guard = poisoner.state.lock().expect("unpoisoned at first");
            panic!("measurement holder panicked");
        })
        .join();
        assert!(panicked.is_err(), "the poisoning thread must have panicked");

        let set = working_set("turn_a", &[("a.rs", false)]);
        let prepared = tap
            .prepare(ContextTapInput {
                task_id: Some("turn_a"),
                working_set: Some(&set),
                evidence: &EvidenceSet::new(),
                pack: None,
            })
            .expect("measurement prepares");
        tap.record(prepared, outcome());

        let snapshot = tap.snapshot();
        assert_eq!(snapshot.loss.lock_poison_recoveries, 1);
        assert_eq!(snapshot.observed_builds, 1, "the build was still measured");
        assert_eq!(snapshot.loss.measurement_panics, 0);
    }

    #[test]
    fn the_reduced_cursor_keeps_no_observation_detail() {
        let set = working_set("turn_a", &[("a.rs", true)]);
        let cursor = reduced_cursor(&set);
        assert_eq!(cursor.active_files().len(), 1);
        assert_eq!(cursor.changed_files().len(), 1);
        assert_eq!(cursor.active_files()[0].path, "a.rs");
        assert_eq!(
            cursor.active_files()[0].detail,
            "",
            "the cursor is a read model for churn, not a copy of the run's text"
        );
        assert!(cursor.observations().is_empty());
        assert_eq!(
            cursor.task().description(),
            "",
            "task text is prompt content"
        );
    }
}
