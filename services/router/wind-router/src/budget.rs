//! Cost/budget reservation ledger (WP02, plan §8 WP02 item 7).
//!
//! One shared spend ceiling (`$20` default) and a small in-flight ceiling
//! (`2` default) are enforced *before* a physical attempt is opened. The
//! ledger never dispatches work it cannot pay for:
//!
//! ```text
//! settled + reserved_inflight + reserved_retry + unresolved_upper_bound <= cap
//! ```
//!
//! Every active logical request holds a [`Reservation`] carrying its estimated
//! cost plus an optional retry cushion. On completion the caller `settle`s the
//! reservation with the observed cost; the remainder is released. A reservation
//! that is dropped without settling becomes an **unresolved upper bound**, which
//! keeps counting conservatively (a timeout after upstream acceptance must not
//! silently free budget that may already have been spent).
//!
//! An unresolved bound is not kept forever: once it is older than
//! [`UNRESOLVED_RECLAIM_AFTER_SECONDS`] it stops counting (H5) — never earlier,
//! and never for a hold a peer may still be running.
//!
//! `Unknown` cost is a first-class outcome: a model whose pricing is not
//! verified reserves zero, and an *estimated* cost (Phase 5 §6.3) is
//! best-effort only — it never settles either, it stays unresolved for H5. The
//! access policy denies paid-unknown models before they reach the ledger.
//!
//! P02 item 5: the ledger can be backed by a [`BudgetJournal`]. Reserving is
//! then an atomic durable transaction (so a crash before dispatch cannot lose
//! the hold), settling is idempotent (a repeated settlement never adds twice)
//! and a reservation whose outcome cannot be priced stays `Unknown` with its
//! conservative upper bound still counting against the cap. Two processes that
//! share one journal (stable/beta) compute admission from that journal, so the
//! shared cap authority is the database, not either process's memory.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use wind_model::catalog::StaticModelCatalog;
use wind_model::domain::{Timestamp, Usage};

/// The v1 campaign spend ceiling in USD (WP01 `SharedLimits`).
pub const DEFAULT_BUDGET_CAP_USD: f64 = 20.0;
/// Initial system-wide in-flight ceiling (WP02 requirement 4).
pub const DEFAULT_MAX_INFLIGHT: usize = 2;

/// How long a hold that never learned its cost keeps counting against the cap
/// (H5). An unpriced outcome is never priced by guessing: the conservative upper
/// bound stays committed until the policy releases it, and only then — the age
/// first, and for a row owned by another process a heartbeat saying it is no
/// longer running (`budget_journal.rs`). A row this ledger owns is only ever
/// created by a request of its own that already finished, so age is the whole
/// test here.
///
/// An hour over-estimates the risk rather than the work: the longest bound the
/// router enforces on one attempt is `service.timeouts.attempt_timeout_ms`
/// (360 s by default) plus `transport_cleanup_grace_ms`, after which the socket is
/// closed and the provider cannot bill further. Going *under* that costs money —
/// releasing while a provider still completes the abandoned attempt lets the
/// ledger authorize what `cap_usd` was meant to stop, and the overspend it then
/// permits is bounded only by the cap itself. Going over merely keeps a stale
/// bound committed longer, the direction this ledger already fails in.
///
/// ponytail: age cannot tell "the provider never said" from "we are still
/// waiting to find out", because `time_budget_ms` is client-supplied and
/// unbounded; the bound is safe only because a hold goes unresolved when a
/// request *finishes* unpriced, never mid-flight. If that ever changes, upgrade
/// to settling from the usage table (Phase 5 §6.3) instead of releasing by age.
pub(crate) const UNRESOLVED_RECLAIM_AFTER_SECONDS: i64 = 3_600;

/// Numeric tolerance so an exactly-at-cap reservation is not rejected by
/// floating point drift.
pub(crate) const USD_EPSILON: f64 = 1e-9;

/// Budget knobs for one router service.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudgetPolicy {
    /// Shared spend ceiling in USD. Non-finite or non-positive falls back to
    /// [`DEFAULT_BUDGET_CAP_USD`].
    pub cap_usd: f64,
    /// Maximum concurrent reservations (in-flight logical requests) system-wide.
    pub max_inflight: usize,
}

