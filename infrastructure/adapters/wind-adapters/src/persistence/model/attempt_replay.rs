//! P3.3 — rebuild the derived statistics from the durable raw facts.
//!
//! The EMA in [`ModelProfileTracker`] is a summary. This module is what makes it
//! *checkable*: feed the same raw attempts back through
//! [`ModelProfileTracker::record_observation`] and you must land on the same
//! numbers, which is the only evidence that the live tracker and the durable
//! store agree about what happened.
//!
//! # Why the order matters more than it looks
//!
//! An EMA is order-dependent — the same samples applied in a different sequence
//! give a different average. So a replay has to reproduce the dispatch ORDER,
//! not merely the set. [`ModelRequestAttemptRepository::list_for_model`] returns
//! rows newest-first, because a caller usually wants the recent tail, so
//! [`dispatch_order`] reverses before folding. Getting this backwards produces a
//! plausible number that disagrees with production, which is worse than no
//! number at all: it would be reported as a mismatch with nothing to explain it.
//!
//! Ties on `recorded_at_ms` break on `request_id` then `request_attempt`,
//! ascending, for the same reason — two attempts in the same millisecond still
//! have a defined order, and the live tracker saw them in that order.
//!
//! # What a replay can and cannot reproduce
//!
//! It reproduces the profile. It cannot reproduce staleness *as a decision*,
//! because staleness is evaluated against the caller's clock rather than the
//! event's — [`ModelProfileTracker::reading`] takes `now_ms` as an argument for
//! exactly that reason.
//!
//! It cannot reproduce anything dispatch never recorded. `ModelOutcome` and
//! `ToolEmission` are the whole of what the row stores, so an identity-scoped
//! replay ([`ModelProfileTracker::record_identified`]) has no raw facts to work
//! from and is deliberately absent rather than approximated. A store that
//! invented identity components would rebuild numbers that were never measured.
//!
//! # Window, and why a cap breaks agreement
//!
//! [`ModelRequestAttemptRepository::list_for_model`] takes a `LIMIT`. A replay
//! over a capped window rebuilds *that window* and will not equal a live tracker
//! that saw every call — an EMA over 10 of 40 samples is a different quantity,
//! not a rounding difference. So [`ReplayComparison::between`] records whether
//! the window was complete, so a disagreement can be reported as a window
//! artefact rather than as a store defect.

use wind_model::routing::model_profile::{
    ModelObservation, ModelOutcome, ModelProfileTracker, ProfilePolicy, ToolEmission,
};
use wind_platform::database::Storage;

use super::{ModelRequestAttemptRepository, ModelRequestAttemptRow};
use crate::persistence::rows::Result;

/// One stored attempt, as the replay sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayAttempt {
    pub request_id: String,
    pub request_attempt: u32,
    pub outcome: ModelOutcome,
    pub tool_emission: ToolEmission,
    pub latency_ms: u64,
    pub recorded_at_ms: u64,
}

impl From<&ModelRequestAttemptRow> for ReplayAttempt {
    fn from(row: &ModelRequestAttemptRow) -> Self {
        Self {
            request_id: row.request_id.clone(),
            request_attempt: row.request_attempt,
            outcome: row.outcome,
            tool_emission: row.tool_emission,
            latency_ms: row.latency_ms,
            recorded_at_ms: row.recorded_at_ms,
        }
    }
}

impl ReplayAttempt {
    /// A synthetic attempt, for a caller that is not reading from the store.
    pub fn new(
        outcome: ModelOutcome,
        tool_emission: ToolEmission,
        latency_ms: u64,
        recorded_at_ms: u64,
    ) -> Self {
        Self {
            request_id: String::new(),
            request_attempt: 0,
            outcome,
            tool_emission,
            latency_ms,
            recorded_at_ms,
        }
    }

    /// The observation the live tracker saw for this attempt.
    fn observation(&self) -> ModelObservation {
        ModelObservation::new(
            self.outcome,
            self.tool_emission,
            Some(self.latency_ms),
            self.recorded_at_ms,
        )
    }
}

/// Dispatch order: oldest first, ties broken by request then attempt counter.
///
/// This is the ordering the live tracker observed, and it is the whole contract
/// — an EMA applied out of order is a different average, not a rounding
/// difference.
pub fn dispatch_order(mut attempts: Vec<ReplayAttempt>) -> Vec<ReplayAttempt> {
    attempts.sort_by(|left, right| {
        left.recorded_at_ms
            .cmp(&right.recorded_at_ms)
            .then_with(|| left.request_id.cmp(&right.request_id))
            .then_with(|| left.request_attempt.cmp(&right.request_attempt))
    });
    attempts
}

