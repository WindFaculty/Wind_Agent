//! P5 measurement instrumentation for the Context Engine.
//!
//! This module **measures**; it never changes behaviour. Nothing here is
//! mutates a build, mutation or selection decision; no function takes a
//! `&mut WorkingSet`/`&mut EvidenceSet`. The adapter tap invokes these pure
//! functions on the context build's existing read models. Every metric reads
//! model that already exists:
//!
//! ```text
//! WorkingSet::observations()   ──► duplicate reads, refresh after mutation
//! WorkingSet (two read models) ──► working-set churn        (one task only)
//! WorkingSet::active/changed   ──► captured-hash coverage of mutated paths
//! EvidenceSet::items()         ──► stale/fresh/unknown evidence coverage
//! ContextPack (two read models)──► pack-level churn        (one task id only)
//! ```
//!
//! Five rules are enforced here rather than left to the reader:
//!
//! 1. **Every rate carries its own denominator, and an empty denominator is
//!    `unknown`, never `0.0`.** [`Rate`] is the only way these numbers become a
//!    value, and [`Rate::value`] returns `None` when the denominator is zero.
//! 2. **A numerator that cannot be true is unknown, not a number.**
//!    [`Rate::new`] refuses to divide a bounded proportion whose numerator
//!    exceeds its denominator — an inconsistent read model yields no ratio at
//!    all rather than a plausible one.
//! 3. **An observation that cannot be attributed is unknown, not guessed.**
//!    A rejected write is *not* proof that the file stayed as it was: it may
//!    have applied before the runtime rejected it, and this crate cannot tell.
//!    So a mutating observation of either outcome conservatively ends the
//!    content epoch of its path, and the rates that depend on attributing a
//!    later read become [`Rate::unavailable`] for the affected window — with
//!    the raw observed counts kept, never replaced by zeros.
//! 4. **A missing fact is unknown, not the opposite fact.** A path whose
//!    *current* content hash was never captured is not a path whose content
//!    stood still: it leaves the denominator of the hash comparison instead of
//!    being counted as unmoved. The churn lookup `current_captured_hash` refuses
//!    to substitute a hash captured before a later observation.
//! 5. **Churn never crosses a task.** A working set belongs to exactly one
//!    `TaskScope` (P16.4), so diffing two tasks would report every path of one
//!    as turnover of the other. [`WorkingSetChurn::between`] refuses such a
//!    pair. A *pack* carries no unique task id at all — only a rendered
//!    description two different tasks may share — so [`PackChurn::between`]
//!    refuses unconditionally and [`PackChurn::between_scoped`] is the only
//!    entry point that can produce a comparable sample.
//!
//! One distinction is named because it is easy to collapse: **stored** hash
//! coverage (can this path be tied to a captured hash at all — see
//! [`MutationRefresh::hash_coverage`]) is not **current** freshness (does the
//! captured hash describe the file as it is now — see [`current_captured_hash`]).
//! Only the second can support a freshness claim.
//!
//! `useful_context_ratio` is deliberately **unavailable** here. Attributing
//! retrieved context to a later reference or action needs a mapping from a
//! packed entry to what a downstream consumer did with it, and no read model in
//! this crate carries it: the pack records what the model *saw*, never what it
//! later used. See [`UsefulContextRatio`].

use crate::evidence::EvidenceSet;
use crate::history::RuntimeObservation;
use crate::pack::{ContextPack, PackEntry, PackSectionKind};
use crate::working_set::WorkingSet;
use std::collections::{BTreeMap, BTreeSet};

/// A ratio that is explicitly unknown rather than zero when it has no
/// denominator, or when the observation behind it could not be attributed.
///
/// The type exists so that "no observation was recorded" — and "the
/// observation recorded is not enough to decide" — can never be read as "no
/// waste happened": the difference the P5 exit gate depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    numerator: u64,
    denominator: u64,
    bounded: bool,
    available: bool,
}

impl Rate {
    /// A bounded proportion (`0.0 ..= 1.0` when it exists).
    ///
    /// A numerator larger than the denominator is an inconsistent read model,
    /// so [`Self::value`] reports it as unknown rather than dividing anyway.
    pub const fn new(numerator: u64, denominator: u64) -> Self {
        Self {
            numerator,
            denominator,
            bounded: true,
            available: true,
        }
    }

    /// An unbounded ratio — a churn multiple may legitimately exceed `1.0`.
    ///
    /// Only an empty denominator makes it unknown.
    pub const fn multiple(numerator: u64, denominator: u64) -> Self {
        Self {
            numerator,
            denominator,
            bounded: false,
            available: true,
        }
    }