impl Default for BudgetPolicy {
    fn default() -> Self {
        Self {
            cap_usd: DEFAULT_BUDGET_CAP_USD,
            max_inflight: DEFAULT_MAX_INFLIGHT,
        }
    }
}

impl BudgetPolicy {
    /// `BudgetPolicy` with an explicit cap and the default in-flight ceiling.
    pub fn with_cap(cap_usd: f64) -> Self {
        Self {
            cap_usd,
            ..Self::default()
        }
    }

    pub(crate) fn effective_cap(&self) -> f64 {
        if self.cap_usd.is_finite() && self.cap_usd > 0.0 {
            self.cap_usd
        } else {
            DEFAULT_BUDGET_CAP_USD
        }
    }

    pub(crate) fn effective_inflight(&self) -> usize {
        self.max_inflight.max(1)
    }
}

/// Why a reservation was refused. Nothing was dispatched.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum BudgetError {
    #[error("budget ledger is at its in-flight ceiling: {max_inflight} concurrent reservation(s)")]
    ConcurrencyLimit { max_inflight: usize },
    #[error(
        "budget cap exceeded: committed upper bound {committed_usd:.6} USD + requested \
         {requested_usd:.6} USD > cap {cap_usd:.6} USD"
    )]
    CapExceeded {
        requested_usd: f64,
        committed_usd: f64,
        cap_usd: f64,
    },
    #[error("a reservation already exists for logical request {0}")]
    DuplicateReservation(String),
    #[error("budget journal backend failed: {0}")]
    Journal(String),
}

/// Failures of a durable budget journal. Messages never contain secrets.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BudgetJournalError {
    #[error("budget journal backend failed: {0}")]
    Backend(String),
}

/// One durable reservation to persist before any dispatch.
///
/// The owner is the journal itself: it stamps its own ownership generation on
/// the persisted row, so no caller can mislabel whose hold it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudgetReservationEntry<'a> {
    /// Unique reservation id. The logical request id doubles as the reservation
    /// id: one logical request holds exactly one reservation.
    pub reservation_id: &'a str,
    pub request_id: &'a str,
    pub reserved_usd: f64,
    pub retry_usd: f64,
}

/// Durable ledger state loaded at startup.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BudgetJournalState {
    /// Costs already observed and settled across all previous processes.
    pub settled_usd: f64,
    /// Reservations whose outcome was never priced (`Unknown`), as
    /// `(reservation_id, conservative_upper_bound_usd)`.
    pub unresolved: Vec<(String, f64)>,
}

/// Durable budget ledger port (P02 item 5).
///
/// Implementations must make [`BudgetJournal::reserve`] an atomic
/// cap/in-flight admission decision computed from durable state, so two
/// processes sharing a journal cannot overspend; settlement must be
/// idempotent; and a reservation whose outcome is not priced must remain
/// `Unknown` (its upper bound still counting) rather than being recorded as a
/// settlement.
pub trait BudgetJournal: Send + Sync {
    fn reserve(
        &self,
        entry: &BudgetReservationEntry<'_>,
        policy: BudgetPolicy,
    ) -> Result<(), BudgetError>;

    /// Record the observed cost. Idempotent: settling an already settled
    /// reservation is a no-op, never a second charge.
    fn settle(
        &self,
        reservation_id: &str,
        actual_usd: f64,
        now: wind_model::domain::Timestamp,
    ) -> Result<(), BudgetJournalError>;

    /// Abandon a held reservation with an unresolved upper bound.
    fn mark_unknown(
        &self,
        reservation_id: &str,
        upper_bound_usd: f64,
        now: wind_model::domain::Timestamp,
    ) -> Result<(), BudgetJournalError>;

    /// Current committed totals, computed from durable state.
    fn snapshot(&self, policy: BudgetPolicy) -> Result<BudgetSnapshot, BudgetJournalError>;

    /// Load the durable totals, converting reservations left `Held` by another
    /// process into `Unknown` upper bounds. Implementations must not reclaim the
    /// reservations of their own generation — those are live in-flight work that
    /// has to keep counting against the in-flight ceiling — nor of a generation
    /// that is demonstrably still running, which takes recorded liveness, not just
    /// ownership (`budget_journal.rs`).
    fn load(&self) -> Result<BudgetJournalState, BudgetJournalError>;
}