/// Fold raw attempts into a fresh tracker, in dispatch order.
///
/// `policy` is passed rather than defaulted so a replay can run under the same
/// alpha the live tracker used. Comparing a replay built with one alpha against a
/// live record built with another compares two different quantities, and the
/// resulting "mismatch" says nothing about the store.
pub fn rebuild(
    model_id: &str,
    attempts: &[ReplayAttempt],
    policy: ProfilePolicy,
) -> ModelProfileTracker {
    let tracker = ModelProfileTracker::new(policy);
    for attempt in dispatch_order(attempts.to_vec()) {
        tracker.record_observation(model_id, attempt.observation());
    }
    tracker
}

/// Read one model's attempts and rebuild its profile from them.
///
/// `limit` is the store's cap, not a claim about the window — see
/// [`ReplayComparison::between`] for why a capped window cannot be compared
/// against an uncapped live tracker.
pub fn rebuild_from_storage(
    storage: &Storage,
    model_id: &str,
    limit: u32,
    policy: ProfilePolicy,
) -> Result<(ModelProfileTracker, Vec<ReplayAttempt>)> {
    let model = model_id.to_string();
    let rows = storage
        .read(move |conn| ModelRequestAttemptRepository.list_for_model(conn, &model, limit))?;
    let attempts: Vec<ReplayAttempt> = rows.iter().map(ReplayAttempt::from).collect();
    let tracker = rebuild(model_id, &attempts, policy);
    Ok((tracker, attempts))
}

/// The six fields a replay must reproduce exactly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DerivedProfile {
    pub latency_ema_ms: Option<f64>,
    pub error_rate: Option<f64>,
    pub invalid_tool_arg_rate: Option<f64>,
    pub sample_count: u64,
    pub latency_samples: u64,
    pub tool_call_samples: u64,
}

impl DerivedProfile {
    /// Read the six fields off a tracker for one model.
    ///
    /// Every accessor is the same one the live tracker exposes to its readers,
    /// so this compares what production saw rather than reaching into the
    /// accumulator for a private field the store does not have.
    pub fn of(tracker: &ModelProfileTracker, model_id: &str) -> Self {
        Self {
            latency_ema_ms: tracker.latency_ema(model_id),
            error_rate: tracker.error_rate_ema(model_id),
            invalid_tool_arg_rate: tracker.invalid_tool_arg_rate(model_id),
            sample_count: tracker.sample_count(model_id),
            latency_samples: tracker.latency_sample_count(model_id),
            tool_call_samples: tracker.tool_call_sample_count(model_id),
        }
    }
}

/// The disagreement between a replay and the live record.
///
/// Returned as data rather than a verdict: a caller decides what a difference
/// means, and a window artefact (`window_is_complete` false) is a different fact
/// from a store defect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplayComparison {
    pub replay: DerivedProfile,
    pub live: DerivedProfile,
    /// Whether the replayed window covered every attempt the live tracker saw.
    ///
    /// `false` means the two sides were fed different populations, so a `false`
    /// from [`Self::agrees`] says nothing about the store.
    pub window_is_complete: bool,
}

impl ReplayComparison {
    /// Compare a replayed profile against the live one for the same model.
    ///
    /// The live sample count doubles as the window test: a replay that saw fewer
    /// attempts than the live tracker recorded was a capped read, not a
    /// disagreement.
    pub fn between(
        replay: &ModelProfileTracker,
        live: &ModelProfileTracker,
        model_id: &str,
    ) -> Self {
        let replay = DerivedProfile::of(replay, model_id);
        let live = DerivedProfile::of(live, model_id);
        Self {
            window_is_complete: replay.sample_count == live.sample_count,
            replay,
            live,
        }
    }

    /// True when every compared field agrees.
    ///
    /// `f64` comparison is exact on purpose. Both sides run the same arithmetic
    /// over the same inputs in the same order, so *any* difference means they
    /// were not built from the same facts — and a tolerance here would hide
    /// exactly the drift this comparison exists to find.
    pub fn agrees(&self) -> bool {
        self.replay == self.live
    }

    /// The fields that disagree, named, for a failure message.
    pub fn disagreements(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.replay.latency_ema_ms != self.live.latency_ema_ms {
            out.push("latency_ema_ms");
        }
        if self.replay.error_rate != self.live.error_rate {
            out.push("error_rate");
        }
        if self.replay.invalid_tool_arg_rate != self.live.invalid_tool_arg_rate {
            out.push("invalid_tool_arg_rate");
        }
        if self.replay.sample_count != self.live.sample_count {
            out.push("sample_count");
        }
        if self.replay.latency_samples != self.live.latency_samples {
            out.push("latency_samples");
        }
        if self.replay.tool_call_samples != self.live.tool_call_samples {
            out.push("tool_call_samples");
        }
        out
    }
}