    /// A rate whose observation exists but cannot be turned into a ratio.
    ///
    /// Both raw counts are kept exactly as observed, so a caller can still name
    /// how much was seen — reporting them as `0` would erase the evidence the
    /// refusal is based on. [`Self::denominator`] therefore keeps its real
    /// value even though [`Self::value`] is `None`.
    ///
    /// Use this when the read model cannot attribute the observation, never to
    /// silence an inconvenient numerator.
    pub const fn unavailable(numerator: u64, denominator: u64) -> Self {
        // `bounded` is never consulted for an unavailable rate: the question
        // "is this a proportion?" is not what makes it unavailable.
        Self {
            numerator,
            denominator,
            bounded: false,
            available: false,
        }
    }

    pub const fn numerator(self) -> u64 {
        self.numerator
    }

    pub const fn denominator(self) -> u64 {
        self.denominator
    }

    /// True when this rate has a denominator to divide by.
    ///
    /// An [`Self::unavailable`] rate keeps its observed denominator, so this
    /// stays true for it: the counts were recorded, only the ratio is refused.
    pub const fn has_denominator(self) -> bool {
        self.denominator > 0
    }

    /// False when the rate was built with [`Self::unavailable`]: the counts
    /// exist, but the read model does not support a ratio over them.
    pub const fn is_available(self) -> bool {
        self.available
    }

    /// The value, or `None` when it cannot be trusted.
    pub fn value(self) -> Option<f64> {
        if !self.available {
            return None;
        }
        if self.denominator == 0 {
            return None;
        }
        if self.bounded && self.numerator > self.denominator {
            return None;
        }
        Some(self.numerator as f64 / self.denominator as f64)
    }
}

/// Duplicate retrieval, with the denominator written down.
///
/// The denominator is successful, non-mutating observations that carry a path.
/// This is a read proxy: `RuntimeObservation` has no typed operation kind or
/// per-observation content hash, so this metric cannot prove physical reads.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DuplicateReads {
    /// Denominator: successful reads of a path.
    pub read_observations: u64,
    /// Numerator: reads of a path this run already read, with no mutation of
    /// that path in between.
    ///
    /// A read *after* a mutation of the same path is a refresh, not a
    /// duplicate: it exists precisely because the content may have moved. The
    /// content hash that would confirm this is not carried per observation, so
    /// a mutating observation is the only observable proxy. Every mutating
    /// observation ends the epoch — **including a rejected one**, because
    /// "the runtime rejected the write" is not a proof that nothing reached
    /// the file. Such a path is named in
    /// [`Self::uncertain_mutating_paths`] and the rate becomes UNKNOWN.
    pub duplicate_read_observations: u64,
    /// Distinct paths read.
    pub distinct_paths: u64,
    /// Paths read more than once.
    pub paths_read_more_than_once: u64,
    /// Failed reads: outside the denominator and reported, never hidden.
    pub failed_read_observations: u64,
    /// Rejected mutations: counted, and never counted as proof the file was
    /// left alone.
    pub failed_mutating_observations: u64,
    /// Paths carrying a rejected mutation that no later known-successful
    /// mutation settled.
    ///
    /// While this list is non-empty, whether a later read of those paths was a
    /// refresh or a duplicate is **unknowable from this read model**, so
    /// [`Self::rate`] is [`Rate::unavailable`] for the whole observation
    /// window rather than a guess about the affected paths only.
    pub uncertain_mutating_paths: Vec<String>,
    /// Observations about no file (a process exit, a verification): also
    /// outside the denominator.
    pub pathless_observations: u64,
}

impl DuplicateReads {
    /// Measure the read half of a run's observation log.
    pub fn of(observations: &[RuntimeObservation]) -> Self {
        let mut reads_per_path: BTreeMap<String, u64> = BTreeMap::new();
        let mut total_reads_per_path: BTreeMap<String, u64> = BTreeMap::new();
        let mut epoch_open: BTreeSet<String> = BTreeSet::new();
        let mut uncertain: BTreeSet<String> = BTreeSet::new();
        let mut measured = Self::default();
        for observation in observations {
            let Some(raw_path) = observation.path.as_deref() else {
                measured.pathless_observations += 1;
                continue;
            };
            let path = normalize_path(raw_path);
            if observation.mutating {
                // Conservative: *any* mutating observation ends the previous
                // content epoch of this path. A rejected write is not evidence
                // that the content stayed put, so the read that follows it can
                // be neither proven a duplicate nor proven a refresh.
                epoch_open.insert(path.clone());
                if observation.succeeded {
                    // A known-successful write settles what the rejected one
                    // left open: the content did move, at a known point.
                    uncertain.remove(&path);
                } else {
                    measured.failed_mutating_observations += 1;
                    uncertain.insert(path);
                }
                continue;
            }
            if !observation.succeeded {
                measured.failed_read_observations += 1;
                continue;
            }
            measured.read_observations += 1;
            *total_reads_per_path.entry(path.clone()).or_insert(0) += 1;
            // The first read after a mutating observation is not countable as a
            // duplicate: the content may have moved under it.
            if epoch_open.remove(&path) {
                reads_per_path.insert(path, 1);
                continue;
            }
            let seen = reads_per_path.entry(path).or_insert(0);
            if *seen > 0 {
                measured.duplicate_read_observations += 1;
            }
            *seen += 1;
        }
        measured.distinct_paths = total_reads_per_path.len() as u64;
        measured.paths_read_more_than_once = total_reads_per_path
            .values()
            .filter(|count| **count > 1)
            .count() as u64;
        measured.uncertain_mutating_paths = uncertain.into_iter().collect();
        measured
    }