/// Point-in-time view of the ledger. Serialisable for diagnostics; contains no
/// secrets.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct BudgetSnapshot {
    pub cap_usd: f64,
    pub settled_usd: f64,
    pub reserved_inflight_usd: f64,
    pub reserved_retry_usd: f64,
    pub unresolved_upper_bound_usd: f64,
    pub inflight: usize,
    pub max_inflight: usize,
}

impl BudgetSnapshot {
    /// The conservative total the ledger refuses to exceed.
    pub fn committed_upper_bound_usd(&self) -> f64 {
        self.settled_usd
            + self.reserved_inflight_usd
            + self.reserved_retry_usd
            + self.unresolved_upper_bound_usd
    }

    /// Remaining spend the ledger will still authorize.
    pub fn available_usd(&self) -> f64 {
        (self.cap_usd - self.committed_upper_bound_usd()).max(0.0)
    }

    /// Whether the cap invariant holds.
    pub fn within_cap(&self) -> bool {
        self.committed_upper_bound_usd() <= self.cap_usd + USD_EPSILON
    }
}

#[derive(Debug, Clone, Default)]
struct Hold {
    reserved_usd: f64,
    retry_usd: f64,
}

#[derive(Debug, Default)]
struct LedgerState {
    settled_usd: f64,
    holds: BTreeMap<String, Hold>,
    /// Reservations abandoned without settling; keyed by logical request id.
    unresolved: BTreeMap<String, Unresolved>,
}

/// A hold whose outcome was never priced: the conservative upper bound, plus
/// when it became unresolved — the input to the age-based reclaim (H5).
#[derive(Debug, Clone, Copy)]
struct Unresolved {
    upper_bound_usd: f64,
    since: Timestamp,
}

impl LedgerState {
    fn reserved_inflight_usd(&self) -> f64 {
        self.holds.values().map(|hold| hold.reserved_usd).sum()
    }

    fn reserved_retry_usd(&self) -> f64 {
        self.holds.values().map(|hold| hold.retry_usd).sum()
    }

    fn unresolved_upper_bound_usd(&self) -> f64 {
        self.unresolved
            .values()
            .map(|entry| entry.upper_bound_usd)
            .sum()
    }

    fn committed_upper_bound_usd(&self) -> f64 {
        self.settled_usd
            + self.reserved_inflight_usd()
            + self.reserved_retry_usd()
            + self.unresolved_upper_bound_usd()
    }

    /// Record a hold abandoned without a price; a repeat abandonment of the same
    /// logical request accumulates onto the first and keeps its age.
    fn mark_unresolved(&mut self, logical_request_id: String, upper_bound_usd: f64) {
        self.unresolved
            .entry(logical_request_id)
            .or_insert(Unresolved {
                upper_bound_usd: 0.0,
                since: Timestamp::now_utc(),
            })
            .upper_bound_usd += upper_bound_usd;
    }
}

/// Shared budget ledger. Cheap to clone (one `Arc`).
#[derive(Clone)]
pub struct BudgetLedger {
    inner: Arc<LedgerInner>,
}

struct LedgerInner {
    /// Reloadable policy (P02 item 8). Already-admitted reservations keep their
    /// admitted amounts; the new cap governs the next admission.
    policy: Mutex<BudgetPolicy>,
    state: Mutex<LedgerState>,
    /// Optional durable backing. When present, admission and reporting are
    /// computed by the journal so several processes sharing it enforce one cap.
    journal: Option<Arc<dyn BudgetJournal>>,
}

impl std::fmt::Debug for LedgerInner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LedgerInner")
            .field("policy", &self.lock_policy())
            .field("durable", &self.journal.is_some())
            .finish()
    }
}

