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
//! `Unknown` cost is a first-class outcome: a model whose pricing is not
//! verified estimates to `None`, which reserves zero. The access policy is
//! responsible for denying paid-unknown models before they reach the ledger;
//! the ledger never invents a price.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use wind_model::catalog::StaticModelCatalog;

/// The v1 campaign spend ceiling in USD (WP01 `SharedLimits`).
pub const DEFAULT_BUDGET_CAP_USD: f64 = 20.0;
/// Initial system-wide in-flight ceiling (WP02 requirement 4).
pub const DEFAULT_MAX_INFLIGHT: usize = 2;

/// Numeric tolerance so an exactly-at-cap reservation is not rejected by
/// floating point drift.
const USD_EPSILON: f64 = 1e-9;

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

    fn effective_cap(&self) -> f64 {
        if self.cap_usd.is_finite() && self.cap_usd > 0.0 {
            self.cap_usd
        } else {
            DEFAULT_BUDGET_CAP_USD
        }
    }

    fn effective_inflight(&self) -> usize {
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
    unresolved: BTreeMap<String, f64>,
}

impl LedgerState {
    fn reserved_inflight_usd(&self) -> f64 {
        self.holds.values().map(|hold| hold.reserved_usd).sum()
    }

    fn reserved_retry_usd(&self) -> f64 {
        self.holds.values().map(|hold| hold.retry_usd).sum()
    }

    fn unresolved_upper_bound_usd(&self) -> f64 {
        self.unresolved.values().sum()
    }

    fn committed_upper_bound_usd(&self) -> f64 {
        self.settled_usd
            + self.reserved_inflight_usd()
            + self.reserved_retry_usd()
            + self.unresolved_upper_bound_usd()
    }
}

/// Shared budget ledger. Cheap to clone (one `Arc`).
#[derive(Clone)]
pub struct BudgetLedger {
    inner: Arc<LedgerInner>,
}

#[derive(Debug)]
struct LedgerInner {
    policy: BudgetPolicy,
    state: Mutex<LedgerState>,
}

impl BudgetLedger {
    pub fn new(policy: BudgetPolicy) -> Self {
        Self {
            inner: Arc::new(LedgerInner {
                policy,
                state: Mutex::new(LedgerState::default()),
            }),
        }
    }

    pub fn with_default_cap() -> Self {
        Self::new(BudgetPolicy::default())
    }

    pub fn policy(&self) -> BudgetPolicy {
        self.inner.policy
    }

    fn lock(&self) -> MutexGuard<'_, LedgerState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn snapshot(&self) -> BudgetSnapshot {
        let state = self.lock();
        BudgetSnapshot {
            cap_usd: self.inner.policy.effective_cap(),
            settled_usd: state.settled_usd,
            reserved_inflight_usd: state.reserved_inflight_usd(),
            reserved_retry_usd: state.reserved_retry_usd(),
            unresolved_upper_bound_usd: state.unresolved_upper_bound_usd(),
            inflight: state.holds.len(),
            max_inflight: self.inner.policy.effective_inflight(),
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
        let mut state = self.lock();

        if state.holds.contains_key(&logical_request_id) {
            return Err(BudgetError::DuplicateReservation(logical_request_id));
        }
        let max_inflight = self.inner.policy.effective_inflight();
        if state.holds.len() >= max_inflight {
            return Err(BudgetError::ConcurrencyLimit { max_inflight });
        }
        let cap = self.inner.policy.effective_cap();
        let committed = state.committed_upper_bound_usd();
        // A request already accounted as unresolved (abandoned reservation)
        // may be re-reserved without double-counting it.
        let prior_unresolved = state.unresolved.get(&logical_request_id).copied().unwrap_or(0.0);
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
    pub fn settle(mut self, actual_usd: f64) {
        if self.settled {
            return;
        }
        self.settled = true;
        let actual = sanitize_usd(actual_usd);
        let mut state = self
            .ledger
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.holds.remove(&self.logical_request_id);
        state.settled_usd += actual;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        // Abandoned: keep the conservative upper bound so a crash/timeout after
        // upstream acceptance cannot silently free potentially spent budget.
        let mut state = self
            .ledger
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(hold) = state.holds.remove(&self.logical_request_id) {
            let upper = hold.reserved_usd + hold.retry_usd;
            *state
                .unresolved
                .entry(self.logical_request_id.clone())
                .or_insert(0.0) += upper;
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
    fn estimate_usd(&self, model_id: &str, input_tokens: u64, max_output_tokens: u64) -> Option<f64>;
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
    fn estimate_usd(&self, model_id: &str, input_tokens: u64, max_output_tokens: u64) -> Option<f64> {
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

    /// Record the observed usage for the final `settle` in `Drop`.
    pub fn settle(&mut self, actual_usd: Option<f64>) {
        if actual_usd.is_some() {
            self.settled_actual_usd = actual_usd;
        }
    }
}

impl Drop for BudgetHold {
    fn drop(&mut self) {
        if let Some(hold) = self.reservation.take() {
            let actual = self.settled_actual_usd.unwrap_or_else(|| hold.reserved_usd());
            hold.settle(actual);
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
        BudgetError::DuplicateReservation(_) => ProviderErrorKind::ProviderInternal,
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
        assert_eq!(
            error,
            BudgetError::ConcurrencyLimit { max_inflight: 2 }
        );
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