    /// Duplicate reads per successful read. `None` when nothing was read, which
    /// means *unknown*, not *no duplicates*; and
    /// [`Rate::unavailable`] — still `None` — when a rejected mutation left the
    /// attribution unknowable.
    pub fn rate(&self) -> Rate {
        let numerator = self.duplicate_read_observations;
        let denominator = self.read_observations;
        if self.rate_is_unknown() {
            return Rate::unavailable(numerator, denominator);
        }
        Rate::new(numerator, denominator)
    }

    /// True when the duplicate rate is UNKNOWN because a rejected mutation was
    /// never settled, and not because the denominator was empty.
    pub fn rate_is_unknown(&self) -> bool {
        !self.uncertain_mutating_paths.is_empty()
    }
}

/// How far the context behind a mutation is refreshed.
///
/// Denominator: distinct paths this run **successfully** mutated. Numerator: the
/// ones that had a successful, non-mutating read *after* their last known
/// mutation. A mutated path nobody read back is reported by name in
/// [`Self::unrefreshed_paths`] instead of disappearing into a rate.
///
/// A rejected mutation is counted separately and never folded into either:
/// whether it moved the file is unknown, so it cannot enter the denominator and
/// it cannot certify that content read before it is still current. It is
/// named in [`Self::uncertain_mutating_paths`], and while any path is named
/// there [`Self::refresh_rate`] is [`Rate::unavailable`] — the raw counts stay.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MutationRefresh {
    /// Denominator: distinct paths with a known-successful mutation, sorted.
    pub mutated_paths: Vec<String>,
    /// Known-mutated paths refreshed by a later read, sorted.
    pub refreshed_paths: Vec<String>,
    /// Known-mutated paths with no later read, sorted.
    pub unrefreshed_paths: Vec<String>,
    /// Paths this run tried to mutate and the runtime rejected, with no
    /// successful mutation anywhere in the run. Reported by name: an
    /// unsuccessful write is not silence, and it is not a change either.
    pub failed_mutated_paths: Vec<String>,
    /// Paths whose freshness at the end of the run is UNKNOWN because a
    /// rejected mutation of the same path was never settled by a later
    /// successful mutation or read.
    pub uncertain_mutating_paths: Vec<String>,
    /// Mutated paths whose working set stores a content hash somewhere.
    ///
    /// **Stored** coverage, not current freshness — see
    /// [`Self::hash_coverage`].
    pub with_captured_hash: u64,
    /// Mutated paths with no stored hash: their freshness is UNKNOWN, not fresh.
    pub without_captured_hash: u64,
    hash_coverage_known: bool,
}

impl MutationRefresh {
    /// Measure refresh behaviour from the observation log alone.
    pub fn of(observations: &[RuntimeObservation]) -> Self {
        let mut mutated: BTreeSet<String> = BTreeSet::new();
        let mut refreshed: BTreeSet<String> = BTreeSet::new();
        let mut failed_mutations: BTreeSet<String> = BTreeSet::new();
        let mut uncertain: BTreeSet<String> = BTreeSet::new();
        for observation in observations {
            let Some(raw_path) = observation.path.as_deref() else {
                continue;
            };
            let path = normalize_path(raw_path);
            if observation.mutating {
                refreshed.remove(&path);
                if observation.succeeded {
                    // A known-successful mutation both invalidates an earlier
                    // refresh and settles whatever a rejected one left open.
                    uncertain.remove(&path);
                    mutated.insert(path);
                } else {
                    failed_mutations.insert(path.clone());
                    uncertain.insert(path);
                }
            } else if observation.succeeded {
                if mutated.contains(&path) {
                    refreshed.insert(path.clone());
                }
                // A successful read observes the file as it is now, so it
                // settles whether the rejected write of this path applied.
                uncertain.remove(&path);
            }
        }
        let mutated_paths: Vec<String> = mutated.iter().cloned().collect();
        let unrefreshed_paths: Vec<String> = mutated_paths
            .iter()
            .filter(|path| !refreshed.contains(*path))
            .cloned()
            .collect();
        // A path that was also mutated successfully is not a failed mutation:
        // report the failure only where nothing succeeded.
        let failed_mutated_paths: Vec<String> =
            failed_mutations.difference(&mutated).cloned().collect();
        Self {
            mutated_paths: mutated_paths.clone(),
            refreshed_paths: refreshed.into_iter().collect(),
            unrefreshed_paths,
            failed_mutated_paths,
            uncertain_mutating_paths: uncertain.into_iter().collect(),
            with_captured_hash: 0,
            without_captured_hash: 0,
            hash_coverage_known: false,
        }
    }