impl LedgerInner {
    fn lock_policy(&self) -> MutexGuard<'_, BudgetPolicy> {
        self.policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl BudgetLedger {
    pub fn new(policy: BudgetPolicy) -> Self {
        Self {
            inner: Arc::new(LedgerInner {
                policy: Mutex::new(policy),
                state: Mutex::new(LedgerState::default()),
                journal: None,
            }),
        }
    }

    /// Open a ledger over a durable journal, recovering prior settled spend and
    /// converting reservations left in flight by a crashed process into
    /// conservative `Unknown` upper bounds.
    pub fn with_journal(
        policy: BudgetPolicy,
        journal: Arc<dyn BudgetJournal>,
    ) -> Result<Self, BudgetJournalError> {
        let recovered = journal.load()?;
        // `load()` already dropped whatever the reclaim policy no longer counts,
        // and the journal carries no age for what is left, so what comes back is
        // dated from this boot: a recovered bound earns a full
        // `UNRESOLVED_RECLAIM_AFTER_SECONDS` instead of being released on the
        // next admission.
        let recovered_at = Timestamp::now_utc();
        let state = LedgerState {
            settled_usd: recovered.settled_usd,
            holds: BTreeMap::new(),
            unresolved: recovered
                .unresolved
                .into_iter()
                .map(|(id, bound)| {
                    (
                        id,
                        Unresolved {
                            upper_bound_usd: bound,
                            since: recovered_at,
                        },
                    )
                })
                .collect(),
        };
        Ok(Self {
            inner: Arc::new(LedgerInner {
                policy: Mutex::new(policy),
                state: Mutex::new(state),
                journal: Some(journal),
            }),
        })
    }

    pub fn policy(&self) -> BudgetPolicy {
        *self.inner.lock_policy()
    }

    /// Replace the budget policy (config reload, P02 item 8). Reservations
    /// already admitted are untouched; the new cap and in-flight ceiling govern
    /// the next admission.
    pub fn set_policy(&self, policy: BudgetPolicy) {
        *self.inner.lock_policy() = policy;
    }

    fn lock(&self) -> MutexGuard<'_, LedgerState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn snapshot(&self) -> BudgetSnapshot {
        let policy = self.policy();
        if let Some(journal) = &self.inner.journal {
            match journal.snapshot(policy) {
                Ok(snapshot) => return snapshot,
                Err(error) => {
                    // Reporting is diagnostics; admission below still fails
                    // closed on the journal. Never silently report a lower
                    // committed total than the durable state holds.
                    tracing::error!(
                        component = "wind-router",
                        event = "router.budget_snapshot_failed",
                        error = %error,
                        "budget journal snapshot failed"
                    );
                }
            }
        }
        let state = self.lock();
        BudgetSnapshot {
            cap_usd: policy.effective_cap(),
            settled_usd: state.settled_usd,
            reserved_inflight_usd: state.reserved_inflight_usd(),
            reserved_retry_usd: state.reserved_retry_usd(),
            unresolved_upper_bound_usd: state.unresolved_upper_bound_usd(),
            inflight: state.holds.len(),
            max_inflight: policy.effective_inflight(),
        }
    }

    pub fn available_usd(&self) -> f64 {
        self.snapshot().available_usd()
    }

    /// Reserve the expected cost of one logical request before dispatch.
    ///
    /// `estimated_usd` comes from `input_tokens + max_output_tokens` against
    /// verified pricing; `retry_reserve_usd` is an optional cushion that keeps
    /// budget for a bounded retry. Both are sanitized (non-finite/negative
    /// becomes zero) and never invent a price.
    pub fn reserve(
        &self,
        logical_request_id: impl Into<String>,
        estimated_usd: f64,
        retry_reserve_usd: f64,
    ) -> Result<Reservation, BudgetError> {
        let logical_request_id = logical_request_id.into();
        let requested = sanitize_usd(estimated_usd);
        let retry = sanitize_usd(retry_reserve_usd);
        let policy = self.policy();

        // Durable admission first: a crash after this point keeps the hold, and
        // a second process sharing the journal cannot overspend the cap.
        if let Some(journal) = &self.inner.journal {
            journal.reserve(
                &BudgetReservationEntry {
                    reservation_id: &logical_request_id,
                    request_id: &logical_request_id,
                    reserved_usd: requested,
                    retry_usd: retry,
                },
                policy,
            )?;
            // P02 A06: the reservation is durable and the provider has not been
            // called yet. A crash here must keep the hold after restart.
            crate::fault::crash_if(crate::fault::RouterFaultPoint::BudgetAfterReserve);
        }

        let mut state = self.lock();

        // H5: a hold that never learned its cost stops counting once it has
        // outlived the reclaim bound, in the same critical section that reads the
        // committed total, so the cap is never decided against a bound that is
        // already releasable. With a journal the durable sum is the authority and
        // the journal applies its own policy.
        if self.inner.journal.is_none() {
            let now = Timestamp::now_utc().unix_seconds();
            state.unresolved.retain(|_, entry| {
                now - entry.since.unix_seconds() < UNRESOLVED_RECLAIM_AFTER_SECONDS
            });
        }

        if self.inner.journal.is_none() && state.holds.contains_key(&logical_request_id) {
            return Err(BudgetError::DuplicateReservation(logical_request_id));
        }
        if self.inner.journal.is_some() {
            // The journal already enforced both ceilings; mirror locally for
            // diagnostics only.
            state.unresolved.remove(&logical_request_id);
            state.holds.insert(
                logical_request_id.clone(),
                Hold {
                    reserved_usd: requested,
                    retry_usd: retry,
                },
            );
            return Ok(Reservation {
                ledger: Arc::clone(&self.inner),
                logical_request_id,
                reserved_usd: requested,
                retry_usd: retry,
                settled: false,
            });
        }
        let max_inflight = policy.effective_inflight();
        if state.holds.len() >= max_inflight {
            return Err(BudgetError::ConcurrencyLimit { max_inflight });
        }
        let cap = policy.effective_cap();
        let committed = state.committed_upper_bound_usd();
        // A request already accounted as unresolved (abandoned reservation)
        // may be re-reserved without double-counting it.
        let prior_unresolved = state
            .unresolved
            .get(&logical_request_id)
            .map(|entry| entry.upper_bound_usd)
            .unwrap_or(0.0);
        let committed_without_prior = committed - prior_unresolved;
        if committed_without_prior + requested + retry > cap + USD_EPSILON {
            return Err(BudgetError::CapExceeded {
                requested_usd: requested + retry,
                committed_usd: committed_without_prior,
                cap_usd: cap,
            });
        }
        state.unresolved.remove(&logical_request_id);
        state.holds.insert(
            logical_request_id.clone(),
            Hold {
                reserved_usd: requested,
                retry_usd: retry,
            },
        );
        Ok(Reservation {
            ledger: Arc::clone(&self.inner),
            logical_request_id,
            reserved_usd: requested,
            retry_usd: retry,
            settled: false,
        })
    }
}

/// A held reservation. Holding it counts against the cap; `settle` records the
/// actual cost and releases the remainder. Dropping it without settling keeps a
/// conservative unresolved upper bound.
pub struct Reservation {
    ledger: Arc<LedgerInner>,
    logical_request_id: String,
    reserved_usd: f64,
    retry_usd: f64,
    settled: bool,
}

impl Reservation {
    pub fn logical_request_id(&self) -> &str {
        &self.logical_request_id
    }

    pub fn reserved_usd(&self) -> f64 {
        self.reserved_usd
    }

    pub fn retry_reserve_usd(&self) -> f64 {
        self.retry_usd
    }

    /// Record the observed cost and release the reservation. The actual cost is
    /// added to `settled`; the unused reservation remainder is released.
    /// Durable settlement is idempotent, so a retried settlement of the same
    /// reservation never charges twice.
    pub fn settle(mut self, actual_usd: f64) {
        if self.settled {
            return;
        }
        let actual = sanitize_usd(actual_usd);
        if let Some(journal) = &self.ledger.journal {
            // P02 A06: the provider call finished but the observed cost is not
            // durable yet; a crash here must leave the reservation Held, which
            // recovery turns into a conservative Unknown upper bound.
            crate::fault::crash_if(crate::fault::RouterFaultPoint::BudgetBeforeSettle);
            if let Err(error) = journal.settle(
                &self.logical_request_id,
                actual,
                wind_model::domain::Timestamp::now_utc(),
            ) {
                // Fail closed, and stay resolvable (H4): the durable outcome is
                // unknown, so nothing local changes and `settled` stays false. The
                // `Drop` impl then reclassifies the hold as an Unknown upper
                // bound — the money keeps counting, the in-flight slot comes back,
                // and a later retry or the next boot can still resolve it. Setting
                // `settled` before the write is what pinned the slot forever: the
                // row stayed `Held` durably and `Drop` skipped the recovery.
                // Journal-first is the ordering whose leftover is resolvable; the
                // reverse can leave a `Settled` row behind an in-memory hold that
                // no `Drop` will ever revisit.
                tracing::error!(
                    component = "wind-router",
                    event = "router.budget_settle_failed",
                    reservation_id = %self.logical_request_id,
                    error = %error,
                    "budget settle journal failed"
                );
                return;
            }
            // P02 A06: the durable settlement is committed; a crash now must
            // recover the settled amount, never settle the same attempt twice.
            crate::fault::crash_if(crate::fault::RouterFaultPoint::BudgetAfterSettle);
        }
        // The durable outcome is known, so the local hold can be released.
        self.settled = true;
        let mut state = self
            .ledger
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.holds.remove(&self.logical_request_id);
        state.settled_usd += actual;
    }