    /// Same measurement, plus how much of the mutated set the working set can
    /// tie to a captured hash.
    pub fn of_working_set(observations: &[RuntimeObservation], working_set: &WorkingSet) -> Self {
        let mut measured = Self::of(observations);
        measured.hash_coverage_known = true;
        for path in &measured.mutated_paths {
            if any_stored_hash(working_set, path.as_str()).is_some() {
                measured.with_captured_hash += 1;
            } else {
                measured.without_captured_hash += 1;
            }
        }
        measured
    }

    /// Refreshed mutated paths per mutated path. `None` when the run mutated
    /// nothing — the metric is then unknown, not 100% fresh — and
    /// [`Rate::unavailable`] while a rejected mutation of
    /// [`Self::uncertain_mutating_paths`] is still unsettled, because then a
    /// refresh read earlier in the run cannot certify the current content.
    pub fn refresh_rate(&self) -> Rate {
        let numerator = self.refreshed_paths.len() as u64;
        let denominator = self.mutated_paths.len() as u64;
        if self.refresh_rate_is_unknown() {
            return Rate::unavailable(numerator, denominator);
        }
        Rate::new(numerator, denominator)
    }

    /// True when the refresh rate is UNKNOWN because a rejected mutation was
    /// never settled, not because the denominator was empty.
    pub fn refresh_rate_is_unknown(&self) -> bool {
        !self.uncertain_mutating_paths.is_empty()
    }

    /// Mutated paths the working set stores a content hash for. `None` when
    /// hash coverage was not measured, and `None` when no path was mutated.
    ///
    /// This is **stored** coverage — `find_map` over `active_files` and
    /// `changed_files` — and deliberately not a freshness claim: a hash kept in
    /// `changed_files` may predate a later observation that cleared the
    /// `active_files` copy, so it answers "can this path be tied to a captured
    /// hash at all?" only. Freshness comparisons use `current_captured_hash`.
    pub fn hash_coverage(&self) -> Rate {
        if !self.hash_coverage_known {
            return Rate::new(0, 0);
        }
        Rate::new(self.with_captured_hash, self.mutated_paths.len() as u64)
    }

    /// True when the hash coverage is UNKNOWN rather than measured.
    pub fn hash_coverage_is_unknown(&self) -> bool {
        !self.hash_coverage_known
    }
}

/// Stale/fresh/unknown coverage of the curated evidence set.
///
/// Freshness is P16.2 state, unchanged here: a stale unit is stale because
/// [`crate::evidence::Evidence::revalidate`] said so, and this type only counts
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FreshnessCoverage {
    /// Denominator: every evidence unit held.
    pub total_units: u64,
    pub fresh_units: u64,
    pub stale_units: u64,
    /// Units with no captured hash: freshness cannot be decided at all.
    pub unknown_units: u64,
    /// Units carrying complete provenance (P16.2).
    pub complete_provenance_units: u64,
    /// Units that actually may enter the pack.
    ///
    /// A conflict winner only: two fresh units on one subject both pass
    /// [`crate::evidence::Evidence::is_authoritative`], but the pack renders
    /// one of them, so counting both would overstate what the model can use.
    pub authoritative_units: u64,
    /// Stale units whose path this run also **known-successfully** changed.
    pub stale_units_on_changed_paths: u64,
    /// Stale units whose path this run read **without** changing.
    ///
    /// A path that was both read and changed is reported under
    /// [`Self::stale_units_on_changed_paths`] only: the known change already
    /// explains why the unit is stale, and the read had no chance to fix it.
    pub stale_units_on_read_paths: u64,
}

impl FreshnessCoverage {
    /// Count freshness over an evidence set.
    pub fn of(evidence: &EvidenceSet) -> Self {
        Self::of_with_working_set(evidence, None)
    }