    /// Abandon the reservation without a price: the conservative upper bound
    /// keeps counting and the durable state records `Unknown` rather than a
    /// settlement. Used when the provider returns no cost (P02 item 5).
    pub fn mark_unknown(mut self) {
        if self.settled {
            return;
        }
        self.settled = true;
        let upper = self.reserved_usd + self.retry_usd;
        if let Some(journal) = &self.ledger.journal {
            if let Err(error) = journal.mark_unknown(
                &self.logical_request_id,
                upper,
                wind_model::domain::Timestamp::now_utc(),
            ) {
                tracing::error!(
                    component = "wind-router",
                    event = "router.budget_unknown_failed",
                    reservation_id = %self.logical_request_id,
                    error = %error,
                    "budget unknown journal failed"
                );
            }
        }
        let mut state = self
            .ledger
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.holds.remove(&self.logical_request_id);
        state.mark_unresolved(self.logical_request_id.clone(), upper);
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        // Abandoned: keep the conservative upper bound so a crash/timeout after
        // upstream acceptance cannot silently free potentially spent budget. The
        // bound is not permanent — `UNRESOLVED_RECLAIM_AFTER_SECONDS` releases it
        // once no outcome can still be billed against it (H5).
        let upper = self.reserved_usd + self.retry_usd;
        if let Some(journal) = &self.ledger.journal {
            if let Err(error) = journal.mark_unknown(
                &self.logical_request_id,
                upper,
                wind_model::domain::Timestamp::now_utc(),
            ) {
                tracing::error!(
                    component = "wind-router",
                    event = "router.budget_unknown_failed",
                    reservation_id = %self.logical_request_id,
                    error = %error,
                    "budget unknown journal failed"
                );
            }
        }
        let mut state = self
            .ledger
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(hold) = state.holds.remove(&self.logical_request_id) {
            state.mark_unresolved(
                self.logical_request_id.clone(),
                hold.reserved_usd + hold.retry_usd,
            );
        }
    }
}

impl std::fmt::Debug for Reservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reservation")
            .field("logical_request_id", &self.logical_request_id)
            .field("reserved_usd", &self.reserved_usd)
            .field("retry_usd", &self.retry_usd)
            .field("settled", &self.settled)
            .finish()
    }
}

fn sanitize_usd(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Token-driven cost source. `None` means the cost cannot be verified: the
/// ledger reserves zero and the caller must not invent a price.
pub trait CostEstimator: Send + Sync {
    fn estimate_usd(
        &self,
        model_id: &str,
        input_tokens: u64,
        max_output_tokens: u64,
    ) -> Option<f64>;
}

/// `CostEstimator` backed by the static catalog's verified pricing.
pub struct CatalogCostEstimator {
    catalog: Arc<StaticModelCatalog>,
}

impl CatalogCostEstimator {
    pub fn new(catalog: Arc<StaticModelCatalog>) -> Self {
        Self { catalog }
    }
}

impl CostEstimator for CatalogCostEstimator {
    fn estimate_usd(
        &self,
        model_id: &str,
        input_tokens: u64,
        max_output_tokens: u64,
    ) -> Option<f64> {
        self.catalog
            .estimate_cost(model_id, input_tokens, max_output_tokens)
            .usd()
    }
}

/// RAII budget reservation for one logical request (WP02). It settles exactly
/// once: with the observed usage when the caller provides it, else with the
/// reserved upper bound so a stopped runner never silently frees budget that a
/// physical attempt may already have spent.
pub struct BudgetHold {
    reservation: Option<Reservation>,
    settled_actual_usd: Option<f64>,
}

impl BudgetHold {
    pub fn empty() -> Self {
        Self {
            reservation: None,
            settled_actual_usd: None,
        }
    }

    /// Wrap an already held reservation (production path: `reserve_budget`).
    pub fn held(reservation: Reservation) -> Self {
        Self {
            reservation: Some(reservation),
            settled_actual_usd: None,
        }
    }

    /// Record the observed usage for the final `settle` in `Drop`. An estimate
    /// is not evidence: only a reported amount settles (Phase 5 §6.3).
    pub fn settle(&mut self, usage: &Usage) {
        if let Some(actual) = usage.reported_cost_usd() {
            self.settled_actual_usd = Some(actual);
        }
    }
}

impl Drop for BudgetHold {
    fn drop(&mut self) {
        if let Some(hold) = self.reservation.take() {
            match self.settled_actual_usd {
                // Provider reported a cost: settle with the observed amount.
                Some(actual) => hold.settle(actual),
                // No reported price (or only an estimate): keep the reservation
                // Unknown with its bound instead of a number we do not have.
                None => hold.mark_unknown(),
            }
        }
    }
}

/// Reserve the estimated cost of `request_id` before dispatch. Unknown pricing
/// reserves zero (the access policy denies paid-unknown before this point); the
/// retry cushion covers one additional physical attempt.
pub(crate) fn reserve_budget(
    budget: &Option<Arc<BudgetLedger>>,
    estimator: &Option<Arc<dyn CostEstimator>>,
    scope: &crate::state::RequestScope,
    request_id: &str,
    policy: crate::dispatch::DispatchPolicy,
) -> Result<BudgetHold, wind_model::domain::ProviderError> {
    let Some(ledger) = budget else {
        return Ok(BudgetHold::empty());
    };
    let input_tokens = scope.token_budget.max_input_tokens.unwrap_or(0);
    let output_tokens = scope.token_budget.max_output_tokens.unwrap_or(0);
    let estimate = estimator
        .as_ref()
        .and_then(|estimator| estimator.estimate_usd(&scope.model_id, input_tokens, output_tokens));
    let retry_reserve = match estimate {
        Some(estimated) if policy.max_total_attempts > 1 => estimated,
        _ => 0.0,
    };
    let reservation = ledger
        .reserve(request_id, estimate.unwrap_or(0.0), retry_reserve)
        .map_err(|error| budget_error(&error, &scope.model_id))?;
    Ok(BudgetHold {
        reservation: Some(reservation),
        settled_actual_usd: None,
    })
}

fn budget_error(error: &BudgetError, model_id: &str) -> wind_model::domain::ProviderError {
    use wind_model::domain::{ProviderError, ProviderErrorKind};

    let kind = match error {
        BudgetError::CapExceeded { .. } => ProviderErrorKind::Quota,
        BudgetError::ConcurrencyLimit { .. } => ProviderErrorKind::RateLimit,
        BudgetError::DuplicateReservation(_) | BudgetError::Journal(_) => {
            ProviderErrorKind::ProviderInternal
        }
    };
    ProviderError::new(
        kind,
        format!("budget ledger refused dispatch of {model_id}: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger(cap: f64) -> BudgetLedger {
        BudgetLedger::new(BudgetPolicy {
            cap_usd: cap,
            max_inflight: 2,
        })
    }

    #[test]
    fn reservation_never_exceeds_the_cap() {
        // In-flight ceiling is deliberately high here so this test exercises the
        // cap, not the concurrency gate.
        let ledger = BudgetLedger::new(BudgetPolicy {
            cap_usd: 10.0,
            max_inflight: 10,
        });
        let first = ledger.reserve("req-1", 4.0, 0.0).expect("4/10 fits");
        let second = ledger.reserve("req-2", 4.0, 0.0).expect("8/10 fits");
        assert_eq!(ledger.snapshot().committed_upper_bound_usd(), 8.0);

        // A third request would need 4 more (12/10) and is refused.
        let error = ledger
            .reserve("req-3", 4.0, 0.0)
            .expect_err("cap must be enforced");
        assert!(matches!(error, BudgetError::CapExceeded { .. }), "{error}");

        // Settling frees the remainder and lets a fitting request through.
        first.settle(1.0);
        second.settle(4.0);
        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.settled_usd, 5.0);
        assert_eq!(snapshot.committed_upper_bound_usd(), 5.0);
        assert!(ledger.reserve("req-4", 5.0, 0.0).is_ok());
    }

    #[test]
    fn retry_reserve_counts_against_the_cap() {
        let ledger = ledger(10.0);
        let _hold = ledger
            .reserve("req-1", 4.0, 4.0)
            .expect("8/10 with retry cushion");
        assert_eq!(ledger.snapshot().reserved_retry_usd, 4.0);
        let error = ledger
            .reserve("req-2", 4.0, 0.0)
            .expect_err("total 12/10 must be refused");
        assert!(matches!(error, BudgetError::CapExceeded { .. }), "{error}");
    }

    #[test]
    fn inflight_ceiling_blocks_before_the_cap() {
        let ledger = BudgetLedger::new(BudgetPolicy {
            cap_usd: 1_000.0,
            max_inflight: 2,
        });
        let _a = ledger.reserve("a", 1.0, 0.0).unwrap();
        let _b = ledger.reserve("b", 1.0, 0.0).unwrap();
        let error = ledger
            .reserve("c", 1.0, 0.0)
            .expect_err("third concurrent reservation is refused");
        assert_eq!(error, BudgetError::ConcurrencyLimit { max_inflight: 2 });
    }

    #[test]
    fn abandoned_reservation_stays_as_unresolved_upper_bound() {
        let ledger = ledger(10.0);
        {
            let _hold = ledger.reserve("req-1", 3.0, 1.0).unwrap();
            // Dropped without settling.
        }
        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.reserved_inflight_usd, 0.0);
        assert_eq!(snapshot.unresolved_upper_bound_usd, 4.0);
        assert_eq!(snapshot.committed_upper_bound_usd(), 4.0);

        // Re-reserving the same logical request replaces, not doubles, it.
        let again = ledger.reserve("req-1", 3.0, 1.0).unwrap();
        assert_eq!(ledger.snapshot().committed_upper_bound_usd(), 4.0);
        again.settle(2.0);
        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.settled_usd, 2.0);
        assert_eq!(snapshot.unresolved_upper_bound_usd, 0.0);
    }

    #[test]
    fn unknown_estimate_reserves_zero() {
        let ledger = ledger(20.0);
        let hold = ledger.reserve("req-1", f64::NAN, -5.0).unwrap();
        assert_eq!(hold.reserved_usd(), 0.0);
        assert_eq!(hold.retry_reserve_usd(), 0.0);
        assert!(ledger.snapshot().within_cap());
    }

    /// H5 on the in-memory ledger (the durable policy lives in
    /// `budget_journal.rs`): an unpriced hold counts until it has outlived the
    /// reclaim bound, and not one instant longer. The journal is absent here, so
    /// the age is backdated by hand — the production clock is not injectable.
    #[test]
    fn an_abandoned_hold_is_released_once_it_outlives_the_reclaim_bound() {
        let ledger = ledger(10.0);
        {
            let _hold = ledger.reserve("req-1", 3.0, 1.0).unwrap();
        }
        assert_eq!(ledger.snapshot().unresolved_upper_bound_usd, 4.0);

        // Still inside the bound: it keeps counting.
        ledger.reserve("req-2", 0.5, 0.0).unwrap().settle(0.5);
        assert_eq!(ledger.snapshot().unresolved_upper_bound_usd, 4.0);

        {
            let mut state = ledger.lock();
            let entry = state.unresolved.get_mut("req-1").expect("unresolved hold");
            entry.since = Timestamp::now_utc()
                .plus_seconds(-UNRESOLVED_RECLAIM_AFTER_SECONDS)
                .expect("representable timestamp");
        }
        let next = ledger.reserve("req-3", 5.0, 0.0).unwrap();
        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.unresolved_upper_bound_usd, 0.0);
        assert_eq!(snapshot.reserved_inflight_usd, 5.0);
        next.settle(1.0);
        // The two settled requests, and nothing of the released hold.
        assert_eq!(ledger.snapshot().committed_upper_bound_usd(), 1.5);
    }

    #[test]
    fn duplicate_logical_request_is_refused() {
        let ledger = ledger(20.0);
        let _hold = ledger.reserve("req-1", 1.0, 0.0).unwrap();
        let error = ledger.reserve("req-1", 1.0, 0.0).unwrap_err();
        assert_eq!(
            error,
            BudgetError::DuplicateReservation("req-1".to_string())
        );
    }
}