    /// Same count, plus how many stale units sit on a path the run touched.
    pub fn of_with_working_set(evidence: &EvidenceSet, working_set: Option<&WorkingSet>) -> Self {
        let mut measured = Self::default();
        let mut changed_paths: BTreeSet<String> = BTreeSet::new();
        let mut read_paths: BTreeSet<String> = BTreeSet::new();
        if let Some(working_set) = working_set {
            for file in working_set.changed_files() {
                // Only a known-successful mutation is a change. A rejected one
                // is not a conflicting path for anything — it may not even have
                // touched the file.
                if file.succeeded {
                    changed_paths.insert(normalize_path(&file.path));
                }
            }
            for file in working_set.active_files() {
                // `active_files` holds the *latest* observation per path, so a
                // failed read is the whole record of that path: it is neither a
                // read the run obtained nor a change.
                if file.succeeded && !file.mutating {
                    read_paths.insert(normalize_path(&file.path));
                }
            }
        }
        read_paths.retain(|path| !changed_paths.contains(path));
        measured.authoritative_units = evidence.authoritative().len() as u64;
        for unit in evidence.items() {
            measured.total_units += 1;
            let freshness = unit.freshness();
            if freshness.is_fresh() {
                measured.fresh_units += 1;
            } else if freshness.is_stale() {
                measured.stale_units += 1;
            } else {
                measured.unknown_units += 1;
            }
            if unit.provenance().is_complete() {
                measured.complete_provenance_units += 1;
            }
            if freshness.is_stale() {
                if let Some(path) = unit.provenance().normalized_path() {
                    let normalized = normalize_path(&path);
                    if changed_paths.contains(&normalized) {
                        measured.stale_units_on_changed_paths += 1;
                    }
                    if read_paths.contains(&normalized) {
                        measured.stale_units_on_read_paths += 1;
                    }
                }
            }
        }
        measured
    }

    /// Fresh units per held unit. `None` when no evidence was held.
    pub fn coverage(&self) -> Rate {
        Rate::new(self.fresh_units, self.total_units)
    }

    /// Fresh units per unit whose freshness is decidable at all. Unknown
    /// freshness is excluded from the denominator rather than counted as a
    /// failure — and it is `None` when nothing is decidable.
    pub fn verifiable_coverage(&self) -> Rate {
        Rate::new(
            self.fresh_units,
            self.total_units.saturating_sub(self.unknown_units),
        )
    }

    /// Units that may enter the pack, per held unit.
    pub fn authoritative_share(&self) -> Rate {
        Rate::new(self.authoritative_units, self.total_units)
    }
}

/// How much of the working set turned over between two read models of one run.
///
/// The two read models must belong to the same task: a working set is
/// task-scoped (P16.4), so a foreign pair is refused instead of diffed — every
/// path of one task would otherwise be reported as turnover of the other.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkingSetChurn {
    /// Denominator: paths in play before the step. Zero for a refused
    /// (foreign-task) sample: there is no denominator, not an empty step.
    pub previous_active_paths: u64,
    pub entered_paths: Vec<String>,
    pub left_paths: Vec<String>,
    pub changed_entered_paths: Vec<String>,
    pub changed_left_paths: Vec<String>,
    /// Paths held on both sides whose captured content hash *moved*: both sides
    /// carry a **current** hash and the two differ.
    ///
    /// A path whose current hash was never captured is **not** here. That
    /// comparison was impossible, so it is left out of the denominator of
    /// [`Self::hash_move`] instead of being counted as unmoved.
    pub hash_moved_paths: Vec<String>,
    /// Paths held on both sides where both current hashes exist, so the
    /// comparison was actually possible.
    pub hash_comparable_paths: u64,
    comparable: bool,
}

impl WorkingSetChurn {
    /// Diff two working-set read models of the same task.
    ///
    /// A pair from two different tasks yields a refused sample: every list is
    /// empty, [`Self::is_comparable`] is false and both rates are UNKNOWN.
    pub fn between(previous: &WorkingSet, current: &WorkingSet) -> Self {
        if previous.task().id() != current.task().id() {
            return Self::refused();
        }
        let previous_active = paths(previous.active_files().iter().map(|file| &file.path));
        let current_active = paths(current.active_files().iter().map(|file| &file.path));
        let previous_changed = paths(previous.changed_files().iter().map(|file| &file.path));
        let current_changed = paths(current.changed_files().iter().map(|file| &file.path));
        let mut hash_moved: Vec<String> = Vec::new();
        let mut hash_comparable = 0u64;
        for path in previous_active.intersection(&current_active) {
            let (Some(before), Some(after)) = (
                current_captured_hash(previous, path.as_str()),
                current_captured_hash(current, path.as_str()),
            ) else {
                // A current hash is missing on one side: UNKNOWN, not "the
                // content did not move". Reporting it either way would invent a
                // fact.
                continue;
            };
            hash_comparable += 1;
            if before != after {
                hash_moved.push(path.clone());
            }
        }
        Self {
            previous_active_paths: previous_active.len() as u64,
            entered_paths: difference(&current_active, &previous_active),
            left_paths: difference(&previous_active, &current_active),
            changed_entered_paths: difference(&current_changed, &previous_changed),
            changed_left_paths: difference(&previous_changed, &current_changed),
            hash_moved_paths: hash_moved,
            hash_comparable_paths: hash_comparable,
            comparable: true,
        }
    }

    fn refused() -> Self {
        Self {
            previous_active_paths: 0,
            entered_paths: Vec::new(),
            left_paths: Vec::new(),
            changed_entered_paths: Vec::new(),
            changed_left_paths: Vec::new(),
            hash_moved_paths: Vec::new(),
            hash_comparable_paths: 0,
            comparable: false,
        }
    }

    /// True when the two read models were comparable at all — the same task,
    /// for [`Self::between`].
    pub const fn is_comparable(&self) -> bool {
        self.comparable
    }

    /// Paths that entered or left, per path held before. A multiple, not a
    /// proportion: turning over more paths than the step started with is a
    /// real number. `None` when the step held no paths.
    pub fn churn(&self) -> Rate {
        let turnover = (self.entered_paths.len() + self.left_paths.len()) as u64;
        Rate::multiple(turnover, self.previous_active_paths)
    }

    /// Paths whose captured hash moved, per path whose two current hashes could
    /// be compared. `None` when no held path had a current hash on both sides —
    /// the honest answer there is unknown, not "nothing moved".
    pub fn hash_move(&self) -> Rate {
        Rate::new(
            self.hash_moved_paths.len() as u64,
            self.hash_comparable_paths,
        )
    }

    /// How much of the step could be hash-checked at all. `None` when the step
    /// held no paths.
    pub fn hash_coverage(&self) -> Rate {
        Rate::new(self.hash_comparable_paths, self.previous_active_paths)
    }
}

/// How much of the *packed* working set turned over between two steps.
///
/// This is the churn the model actually sees: the working-set sections are the
/// only ones rebuilt from live state between steps. Two limits are stated rather
/// than hidden:
///
/// * `ChangedState` also carries `Runtime`/`Verification` *evidence* lines
///   (`pack::build::section_for_kind`), so this is the churn of the whole
///   volatile tail, not of working-set files alone;
/// * an entry is identified by its **section plus the rendered line**, because
///   two different lines may render the same text — an open question that
///   repeats a file line is still a line the model did not see before.
///
/// The sample additionally requires a **task id**: a pack renders a task
/// *description*, and two different tasks may share one, so description
/// equality is not proof of scope. [`Self::between`] therefore refuses
/// unconditionally; [`Self::between_scoped`] is the only path to a measured
/// churn.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackChurn {
    /// Denominator: working-set entries the model saw before the step. Zero for
    /// a refused sample.
    pub previous_entries: u64,
    pub entered_entries: Vec<String>,
    pub left_entries: Vec<String>,
    comparable: bool,
}

impl PackChurn {
    /// Always refused: this entry point supplies no task identity.
    ///
    /// Kept so a caller that has no id cannot silently get a number. The packs
    /// are not inspected — a rendered `Task` line is a description, not an
    /// identity, and comparing two descriptions would let every path of one
    /// task be reported as turnover of another. Use
    /// [`Self::between_scoped`].
    pub fn between(previous: &ContextPack, current: &ContextPack) -> Self {
        // Read nothing on purpose: the refusal is the whole answer.
        let _ = (previous, current);
        Self::refused()
    }

    /// Diff the working-set sections of two packs a caller knows are two steps
    /// of **one task**, proven by its unique id.
    ///
    /// Refused when either id is empty — an empty id is not an identity — or
    /// when the two ids differ. Refused means every list empty,
    /// [`Self::is_comparable`] false and [`Self::churn`] UNKNOWN.
    pub fn between_scoped<PreviousId, CurrentId>(
        previous: &ContextPack,
        current: &ContextPack,
        previous_task_id: PreviousId,
        current_task_id: CurrentId,
    ) -> Self
    where
        PreviousId: AsRef<str>,
        CurrentId: AsRef<str>,
    {
        let previous_task_id = previous_task_id.as_ref();
        let current_task_id = current_task_id.as_ref();
        if previous_task_id.is_empty() || current_task_id.is_empty() {
            return Self::refused();
        }
        if previous_task_id != current_task_id {
            return Self::refused();
        }
        let previous_entries = working_set_entries(previous);
        let current_entries = working_set_entries(current);
        Self {
            previous_entries: previous_entries.len() as u64,
            entered_entries: difference(&current_entries, &previous_entries)
                .into_iter()
                .map(|(_, line)| line)
                .collect(),
            left_entries: difference(&previous_entries, &current_entries)
                .into_iter()
                .map(|(_, line)| line)
                .collect(),
            comparable: true,
        }
    }

    fn refused() -> Self {
        Self {
            previous_entries: 0,
            entered_entries: Vec::new(),
            left_entries: Vec::new(),
            comparable: false,
        }
    }

    /// True when the two packs were comparable: the caller proved one task by
    /// a non-empty id both packs belong to.
    pub const fn is_comparable(&self) -> bool {
        self.comparable
    }

    /// Working-set entries that entered or left, per entry the model saw
    /// before. `None` when the previous pack carried no working-set section.
    pub fn churn(&self) -> Rate {
        let turnover = (self.entered_entries.len() + self.left_entries.len()) as u64;
        Rate::multiple(turnover, self.previous_entries)
    }
}

/// Why `useful_context_ratio` cannot be reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributionUnavailable {
    /// Nothing in this crate maps a packed entry to a later reference or
    /// action. The pack records what the model *saw*; whether it used it is
    /// observed further down the loop, outside this capability.
    NoDownstreamConsumer,
    /// A caller holds the attribution but did not supply it.
    CallerDidNotSupplyAttribution,
}

/// `context later referenced or acted upon / retrieved context`.
///
/// Reported as unavailable unless a caller has a real attribution. The crate
/// never manufactures a `Measured` value: an untrustworthy attribution is the
/// explicit failure mode of this metric, and inventing one would make a
/// context-size decision look like evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsefulContextRatio {
    Unavailable(AttributionUnavailable),
    Measured(Rate),
}

impl UsefulContextRatio {
    pub const fn unavailable(reason: AttributionUnavailable) -> Self {
        Self::Unavailable(reason)
    }

    /// Build a measured ratio from an attribution a caller observed.
    pub const fn measured(retrieved: u64, referenced: u64) -> Self {
        Self::Measured(Rate::new(referenced, retrieved))
    }

    pub const fn is_measured(&self) -> bool {
        matches!(self, Self::Measured(_))
    }

    pub fn rate(&self) -> Option<Rate> {
        match self {
            Self::Measured(rate) => Some(*rate),
            Self::Unavailable(_) => None,
        }
    }
}

/// One step of the P5 measurement set, read from the models the run already
/// holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMeasurement {
    pub duplicate_reads: DuplicateReads,
    pub mutation_refresh: MutationRefresh,
    pub freshness: FreshnessCoverage,
    /// `None` when no comparable previous step was supplied — a working set
    /// from another task is not a previous step of this one, and churn is then
    /// unknown, not zero.
    pub working_set_churn: Option<WorkingSetChurn>,
    /// `None` unless a comparable pack pair was supplied *and* a previous
    /// working set proved both packs belong to this step's task by id: either
    /// pack missing, or the two ids disagree, or the ids are not known at all
    /// (see [`PackChurn::between`]).
    pub pack_churn: Option<PackChurn>,
    pub useful_context_ratio: UsefulContextRatio,
}

impl ContextMeasurement {
    /// Measure one step from its working set and evidence set.
    pub fn of(working_set: &WorkingSet, evidence: &EvidenceSet) -> Self {
        let observations = working_set.observations();
        Self {
            duplicate_reads: DuplicateReads::of(observations),
            mutation_refresh: MutationRefresh::of_working_set(observations, working_set),
            freshness: FreshnessCoverage::of_with_working_set(evidence, Some(working_set)),
            working_set_churn: None,
            pack_churn: None,
            useful_context_ratio: UsefulContextRatio::unavailable(
                AttributionUnavailable::NoDownstreamConsumer,
            ),
        }
    }

    /// Measure one step against the previous step of the same task.
    ///
    /// A foreign-task working set and a pack pair that cannot be tied to this
    /// task's id are both dropped to `None`, so no rate in this set can be a
    /// comparison across tasks. Pack churn additionally needs the id: the pack
    /// itself carries only a rendered description, so the previous working set
    /// is what supplies the unique identity, and its id is passed on to
    /// [`PackChurn::between_scoped`] rather than re-inferred from the pack.
    pub fn of_with_previous(
        working_set: &WorkingSet,
        evidence: &EvidenceSet,
        previous_working_set: Option<&WorkingSet>,
        previous_pack: Option<&ContextPack>,
        current_pack: Option<&ContextPack>,
    ) -> Self {
        let mut measured = Self::of(working_set, evidence);
        let task_id = working_set.task().id();
        let previous_of_same_task =
            previous_working_set.filter(|previous| previous.task().id() == task_id);
        measured.working_set_churn = previous_of_same_task
            .map(|previous| WorkingSetChurn::between(previous, working_set))
            .filter(WorkingSetChurn::is_comparable);
        measured.pack_churn = match (previous_of_same_task, previous_pack, current_pack) {
            (Some(previous), Some(previous_pack), Some(current_pack)) => {
                Some(PackChurn::between_scoped(
                    previous_pack,
                    current_pack,
                    previous.task().id(),
                    task_id,
                ))
                .filter(PackChurn::is_comparable)
            }
            _ => None,
        };
        measured
    }
}

/// Every path in this module is compared in the same normalized spelling the
/// working set stores (`\` folded to `/`), so one file cannot appear twice just
/// because a caller wrote it two ways.
fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

fn paths<'a>(entries: impl Iterator<Item = &'a String>) -> BTreeSet<String> {
    entries.map(|path| normalize_path(path)).collect()
}

fn difference<T: Ord + Clone>(left: &BTreeSet<T>, right: &BTreeSet<T>) -> Vec<T> {
    left.difference(right).cloned().collect()
}

/// The content hash that is **current** for one path, for a freshness
/// comparison.
///
/// `active_files` holds the *latest* observation per path, so its entry is the
/// current state of that path: when that entry exists and carries no hash, the
/// current content is UNKNOWN and the copy in `changed_files` must **not** be
/// substituted. A hash captured before a later observation describes the file
/// as it was then; comparing it against itself would report "the content did
/// not move" out of two hashes that describe the same past moment — a fabricated
/// freshness.
///
/// `changed_files` is consulted only when the path is absent from
/// `active_files` altogether, i.e. the step holds no live observation of it.
/// That case is symmetric on both sides of a churn diff, so a comparison is
/// either made between current hashes or not made at all.
fn current_captured_hash<'a>(
    working_set: &'a WorkingSet,
    path: &str,
) -> Option<&'a crate::evidence::ContentHash> {
    if let Some(file) = working_set
        .active_files()
        .iter()
        .find(|file| normalize_path(&file.path) == path)
    {
        return file.hash.as_ref();
    }
    working_set
        .changed_files()
        .iter()
        .find(|file| normalize_path(&file.path) == path)
        .and_then(|file| file.hash.as_ref())
}

/// Any content hash the working set **stores** for one path, from either list.
///
/// `find_map`, not `find(..).and_then(..)`: a path present in `active_files`
/// with `hash: None` matches on both lists, and a `find` that stops there would
/// discard the `changed_files` hash that does exist. This answers "can this path
/// be tied to a captured hash at all?" and nothing more — it is
/// [`MutationRefresh::hash_coverage`]'s question. Freshness claims must go
/// through [`current_captured_hash`].
fn any_stored_hash<'a>(
    working_set: &'a WorkingSet,
    path: &str,
) -> Option<&'a crate::evidence::ContentHash> {
    working_set
        .active_files()
        .iter()
        .chain(working_set.changed_files().iter())
        .find_map(|file| {
            if normalize_path(&file.path) == path {
                file.hash.as_ref()
            } else {
                None
            }
        })
}

/// The working-set entries of a pack, each identified by its section plus the
/// line the model sees.
///
/// The rendered line — entry text with the provenance tag appended, exactly as
/// [`crate::pack::render_pack`] emits it — is the identity, so two entries that
/// render alike in different sections stay two entries instead of collapsing
/// into one.
fn working_set_entries(pack: &ContextPack) -> BTreeSet<(PackSectionKind, String)> {
    pack.sections()
        .iter()
        .filter(|section| is_working_set_section(section.kind))
        .flat_map(|section| {
            section
                .entries
                .iter()
                .map(|entry| (section.kind, rendered_line(entry)))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn rendered_line(entry: &PackEntry) -> String {
    match &entry.reference {
        Some(reference) => format!("{} {}", entry.text, reference.tag()),
        None => entry.text.clone(),
    }
}

fn is_working_set_section(kind: PackSectionKind) -> bool {
    matches!(
        kind,
        PackSectionKind::ActiveFiles
            | PackSectionKind::ChangedState
            | PackSectionKind::FailedVerification
            | PackSectionKind::OpenQuestions
            | PackSectionKind::Hypotheses
    )
}
